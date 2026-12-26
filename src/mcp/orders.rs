use super::*;

pub(super) fn want_many(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    use lines::events::{LONG_NAME, NAME, name};
    use std::fmt::Write;

    let grouped = args.get("groups").is_some();
    let summary = args["summary"] == true;
    let input = args.get("groups").unwrap_or(args);
    let columns = grouped && input.is_object();
    let shared_rule = input["rules"].as_str().map(str::trim_end);
    let groups = if columns { &input["ids"] } else { input };
    let groups = groups.as_array().map_or(std::slice::from_ref(args), Vec::as_slice);
    let commit = args["commit_revision"].as_str();
    name(who, NAME)?;
    let (ledger, revision) = m.deals.read_versioned()?;
    if commit.is_some_and(|v| v != revision) {
        return Err("ledger_changed: reconcile IDs before submitting another batch".into());
    }
    let mut seen = std::collections::HashSet::new();
    let mut makers = std::collections::HashSet::new();
    let mut checks = std::collections::HashMap::new();
    let mut events = String::new();
    let mut rows = if summary { Vec::new() } else { Vec::with_capacity(groups.len()) };
    let mut total = 0;
    let mut any_dot = false;
    for (index, group) in groups.iter().enumerate() {
        let ids = if columns { std::slice::from_ref(group) } else { group["ids"].as_array().unwrap().as_slice() };
        let field = |key: &str| {
            if !columns {
                return &group[key];
            }
            let value = &input[key];
            value.as_array().map_or(value, |values| &values[index])
        };
        let reward = field("reward").as_u64().unwrap();
        let subtotal = reward * ids.len() as u64;
        total += subtotal;
        let rules = shared_rule.unwrap_or_else(|| field("rules").as_str().unwrap().trim_end());
        let maker = field("maker").as_str();
        if let Some(by) = maker
            && makers.insert(by)
        {
            name(by, NAME)?;
            if by == who {
                return Err(format!("{who} can't work for themself"));
            }
            if !ledger.knows(by)
                && let Some(other) = ledger.like(by)
            {
                return Err(format!("{by} is new here, and {other} isn't: nothing was added"));
            }
        }
        let key = if shared_rule.is_some() { "" } else { rules };
        let (proof, accepts_dot) = match checks.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let dot = deals::rules_accept_dot(rules)
                    .map_err(|err| if grouped { format!("groups[{index}]: {err}") } else { err })?;
                if commit.is_some() {
                    writeln!(events, "check {}", market::hex(rules)).unwrap();
                }
                let proof = if summary && commit.is_none() {
                    String::new()
                } else {
                    format!("check-{}", deals::hash(rules.as_bytes()))
                };
                e.insert((proof, dot))
            }
        };
        any_dot |= *accepts_dot;
        let assigned = maker.unwrap_or_default();
        let space = if maker.is_some() { " " } else { "" };
        for id in ids {
            let id = name(id.as_str().unwrap(), LONG_NAME)?;
            if !seen.insert(id) || ledger.has(id) {
                return Err(format!("duplicate or existing order {id}"));
            }
            if commit.is_some() {
                writeln!(events, "offer {id} {who} {reward}{space}{assigned} {proof}").unwrap();
            }
        }
        if !summary {
            rows.push(json!({"maker":maker,"count":ids.len(),"reward":reward,"total":subtotal,"proof":proof,"accepts_dot":accepts_dot}));
        }
    }
    let available = ledger.purse(&deals::Place::Person(who.into())).sum();
    if total > available {
        return Err(format!("{who} has only {available}, need {total}"));
    }
    let mut result = if grouped {
        let mut result = json!({"total":total,"count":seen.len(),"accepts_dot":any_dot,"distinct_checks":checks.len()});
        if !summary {
            result["groups"] = Value::Array(rows);
        }
        result
    } else {
        rows.pop().unwrap()
    };
    result["status"] = json!("preview");
    result["revision"] = json!(revision);
    result["payer"] = json!(who);
    if commit.is_some() {
        drop((checks, seen, makers));
        let next = m.deals.add_at(&events, &revision)?;
        result["status"] = json!("offered");
        result["next_revision"] = Value::String(next);
    }
    Ok(result)
}

pub(super) fn delivery_review(revision: &str, who: &str, args: &Value, text: &Value) -> String {
    deals::hash(
        &serde_json::to_vec(&(
            "wtn delivery v1",
            revision,
            who,
            &args["ids"],
            text,
            &args["min_total_earned"],
            &args["min_assigned_without_largest"],
            &args["reuse"],
        ))
        .unwrap(),
    )
}

// A write refused after its first statement has the whole ledger read again, so all are tried before.
// An empty line stands for one tried elsewhere.
// With `own`, a reuse builds on a prove before it that has the same text and proof.
fn all_hold(ledger: &deals::Ledger, statements: &str, own: bool) -> Result<(), String> {
    let tried = |line: &str| !line.is_empty() && !(own && line.starts_with("reuse "));
    for (index, line) in statements.lines().enumerate().filter(|(_, line)| tried(line)) {
        ledger.check(line).map_err(|e| format!("statement {}: {e}; nothing was added", index + 1))?;
    }
    Ok(())
}

pub(super) fn give_many(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    use std::fmt::Write;
    let ids = &args["ids"];
    let minimum = args["min_total_earned"].as_u64();
    let payer_floor = args["min_assigned_without_largest"].as_u64();
    let mut remaining = 0;
    let prior = args["source"].as_str();
    let reuse = args["reuse"] == true;
    let mut events = String::new();
    let content = args["text"].as_str().map(market::hex);
    let snapshot = if reuse { Some(m.deals.read()?) } else { None };
    let mut sources = std::collections::BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let (mut gross, mut fee, mut earned) = (0u64, 0u64, 0u64);
    for id in ids.as_array().unwrap().iter().filter_map(Value::as_str) {
        if !seen.insert(id) {
            return Err("Duplicate job ID".into());
        }
        let source = if let Some(ledger) = snapshot {
            let first = *sources.entry(proof_job(ledger, id, who)?.proof).or_insert(id);
            (first != id).then_some(first)
        } else {
            prior
        };
        let (event, body) = match source {
            Some(source) => ("reuse", source),
            None => ("prove", content.as_deref().ok_or("Missing draft")?),
        };
        if events.len() + id.len() + who.len() + body.len() + 9 > LIMIT {
            return Err("Combined deliveries exceed 1 MiB".into());
        }
        writeln!(events, "{event} {id} {who} {body}").unwrap();
    }
    let check = |ledger: &deals::Ledger| -> Result<(), String> {
        let mut assigned = AssignedPayout::default();
        for id in seen {
            let c = proof_job(ledger, id, who)?;
            let (charge, payout) = c.reward.split_fee();
            gross += c.amount;
            fee += charge.sum();
            earned += payout.earned;
            if payer_floor.is_some() {
                assigned.add(c.payer, !c.by.is_empty(), payout.earned);
            }
        }
        if let Some(floor) = payer_floor {
            remaining = assigned.without_largest();
            if remaining < floor {
                return Err(format!(
                    "Assigned earnings without largest payer {remaining} below min_assigned_without_largest {floor}. Nothing published."
                ));
            }
        }
        if let Some(floor) = minimum
            && earned < floor
        {
            return Err(format!("Batch earns {earned} after fees, below min_total_earned {floor}. Nothing published."));
        }
        all_hold(ledger, &events, reuse)
    };
    if let Some(review) = args["review_id"].as_str() {
        let (ledger, revision) = m.deals.read_versioned()?;
        if delivery_review(&revision, who, args, &args["text"]) != review {
            return Err("delivery_changed: repeat draft_plan with latest revision before publication".into());
        }
        check(ledger)?;
        m.deals.add_at(&events, &revision)?;
    } else {
        m.deals.add_if(&events, check)?;
    }
    let mut receipt = json!({"status":"paid","ids":ids,"who":who,"gross":gross,"fee":fee,"net":gross-fee});
    if let Some(source) = prior {
        receipt["source"] = json!(source);
    }
    if payer_floor.is_some() {
        receipt["assigned_without_largest"] = json!(remaining);
    }
    if minimum.is_some() || prior.is_some() || payer_floor.is_some() {
        receipt["earned"] = json!(earned);
        receipt["free"] = json!(gross - fee - earned);
    }
    Ok(receipt)
}
