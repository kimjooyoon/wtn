use super::*;

pub(super) fn matches(
    ledger: &deals::Ledger,
    tool: &str,
    first: &str,
    args: &Value,
    cache: &RouterCache,
) -> Result<Value, String> {
    let arg = |key: &str| args[key].as_str().unwrap_or_default();
    if tool == "match_work" {
        if let Some(texts) = work_texts(&args["text"]) {
            match_texts(ledger, first, args, texts, cache)
        } else {
            let mut accepts = ledger.draft_within(arg("text"), cache.work.as_ref())?;
            match_work(ledger, first, args, |proof| match accepts(proof) {
                Some(true) => WorkMatch::Hit(0),
                Some(false) => WorkMatch::Miss,
                None if cache.is_spent() => WorkMatch::Pause,
                None => WorkMatch::Program,
            })
        }
    } else {
        let source = ledger.find(arg("source")).ok_or("Unknown source")?;
        if source.phase != deals::Phase::Paid
            || source.by != first
            || source.proof.is_empty()
            || source.content.is_none()
        {
            return Err("Source requires a paid proof by this maker".into());
        }
        match_work(ledger, first, args, |proof| if proof == source.proof { WorkMatch::Hit(0) } else { WorkMatch::Miss })
    }
}

#[derive(Clone, Copy)]
enum WorkMatch {
    Hit(usize),
    Miss,
    Program,
    Pause,
}

fn match_texts(
    ledger: &deals::Ledger,
    who: &str,
    args: &Value,
    texts: &[Value],
    cache: &RouterCache,
) -> Result<Value, String> {
    let mut seen = std::collections::HashSet::with_capacity(texts.len());
    let (original, texts): (Vec<_>, Vec<_>) = texts
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let text = t.as_str().unwrap();
            seen.insert(text).then_some((i, text))
        })
        .unzip();
    drop(seen);
    let input = &args["text"];
    let (prefix, suffix) = draft_wrap(input);
    let first = ledger.draft_parts_within(prefix, &texts, suffix, cache.work.as_ref()).map_err(|(i, e)| {
        let path = if input.is_object() { "text.texts" } else { "text" };
        format!("{path}[{}]: {e}", original[i])
    })?;
    let hashes = std::cell::OnceCell::new();
    let mut remaining = 256;
    let mut checks = std::collections::HashMap::new();
    match_work(ledger, who, args, |proof| {
        if let Some(hash) = proof.strip_prefix("sha256-") {
            let ids = hashes.get_or_init(|| {
                use sha2::{Digest, Sha256};
                let mut ids = std::collections::HashMap::with_capacity(texts.len());
                let base = Sha256::new_with_prefix(prefix);
                for (i, text) in texts.iter().enumerate() {
                    let digest = base.clone().chain_update(text.as_bytes()).chain_update(suffix).finalize();
                    ids.entry(lines::to_hex(&digest)).or_insert(original[i]);
                }
                ids
            });
            return ids.get(hash).copied().map_or(WorkMatch::Miss, WorkMatch::Hit);
        }
        if let Some(&hit) = checks.get(proof) {
            return hit;
        }
        if texts.len() > remaining {
            return WorkMatch::Pause;
        }
        let index = first(proof);
        if cache.is_spent() {
            return WorkMatch::Pause;
        }
        remaining -= index.map_or(texts.len(), |i| i + 1);
        let hit = match index {
            Some(i) => WorkMatch::Hit(original[i]),
            None if ledger.rules(proof).is_some() => WorkMatch::Miss,
            None => WorkMatch::Program,
        };
        checks.insert(proof.to_owned(), hit);
        hit
    })
}

fn match_work(
    ledger: &deals::Ledger,
    who: &str,
    args: &Value,
    mut accepts: impl FnMut(&str) -> WorkMatch,
) -> Result<Value, String> {
    let from = args["cursor"].as_str().unwrap_or_default();
    let limit = args["limit"].as_u64().unwrap_or(10) as usize;
    let min_earned = args["min_earned"].as_u64().unwrap_or(0);
    let ids_only = args["ids_only"] == true;
    let mut jobs = ledger.proof_views(who, from);
    let mut items = Vec::new();
    let (mut scanned, mut programs) = (0, 0);
    let (mut gross, mut fees, mut earned) = (0u64, 0u64, 0u64);
    let mut paused = None;
    for (place, id, c) in jobs.by_ref().take(256) {
        scanned += 1;
        if c.payer == who {
            continue;
        }
        let (charge, payout) = c.reward.split_fee();
        let (fee, net, net_earned) = (charge.sum(), payout.sum(), payout.earned);
        if net_earned < min_earned {
            continue;
        }
        let index = match accepts(c.proof) {
            // The same request would pause here again.
            WorkMatch::Pause if scanned == 1 => return Err(TOO_MUCH.into()),
            WorkMatch::Pause => {
                paused = Some(place);
                scanned -= 1;
                break;
            }
            WorkMatch::Program => {
                programs += 1;
                continue;
            }
            WorkMatch::Miss => continue,
            WorkMatch::Hit(i) => i,
        };
        gross += c.amount;
        fees += fee;
        earned += net_earned;
        if ids_only {
            items.push(Value::String(id.to_string()));
        } else {
            let mut item = json!({"id":&*id,"payer":c.payer,"assigned":!c.by.is_empty(),"gross":c.amount,"fee":fee,"net":net,"earned":net_earned});
            if work_texts(&args["text"]).is_some() {
                item["text_index"] = index.into();
            }
            items.push(item);
        }
        if items.len() == limit {
            break;
        }
    }
    let next = paused.or_else(|| jobs.next().map(|(place, ..)| place));
    let mut result = json!({"day":ledger.day,"who":who,"scanned":scanned,"skipped_programs":programs,"next_cursor":next,
        "gross":gross,"fee":fees,"net":gross-fees,"earned":earned});
    result[if ids_only { "ids" } else { "items" }] = Value::Array(items);
    if let Some(source) = args.get("source") {
        result["source"] = source.clone();
    }
    if json_bytes(&result) > LIMIT / 2 {
        return Err("Match response too large. Reduce limit.".into());
    }
    Ok(result)
}

pub(super) fn work(ledger: &deals::Ledger, who: &str, limit: usize) -> Result<Value, String> {
    let funds = ledger.purse(&deals::Place::Person(who.into()));
    let mut jobs = ledger.work(who);
    let mut rules = json!({});
    let mut items = Vec::new();
    for (id, c) in jobs.by_ref().take(limit) {
        let (charge, payout) = c.reward.split_fee();
        let fee = charge.sum();
        let checked = !c.proof.is_empty();
        if c.proof.starts_with("check-") && rules.get(&*c.proof).is_none() {
            rules[&*c.proof] = ledger.rules(&c.proof).into();
        }
        items.push(json!({"id":&*id,"payer":c.payer,"assigned":!c.by.is_empty(),
            "gross":c.amount,"fee":fee,"net":payout.sum(),"net_free":payout.free,
            "bond":if checked {0} else {deals::bond(c.amount)},
            "settlement":if checked {"proof"} else {"judged"},"proof":checked.then_some(&*c.proof),
            "payer_undecided":ledger.undecided(&c.payer)}));
    }
    let more = jobs.next().is_some();
    let mut result = json!({"who":who,"day":ledger.day,"available":funds.sum(),"more":more});
    result["items"] = Value::Array(items);
    result["rules"] = rules;
    if json_bytes(&result) > LIMIT / 2 {
        return Err("Work response too large. Reduce limit or use offers.".into());
    }
    Ok(result)
}
