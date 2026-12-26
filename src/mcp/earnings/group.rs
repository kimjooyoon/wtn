use super::*;

pub(in crate::mcp) fn earnings_group(
    m: &mut Market,
    cache: &mut RouterCache,
    args: &mut Value,
) -> Result<Value, String> {
    use std::fmt::Write;
    let release = args["release"] == true;
    let expired = "earnings_watch_expired: repeat earnings with the original IDs and costs";
    let receipt = cache.receipt.as_mut().ok_or(expired)?;
    let mut by_slot = [usize::MAX; 256];
    let mut indices = [0usize; 256];
    let mut keys = None;
    let selected = match args["watches"].take() {
        Value::String(mut text) => {
            let selected = &mut indices[..(text.len() + 1) / 65];
            EarningsBundle::select(&receipt.bundles, &text, selected).ok_or(expired)?;
            text.clear();
            keys = Some(text);
            selected
        }
        Value::Array(inputs) => {
            for (i, w) in receipt.watches.iter().enumerate() {
                if let Some(slot) = w.slot {
                    by_slot[usize::from(slot)] = i;
                }
            }
            let selected = &mut indices[..inputs.len()];
            for (out, item) in selected.iter_mut().zip(inputs) {
                let slot = item["slot"].as_u64().unwrap() as usize;
                let index = std::mem::replace(&mut by_slot[slot], usize::MAX);
                if !receipt.watches.get(index).is_some_and(|w| item["watch"] == w.token()) {
                    return Err(format!("slot {slot}: {expired}"));
                }
                *out = index;
            }
            selected
        }
        _ => unreachable!("validated watches"),
    };
    let (ledger, revision) = m.deals.read_versioned()?;
    if receipt.refresh(ledger).is_none() {
        cache.receipt = None;
        return Err(expired.into());
    }
    let mut dirty = [0; 4];
    for &i in selected.iter() {
        let mask = if keys.is_some() { receipt.bundles[i].dirty } else { receipt.watches[i].dirty };
        for (bits, more) in dirty.iter_mut().zip(mask) {
            *bits |= more;
        }
    }
    let parts: Vec<_> = (0..receipt.parts.len()).filter(|&i| dirty[i / 64] & (1 << (i % 64)) != 0).collect();
    let rows = parts
        .iter()
        .map(|&i| {
            let part = &receipt.parts[i];
            let [gross, fee, net, free, earned, _, _] = part.amounts.amounts(0);
            Value::Array(vec![gross, fee, net, free, earned, part.count.into(), part.counts.value()])
        })
        .collect();
    let n = receipt.parts.len();
    let keyed = args["keyed"] == true;
    let mut result =
        json!({"revision":revision,"day":ledger.day,"columns":["gross","fee","net","free","earned","count","counts"]});
    result["rows"] = Value::Array(rows);
    if keyed {
        result["batch_ends"] = Value::Array(parts.iter().map(|&i| receipt.parts[i].last.into()).collect());
    }
    if let Some(mut next) = keys {
        result["watches"] = if release {
            selected.sort_unstable();
            for &i in selected.iter().rev() {
                receipt.bundles.swap_remove(i);
            }
            cache.finish_earnings_release(ledger);
            Value::Null
        } else {
            for &i in selected.iter() {
                let group = &mut receipt.bundles[i];
                group.advance(&revision);
                if !next.is_empty() {
                    next.push(' ');
                }
                next.push_str(&group.token);
            }
            Value::String(next)
        };
        return Ok(result);
    }
    let mut slots = Vec::with_capacity(selected.len());
    let compact = args["compact"] == true && parts.len() > 1 && selected.len() > 1;
    let mut base = [0u8; 256];
    let first = &receipt.watches[selected[0]];
    let first_dirty = first.dirty;
    let first_rows = compact.then(|| first.rows.clone());
    for &i in selected.iter() {
        let watch = &mut receipt.watches[i];
        if keyed {
            slots.push(Value::Array(vec![watch.slot.unwrap().into(), watch.next_token(&revision, release)]));
            continue;
        }
        let positions = if compact
            && !slots.is_empty()
            && watch.dirty == first_dirty
            && let Some(offset) = watch.rows.offset(&base[..n], first_rows.as_ref())
        {
            Value::from(offset)
        } else {
            let mut positions = String::with_capacity(4 * parts.len());
            if !parts.is_empty() {
                let mut inverse = [0u8; 256];
                for row in 0..n {
                    inverse[watch.rows.part(row, n)] = row as u8;
                }
                if compact && slots.is_empty() {
                    base = inverse;
                }
                for &part in &parts {
                    if !positions.is_empty() {
                        positions.push(' ');
                    }
                    if watch.changed(part) {
                        write!(positions, "{}", inverse[part]).unwrap();
                    } else {
                        positions.push('-');
                    }
                }
            }
            Value::String(positions)
        };
        let next = watch.next_token(&revision, release);
        slots.push(Value::Array(vec![watch.slot.unwrap().into(), next, positions]));
    }
    if release {
        receipt.watches.retain(|w| by_slot[usize::from(w.slot.unwrap())] != usize::MAX);
        cache.finish_earnings_release(ledger);
    }
    result["slots"] = Value::Array(slots);
    Ok(result)
}
