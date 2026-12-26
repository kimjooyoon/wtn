use super::*;

pub(in crate::mcp) fn group_links(
    slot: Option<usize>,
    sessions: &[Session],
    ticket: &Value,
    who: &str,
    structured: bool,
    links: &mut Value,
) -> Option<()> {
    let order = crate::mcp::GroupTicket::resolve(sessions, ticket).ok()?;
    let batches = order.iter().map(|&i| sessions[usize::from(i)].pending.as_deref().unwrap());
    let ranges = batches
        .clone()
        .map(|b| {
            if let Some(range) = &b.events.range {
                Some(range.ids.clone())
            } else {
                crate::mcp::ordered_range(crate::mcp::published_ids(&b.events.text[..b.end]))
            }
        })
        .collect::<Option<Vec<_>>>();
    let ids = if let Some(ranges) = ranges.filter(|v| crate::mcp::receipt_ranges(v)) {
        let mut ids = json!({});
        ids["ranges"] = Value::Array(ranges);
        ids
    } else {
        let mut ids = String::new();
        for batch in batches.clone() {
            let events = batch.events.materialize(batch.end, who).ok()?;
            crate::mcp::append_ids(&mut ids, crate::mcp::published_ids(&events));
            if ids.len() > crate::mcp::LIMIT {
                links["reconcile"] = catalog(slot, &["earnings", "receipts"]);
                return None;
            }
        }
        Value::String(ids)
    };
    let mut args = json!({"who":who,"summary":true,"revision":"latest"});
    args["ids"] = ids;
    args["cost"] = Value::Array(batches.map(|b| json!({"count":b.count,"cost":b.cost})).collect());
    let reconcile = read_link(slot, "earnings", args, structured);
    if crate::mcp::json_bytes(&reconcile) + 128 > crate::mcp::LIMIT {
        links["reconcile"] = catalog(slot, &["earnings", "receipts"]);
        return None;
    }
    links["reconcile"] = reconcile;
    let mut review = call(slot, "commit_group", json!({"tickets":ticket}));
    if structured {
        review["params"]["_meta"][STRUCTURED] = true.into();
    }
    review["requires_review"] = true.into();
    links["review"] = review;
    Some(())
}

pub(in crate::mcp) fn order_links(
    slot: Option<usize>,
    args: &Value,
    page: &Value,
    structured: bool,
    links: &mut Value,
) {
    let preview = page["status"] == "preview";
    if !preview && page.get("receipt").is_none() {
        links["reconcile"] = catalog(slot, &["phases"]);
        return;
    }
    let mut terms = json!({"reward":args["reward"]});
    if let Some(maker) = args.get("maker") {
        terms["maker"] = maker.clone();
    }
    let mut link = read_link(slot, "want_many", terms, structured);
    let ids = "/params/arguments/ids";
    link["fields"] = json!([
        {"path":ids,"type":"array","items":{"type":"string"},"uniqueItems":true,"minItems":1,"maxItems":crate::mcp::MAX_ORDERS},
        {"path":"/params/arguments/rules","from_request":"/params/arguments/rules","type":"string"}
    ]);
    if preview {
        link["fields"][0]["from_request"] = ids.into();
        link["params"]["arguments"]["commit_revision"] = page["revision"].clone();
        link["requires_review"] = true.into();
        links["review"] = link;
    } else {
        links["preview_batch"] = link;
    }
}

pub(in crate::mcp) fn entered(slot: Option<usize>, args: &Value, page: &Value, structured: bool, links: &mut Value) {
    let forms: Vec<_> = page["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["reason"] == "enter")
        .take(crate::mcp::DEMAND_LIMIT)
        .map(|c| {
            let ids = json!({"proof":c["proof"],"scope":"both"});
            let plan = json!({"who":args["who"],"cost":args["cost"],"ids":ids,"revision":page["revision"]});
            text_form(slot, "draft_plan", plan, structured)
        })
        .collect();
    if !forms.is_empty() {
        links["draft"] = forms.into();
    }
}

pub(in crate::mcp) fn draft_forms(
    slot: Option<usize>,
    page: &Value,
    structured: bool,
    compare: &Value,
    links: &mut Value,
) {
    let winner = &page["winner"];
    let (Some(cost), Some(revision), Some(items), Some(who)) = (
        winner["cost"].as_u64(),
        page["revision"].as_str().filter(|r| crate::mcp::watch_token(r)),
        winner["items"].as_array(),
        page["who"].as_str(),
    ) else {
        return;
    };
    if cost >= 64_000_000_000 || items.is_empty() || who.len() > lines::events::LONG_NAME {
        return;
    }
    if compare == "shared" {
        let proofs: Vec<_> = items.iter().map(|item| &item["proof"]).collect();
        let mut form = read_link(
            slot,
            "draft_plans",
            json!({"who":who,"revision":revision,"best_only":true,
            "plans":{"proofs":proofs,"cost":cost}}),
            structured,
        );
        form["fields"] = json!([{"path":"/params/arguments/plans/texts","type":"array","minItems":1,
            "maxItems":crate::mcp::MAX_PLANS/items.len(),"items":{"type":"string","minLength":1}}]);
        let mut wrap = crate::mcp::draft_wrap_schema();
        wrap["path"] = "/params/arguments/plans/wrap".into();
        wrap["optional"] = true.into();
        form["fields"].as_array_mut().unwrap().push(wrap);
        links["compare"] = form;
        return;
    }
    let plans: Vec<_> = items.iter().map(|item| crate::mcp::assigned_draft(&item["proof"], cost)).collect();
    if compare == true {
        let mut form =
            read_link(slot, "draft_plans", json!({"who":who,"revision":revision,"best_only":true}), structured);
        form["fields"] = (0..plans.len())
            .map(|i| json!({"path":format!("/params/arguments/plans/{i}/text"),"type":"string","minLength":1}))
            .collect();
        form["params"]["arguments"]["plans"] = Value::Array(plans);
        links["compare"] = form;
        return;
    }
    links["draft"] = plans
        .into_iter()
        .map(|mut args| {
            args["who"] = who.into();
            args["revision"] = revision.into();
            text_form(slot, "draft_plan", args, structured)
        })
        .collect();
}

pub(in crate::mcp) fn delivery(slot: Option<usize>, page: &Value, args: &Value, structured: bool) -> Option<Value> {
    let revision = page["revision"].as_str().filter(|r| crate::mcp::watch_token(r))?;
    let index = page["index"].as_u64();
    let plans = &args["plans"];
    let columns = plans.is_object();
    let wrapped = plans.get("wrap").is_some();
    let assigned = if let Some(j) = page["proof_index"].as_u64() {
        let plans = &args["plans"];
        Some(crate::mcp::assigned_draft(plans["proofs"].get(usize::try_from(j).ok()?)?, plans["cost"].as_u64()?))
    } else {
        None
    };
    let (page, args, text) = if let Some(i) = index {
        let i = usize::try_from(i).ok()?;
        let plans = &args["plans"];
        if columns {
            (&page["item"], assigned.as_ref().unwrap_or(&plans["policy"]), plans["texts"].get(i)?)
        } else {
            let plan = plans.get(i)?;
            (&page["item"], plan, &plan["text"])
        }
    } else {
        (page, args, &args["text"])
    };
    let floor = page["assigned_without_largest"].as_u64()?;
    if args["ids"]["scope"] != "assigned"
        || floor <= page["cost"].as_u64()?
        || args.get("min_assigned_without_largest").is_none()
    {
        return None;
    }
    let mut terms = json!({"ids":page["ids"],"min_total_earned":page["earned"],"min_assigned_without_largest":floor});
    let full;
    let text = if wrapped {
        full = Value::String(crate::mcp::draft_text(plans, text.as_str()?).into_owned());
        &full
    } else {
        text
    };
    terms["review_id"] = crate::mcp::delivery_review(revision, page["who"].as_str()?, &terms, text).into();
    let mut link = text_form(slot, "give_many", terms, structured);
    if let Some(i) = index {
        if wrapped {
            link["fields"][0]["concat_from_request"] = json!([
                "/params/arguments/plans/wrap/0",
                format!("/params/arguments/plans/texts/{i}"),
                "/params/arguments/plans/wrap/1"
            ]);
        } else {
            link["fields"][0]["from_request"] = if columns {
                format!("/params/arguments/plans/texts/{i}")
            } else {
                format!("/params/arguments/plans/{i}/text")
            }
            .into();
        }
    }
    link["requires_review"] = true.into();
    Some(link)
}
