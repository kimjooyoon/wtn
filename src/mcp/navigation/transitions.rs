use super::*;

fn product_form(slot: Option<usize>, missing: &Value) -> Option<Value> {
    let output = missing.as_array()?.first()?.as_str()?;
    if !crate::mcp::good(output) {
        return None;
    }
    let tool = &crate::mcp::listings::PRODUCT_EFFECT;
    let mut schema = tool.schema(None);
    let mut fields = Vec::with_capacity(3);
    for (key, presence) in [("id", "required"), ("cost", "required"), ("takes", "optional")] {
        let mut field = schema["inputSchema"]["properties"].get_mut(key)?.take();
        field.as_object_mut()?.remove("description");
        field["path"] = format!("/params/arguments/{key}").into();
        field[presence] = true.into();
        fields.push(field);
    }
    let mut link = read_link(slot, tool.0, json!({"gives":[output]}), true);
    link["requires_input"] = true.into();
    link["fields"] = Value::Array(fields);
    Some(link)
}

pub(in crate::mcp) fn transitions(
    value: &Value,
    failed: bool,
    name: &str,
    session: &Session,
    slot: Option<usize>,
    actor: Option<&str>,
    sponsor: bool,
) -> Value {
    let write = actor.is_some() && !sponsor;
    let mut links = json!({"catalog":catalog(slot,&[])});
    if failed {
        if sponsor && name == "reward_queue" && value["error"] == crate::mcp::rewards::RESTART {
            links["restart"] = bounded(slot);
        }
        if value["verify_ids"].is_string() || value["verify_ids"].is_object() {
            links["reconcile"] = catalog(slot, &["earnings", "phases", "receipts"]);
        }
    } else {
        match name {
            "next" => {
                links["gaps"] = read_link(slot, "gaps", json!({"top":10}), true);
                if write && let Some(form) = product_form(slot, &value["missing"]) {
                    links["product_effect"] = form;
                }
            }
            "complain" if write && value["status"] == "published" && value["author"].as_str() == actor => {
                links["status"] = read_link(slot, "reward_status", json!({"id":value["id"]}), true);
            }
            "reward_status" if write && value["author"].as_str() == actor => {
                if value["status"] == "received" {
                    links["balance"] = read_link(slot, "balance", json!({"who":actor}), true);
                    links["quote"] = catalog(slot, &["quote"]);
                    links["order"] = catalog(slot, &["want"]);
                    links["order"]["requires_review"] = true.into();
                } else if value["status"] == "pending" || value["status"] == "unknown" {
                    links["status"] = read_link(slot, "reward_status", json!({"id":value["id"]}), true);
                }
            }
            "reward_queue" if sponsor && actor.is_some() => {
                links["review"] = Value::Array(value["items"].as_array().into_iter().flatten().map(|item| {
                    let mut link = read_link(slot, "review_reward", json!({"id":item["id"]}), true);
                    link["fields"] = json!([{"path":"/params/arguments/reward","type":"integer","minimum":2,"maximum":1000000000}]);
                    link
                }).collect());
                if let Some(cursor) = value["next_cursor"].as_str() {
                    let mut fields = json!({"cursor":cursor});
                    if value["scan"] == "bounded" {
                        fields["scan"] = "bounded".into();
                    }
                    links["next"] = read_link(slot, name, fields, true);
                } else if value["scan"] == "bounded" {
                    links["restart"] = bounded(slot);
                }
            }
            "phase_alerts" if value["windows"]["pending"].as_array().is_some_and(|v| v.len() > 1) => {
                links["window_group"] = catalog(slot, &["window_group"]);
            }
            "quote"
                if write
                    && value["payer"].as_str() == actor
                    && value["quote_id"].is_string()
                    && value["shortfall"] == 0 =>
            {
                links["review"] = call(slot, "buy", json!({"need":value["need"],"quote_id":value["quote_id"]}));
            }
            "quotes"
                if write
                    && value["winner"]["payer"].as_str() == actor
                    && value["winner"]["quote_id"].is_string()
                    && value["guard"].is_object() =>
            {
                let winner = &value["winner"];
                links["review"] = call(
                    slot,
                    "buy",
                    json!({"need":winner["need"],"quote_id":winner["quote_id"],"guard":value["guard"]}),
                );
            }
            "review_reward"
                if sponsor
                    && actor.is_some()
                    && value["sponsor"].as_str() == actor
                    && value["review_id"].is_string() =>
            {
                links["review"] = call(
                    slot,
                    "reward_demand",
                    json!({"id":value["id"],"reward":value["gross"],"review_id":value["review_id"]}),
                );
            }
            "reuse_costs" if write => links["inspect"] = catalog(slot, &["reuse_exact"]),
            "work" => {
                links["inspect"] = catalog(slot, &["preview", "draft_plan", "match_work"]);
                if write && value["who"].as_str() == actor {
                    links["fulfill"] = catalog(slot, &["give"]);
                }
            }
            "demand" => links["inspect"] = catalog(slot, &["plan_work", "draft_plan", "draft_plans"]),
            "buy" | "commit_exact" | "commit_group" | "give" | "give_many" | "reward_demand" => {
                links["reconcile"] = catalog(slot, &["activity", "earnings", "phases", "receipts"])
            }
            _ => {}
        }
        if sponsor
            && (name == "review_reward" && links["review"].is_object()
                || name == "reward_demand" && value["status"] == "paid")
            && let (Some(payer), Some(by), Some(receipt), Some(amount)) =
                (actor, value["author"].as_str(), value["receipt"].as_str(), value["gross"].as_u64())
            && value["sponsor"] == payer
        {
            links["transfer"] = transfer_link(slot, receipt, payer, by, amount);
        }
        if write && (name == "buy" || name == "quote" && links["review"].is_object()) {
            let offers = value["offers"].as_array().into_iter().flatten().filter_map(Value::as_str);
            let receipt = value["receipt"].as_str().into_iter().flat_map(str::lines);
            let mut orders = offers.chain(receipt).filter_map(|line| {
                let mut words =
                    line.strip_prefix(if name == "buy" { "offered " } else { "offer " })?.split_whitespace();
                let id = words.next()?;
                (words.next() == actor && crate::mcp::name(id)).then_some(id)
            });
            batch(slot, orders.clone(), &mut links);
            let reads: Vec<_> =
                orders.by_ref().take(16).map(|id| read_link(slot, "read", json!({"id":id}), true)).collect();
            if !reads.is_empty() {
                links["delivery"] = Value::Array(reads);
                if orders.next().is_some() {
                    links["more_deliveries"] = catalog(slot, &["read"]);
                }
            }
        }
        if write && matches!(name, "reuse_exact" | "commit_exact") {
            let preview = if name == "commit_exact" { &value["next"] } else { value };
            if preview["eligible"] == true
                && let Some(batch) = session.pending.as_ref()
                && preview["ticket"] == *batch.ticket
                && preview["revision"] == batch.revision
            {
                let ticket = &preview["ticket"];
                links["review"] = call(slot, "commit_exact", json!({"ticket":ticket}));
                if let (Some(terms), Some(set)) = (&batch.retained, &session.retained)
                    && set.revision == batch.revision
                    && !batch.groupable
                {
                    let remaining = if set.sequential.is_some() { set.ids.len() } else { set.ranked.len() }
                        .saturating_sub(set.paid);
                    if remaining > usize::from(batch.count) {
                        let mut next =
                            call(slot, "commit_exact", json!({"ticket":ticket,"prepare_next":true,"range_ids":true}));
                        next["params"]["_meta"][STRUCTURED] = true.into();
                        next["requires_review"] = true.into();
                        links["review_and_prepare_next"] = next;
                        if batch.count == terms.limit.get() && preview.get("policy_index").is_none() {
                            let budget = terms.budget.map_or(crate::mcp::LIMIT, |n| n.get() as usize);
                            let mut plan = read_link(
                                slot,
                                "reuse_exact",
                                json!({"resume":set.token,"if_revision":batch.revision,
                                "unit_cost":terms.unit,"min_margin":terms.minimum,"limit":remaining.min(32768),
                                "max_event_bytes":budget,"range_ids":true,"range_groups":true,"prepare":true}),
                                true,
                            );
                            plan["replaces_ticket"] = true.into();
                            links["preview_batch"] = plan;
                        }
                    }
                }
            }
        }
        if let Some(review) = links.get_mut("review").filter(|link| link.is_object()) {
            review["requires_review"] = true.into();
        }
    }
    json!({(KEY):{"_links":links}})
}
