use super::*;

pub(super) fn publish_exact(
    m: &mut Market,
    result: &mut Value,
    revision: &str,
    who: &str,
    events: &str,
    (cost, settlement): (i64, Option<&Settlement>),
    args: &Value,
) -> Result<Option<String>, String> {
    let summary = args["summary"] == true;
    let write = if summary || args["with_earnings"] == true {
        m.deals
            .add_at_with(events, revision, |ledger| {
                if summary && let Some(receipt) = settlement.and_then(|s| s.receipt(ledger, who, cost)) {
                    return Ok(receipt);
                }
                earnings(ledger, who, Jobs::Published(events), cost, summary)
            })
            .map(|(next, receipt)| {
                attach_earnings(result, &next, events, summary, receipt);
                next
            })
    } else {
        m.deals.add_at(events, revision)
    };
    let next = match write {
        Ok(next) => next,
        Err(error) => {
            *result = uncertain_exact(error, revision, who, events, cost, args["range_ids"] == true)?;
            return Ok(None);
        }
    };
    result["status"] = json!("paid");
    result["next_revision"] = json!(next);
    Ok(Some(next))
}

fn uncertain_exact(
    error: String,
    revision: &str,
    who: &str,
    events: &str,
    cost: i64,
    range: bool,
) -> Result<Value, String> {
    uncertain_receipt(error, revision, who, cost, || published_names(events, range))
}

pub(super) fn uncertain_receipt(
    error: String,
    revision: &str,
    who: &str,
    cost: i64,
    ids: impl FnOnce() -> Value,
) -> Result<Value, String> {
    let status = if error.starts_with("written but durability uncertain:") {
        "durability_uncertain"
    } else if error.starts_with("written but revision uncertain:") {
        "revision_uncertain"
    } else {
        return Err(error);
    };
    let mut result = json!({"status":status,"previous_revision":revision,"who":who,"cost":cost,
        "retry":false,"error":error});
    result["verify_ids"] = ids();
    Ok(result)
}

pub(super) fn ordered_groups(text: &str) -> Option<Value> {
    if text.len() < 160 {
        return None;
    }
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut offset = 0;
    let mut previous = "";
    for id in text.split(' ') {
        if id <= previous {
            if ranges.len() >= 255 || offset == 0 {
                return None;
            }
            ranges.push(ordered_range(text[start..offset - 1].split(' '))?);
            start = offset;
        }
        offset += id.len() + 1;
        previous = id;
    }
    if ranges.is_empty() {
        return None;
    }
    ranges.push(ordered_range(text[start..].split(' '))?);
    if !disjoint_ranges(ranges.iter()) {
        return None;
    }
    let grouped = json!({"ranges":ranges});
    (json_bytes(&grouped) < text.len()).then_some(grouped)
}

pub(super) fn published_names(events: &str, range: bool) -> Value {
    if range && let Some(ids) = ordered_range(published_ids(events)) {
        return ids;
    }
    joined_ids(published_ids(events))
}

pub(super) fn observe_uncertain(m: &mut Market, result: &Value) -> Result<Value, String> {
    let (ledger, revision) = m.deals.read_versioned()?;
    let ids = &result["verify_ids"];
    let who = result["who"].as_str().unwrap();
    let mut observed = if let Some(batches) = result["verify_costs"].as_array() {
        batch_earnings(ledger, who, ids, batches.clone(), true)?
    } else {
        earnings(ledger, who, Jobs::Input(ids), result["cost"].as_i64().unwrap(), true)?
    };
    if let Some(recheck) = unproven(result, &observed) {
        observed["recheck"] = recheck;
    }
    observed["revision"] = revision.into();
    Ok(observed)
}

fn unproven(result: &Value, observed: &Value) -> Option<Value> {
    let (who, ids) = (&result["who"], &result["verify_ids"]);
    let Some(costs) = result["verify_costs"].as_array() else {
        return (observed["counts"]["paid"] != observed["count"])
            .then(|| json!({"who":who,"ids":ids,"cost":result["cost"]}));
    };
    let open: Vec<bool> = observed["rows"].as_array()?.iter().map(|row| row[8]["paid"] != row[7]).collect();
    if !open.contains(&true) {
        return None;
    }
    fn kept<T>((one, open): (T, &bool)) -> Option<T> {
        open.then_some(one)
    }
    let ids = if let Some(ranges) = ids["ranges"].as_array() {
        json!({"ranges":ranges.iter().zip(&open).filter_map(kept).collect::<Vec<_>>()})
    } else {
        let owners = costs.iter().zip(&open).flat_map(|(c, open)| (0..c["count"].as_u64().unwrap()).map(move |_| open));
        joined_ids(ids.as_str()?.split(' ').zip(owners).filter_map(kept))
    };
    let cost: Vec<_> = costs.iter().zip(&open).filter_map(kept).collect();
    Some(json!({"who":who,"ids":ids,"cost":cost}))
}

pub(super) fn verification_ids(parts: &[&str], range_ids: bool) -> Value {
    if range_ids
        && let Some(ranges) = parts.iter().map(|part| ordered_range(published_ids(part))).collect::<Option<Vec<_>>>()
        && disjoint_ranges(ranges.iter())
    {
        let mut ids = json!({});
        ids["ranges"] = Value::Array(ranges);
        return ids;
    }
    joined_ids(parts.iter().flat_map(|text| published_ids(text)))
}

pub(super) fn attach_earnings(
    result: &mut Value,
    next: &str,
    events: &str,
    summary: bool,
    receipt: Result<Value, String>,
) {
    if summary && !receipt.as_ref().is_ok_and(|totals| totals["counts"]["paid"] == totals["count"]) {
        result["reconcile_ids"] = published_names(events, false);
    }
    match receipt {
        Ok(mut totals) => {
            totals["revision"] = json!(next);
            result["earnings"] = totals;
        }
        Err(e) => result["earnings_error"] = json!(format!("Paid. Reconcile preview IDs before further action: {e}")),
    }
}

#[cfg(test)]
mod tests;
