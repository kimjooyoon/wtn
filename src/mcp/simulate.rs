use super::*;
use std::collections::BTreeMap;

struct Order {
    payer: lines::Name,
    assigned: bool,
    earned: i64,
}

/// What delivering these orders brings after the fixed costs and the cost of each delivery.
fn outcome(orders: &[&Order], fixed: i64, unit: i64, win: Option<i64>) -> Value {
    let margin =
        |keep: &dyn Fn(&Order) -> bool| orders.iter().filter(|o| keep(o)).map(|o| o.earned - unit).sum::<i64>() - fixed;
    let mut payers = BTreeMap::<&str, i64>::new();
    orders.iter().for_each(|o| *payers.entry(&o.payer).or_default() += o.earned);
    let largest = payers.iter().max_by_key(|(name, earned)| (**earned, std::cmp::Reverse(**name))).map(|p| *p.0);
    let (all, assigned) = (margin(&|_| true), margin(&|o| o.assigned));
    let mut result = json!({"earned":orders.iter().map(|o| o.earned).sum::<i64>(),
        "cost":fixed + unit * orders.len() as i64,"margin":all,
        "margin_without_largest_payer":margin(&|o| Some(o.payer.as_str()) != largest),"margin_if_open_lost":assigned});
    if let Some(win) = win {
        result["expected_margin"] = (assigned + ((all - assigned) * win).div_euclid(100)).into();
    }
    result
}

pub(super) fn simulate(
    ledger: &deals::Ledger,
    (actor, granted): (Option<&str>, &access::Granted),
    args: &Value,
    work: &deals::Work,
) -> Result<Value, String> {
    let who = args["who"].as_str().unwrap();
    let number = |key: &str| args[key].as_i64().unwrap_or(0);
    use deals::InputState::{Matched, Mismatch, Paid, Pending};
    let mut sources = Vec::new();
    for id in args["sources"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let source = ledger
            .find(id)
            .filter(|c| c.phase == deals::Phase::Paid && c.by == who && !c.proof.is_empty() && c.content.is_some())
            .ok_or_else(|| format!("Source {id} requires a paid proof by this maker"))?;
        access::check(ledger, actor, granted, id)?;
        sources.push((id, source.proof));
    }
    let mut checks = deals::InputChecks::with_work(ledger, MOST_JUDGED, work);
    let mut coverage = |proof: &str| {
        if sources.iter().any(|(_, paid)| paid.as_str() == proof) {
            return Paid;
        }
        let mut decision = Mismatch;
        for (id, _) in &sources {
            match checks.decide(id, proof, true) {
                hit @ (Matched | Paid) => return hit,
                Pending => decision = Pending,
                Mismatch => {}
            }
        }
        decision
    };
    let mut reprove = Vec::new();
    let mut draft = ledger.draft_within(args["text"].as_str().unwrap(), Some(work))?;
    let mut phase = ledger.phase_labels();
    let mut seen = std::collections::HashSet::new();
    let mut sets = BTreeMap::from([("covered", vec![]), ("new", vec![]), ("unmet", vec![]), ("held", vec![])]);
    let mut excluded = BTreeMap::<&str, Vec<&str>>::new();
    let (mut covered, mut new) = (Vec::new(), Vec::new());
    for id in args["ids"].as_array().unwrap().iter().filter_map(Value::as_str) {
        let mut exclude = |reason| excluded.entry(reason).or_default().push(id);
        if !seen.insert(id) {
            exclude("duplicate");
            continue;
        }
        let Some(c) = ledger.find(id) else {
            exclude("missing");
            continue;
        };
        if c.phase == deals::Phase::Open && c.by == who {
            sets.get_mut("held").unwrap().push(id);
            continue;
        }
        let earned = c.reward.split_fee().1.earned as i64;
        let reason = if c.phase != deals::Phase::Offered {
            phase(id)
        } else if c.payer == who {
            Some("own")
        } else if !c.by.is_empty() && c.by != who {
            Some("other_maker")
        } else if c.proof.is_empty() {
            Some("judged")
        } else if c.proof.starts_with("check-") && !ledger.has_text_rules(&c.proof) {
            Some("program")
        } else if earned == 0 {
            Some("free_only")
        } else {
            None
        };
        if let Some(reason) = reason {
            exclude(reason);
            continue;
        }
        let order = Order { payer: c.payer, assigned: !c.by.is_empty(), earned };
        let set = match coverage(&c.proof) {
            hit @ (Paid | Matched) => {
                if hit == Matched {
                    reprove.push(id);
                }
                covered.push(order);
                "covered"
            }
            Pending => {
                exclude("input_pending");
                continue;
            }
            Mismatch if draft(&c.proof) == Some(true) => {
                new.push(order);
                "new"
            }
            Mismatch => "unmet",
        };
        sets.get_mut(set).unwrap().push(id);
    }
    let win = args["win_percent"].as_i64();
    let unit = number("unit_cost");
    let again = if covered.is_empty() { 0 } else { number("reuse_cost") };
    let reuse = outcome(&covered.iter().collect::<Vec<_>>(), again, unit, win);
    let make = outcome(&covered.iter().chain(&new).collect::<Vec<_>>(), number("cost") + again, unit, win);
    let mut result = json!({"who":who,"day":ledger.day,"past_cost":number("past_cost"),"excluded":excluded});
    if !sources.is_empty() {
        result["source_reads"] = checks.reads().into();
        result["reprove"] = json!(reprove);
    }
    result["gain"] = (make["margin"].as_i64().unwrap() - reuse["margin"].as_i64().unwrap()).into();
    result["reuse"] = reuse;
    result["make"] = make;
    for (name, ids) in sets {
        result[name] = json!(ids);
    }
    Ok(result)
}
