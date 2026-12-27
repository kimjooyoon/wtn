use super::{Market, Value, json, market, navigation, receipts};
use std::collections::HashMap;

const MAX: usize = 32768;

pub(super) fn schema() -> Value {
    json!({"type":"object","required":["v","quote_id","free","offers"],"additionalProperties":false,
        "description":"Original approved quote in a pinned market. Save before buy. Supply all distinct order IDs as an array. One latest receipt page. Payment does not verify content or a reorder.",
        "oneOf":[{"properties":{"v":{"const":1},"approval":false}},{"required":["approval"],"properties":{"v":{"const":2}}}],
        "properties":{"v":{"enum":[1,2]},"approval":{"type":"string","pattern":"^[a-f0-9]{64}$"},"quote_id":{"type":"string","pattern":"^[a-f0-9]{64}$"},"free":{"type":"integer","minimum":0},
            "offers":{"type":"array","minItems":1,"maxItems":MAX,"items":{"type":"string","minLength":1}}}})
}

pub(super) fn accepts(args: &Value) -> bool {
    let p = &args["purchase"];
    let digest = |s: &Value| {
        s.as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')))
    };
    args.as_object().is_some_and(|x| x.len() == 2)
        && args["ids"].is_array()
        && p.as_object()
            .is_some_and(|x| (x.len() == 4 && p["v"] == 1) || (x.len() == 5 && p["v"] == 2 && digest(&p["approval"])))
        && p["free"].is_u64()
        && digest(&p["quote_id"])
        && p["offers"].as_array().is_some_and(|rows| {
            (1..=MAX).contains(&rows.len())
                && rows.iter().all(|v| v.as_str().is_some_and(|s| !s.is_empty() && !s.contains(['\n', '\r'])))
        })
}

pub(super) fn link(slot: Option<usize>, quote: &Value, actor: &str, parent: &str) -> Option<Value> {
    let offers = quote["offers"].as_array()?;
    if offers.len() > MAX || quote["payer"] != actor {
        return None;
    }
    let mut ids = Vec::new();
    for offer in offers {
        let line = offer.as_str()?;
        if line.starts_with('#') {
            continue;
        }
        let mut fields = line.strip_prefix("offer ")?.split(' ');
        let id = fields.next()?;
        if fields.next()? != actor || !super::name(id) {
            return None;
        }
        ids.push(id);
    }
    if ids.is_empty() {
        return None;
    }
    let mut result = navigation::read_link(
        slot,
        "receipts",
        json!({"ids":ids,"purchase":{"v":1,"quote_id":quote["quote_id"].as_str()?,"free":quote["spend"]["free"].as_u64()?}}),
        true,
    );
    if let Some(binding) = quote.get("approval") {
        let purchase = &mut result["params"]["arguments"]["purchase"];
        purchase["v"] = 2.into();
        purchase["approval"] = binding.clone();
    }
    result["fields"] = json!([{"path":"/params/arguments/purchase/offers","from_result":format!("{parent}/offers"),"type":"array","required":true}]);
    result["save_before"] = "buy".into();
    result["retry_payment"] = false.into();
    Some(result)
}

fn outcome(
    ledger: &deals::Ledger,
    who: &str,
    ids: &[Value],
    p: &Value,
    page: &Value,
) -> Result<&'static str, &'static str> {
    let offers = p["offers"].as_array().ok_or("missing_terms")?;
    let mut approved = HashMap::with_capacity(ids.len());
    for row in offers {
        let line = row.as_str().ok_or("invalid_terms")?;
        if line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(' ');
        let (Some("offer"), Some(id), Some(payer), Some(amount), Some(maker)) =
            (fields.next(), fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("invalid_terms");
        };
        let proof = fields.next().unwrap_or_default();
        if fields.next().is_some() || payer != who || !super::name(id) || maker.is_empty() {
            return Err("wrong_terms");
        }
        let amount = amount.parse::<u64>().map_err(|_| "invalid_amount")?;
        if approved.insert(id, (maker, amount, proof)).is_some() {
            return Err("duplicate_approval");
        }
    }
    if approved.len() != ids.len() || ids.is_empty() {
        return Err("incomplete_approval");
    }
    let terms =
        market::reviewed_id(offers.iter().filter_map(Value::as_str), p["free"].as_u64().ok_or("missing_terms")?);
    let quote = match p["approval"].as_str() {
        Some(scope) => market::scoped_id(scope, &terms),
        None => terms,
    };
    if quote != p["quote_id"] {
        return Err("changed_terms");
    }
    let rows = page["rows"].as_array().ok_or("missing_rows")?;
    let positions = page["positions"].as_array().filter(|v| v.len() == ids.len()).ok_or("incomplete_page")?;
    if page.get("next_cursor").is_some() {
        return Err("incomplete_page");
    }
    let mut lookup = ledger.claim_views();
    let mut paid = true;
    for (id, position) in ids.iter().zip(positions) {
        let id = id.as_str().ok_or("invalid_id")?;
        let (maker, amount, proof) = approved.remove(id).ok_or("id_mismatch")?;
        let c = lookup(id).ok_or("order_unconfirmed")?;
        if c.payer != who || c.amount != amount {
            return Err("order_mismatch");
        }
        if c.by != maker || c.proof != proof {
            return Err("delivery_mismatch");
        }
        let Some(net) = c.payout() else {
            paid = false;
            continue;
        };
        let row =
            position.as_u64().and_then(|i| usize::try_from(i).ok()).and_then(|i| rows.get(i)).ok_or("missing_row")?;
        let want = [amount, deals::fee(amount), net.sum(), net.free, net.earned, c.since];
        if !row
            .as_array()
            .is_some_and(|xs| xs.len() == want.len() && xs.iter().zip(want).all(|(x, n)| x.as_u64() == Some(n)))
        {
            return Err("invalid_row");
        }
    }
    Ok(if paid { "paid" } else { "not_paid" })
}

pub(super) fn verify(m: &mut Market, actor: Option<&str>, args: &mut Value) -> Result<Value, String> {
    let pinned = m.named.pin.is_some();
    let (ledger, revision) = m.deals.read_versioned()?;
    let mut page = receipts::receipts(ledger, args, None, None)?;
    let ids = args["ids"].as_array().ok_or("invalid_ids")?;
    let result = match (pinned, actor) {
        (true, Some(who)) => outcome(ledger, who, ids, &args["purchase"], &page),
        (false, _) => Err("market_unverified"),
        _ => Err("identity_required"),
    };
    let mut binding = json!({"v":args["purchase"]["v"],"payment":result.unwrap_or("unknown"),"retry_payment":false,"content":"unchecked","submission":"unproven","funding":"unverified","orders":ids.len(),"quote_id":args["purchase"]["quote_id"]});
    if let Err(code) = result {
        binding["reason"] = code.into();
    }
    page["revision"] = revision.into();
    page["purchase"] = binding;
    if super::json_bytes(&page) > super::LIMIT {
        return Err("purchase_response_too_large".into());
    }
    Ok(page)
}
