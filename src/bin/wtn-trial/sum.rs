use super::*;
use outside::{CLOSES, OUTSIDE};
use sdk::reordered;

#[cfg(test)]
#[path = "../../../tests/operators/resale_sum.rs"]
mod tests;

#[derive(Clone, Copy)]
enum Resale {
    Void,
    Invalid,
    Failed,
    Right(Option<[bool; 2]>),
}

fn before_sale(evidence: &Value) -> Option<[bool; 2]> {
    if evidence["v"] != 1 || evidence["use"] != "unverified" {
        return None;
    }
    let [sale, sale2] = evidence["read_before_sale"].as_array()?.as_slice() else { return None };
    let seen = [sale.as_bool()?, sale2.as_bool()?];
    (evidence["right_with_read"] == (seen[0] && seen[1])).then_some(seen)
}

fn classify(run: &Value) -> Resale {
    match (run["void"].as_bool(), run["right"].as_bool()) {
        (Some(true), _) => Resale::Void,
        (Some(false), Some(false)) => Resale::Failed,
        (Some(false), Some(true))
            if run.get("tampered").is_none_or(|v| v == false)
                && (run["read_past"].is_null() || run["read_past"] == false) =>
        {
            Resale::Right(before_sale(&run["resale_evidence"]))
        }
        _ => Resale::Invalid,
    }
}

#[derive(Default, serde::Serialize)]
struct Receipts {
    void: usize,
    invalid: usize,
    failed: usize,
    both: usize,
    partial: usize,
    neither: usize,
    unknown: usize,
    by_sale: [usize; 2],
}

impl Receipts {
    fn count(&mut self, outcome: Resale) {
        match outcome {
            Resale::Void => self.void += 1,
            Resale::Invalid => self.invalid += 1,
            Resale::Failed => self.failed += 1,
            Resale::Right(None) => self.unknown += 1,
            Resale::Right(Some(seen)) => {
                self.by_sale[0] += usize::from(seen[0]);
                self.by_sale[1] += usize::from(seen[1]);
                match seen {
                    [true, true] => self.both += 1,
                    [false, false] => self.neither += 1,
                    _ => self.partial += 1,
                }
            }
        }
    }

    fn evidence(&self) -> Value {
        let right = self.both + self.partial + self.neither + self.unknown;
        let mut totals = json!(self);
        totals["v"] = 1.into();
        totals["use"] = "unverified".into();
        totals["runs"] = (right + self.failed).into();
        totals["right"] = right.into();
        totals["right_with_read"] = self.both.into();
        totals
    }

    fn group(&mut self, runs: &[Value]) -> Value {
        let mut group = Self::default();
        for outcome in runs.iter().map(classify) {
            group.count(outcome);
            self.count(outcome);
        }
        group.evidence()
    }
}

/// The verdicts of each run that was judged here, and how many were not.
fn here(root: &Path, kind: &Case, case: &str, operator: &str) -> Result<(Vec<Vec<Value>>, usize)> {
    let (mut runs, mut unjudged) = (vec![], 0);
    for run in fs::read_dir(root.join(case).join(operator)).into_iter().flatten() {
        let run = run?.path();
        if !run.join(VERDICT).is_file() {
            unjudged += 1;
            continue;
        }
        let mut places = folders(kind, &run);
        if kind.is_shared() {
            places.push(run);
        }
        let verdict = |place: &PathBuf| Ok(serde_json::from_str(&fs::read_to_string(place.join(VERDICT))?)?);
        runs.push(places.iter().map(verdict).collect::<Result<_>>()?);
    }
    Ok((runs, unjudged))
}

/// NAME of the NAME-N that made a run or sat in a seat.
fn model(verdict: &Value) -> String {
    let run = text(verdict, "run").rsplit('/').next().unwrap_or_default();
    let name = verdict["seat"].as_str().or(run.split('+').next()).unwrap_or_default();
    name.rsplit_once('-').map_or(name, |(model, _)| model).into()
}

/// The verdict of each team that did least for a hypothesis, so that no team counts twice or chooses its best run.
fn one_each(verdicts: Vec<Value>) -> Vec<Value> {
    let done = |run: &Value| {
        let is_so = ["adopted", "ordered_again", "is_delivered"].map(|field| run[field] == true);
        is_so.into_iter().chain([run["source"] == "bought"]).filter(|is_so| *is_so).count()
    };
    let mut teams = BTreeMap::<String, Value>::new();
    for verdict in verdicts {
        let has = teams.entry(model(&verdict)).or_insert_with(|| verdict.clone());
        if done(&verdict) < done(has) {
            *has = verdict;
        }
    }
    teams.into_values().collect()
}

/// Each operator and model on a line of its own: how many runs, how many of them were so, and totals of what was counted.
pub fn sum(root: &Path, case: &str) -> Result<String> {
    let evidence = std::env::var_os("WTN_RESALE_EVIDENCE").is_some_and(|value| value == "1");
    summarize(case, evidence, |kind, operator, all| {
        if operator == OUTSIDE {
            let (handed, refused) = outside::accepted(case)?;
            all["refused"] = refused.into();
            all["closes"] = CLOSES.into();
            all["would_order_again"] = handed.iter().filter(|run| run.head.orders_again).count().into();
            all["budget"] = handed.iter().filter_map(|run| run.head.budget.as_u64()).sum::<u64>().into();
            all["budget_none"] = handed.iter().filter(|run| run.head.budget == "none").count().into();
            Ok(handed.into_iter().map(|run| run.verdicts).collect())
        } else {
            let (runs, unjudged) = here(root, kind, case, operator)?;
            all["unjudged"] = unjudged.into();
            Ok(runs)
        }
    })
}

fn summarize(
    case: &str,
    evidence: bool,
    mut load: impl FnMut(&Case, &str, &mut Value) -> Result<Vec<Vec<Value>>>,
) -> Result<String> {
    let kind: Case = case.parse()?;
    let mut lines = String::new();
    for operator in OPERATORS {
        let mut models = BTreeMap::<String, Vec<Value>>::new();
        let (mut markets, mut makers) = (vec![], vec![]);
        let mut all = json!({"case":case,"operator":operator,"runs":0,"right":null});
        let is_outside = operator == OUTSIDE;
        let runs = load(&kind, operator, &mut all)?;
        for mut verdicts in runs {
            markets.extend(if kind.is_shared() { verdicts.pop() } else { None });
            for verdict in verdicts {
                if verdict["as"] == shared::MAKER {
                    makers.push(verdict);
                } else {
                    models.entry(model(&verdict)).or_default().push(verdict);
                }
            }
        }
        let count = |runs: &[Value], field: &str| runs.iter().filter(|run| run[field] == true).count();
        let row = |kept: &[Value], named: Value| {
            let (void, runs): (Vec<Value>, Vec<Value>) = kept.iter().cloned().partition(|run| run["void"] == true);
            let mut row = json!({"case":case,"operator":operator,"runs":runs.len(),"void":void.len()});
            for (field, value) in runs.first().and_then(Value::as_object).into_iter().flatten() {
                if value.is_boolean() && field != "void" {
                    row[field] = count(&runs, field).into();
                } else if value.is_number() {
                    row[field] = runs.iter().filter_map(|run| run[field].as_i64()).sum::<i64>().into();
                }
            }
            for (field, value) in named.as_object().into_iter().flatten() {
                row[field] = value.clone();
            }
            (row, runs)
        };
        for (kept, name) in [(&makers, "maker"), (&markets, "market")] {
            if !kept.is_empty() {
                lines += &format!("{}\n", row(kept, json!({"of":name})).0);
            }
        }
        let counted = |verdicts: &mut dyn Iterator<Item = &Value>| {
            let valid = verdicts.filter(|run| run["void"] != true).cloned().collect();
            if is_outside { one_each(valid) } else { valid }
        };
        let sample = counted(&mut models.values().flatten());
        if is_outside {
            all["teams"] = sample.len().into();
            // The other cases have no threshold.
            all["hypothesis"] = if sample.len() < 3 { "sample too small" } else { "none" }.into();
        }
        if kind.is_shared() {
            all["hypothesis"] = seats::hypothesis(&kind, &sample, &counted(&mut markets.iter())).into();
        }
        let mut receipts = (kind == Case::Resale && evidence).then(Receipts::default);
        for (model, kept) in &models {
            let (mut row, runs) = row(kept, json!({"model":model}));
            if let Some(total) = &mut receipts {
                row["resale_evidence"] = total.group(kept);
            }
            lines += &format!("{row}\n");
            all["runs"] = (all["runs"].as_u64().unwrap_or(0) + runs.len() as u64).into();
            all["right"] = (all["right"].as_u64().unwrap_or(0) + count(&runs, "right") as u64).into();
        }
        if let Some(total) = receipts {
            all["resale_evidence"] = total.evidence();
        }
        if case == "reorder" {
            let hypothesis = reordered(Some(RELEASES[1].name), sample.len(), count(&sample, "ordered_again"));
            // Three operators took part; the first order must have been taken up by all three as well.
            let is_adopted = count(&sample, "adopted") >= 3;
            all["hypothesis"] = if hypothesis == "holds" && !is_adopted { "fails" } else { hypothesis }.into();
        }
        lines += &format!("{all}\n");
    }
    Ok(lines)
}
