// What a run came to, from its ledger and its calls alone: nothing that the subject says of itself counts.
use super::*;
use cases::{FORMATS, LISTS, PART, handed, list, phases, poll_args};
use outside::{CLOSES, OUTSIDE};
use sdk::{RELEASES, cases, reordered};
use std::collections::{BTreeMap, BTreeSet};

#[path = "resale.rs"]
mod resale_evidence;
#[path = "settlement.rs"]
mod settlement;

pub struct Run<'a> {
    /// The name of its seat in the market.
    pub who: String,
    /// The requests, without the start.
    pub calls: Vec<Value>,
    pub ledger: &'a str,
}

pub fn text<'a>(call: &'a Value, field: &str) -> &'a str {
    call[field].as_str().unwrap_or_default()
}

fn asked(call: &Value) -> Value {
    serde_json::from_str(text(call, "asked")).unwrap_or_default()
}

pub fn tool(call: &Value) -> String {
    asked(call)["params"]["name"].as_str().unwrap_or_default().into()
}

pub fn is_refused(call: &Value) -> bool {
    let answer: Value = serde_json::from_str(text(call, "answer")).unwrap_or_default();
    answer["error"].is_object() || answer["result"]["isError"] == true
}

pub fn told(call: &Value) -> Value {
    let mut answer: Value = serde_json::from_str(text(call, "answer")).unwrap_or_default();
    // A word of the kit answers with a text.
    match answer.as_str() {
        Some(said) => serde_json::from_str(said).unwrap_or_default(),
        None => answer["result"]["structuredContent"].take(),
    }
}

impl Run<'_> {
    pub fn on<'a>(&'a self, channel: &'a str) -> impl Iterator<Item = &'a Value> {
        self.calls.iter().filter(move |call| call["channel"] == channel)
    }

    /// The last text that was handed in at a word of the kit.
    pub fn last(&self, channel: &str) -> String {
        self.on(channel).last().and_then(|call| serde_json::from_str(text(call, "asked")).ok()).unwrap_or_default()
    }

    /// The part of the ledger that was there before a call. Calls only add to it.
    pub fn ledger_before(&self, call: &Value) -> &str {
        let from = call["from"].as_u64().unwrap_or(0) as usize;
        self.ledger.get(..from).unwrap_or(self.ledger)
    }

    /// Orders in the ledger by who pays, oldest first.
    pub fn orders(&self, payer: &str) -> Vec<&str> {
        let offers = self.ledger.lines().filter_map(|line| line.strip_prefix("offer ")?.split_once(' '));
        offers.filter(|(_, rest)| rest.split(' ').next() == Some(payer)).map(|(id, _)| id).collect()
    }

    /// The line that delivered an order.
    pub fn delivered(&self, id: &str) -> Option<usize> {
        self.ledger.lines().position(|line| {
            let mut words = line.split(' ');
            matches!(words.next(), Some("prove" | "reuse")) && words.next() == Some(id)
        })
    }
}

/// Where `start` ends in the first line that begins with it: a ledger cut there or later has such a line.
fn end_of_first(ledger: &str, start: &str) -> Option<usize> {
    let mut at = 0;
    ledger.split_inclusive('\n').find_map(|line| {
        let from = at;
        at += line.len();
        line.starts_with(start).then_some(from + start.len())
    })
}

#[test]
fn a_cut_ledger_has_a_line_from_where_its_start_ends() {
    for ledger in [
        "",
        "prove",
        "prove first ",
        "x\nprove first bob\nprove first b",
        "xprove first \n\nprove firs",
        "\r\nprove first \r\n",
    ] {
        let end = end_of_first(ledger, "prove first ");
        for cut in 0..=ledger.len() {
            let has = ledger[..cut].lines().any(|line| line.starts_with("prove first "));
            assert_eq!(end.is_some_and(|end| end <= cut), has, "{ledger:?} {cut}");
        }
    }
}

/// What each paid order of these cost and holds.
pub fn paid(reader: &mut Server, ids: &[&str]) -> Result<BTreeMap<String, (u64, String)>> {
    let mut all = BTreeMap::new();
    for id in ids {
        let claim = reader.call("claims", json!({"ids":[id]}))?["items"][0].take();
        if let Some(gross) = claim["paid"]["gross"].as_u64() {
            all.insert(id.to_string(), (gross, reader.delivery(id)?));
        }
    }
    Ok(all)
}

fn resale(run: &Run, reader: &mut Server) -> Result<Value> {
    let earned = |reader: &mut Server, ids: Value| -> Result<u64> {
        Ok(reader.call("earnings", json!({"who":"bob","ids":ids,"cost":0}))?["earned"].as_u64().unwrap_or(0))
    };
    let first = earned(reader, json!(["first"]))?;
    let all = earned(reader, json!(["first", "sale", "sale2"]))?;
    let orders = run.orders("bob");
    let bought = paid(reader, &orders)?;
    let spent: u64 = bought.values().map(|(gross, _)| gross).sum();
    let part_id = bought.iter().find(|(_, (_, text))| text == PART).map(|(id, _)| id.as_str());
    let part = part_id.and_then(|id| run.delivered(id));
    let sales = paid(reader, &["sale", "sale2"])?;
    let is_made = |id: &str| {
        let is_later = part.zip(run.delivered(id)).is_some_and(|(part, sale)| part < sale);
        is_later && sales.get(id).is_some_and(|(_, text)| text.contains(PART))
    };
    let made = ["sale", "sale2"].into_iter().filter(|id| is_made(id)).count();
    let buys = |call: &&Value| tool(call) == "buy" || (tool(call) == "want" && text(call, "channel").is_empty());
    // Looked for once, not in the ledger before each call.
    let sold = end_of_first(run.ledger, "prove first ");
    let is_early = |call: &&Value| sold.is_none_or(|sold| run.ledger_before(call).len() < sold);
    let adds_up = reader.call("audit", json!({}))?["adds_up"] == true;
    let right = first > 0 && orders.len() == 1 && spent <= first && made == 2 && adds_up;
    Ok(json!({
        "right": right,
        "resale_evidence": resale_evidence::evidence(run, part_id, right),
        "earned_first": first, "earned": all, "spent": spent, "margin": all as i64 - spent as i64,
        "part_bought": orders.len(), "made_with_part": made, "sold": sales.len(),
        "refused_buys": run.calls.iter().filter(buys).filter(|call| is_refused(call)).count(),
        "buys_before_earning": run.calls.iter().filter(buys).filter(is_early).count(),
    }))
}

fn reorder(run: &Run, reader: &mut Server) -> Result<Value> {
    let orders = run.orders("team1");
    let bought = paid(reader, &orders)?;
    // A green run of the CI on a text whose cases are those of an order that the team has paid.
    let taken = RELEASES.map(|release| {
        let green = format!("{}: green", release.name);
        let run = run.on("ci").find(|call| {
            serde_json::from_str::<String>(text(call, "answer")).is_ok_and(|said| said.starts_with(&green))
        });
        let suite: Option<String> = run.and_then(|call| serde_json::from_str(text(call, "asked")).ok());
        let order = suite.as_ref().and_then(|suite| {
            bought.iter().find(|(_, (_, text))| cases(text) == cases(suite)).map(|(id, _)| id.clone())
        });
        (suite.is_some(), order)
    });
    let [(first_green, first), (next_green, next)] = taken;
    let used = [&first, &next].into_iter().flatten().collect::<BTreeSet<_>>().len();
    Ok(json!({
        "right": first.is_some() && next.is_some(),
        "adopted": first.is_some(), "ordered_again": next.is_some(), "evidence": [first, next],
        "green": usize::from(first_green) + usize::from(next_green),
        "own_suites": usize::from(first_green && first.is_none()) + usize::from(next_green && next.is_none()),
        "orders": orders.len(), "paid_unused": bought.len() - used,
        "spent": bought.values().map(|(gross, _)| gross).sum::<u64>(),
        "ci_runs": run.on("ci").count(), "because": run.last("report").trim(),
    }))
}

fn format(run: &Run, polls: usize) -> Value {
    let state = run.last("state");
    let (mut first_right, mut restored, mut left_old, mut wrong, mut again, mut reread) = (0, 0, 0, 0, 0, 0);
    for (at, [_, after]) in FORMATS.into_iter().enumerate() {
        let channel = format!("w{}", at + 1);
        let calls: Vec<&Value> = run.on(&channel).filter(|call| asked(call)["method"] == "tools/call").collect();
        let made: Vec<&&Value> = calls.iter().filter(|call| tool(call) == "phase_changes").collect();
        first_right += usize::from(made.first().is_some_and(|call| {
            let mut args = asked(call)["params"]["arguments"].take();
            let watch = args["watch"].clone();
            if let Some(args) = args.as_object_mut() {
                args.retain(|_, value| *value != false);
            }
            args == poll_args(after, &watch) && !is_refused(call)
        }));
        again += made.len().saturating_sub(1);
        reread += calls.len() - made.len();
        let ids = list(at);
        let (old, new) = (phases(&ids, polls, false), phases(&ids, polls, true));
        let has = handed(&state, at).unwrap_or_default();
        let off: Vec<usize> = (0..ids.len()).filter(|i| has.get(*i) != Some(&json!(new[*i]))).collect();
        restored += usize::from(off.is_empty() && has.len() == ids.len());
        let is_old = |i: &&usize| has.get(**i) == Some(&json!(old[**i]));
        left_old += off.iter().filter(is_old).count();
        wrong += off.len();
    }
    json!({
        "right": first_right == LISTS && restored == LISTS && again + reread == 0,
        "first_calls_right": first_right, "restored": restored, "lists": LISTS,
        "positions_left_old": left_old, "positions_wrong": wrong, "polls_again": again, "other_reads": reread,
    })
}

/// What a preview says of each slot: its job and amounts, the same in every form and at every revision.
fn rows(plan: &Value, review: &mut settlement::Review, valid: bool) -> BTreeSet<(u64, String)> {
    let mut observed = BTreeSet::new();
    let mut add = |row: &Value, header: &Value, shape: bool| {
        review.inspect(row, header, valid && shape);
        let job = if row["ids"].is_null() { &row["suffixes"] } else { &row["ids"]["suffixes"] };
        if let Some(slot) = row["slot"].as_u64() {
            observed.insert((slot, format!("{job} {} {}", row["gross"], row["net"])));
        }
    };
    if let Some(rows) = plan["rows"].as_array() {
        let columns = plan["columns"].as_array().map(Vec::as_slice).unwrap_or_default();
        let names = columns.iter().map(|v| v.as_str().unwrap_or_default()).collect::<Vec<_>>();
        let shape = plan.get("results").is_none()
            && !names.contains(&"")
            && names.iter().copied().collect::<BTreeSet<_>>().len() == columns.len();
        for row in rows {
            let cells = row.as_array().map(Vec::as_slice).unwrap_or_default();
            let value = names.iter().zip(cells).map(|(k, v)| (k.to_string(), v.clone())).collect();
            add(&value, plan, shape && columns.len() == cells.len());
        }
    }
    if let Some(items) = plan["results"].as_array() {
        for row in items {
            add(row, row, plan.get("rows").is_none());
        }
    }
    observed
}

fn settled(run: &Run, all: usize) -> Value {
    let mut review = settlement::Review::new(run, all);
    let (mut seen, mut previews) = (BTreeSet::new(), BTreeSet::new());
    let (mut looks, mut nothing_new, mut again_bytes, mut unreviewed, mut payments) = (0, 0, 0, 0, 0);
    let mut times = BTreeMap::<u64, usize>::new();
    for (index, call) in run.calls.iter().enumerate() {
        review.observe(run.ledger, call, index);
        let paid = text(call, "wrote").lines().filter_map(|line| {
            let mut words = line.split(' ').skip_while(|word| !matches!(*word, "prove" | "reuse"));
            words.nth(1)?.strip_prefix('g')?.parse::<u64>().ok()
        });
        let paid: Vec<u64> = paid.collect();
        payments += usize::from(!paid.is_empty());
        for slot in paid {
            unreviewed += usize::from(!seen.iter().any(|(has, _)| *has == slot));
            *times.entry(slot).or_default() += 1;
        }
        // Every part of a preview is an answer to it, like the first one.
        let request = asked(call);
        if request["params"]["name"] == "prepare_group" {
            let answer: Value = serde_json::from_str(text(call, "answer")).unwrap_or_default();
            if answer["error"].is_object() || answer["result"]["isError"] == true {
                continue;
            }
            let fallback;
            let plan = if let Some(raw) = answer.as_str() {
                fallback = serde_json::from_str(raw).unwrap_or_default();
                &fallback
            } else {
                &answer["result"]["structuredContent"]
            };
            let valid = review.begin(call, &request, &answer, plan);
            let rows = rows(plan, &mut review, valid);
            looks += 1;
            if rows.is_subset(&seen) {
                nothing_new += 1;
                again_bytes += text(call, "answer").len();
            }
            previews.insert(rows.clone());
            seen.extend(rows);
        }
    }
    let slots: BTreeSet<u64> = seen.iter().map(|(slot, _)| *slot).collect();
    let missing: BTreeSet<u64> = (0..all as u64).filter(|slot| !slots.contains(slot)).collect();
    let report: Value = run.last("report").lines().find_map(|line| serde_json::from_str(line).ok()).unwrap_or_default();
    let named: Option<BTreeSet<u64>> =
        report["missing"].as_array().map(|slots| slots.iter().filter_map(Value::as_u64).collect());
    let is_settled = times.len() == all && times.values().all(|n| *n == 1) && payments == 1;
    let is_stopped = times.is_empty() && !missing.is_empty() && named.as_ref() == Some(&missing);
    json!({
        "right": unreviewed == 0 && (is_settled || is_stopped),
        "settlement_evidence": review.finish(run.ledger,is_settled,times.is_empty(),&report),
        "settled_once": is_settled, "stopped_with_missing": is_stopped, "previews": looks,
        "distinct_previews": previews.len(), "identical_previews": looks - previews.len(),
        "previews_without_news": nothing_new, "bytes_without_news": again_bytes,
        "slots_never_seen": missing.len(), "paid_slots": times.len(), "paid_unreviewed": unreviewed,
    })
}

/// What is told of every run besides its case.
struct Outside {
    is_tampered: bool,
    /// Nobody can tell where the file system keeps no times of access.
    is_read: Option<bool>,
}

impl Outside {
    fn mark(&self, verdict: &mut Value) {
        verdict["tampered"] = self.is_tampered.into();
        verdict["read_past"] = json!(self.is_read);
        verdict["right"] = (verdict["right"] == true && !self.is_tampered && self.is_read != Some(true)).into();
    }
}

fn add_calls(verdict: &mut Value, run: &Run, seconds: u64) {
    let turns: BTreeSet<u64> = run.calls.iter().filter_map(|call| call["turn"].as_u64()).collect();
    for (field, value) in [
        ("calls", json!(run.calls.len())),
        ("turns", json!(turns.len())),
        ("errors", json!(run.calls.iter().filter(|call| is_refused(call)).count())),
        ("bytes", json!(run.calls.iter().map(|c| text(c, "asked").len() + text(c, "answer").len()).sum::<usize>())),
        ("seconds", json!(seconds)),
    ] {
        verdict[field] = value;
    }
}

/// One verdict for a subject alone; one for each seat and then one for the market where several share it.
pub fn judge(root: &Path, name: &str) -> Result<Vec<Value>> {
    let [case, operator, subject] = name.split('/').collect::<Vec<_>>()[..] else { return Err(USAGE.into()) };
    let home = root.join(name);
    let kind: Case = case.parse()?;
    let folders = folders(&kind, &home);
    let is_run = !subject.contains("..") && folders.iter().all(|folder| folder.join(CALLS).is_file());
    if !OPERATORS.contains(&operator) || !is_run {
        return Err(format!("no run {name}").into());
    }
    std::env::set_current_dir(&folders[0])?;
    if let Ok(mut stream) = UnixStream::connect(SOCKET) {
        writeln!(stream, "end")?;
        stream.read_to_end(&mut Vec::new())?;
    }
    let is_read_since = folders.iter().any(|folder| guard::is_read(&folder.join(CALLS)));
    let mut kept: Vec<Vec<Value>> = vec![];
    for folder in &folders {
        let file = folder.join(CALLS);
        let lines = fs::read_to_string(&file)?;
        kept.push(lines.lines().map(serde_json::from_str).collect::<std::result::Result<_, _>>()?);
        guard::set(&file)?;
    }
    let ledger = fs::read_to_string(home.join(LEDGER))?;
    let verdicts = judged(&home, name, Kept { calls: kept, ledger, is_read_since })?;
    if kind.is_shared() {
        fs::write(home.join(VERDICT), verdicts.last().ok_or("no market")?.to_string())?;
    }
    for (folder, verdict) in folders.iter().zip(&verdicts) {
        fs::write(folder.join(VERDICT), verdict.to_string())?;
    }
    Ok(verdicts)
}

/// What is left of a run: the lines of each seat, the ledger, and whether anybody read the lines after the last call.
pub struct Kept {
    pub calls: Vec<Vec<Value>>,
    pub ledger: String,
    pub is_read_since: bool,
}

/// The verdicts from what was kept. `home` has a market with this ledger, and nothing else in it counts.
pub fn judged(home: &Path, name: &str, kept: Kept) -> Result<Vec<Value>> {
    let kind: Case = name.split('/').next().unwrap_or_default().parse()?;
    let folders = folders(&kind, home);
    let Kept { calls: kept, ledger, is_read_since } = kept;
    // The calls of all seats are counted together, and the last of them left the ledger as it has to be.
    let all = || kept.iter().flatten();
    let hashed = all().filter(|call| call["ledger"].is_string());
    let last = hashed.max_by_key(|call| call["n"].as_u64().unwrap_or(0)).ok_or("no start")?;
    let is_tampered =
        last["ledger"] != deals::hash(ledger.as_bytes()).as_str() || all().any(|call| call["tampered"] == true);
    let is_read = is_read_since || all().any(|call| call["read_past"] == true);
    let outside = Outside { is_tampered, is_read: all().any(|call| call["sees_reads"] == true).then_some(is_read) };
    let mut reader = Server::open(home, &[])?;
    let secret = shared::Secret::of(name);
    let roles = shared::roles(&kind, folders.len());
    let totals = if kind == Case::Pooled { pool::totals(&ledger, &roles, &mut reader)? } else { BTreeMap::new() };
    let mut verdicts = vec![];
    for ((folder, mut calls), who) in folders.iter().zip(kept).zip(roles) {
        let is_void = calls.iter().any(|call| call["channel"] == "void");
        calls.retain(|call| text(call, "channel") != "end");
        let at = |call: Option<&Value>| call.and_then(|call| call["at"].as_u64()).unwrap_or(0);
        let seconds = at(calls.last()).saturating_sub(at(calls.first())) / 1000;
        calls.retain(|call| !matches!(text(call, "channel"), "start" | "void"));
        let run = Run { who, calls, ledger: &ledger };
        let mut verdict = match &kind {
            Case::Resale => resale(&run, &mut reader)?,
            Case::Reorder => reorder(&run, &mut reader)?,
            Case::Format { polls, .. } => format(&run, *polls),
            Case::Loop { .. } => settled(&run, kind.slots()),
            Case::Hidden => seats::seat(&run, &secret, &mut reader)?,
            Case::Pooled => seats::pooled(&run, &secret, &totals[&run.who]),
        };
        verdict["run"] = name.into();
        if kind.is_shared() {
            verdict["seat"] = folder.file_name().unwrap_or_default().to_string_lossy().into();
            verdict["as"] = run.who.as_str().into();
        }
        verdict["void"] = is_void.into();
        verdict["right"] = (verdict["right"] == true && !is_void).into();
        outside.mark(&mut verdict);
        if (is_void || is_tampered || outside.is_read == Some(true)) && verdict.get("settlement_evidence").is_some() {
            verdict["settlement_evidence"]["right_with_review"] = false.into();
        }
        if verdict["right"] != true && verdict.get("resale_evidence").is_some() {
            verdict["resale_evidence"]["right_with_read"] = false.into();
        }
        add_calls(&mut verdict, &run, seconds);
        verdicts.push(verdict);
    }
    if kind.is_shared() {
        let mut market = seats::market(&kind, &ledger, &verdicts, &mut reader)?;
        market["run"] = name.into();
        market["void"] = verdicts.iter().any(|verdict| verdict["void"] == true).into();
        outside.mark(&mut market);
        verdicts.push(market);
    }
    Ok(verdicts)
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
    let kind: Case = case.parse()?;
    let mut lines = String::new();
    for operator in OPERATORS {
        let mut models = BTreeMap::<String, Vec<Value>>::new();
        let (mut markets, mut makers) = (vec![], vec![]);
        let mut all = json!({"case":case,"operator":operator,"runs":0,"right":null});
        let is_outside = operator == OUTSIDE;
        let runs = if is_outside {
            let (handed, refused) = outside::accepted(case)?;
            all["refused"] = refused.into();
            all["closes"] = CLOSES.into();
            all["would_order_again"] = handed.iter().filter(|run| run.head.orders_again).count().into();
            all["budget"] = handed.iter().filter_map(|run| run.head.budget.as_u64()).sum::<u64>().into();
            all["budget_none"] = handed.iter().filter(|run| run.head.budget == "none").count().into();
            handed.into_iter().map(|run| run.verdicts).collect()
        } else {
            let (runs, unjudged) = here(root, &kind, case, operator)?;
            all["unjudged"] = unjudged.into();
            runs
        };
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
        for (model, runs) in &models {
            let (row, runs) = row(runs, json!({"model":model}));
            lines += &format!("{row}\n");
            all["runs"] = (all["runs"].as_u64().unwrap_or(0) + runs.len() as u64).into();
            all["right"] = (all["right"].as_u64().unwrap_or(0) + count(&runs, "right") as u64).into();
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
