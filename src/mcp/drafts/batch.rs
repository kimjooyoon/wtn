use super::*;

pub(in crate::mcp) fn draft_plans(
    ledger: &deals::Ledger,
    first: &str,
    args: &Value,
    session: &mut Session,
    cache: &RouterCache,
) -> Result<Value, String> {
    let input = &args["plans"];
    if input.get("proofs").is_some() {
        return shared_drafts(ledger, first, input, session, cache);
    }
    if input.is_object() {
        return draft_columns(ledger, first, input, session, cache);
    }
    let plans = input.as_array().unwrap();
    let mut batch = Some(plans.as_slice());
    let mut shared = None;
    let mut evaluate = |i: usize, above| {
        let ids = &plans[i]["ids"];
        if i == 0 || plans[i - 1]["ids"] != *ids {
            shared = None;
            if ids.get("proof").is_none() && plans.get(i + 1).is_some_and(|next| next["ids"] == *ids) {
                shared = DraftSet::collect(ledger, first, &plans[i..]);
            }
        }
        draft_above(ledger, first, Draft::read(&plans[i]), (session, cache), above, &mut batch, shared.as_ref())
            .map_err(|e| format!("plans[{i}]: {e}"))
    };
    if args["best_only"] == true {
        let mut best = Value::Null;
        let mut index = Value::Null;
        let mut margin = 0;
        let mut next = 0;
        while next < plans.len() {
            let mut candidates = draft_candidates(ledger, plans, &mut next, cache.work.as_ref())?;
            while candidates != 0 {
                let i = candidates.trailing_zeros() as usize;
                candidates &= candidates - 1;
                if let Some(item) = evaluate(i, margin)? {
                    margin = item["margin"].as_i64().unwrap();
                    index = json!(i);
                    best = item;
                }
            }
        }
        let mut result = json!({"index":index});
        result["item"] = best;
        Ok(result)
    } else {
        let mut items = Vec::with_capacity(plans.len());
        let mut remaining = LIMIT / 2 - 128;
        for i in 0..plans.len() {
            let item = evaluate(i, i64::MIN)?.unwrap();
            remaining = remaining
                .checked_sub(json_bytes(&item) + 1)
                .ok_or("Draft response too large. Reduce limits or split plans.")?;
            items.push(item);
        }
        let mut result = json!({});
        result["items"] = Value::Array(items);
        Ok(result)
    }
}

fn draft_order<'a>(
    ledger: &deals::Ledger,
    range: std::ops::Range<usize>,
    row: impl Fn(usize) -> (&'a Value, &'a Value),
) -> Result<Vec<(u64, usize)>, String> {
    let mut ranked = Vec::with_capacity(range.len());
    for i in range {
        let (text, cost) = row(i);
        let _ = ledger.draft(text.as_str().unwrap()).map_err(|e| format!("plans[{i}]: {e}"))?;
        ranked.push((cost.as_u64().unwrap(), i));
    }
    ranked.sort_unstable();
    Ok(ranked)
}

pub(super) fn shared_drafts(
    ledger: &deals::Ledger,
    who: &str,
    plans: &Value,
    session: &mut Session,
    cache: &RouterCache,
) -> Result<Value, String> {
    let texts = plans["texts"].as_array().unwrap();
    let cost = plans["cost"].as_u64().unwrap();
    let proofs = plans["proofs"].as_array().unwrap();
    let drafts: Vec<_> = texts.iter().map(|text| text.as_str().unwrap()).collect();
    let (prefix, suffix) = draft_wrap(plans);
    let first_match = ledger
        .draft_parts_within(prefix, &drafts, suffix, cache.work.as_ref())
        .map_err(|(i, e)| format!("plans.texts[{i}]: {e}"))?;
    const { assert!(DEMAND_LIMIT <= u8::MAX as usize) }
    let first = usize::from(session.drafts().preferred);
    let matches: Vec<_> = std::iter::once(first)
        .chain((0..proofs.len()).filter(|&j| j != first))
        .filter_map(|j| first_match(proofs.get(j)?.as_str()?).map(|i| (j, i)))
        .collect();
    let rows: Vec<_> = matches.iter().map(|&(j, _)| assigned_draft(&proofs[j], cost)).collect();
    let mut batch = Some(rows.as_slice());
    let mut result = json!({"index":null,"proof_index":null,"item":null});
    let mut margin = 0;
    for ((j, i), policy) in matches.into_iter().zip(&rows) {
        let text = draft_text(plans, drafts[i]);
        let draft = Draft { policy, text: &text, cost: cost as i64 };
        let threshold = if margin > 0 && j < usize::from(session.drafts().preferred) { margin - 1 } else { margin };
        if let Some(item) = draft_above(ledger, who, draft, (session, cache), threshold, &mut batch, None)? {
            session.drafts().preferred = j as u8;
            margin = item["margin"].as_i64().unwrap();
            result["index"] = i.into();
            result["proof_index"] = j.into();
            result["item"] = item;
        }
    }
    Ok(result)
}

pub(in crate::mcp) fn draft_rate(value: &Value, count: usize) -> Option<(u64, u64)> {
    let (first, step) = match value {
        Value::Object(fields) if fields.len() == 2 => (fields.get("first")?.as_u64()?, fields.get("step")?.as_u64()?),
        _ => (value.as_u64()?, 0),
    };
    let last = first.checked_add(step.checked_mul(count.checked_sub(1)? as u64)?)?;
    (step <= MAX_COST && last <= MAX_COST).then_some((first, step))
}

fn draft_columns(
    ledger: &deals::Ledger,
    who: &str,
    plans: &Value,
    session: &mut Session,
    cache: &RouterCache,
) -> Result<Value, String> {
    let texts = plans["texts"].as_array().unwrap();
    let costs = &plans["costs"];
    let policy = &plans["policy"];
    let proof = policy["ids"]["proof"].as_str().unwrap();
    let (prefix, suffix) = draft_wrap(plans);
    let mut drafts: Vec<_> = texts.iter().map(|t| t.as_str().unwrap()).collect();
    let rate = draft_rate(costs, texts.len());
    let cost_at = |i: usize| rate.map_or_else(|| costs[i].as_u64().unwrap(), |(first, step)| first + step * i as u64);
    let mut order = Vec::new();
    if rate.is_none() && !(0..texts.len()).is_sorted_by_key(cost_at) {
        let _ = ledger.draft_parts(prefix, &drafts, suffix).map_err(|(i, e)| format!("plans[{i}]: {e}"))?;
        order = (0..texts.len()).map(|i| (cost_at(i), i)).collect();
        order.sort_unstable();
        for (part, &(_, i)) in drafts.iter_mut().zip(&order) {
            *part = texts[i].as_str().unwrap();
        }
    }
    let original = |k: usize| order.get(k).map_or(k, |&(_, i)| i);
    let first_match = ledger
        .draft_parts_within(prefix, &drafts, suffix, cache.work.as_ref())
        .map_err(|(k, e)| format!("plans[{}]: {e}", original(k)))?;
    if let Some(k) = first_match(proof) {
        let i = original(k);
        let cost = cost_at(i);
        let text = draft_text(plans, drafts[k]);
        let draft = Draft { policy, text: &text, cost: cost as i64 };
        if let Some(item) = draft_above(ledger, who, draft, (session, cache), 0, &mut None, None)? {
            let mut result = json!({"index":i});
            result["item"] = item;
            return Ok(result);
        }
    }
    Ok(json!({"index":null,"item":null}))
}

fn draft_candidates(
    ledger: &deals::Ledger,
    plans: &[Value],
    next: &mut usize,
    work: Option<&deals::Work>,
) -> Result<u128, String> {
    const { assert!(MAX_PLANS <= u128::BITS as usize) }
    let start = *next;
    *next += 1;
    if plans[start]["ids"].get("proof").is_none() {
        return Ok(1 << start);
    }
    while plans.get(*next).is_some_and(|plan| plan["ids"].get("proof").is_some()) {
        *next += 1;
    }
    if *next == start + 1 {
        return Ok(1 << start);
    }
    let ranked = draft_order(ledger, start..*next, |i| (&plans[i]["text"], &plans[i]["cost"]))?;
    let mut groups = std::collections::BTreeSet::new();
    let mut candidates = 0;
    for (_, i) in ranked {
        let plan = &plans[i];
        let proof = plan["ids"]["proof"].as_str().unwrap();
        let key = (
            proof,
            plan["ids"]["scope"].as_str(),
            plan["limit"].as_u64().unwrap_or(10),
            plan["max_per_payer"].as_u64().unwrap_or(64),
            plan["min_total_earned"].as_u64(),
            plan["min_assigned_without_largest"].as_u64(),
            plan["compare_payers"] == true,
        );
        if !groups.contains(&key) && ledger.draft_within(plan["text"].as_str().unwrap(), work)?(proof) == Some(true) {
            groups.insert(key);
            candidates |= 1 << i;
        }
    }
    Ok(candidates)
}
