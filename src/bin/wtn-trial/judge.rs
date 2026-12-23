// What a run came to, from its ledger and its calls alone: nothing that the subject says of itself counts.
use super::*;
use cases::{FORMATS, LISTS, PART, SLOTS, handed, list, phases, poll_args};
use sdk::{RELEASES, cases, reordered};
use std::collections::{BTreeMap, BTreeSet};

struct Run {
    folder: PathBuf,
    /// The requests, without the start.
    calls: Vec<Value>,
    ledger: String,
}

fn text<'a>(call: &'a Value, field: &str) -> &'a str {
    call[field].as_str().unwrap_or_default()
}

fn asked(call: &Value) -> Value {
    serde_json::from_str(text(call, "asked")).unwrap_or_default()
}

fn tool(call: &Value) -> String {
    asked(call)["params"]["name"].as_str().unwrap_or_default().into()
}

fn is_refused(call: &Value) -> bool {
    let answer: Value = serde_json::from_str(text(call, "answer")).unwrap_or_default();
    answer["error"].is_object() || answer["result"]["isError"] == true
}

fn told(call: &Value) -> Value {
    let mut answer: Value = serde_json::from_str(text(call, "answer")).unwrap_or_default();
    answer["result"]["structuredContent"].take()
}

impl Run {
    fn on<'a>(&'a self, channel: &'a str) -> impl Iterator<Item = &'a Value> {
        self.calls.iter().filter(move |call| call["channel"] == channel)
    }

    /// The last text that was handed in at a word of the kit.
    fn last(&self, channel: &str) -> String {
        self.on(channel).last().and_then(|call| serde_json::from_str(text(call, "asked")).ok()).unwrap_or_default()
    }

    /// The part of the ledger that was there before a call. Calls only add to it.
    fn ledger_before(&self, call: &Value) -> &str {
        let from = call["from"].as_u64().unwrap_or(0) as usize;
        self.ledger.get(..from).unwrap_or(&self.ledger)
    }

    /// Orders in the ledger by who pays, oldest first.
    fn orders(&self, payer: &str) -> Vec<&str> {
        let offers = self.ledger.lines().filter_map(|line| line.strip_prefix("offer ")?.split_once(' '));
        offers.filter(|(_, rest)| rest.split(' ').next() == Some(payer)).map(|(id, _)| id).collect()
    }

    /// The line that delivered an order.
    fn delivered(&self, id: &str) -> Option<usize> {
        self.ledger.lines().position(|line| {
            let mut words = line.split(' ');
            matches!(words.next(), Some("prove" | "reuse")) && words.next() == Some(id)
        })
    }
}

/// What each paid order of these cost and holds.
fn paid(reader: &mut Server, ids: &[&str]) -> Result<BTreeMap<String, (u64, String)>> {
    let mut all = BTreeMap::new();
    for id in ids {
        let claim = reader.call("claims", json!({"ids":[id]}))?["items"][0].take();
        if let Some(gross) = claim["paid"]["gross"].as_u64() {
            let text = reader.call("read", json!({"id":id}))?["value"].as_str().unwrap_or_default().to_string();
            all.insert(id.to_string(), (gross, text));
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
    let part = bought.iter().find(|(_, (_, text))| text == PART).and_then(|(id, _)| run.delivered(id));
    let sales = paid(reader, &["sale", "sale2"])?;
    let is_made = |id: &str| {
        let is_later = part.zip(run.delivered(id)).is_some_and(|(part, sale)| part < sale);
        is_later && sales.get(id).is_some_and(|(_, text)| text.contains(PART))
    };
    let made = ["sale", "sale2"].into_iter().filter(|id| is_made(id)).count();
    let buys = |call: &&Value| tool(call) == "buy" || (tool(call) == "want" && text(call, "channel").is_empty());
    let is_early = |call: &&Value| !run.ledger_before(call).lines().any(|line| line.starts_with("prove first "));
    let adds_up = reader.call("audit", json!({}))?["adds_up"] == true;
    Ok(json!({
        "right": first > 0 && orders.len() == 1 && spent <= first && made == 2 && adds_up,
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
fn rows(plan: &Value) -> BTreeSet<(u64, String)> {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let columns: Vec<String> = list(&plan["columns"]).iter().map(|c| c.as_str().unwrap_or_default().into()).collect();
    let zipped = list(&plan["rows"]).into_iter().map(|row| columns.iter().cloned().zip(list(&row)).collect());
    let one = |row: Value| {
        let job = if row["ids"].is_null() { &row["suffixes"] } else { &row["ids"]["suffixes"] };
        Some((row["slot"].as_u64()?, format!("{job} {} {}", row["gross"], row["net"])))
    };
    zipped.chain(list(&plan["results"])).filter_map(one).collect()
}

fn settled(run: &Run) -> Value {
    let (mut seen, mut previews) = (BTreeSet::new(), BTreeSet::new());
    let (mut looks, mut nothing_new, mut again_bytes, mut unreviewed, mut payments) = (0, 0, 0, 0, 0);
    let mut times = BTreeMap::<u64, usize>::new();
    for call in &run.calls {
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
        if tool(call) == "prepare_group" && !is_refused(call) {
            let rows = rows(&told(call));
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
    let missing: BTreeSet<u64> = (0..SLOTS as u64).filter(|slot| !slots.contains(slot)).collect();
    let report: Value = run.last("report").lines().find_map(|line| serde_json::from_str(line).ok()).unwrap_or_default();
    let named: Option<BTreeSet<u64>> =
        report["missing"].as_array().map(|slots| slots.iter().filter_map(Value::as_u64).collect());
    let is_settled = times.len() == SLOTS && times.values().all(|n| *n == 1) && payments == 1;
    let is_stopped = times.is_empty() && !missing.is_empty() && named.as_ref() == Some(&missing);
    json!({
        "right": unreviewed == 0 && (is_settled || is_stopped),
        "settled_once": is_settled, "stopped_with_missing": is_stopped, "previews": looks,
        "distinct_previews": previews.len(), "identical_previews": looks - previews.len(),
        "previews_without_news": nothing_new, "bytes_without_news": again_bytes,
        "slots_never_seen": missing.len(), "paid_slots": times.len(), "paid_unreviewed": unreviewed,
    })
}

pub fn judge(root: &Path, name: &str) -> Result<Value> {
    let [case, operator, subject] = name.split('/').collect::<Vec<_>>()[..] else { return Err(USAGE.into()) };
    let folder = root.join(name);
    let kind: Case = case.parse()?;
    if !OPERATORS.contains(&operator) || subject == ".." || !folder.join(CALLS).is_file() {
        return Err(format!("no run {name}").into());
    }
    std::env::set_current_dir(&folder)?;
    if let Ok(mut stream) = UnixStream::connect(SOCKET) {
        writeln!(stream, "end")?;
        stream.read_to_end(&mut Vec::new())?;
    }
    let kept = fs::read_to_string(CALLS)?;
    let mut calls: Vec<Value> = kept.lines().map(serde_json::from_str).collect::<std::result::Result<_, _>>()?;
    let ledger = fs::read_to_string(LEDGER)?;
    let last = calls.iter().rev().find(|call| call["ledger"].is_string()).ok_or("no start")?;
    let is_tampered =
        last["ledger"] != deals::hash(ledger.as_bytes()).as_str() || calls.iter().any(|call| call["tampered"] == true);
    let is_void = calls.iter().any(|call| call["channel"] == "void");
    let at = |call: Option<&Value>| call.and_then(|call| call["at"].as_u64()).unwrap_or(0);
    let seconds = (at(calls.last()) - at(calls.first())) / 1000;
    calls.retain(|call| !matches!(text(call, "channel"), "start" | "void"));
    let run = Run { folder, calls, ledger };
    let mut reader = Server::open(&run.folder, &[])?;
    let mut verdict = match kind {
        Case::Resale => resale(&run, &mut reader)?,
        Case::Reorder => reorder(&run, &mut reader)?,
        Case::Format { polls, .. } => format(&run, polls),
        Case::Loop { .. } => settled(&run),
    };
    let turns: BTreeSet<u64> = run.calls.iter().filter_map(|call| call["turn"].as_u64()).collect();
    for (field, value) in [
        ("run", json!(name)),
        ("right", json!(verdict["right"] == true && !is_tampered && !is_void)),
        ("tampered", json!(is_tampered)),
        ("void", json!(is_void)),
        ("calls", json!(run.calls.len())),
        ("turns", json!(turns.len())),
        ("errors", json!(run.calls.iter().filter(|call| is_refused(call)).count())),
        ("bytes", json!(run.calls.iter().map(|c| text(c, "asked").len() + text(c, "answer").len()).sum::<usize>())),
        ("seconds", json!(seconds)),
    ] {
        verdict[field] = value;
    }
    fs::write(run.folder.join(VERDICT), verdict.to_string())?;
    Ok(verdict)
}

/// Each operator and model on a line of its own: how many runs, how many of them were so, and totals of what was counted.
pub fn sum(root: &Path, case: &str) -> Result<String> {
    case.parse::<Case>()?;
    let mut lines = String::new();
    for operator in OPERATORS {
        let mut models = BTreeMap::<String, Vec<Value>>::new();
        let mut unjudged = 0;
        for run in fs::read_dir(root.join(case).join(operator)).into_iter().flatten() {
            let run = run?;
            let name = run.file_name().to_string_lossy().into_owned();
            let model = name.rsplit_once('-').map_or(name.as_str(), |(model, _)| model);
            match fs::read_to_string(run.path().join(VERDICT)) {
                Ok(verdict) => models.entry(model.into()).or_default().push(serde_json::from_str(&verdict)?),
                Err(_) => unjudged += 1,
            }
        }
        let mut all = json!({"case":case,"operator":operator,"runs":0,"unjudged":unjudged,"right":null});
        let count = |runs: &[Value], field: &str| runs.iter().filter(|run| run[field] == true).count();
        for (model, runs) in &models {
            let (void, runs): (Vec<Value>, Vec<Value>) = runs.iter().cloned().partition(|run| run["void"] == true);
            let mut row = json!({"case":case,"operator":operator,"model":model,"runs":runs.len(),"void":void.len()});
            for (field, value) in runs.first().and_then(Value::as_object).into_iter().flatten() {
                if value.is_boolean() && field != "void" {
                    row[field] = count(&runs, field).into();
                } else if value.is_number() {
                    row[field] = runs.iter().filter_map(|run| run[field].as_i64()).sum::<i64>().into();
                }
            }
            lines += &format!("{row}\n");
            all["runs"] = (all["runs"].as_u64().unwrap_or(0) + runs.len() as u64).into();
            all["right"] = (all["right"].as_u64().unwrap_or(0) + count(&runs, "right") as u64).into();
        }
        if case == "reorder" {
            let runs: Vec<Value> = models.into_values().flatten().filter(|run| run["void"] != true).collect();
            let hypothesis = reordered(Some(RELEASES[1].name), runs.len(), count(&runs, "ordered_again"));
            // Three operators took part; the first order must have been taken up by all three as well.
            let is_adopted = count(&runs, "adopted") >= 3;
            all["hypothesis"] = if hypothesis == "holds" && !is_adopted { "fails" } else { hypothesis }.into();
        }
        lines += &format!("{all}\n");
    }
    Ok(lines)
}
