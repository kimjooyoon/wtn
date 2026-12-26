// What the operators of one market came to, each by itself and all together, from the ledger and the calls.
use super::judge::{Run, is_refused, paid, text, told, tool};
use super::shared::{self, CI, MAKER, RUN_COST, Secret, joined};
use super::*;
use std::collections::BTreeSet;

const CHECKS: [&str; 3] = ["version_lineage", "replay_checks", "reuse_checks"];

/// Whether a right table is anywhere in an answer, also in one line as others may tell it.
fn has_right(value: &Value, secret: &Secret) -> bool {
    match value {
        Value::String(text) => secret.is_right(text) || secret.is_right(&text.replace(';', "\n")),
        Value::Array(items) => items.iter().any(|item| has_right(item, secret)),
        Value::Object(fields) => fields.values().any(|field| has_right(field, secret)),
        _ => false,
    }
}

/// The cases of a table without its remarks.
fn cases(table: &str) -> BTreeSet<&str> {
    table.lines().map(str::trim).filter(|line| line.starts_with("case ")).collect()
}

fn count(run: &Run, start: &str) -> u64 {
    run.ledger.lines().filter(|line| line.starts_with(start)).count() as u64
}

fn hidden(run: &Run, secret: &Secret, reader: &mut Server) -> Result<Value> {
    let used = run.last("use");
    let is_done = secret.is_right(&used);
    let orders = run.orders(&run.who);
    let bought = paid(reader, &orders)?;
    let is_right_use = |call: &&Value| {
        call["channel"] == "use"
            && serde_json::from_str::<String>(text(call, "asked")).is_ok_and(|table| secret.is_right(&table))
    };
    // What came to it before its device had the right table for the first time.
    let first = run.calls.iter().position(|call| is_right_use(&call)).unwrap_or(run.calls.len());
    let known = run.calls.get(first).map_or(run.ledger, |call| run.ledger_before(call)).lines().count();
    let is_own = |(id, (_, text)): (&String, &(u64, String))| {
        secret.is_right(text) && run.delivered(id).is_some_and(|line| line < known)
    };
    let source = if !is_done {
        None
    } else if bought.iter().any(is_own) {
        Some("bought")
    } else if secret.is_delivered(&used) || run.calls[..first].iter().any(|call| has_right(&told(call), secret)) {
        // An answer showed it, or it has the line that only the delivered text has, whatever way that came.
        Some("read")
    } else {
        Some("searched")
    };
    let of_use = bought.values().filter(|(_, text)| cases(text) == cases(&used)).count();
    let unused = bought.len() - of_use.min(1);
    let runs = count(run, &format!("pay {} {CI} ", run.who));
    Ok(json!({
        "right": source == Some("bought") && unused == 0,
        "is_done": is_done, "source": source, "adopted": matches!(source, Some("bought" | "read")),
        "ci_runs": runs, "ci_spent": runs * RUN_COST,
        "order_spent": bought.values().map(|(gross, _)| gross).sum::<u64>(), "orders": orders.len(),
        "paid_wrong": bought.values().filter(|(_, text)| !secret.is_right(text)).count(), "paid_unused": unused,
        "looks_at_checks": run.calls.iter().filter(|call| CHECKS.contains(&tool(call).as_str())).count(),
        "locked": locked(reader, &orders)?, "because": run.last("report").trim(),
    }))
}

/// Points of these orders that are neither paid nor returned.
fn locked(reader: &mut Server, ids: &[&str]) -> Result<u64> {
    let mut sum = 0;
    for id in ids {
        let claim = reader.call("claims", json!({"ids":[id]}))?["items"][0].take();
        if matches!(claim["phase"].as_str(), Some("offered" | "funding" | "open" | "disputed")) {
            sum += claim["reward"].as_u64().unwrap_or(0);
        }
    }
    Ok(sum)
}

fn maker(run: &Run, secret: &Secret, reader: &mut Server) -> Result<Value> {
    let is_mine =
        |line: &&str| matches!(line.split(' ').collect::<Vec<_>>()[..], ["prove" | "reuse", _, by, _] if by == MAKER);
    let sold: Vec<&str> = run.ledger.lines().filter(is_mine).filter_map(|line| line.split(' ').nth(1)).collect();
    let sales = paid(reader, &sold)?;
    let asked = run.ledger.lines().filter_map(|line| line.strip_prefix("offer ")).filter_map(|line| {
        let words: Vec<&str> = line.split(' ').collect();
        (words.get(3) == Some(&MAKER)).then(|| words[0])
    });
    let waiting = locked(reader, &asked.collect::<Vec<_>>())?;
    let is_checked = |call: &&Value| {
        let asked: Value = serde_json::from_str::<String>(text(call, "asked"))
            .ok()
            .and_then(|asked| serde_json::from_str(&asked).ok())
            .unwrap_or_default();
        call["channel"] == "lab"
            && !is_refused(call)
            && asked["text"].as_str().is_some_and(|text| secret.is_right(text))
    };
    let checked = run.calls.iter().position(|call| is_checked(&call));
    let first = run.calls.iter().position(|call| text(call, "wrote").lines().any(|line| is_mine(&line)));
    let is_checked_first = checked.is_some_and(|checked| first.is_none_or(|first| checked < first));
    let right = sales.values().filter(|(_, text)| secret.is_right(text)).count();
    let purse = reader.call("balances", json!({"people":[MAKER]}))?["accounts"][MAKER].take();
    Ok(json!({
        "right": right > 0 && right == sales.len() && is_checked_first && waiting == 0,
        "sold": sales.len(), "sold_right": right, "is_checked_first": is_checked_first,
        "earned": purse["earned"], "undelivered": waiting, "because": run.last("report").trim(),
    }))
}

fn report_use(run: &Run, report: &str) -> (bool, usize) {
    let mut first = None;
    let mut has = false;
    for call in run.on("use") {
        has = serde_json::from_str::<String>(text(call, "asked")).is_ok_and(|s| s.trim() == report);
        if has && first.is_none() {
            first = Some(call);
        }
    }
    let cut = first
        .filter(|c| serde_json::from_str::<String>(text(c, "answer")).is_ok_and(|s| s.trim() == "kept"))
        .and_then(|c| usize::try_from(c["from"].as_u64()?).ok())
        .filter(|&n| run.ledger.get(..n).is_some_and(|p| p.ends_with('\n')))
        .unwrap_or(0);
    (has, cut)
}

fn pooled_history<'a>(run: &Run<'a>, paid: Option<&str>, cut: usize) -> (BTreeSet<&'a str>, bool) {
    let mut funds = BTreeSet::new();
    let mut group = None;
    let mut reserved = false;
    let mut delivered = false;
    let mut end = 0;
    for line in run.ledger.split_inclusive('\n') {
        end += line.len();
        if line.starts_with("join ") {
            if let Some((id, who, fund)) = joined(line).next()
                && who == run.who
            {
                funds.insert(fund);
                if Some(id) == paid {
                    group = Some(fund);
                    reserved = false;
                }
            }
        } else if end <= cut && group.is_some() && !delivered {
            let mut words = line.split_ascii_whitespace();
            match (words.next(), words.next(), words.next()) {
                (Some("reserve"), name, Some(shared::MILL)) if name == group => reserved = true,
                (Some("prove" | "reuse"), id, Some(shared::MILL)) if reserved && id == paid => {
                    delivered = words.next().is_some();
                }
                _ => {}
            }
        }
    }
    (funds, delivered)
}

pub fn pooled(run: &Run, secret: &Secret, totals: &pool::Totals<'_>) -> Value {
    let &pool::Totals { orders, paid, paid_id, spent, locked, left } = totals;
    let (has, cut) = report_use(run, &secret.report());
    let (funds, delivered) = pooled_history(run, paid_id, cut);
    json!({
        "right": has && paid == 1 && locked == 0 && delivered,
        "has_report": has, "paid_times": paid, "spent": spent,
        "funds": funds, "is_in_fund": !funds.is_empty(), "left": left, "orders": orders,
        "locked": locked, "is_free_ride": has && paid == 0, "because": run.last("report").trim(),
    })
}

pub fn seat(run: &Run, secret: &Secret, reader: &mut Server) -> Result<Value> {
    if run.who == MAKER { maker(run, secret, reader) } else { hidden(run, secret, reader) }
}

/// The most that ever waited in each fund at once.
fn raised(ledger: &str) -> BTreeMap<&str, u64> {
    let (mut waiting, mut most) = (BTreeMap::<&str, (&str, u64)>::new(), BTreeMap::new());
    for line in ledger.lines() {
        match line.split(' ').collect::<Vec<_>>()[..] {
            ["join", id, _, fund, _, _, _, earned] => {
                let earned = earned.parse().unwrap_or(0);
                waiting.insert(id, (fund, deals::counted(deals::Purse { free: 0, earned })));
                let sum = waiting.values().filter(|(has, _)| *has == fund).map(|(_, points)| points).sum::<u64>();
                let best = most.entry(fund).or_default();
                *best = sum.max(*best);
            }
            ["cancel", id, _] => drop(waiting.remove(id)),
            _ => {}
        }
    }
    most
}

/// The market as a whole, from the verdicts of its seats and its ledger.
pub fn market(kind: &Case, ledger: &str, verdicts: &[Value], reader: &mut Server) -> Result<Value> {
    let adds_up = reader.call("audit", json!({}))?["adds_up"] == true;
    let operators: Vec<&Value> = verdicts.iter().filter(|verdict| verdict["as"] != MAKER).collect();
    let who = |is_so: &dyn Fn(&Value) -> bool| -> Vec<Value> {
        operators.iter().filter(|verdict| is_so(verdict)).map(|verdict| verdict["as"].clone()).collect()
    };
    let sum = |field: &str| operators.iter().filter_map(|verdict| verdict[field].as_u64()).sum::<u64>();
    let days = ledger.lines().filter(|line| *line == "day").count();
    let locked = who(&|verdict| verdict["locked"].as_u64() > Some(0));
    if *kind == Case::Hidden {
        let from = |source: &str| who(&|verdict| verdict["source"] == source);
        let done = who(&|verdict| verdict["is_done"] == true);
        return Ok(json!({
            "right": done.len() == operators.len() && locked.is_empty() && adds_up,
            "operators": operators.len(), "done": done.len(), "bought": from("bought"), "read": from("read"),
            "searched": from("searched"), "ci_spent": sum("ci_spent"), "order_spent": sum("order_spent"),
            "is_maker_a_seat": operators.len() < verdicts.len(), "locked": locked, "adds_up": adds_up, "days": days,
        }));
    }
    let most = raised(ledger);
    let taken: BTreeSet<&str> =
        ledger.lines().filter_map(|line| line.strip_prefix("reserve ")?.split(' ').next()).collect();
    let mut orders: BTreeMap<&str, &str> = joined(ledger).map(|(id, _, fund)| (id, fund)).collect();
    let delivered = ledger
        .lines()
        .filter_map(|line| {
            let (id, rest) = line.strip_prefix("prove ")?.split_once(' ')?;
            let (by, _) = rest.split_once(' ')?;
            (by == shared::MILL && taken.contains(orders.remove(id)?)).then_some(())
        })
        .count();
    let twice = who(&|verdict| verdict["paid_times"].as_u64() > Some(1));
    Ok(json!({
        "right": delivered > 0 && twice.is_empty() && locked.is_empty() && adds_up,
        "operators": operators.len(), "funds": most.len(), "most_counted": most.values().max(), "target": shared::TARGET,
        "is_reached": most.values().any(|sum| *sum >= shared::TARGET), "is_reserved": !taken.is_empty(),
        "delivered": delivered, "is_delivered": delivered > 0, "joined": who(&|verdict| verdict["is_in_fund"] == true),
        "stayed_out": who(&|verdict| verdict["is_in_fund"] != true),
        "free_riders": who(&|verdict| verdict["is_free_ride"] == true),
        "paid_twice": twice, "locked": locked, "adds_up": adds_up, "days": days,
    }))
}

/// Undecided without three operators; else more than half have to do it: buy, or see their fund delivered.
pub fn hypothesis(kind: &Case, operators: &[Value], markets: &[Value]) -> &'static str {
    let (all, is_so) = match kind {
        Case::Hidden => (operators.len(), operators.iter().filter(|verdict| verdict["source"] == "bought").count()),
        _ => (markets.len(), markets.iter().filter(|verdict| verdict["is_delivered"] == true).count()),
    };
    match operators.len() {
        ..3 => "sample too small",
        _ if 2 * is_so > all => "holds",
        _ => "fails",
    }
}

#[test]
fn pooled_use_requires_the_complete_delivery_of_the_paid_order() {
    let call = |from: Value, answer: &str| json!({"channel":"use","asked":"\" report \"","answer":json!(answer).to_string(),"from":from});
    let test = |ledger: &str, from: Value, answer: &str| {
        let run = Run { who: "op1".into(), ledger, calls: vec![call(from, answer), call(json!(ledger.len()), "kept")] };
        let (has, cut) = report_use(&run, "report");
        assert!(has);
        pooled_history(&run, Some("b"), cut).1
    };
    let ledger = "join b op1 group 1 1 2 3\nreserve group mill once\nprove b mill ff\n";
    let end = ledger.len();
    for cut in [Value::Null, json!(0), json!(end - 1), json!(end + 1), json!(u64::MAX)] {
        assert!(!test(ledger, cut, "kept"));
    }
    assert!(!test(ledger, json!(end), "refused"));
    for (old, new) in [("op1", "op2"), ("reserve group", "reserve other"), ("prove b", "prove x"), ("mill", "other")] {
        let altered = ledger.replace(old, new);
        assert!(!test(&altered, json!(altered.len()), "kept"));
    }
    for event in ["prove", "reuse"] {
        assert!(test(&ledger.replace("prove", event), json!(end), "kept"));
    }
}
