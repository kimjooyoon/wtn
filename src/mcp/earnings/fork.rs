use super::*;

pub(super) fn visit_cost_text(text: &str, paired: bool, mut emit: impl FnMut(usize, i64)) -> Option<usize> {
    fn number(input: &mut &[u8]) -> Option<u64> {
        let (&first, rest) = input.split_first()?;
        let mut value = u64::from(first.wrapping_sub(b'0'));
        if value > 9 {
            return None;
        }
        *input = rest;
        if value != 0 {
            while let Some((&byte, tail)) = input.split_first() {
                let digit = byte.wrapping_sub(b'0');
                if digit > 9 {
                    break;
                }
                value = value * 10 + u64::from(digit);
                if value > MAX_BATCH_COST {
                    return None;
                }
                *input = tail;
            }
        }
        Some(value)
    }
    let mut input = text.as_bytes();
    let mut next = 0;
    loop {
        let row = if paired {
            let row = number(&mut input)?;
            input = input.strip_prefix(b":")?;
            row
        } else {
            next
        };
        if row < next || row >= 256 {
            return None;
        }
        emit(row as usize, number(&mut input)? as i64);
        next = row + 1;
        if input.is_empty() {
            return Some(next as usize);
        }
        input = input.strip_prefix(b" ")?;
    }
}

pub(super) fn visit_cost_patch(patch: &Value, mut emit: impl FnMut(usize, i64)) -> Option<()> {
    if let Value::String(text) = patch {
        return visit_cost_text(text, true, emit).map(|_| ());
    }
    let pairs = patch.as_array()?;
    if !(1..=256).contains(&pairs.len()) {
        return None;
    }
    let mut next = 0;
    for pair in pairs {
        let [row, cost] = pair.as_array()?.as_slice() else { return None };
        let (row, cost) = (row.as_u64()?, cost.as_u64()?);
        if row < next || row >= 256 || cost > MAX_BATCH_COST {
            return None;
        }
        next = row + 1;
        emit(row as usize, cost as i64);
    }
    Some(())
}

pub(super) fn prior_table<'a>(
    tables: &mut [Option<(&'a str, usize)>; 16],
    position: usize,
    costs: Option<&'a Value>,
) -> Option<usize> {
    let text = costs?.as_str()?;
    let prior = tables.iter().flatten().find(|(old, _)| *old == text).map(|&(_, i)| i);
    tables[position % tables.len()] = Some((text, position));
    prior
}

pub(super) fn valid_earnings_target(item: &Value, known_table: bool) -> bool {
    let cost = |v: &Value| v.as_u64().is_some_and(|c| c <= MAX_BATCH_COST);
    item.as_object().is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "slot" | "rotate" | "costs")))
        && item.get("rotate").is_none_or(|v| v.as_u64().is_some_and(|n| n < 256))
        && item.get("costs").is_none_or(|v| match v {
            Value::Array(a) => (1..=256).contains(&a.len()) && a.iter().all(cost),
            Value::String(text) => known_table || visit_cost_text(text, false, |_, _| {}).is_some(),
            Value::Object(o) => {
                let patch = o.get("patch");
                let schedule = o.len() == 2 + usize::from(patch.is_some()) && cost(&v["first"]) && cost(&v["step"]);
                (schedule || (o.len() == 1 && patch.is_some()))
                    && patch.is_none_or(|p| visit_cost_patch(p, |_, _| {}).is_some())
            }
            _ => false,
        })
}

pub(super) fn slot_index(s: &str) -> Option<usize> {
    if s.len() > 3 || s.starts_with('+') || (s.len() > 1 && s.starts_with('0')) {
        return None;
    }
    s.parse::<u8>().ok().map(usize::from)
}

pub(super) fn slot_pairs(text: &str) -> impl Iterator<Item = Option<(usize, usize)>> + '_ {
    text.split(' ').map(|pair| {
        let (slot, rotate) = pair.split_once(':')?;
        Some((slot_index(slot)?, slot_index(rotate)?))
    })
}

pub(super) fn full_cost_table(
    rows: WatchRows,
    n: usize,
    text: &str,
    index: Option<usize>,
) -> Result<WatchRows, String> {
    let mut values = [0i64; 256];
    let len = visit_cost_text(text, false, |i, v| values[i] = v);
    if len != Some(n) {
        return Err(format!(
            "{}: costs must cover {n} rows",
            index.map_or_else(|| "slots".into(), |i| format!("slot {i}"))
        ));
    }
    Ok(rows.with_costs(n, |i| values[i]))
}

pub(in crate::mcp) fn earnings_fork(
    cache: &mut RouterCache,
    sessions: &[Session],
    slot: usize,
    args: &Value,
) -> Result<Value, String> {
    let expired = "earnings_watch_expired: repeat earnings with the original IDs and costs";
    let receipt = cache.receipt.as_mut().ok_or(expired)?;
    let source =
        receipt.watches.iter().find(|w| w.slot == Some(slot as u8) && args["watch"] == w.token()).ok_or(expired)?;
    let mut busy = [false; 256];
    let mut shared = [const { None }; 256];
    for w in &receipt.watches {
        busy[usize::from(w.slot.unwrap())] = true;
        if let WatchRows::Exact(rows, _) = &w.rows {
            shared[(rows[0] & 255) as usize] = Some(rows.clone());
        }
    }
    let n = receipt.parts.len();
    let generation = cache.watch_generation.checked_add(1).ok_or(expired)?;
    for g in &receipt.bundles {
        for i in members(g.slots) {
            busy[i] = true;
        }
    }
    let ready = |index: usize| {
        if busy[index] || !sessions.get(index).is_some_and(|s| s.ready) {
            return Err(format!("slot {index}: need an initialized slot without an earnings watch"));
        }
        Ok(())
    };
    if let Some(text) = args["targets"].as_str() {
        let slots = bundle_slots(text).ok_or(expired)?;
        for i in members(slots) {
            ready(i)?;
        }
        let token = deals::hash(format!("bundle:{}:{generation}:{text}", source.token()).as_bytes());
        receipt.bundles.push(EarningsBundle { slots, dirty: source.dirty, token: token.clone() });
        cache.watch_generation = generation;
        return Ok(json!({"watches":token}));
    }
    let targets = args["targets"].as_array().unwrap();
    let mut previous = [usize::MAX; 256];
    let mut tables = [None; 16];
    let mut offsets = [0u8; 255];
    let count = targets.iter().map(|t| t["slots"].as_str().map_or(1, |s| s.split(' ').count())).sum();
    let mut pending: Vec<EarningsWatch> = Vec::with_capacity(count);
    let mut watches = Vec::with_capacity(count);
    let mut add = |pending: &mut Vec<EarningsWatch>, index: usize, rows: WatchRows, token: String| {
        pending.push(EarningsWatch {
            slot: Some(index as u8),
            dirty: source.dirty,
            rows,
            token: token.as_bytes().try_into().unwrap(),
        });
        let mut item = json!({"slot":index});
        item["watch"] = token.into();
        watches.push(item);
    };
    let mut input = Vec::new();
    for (position, target) in targets.iter().enumerate() {
        offsets[position] = pending.len() as u8;
        if let Some(slots) = target["slots"].as_str() {
            let text = target["costs"].as_str().unwrap();
            let table = full_cost_table(source.rows.clone(), n, text, None)?;
            let key = deals::hash(format!("table:{}:{generation}:{text}", source.token()).as_bytes());
            for pair in slot_pairs(slots) {
                let (index, rotate) = pair.unwrap();
                ready(index)?;
                if rotate >= n {
                    return Err(format!("slot {index}: rotate must be below {n}"));
                }
                input.clear();
                write!(input, "group:{key}:{index}:{rotate}").unwrap();
                let token = deals::hash(&input);
                add(&mut pending, index, table.shift_parts(rotate, n), token);
            }
            continue;
        }
        let index = target["slot"].as_u64().unwrap() as usize;
        ready(index)?;
        let rotate = target["rotate"].as_u64().unwrap_or(0) as usize;
        let costs = target.get("costs");
        if rotate >= n || costs.and_then(Value::as_array).is_some_and(|list| list.len() != n) {
            return Err(format!("slot {index}: rotate must be below {n} and costs must cover {n} rows"));
        }
        let prior = std::mem::replace(&mut previous[rotate], position);
        let repeated = prior_table(&mut tables, position, costs);
        let rotated = source.rows.rotated(rotate, n);
        let mut rows = match costs {
            None => rotated,
            Some(_) if prior != usize::MAX && targets[prior].get("costs") == costs => {
                pending[usize::from(offsets[prior])].rows.clone()
            }
            Some(Value::Array(list)) => rotated.with_costs(n, |i| list[i].as_i64().unwrap()),
            Some(Value::String(text)) => {
                if let Some(i) = repeated {
                    let origin = targets[i]["rotate"].as_u64().unwrap_or(0) as usize;
                    pending[usize::from(offsets[i])].rows.shift_parts((rotate + n - origin) % n, n)
                } else {
                    full_cost_table(rotated, n, text, Some(index))?
                }
            }
            Some(c) => {
                let base = if let Some(cost) = c["first"].as_i64() {
                    let delta = c["step"].as_i64().unwrap();
                    if cost + (n - 1) as i64 * delta > MAX_BATCH_COST as i64 {
                        return Err(format!("slot {index}: cost exceeds {MAX_BATCH_COST}"));
                    }
                    rotated.priced(n, cost, delta)
                } else {
                    rotated
                };
                if let Some(patch) = c.get("patch") {
                    base.patched(n, patch).ok_or_else(|| format!("slot {index}: patch rows must be below {n}"))?
                } else {
                    base
                }
            }
        };
        if costs.is_some()
            && let WatchRows::Exact(values, _) = &mut rows
        {
            let candidate = &mut shared[(values[0] & 255) as usize];
            if let Some(old) = candidate
                && old == values
            {
                *values = old.clone();
            } else {
                *candidate = Some(values.clone());
            }
        }
        input.clear();
        if let Some(Value::String(text)) = costs {
            input.reserve(text.len() + 144);
        }
        write!(input, "fork:{}:{generation}:{index}:", source.token()).unwrap();
        serde_json::to_writer(&mut input, target).unwrap();
        let token = deals::hash(&input);
        add(&mut pending, index, rows, token);
    }
    drop(input);
    cache.watch_generation = generation;
    receipt.watches.extend(pending);
    let mut result = json!({});
    result["watches"] = Value::Array(watches);
    Ok(result)
}
