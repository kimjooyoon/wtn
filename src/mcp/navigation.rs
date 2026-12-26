use super::{Session, Value, json};

pub(super) const COMPARE: &str = "io.github.kimjooyoon/compareDrafts";
pub(super) const KEY: &str = "io.github.kimjooyoon/links";
pub(super) const STRUCTURED: &str = "io.github.kimjooyoon/structuredOnly";
const SLOT: &str = "io.github.kimjooyoon/session";
const NAMES: &str = "io.github.kimjooyoon/toolNames";

fn metadata(slot: Option<usize>) -> Value {
    let mut meta = json!({(KEY):true});
    if let Some(index) = slot {
        meta[SLOT] = index.into();
    }
    meta
}

pub(super) fn catalog(slot: Option<usize>, names: &[&str]) -> Value {
    let mut meta = metadata(slot);
    if !names.is_empty() {
        meta[NAMES] = json!(names);
    }
    json!({"href":"wtn:tools","method":"tools/list","params":{"_meta":meta}})
}

fn bounded(slot: Option<usize>) -> Value {
    read_link(slot, "reward_queue", json!({"scan":"bounded"}), true)
}

pub(super) fn entry(
    slot: Option<usize>,
    choices: Value,
    linked: bool,
    buyer: Option<(u64, Option<u64>)>,
    sponsor: Option<bool>,
) -> Value {
    let mut all = catalog(slot, &[]);
    all["fields"] = json!([{"path":"/params/_meta/io.github.kimjooyoon~1toolNames","type":"array","minItems":1,"uniqueItems":true,"items":choices}]);
    if let Some((remaining, limit)) = buyer {
        let scope = if limit.is_some() { "ledger" } else { "process" };
        return json!({"buyer":{"remaining":remaining,"scope":scope,"charge":["cost","stake"],"refill":false},"_links":{"start":catalog(slot,&["balance","quotes","buy","receipts"]),"catalog":all}});
    }
    let mut links = json!({"start":catalog(slot,&["work","demand","quote","reuse_costs","ledger_head"]),"catalog":all});
    if linked {
        match sponsor {
            Some(true) => {
                links["queue"] = read_link(slot, "reward_queue", json!({}), true);
                links["bounded_queue"] = bounded(slot);
                links["recover_reward"] = catalog(slot, TRANSFER_READS);
            }
            Some(false) => {
                links["ask"] = catalog(slot, &["complain"]);
                links["status"] = catalog(slot, &["reward_status"]);
                links["quote"] = catalog(slot, &["quote"]);
            }
            None => {}
        }
        for name in ["ledger_head", "phase_totals", "audit", "offers", "phase_alerts"] {
            if name == "phase_alerts" && slot.is_none() {
                continue;
            }
            let args = match name {
                "offers" => json!({"revision":"snapshot"}),
                "phase_alerts" => json!({"with_windows":true,"affected_only":true}),
                _ => json!({}),
            };
            links[name] = read_link(slot, name, args, true);
        }
    }
    json!({"_links":links})
}

pub(super) fn next(slot: Option<usize>, name: &str, args: &Value, page: &Value, structured: bool) -> Option<Value> {
    if name == "reads" && args.get("revision").is_none() {
        let cut = usize::try_from(page["next_index"].as_u64()?).ok()?;
        let ids = args["ids"].as_array()?;
        if cut == 0 || cut >= ids.len() {
            return None;
        }
        let mut suffix = json!({"ids":&ids[cut..],"max_bytes":args["max_bytes"]});
        if args["same_text"] == true {
            suffix["same_text"] = true.into();
        }
        return Some(read_link(slot, name, suffix, structured));
    }
    if matches!(name, "give" | "read") && page["encoding"] == "wtn-z1" {
        return Some(read_link(slot, "read", json!({"id":args["id"].as_str()?,"zlib":true}), structured));
    }
    let cursor = page["next_cursor"].as_str().filter(|s| !s.is_empty())?;
    if name == "match_work" {
        let kind = match &args["text"] {
            Value::String(s) if !s.is_empty() => "string",
            Value::Array(_) => "array",
            value if super::work_texts(value).is_some() => "object",
            _ => return None,
        };
        let mut next = json!({"who":args["who"].as_str()?,"cursor":cursor,"revision":page["revision"].as_str()?});
        for key in ["limit", "min_earned"] {
            if let Some(v) = args.get(key) {
                next[key] = v.clone();
            }
        }
        let mut link = read_link(slot, name, next, structured);
        link["fields"] = json!([{"path":"/params/arguments/text","from_request":"/params/arguments/text","type":kind}]);
        return Some(link);
    }
    if name == "prepare_group" {
        let mut next = json!({"cursor":cursor});
        if let Some(limit) = args.get("max_bytes") {
            next["max_bytes"] = limit.clone();
        }
        return Some(read_link(slot, name, next, structured));
    }
    if name == "receipts"
        && let Some(token) = page["resume"].as_str()
    {
        let mut next =
            json!({"ids":{"resume":token},"max_bytes":args["max_bytes"],"revision":page["revision"],"cursor":cursor});
        if args["runs"] == true {
            next["runs"] = true.into();
        }
        return Some(read_link(slot, name, next, structured));
    }
    if !(matches!(name, "balance" | "offers" | "plan_work" | "reuse_plan" | "match_paid")
        || name == "receipts" && super::json_bytes(&args["ids"]) <= 1024)
    {
        return None;
    }
    let mut args = args.clone();
    args["cursor"] = cursor.into();
    if let Some(version) = page["revision"].as_str() {
        args["revision"] = version.into();
    }
    Some(read_link(slot, name, args, structured))
}

pub(super) fn poll(slot: Option<usize>, name: &str, args: &Value, page: &Value, structured: bool) -> Option<Value> {
    let (tool, mut options) = match name {
        "watch_phases" => {
            let mut flags = json!({});
            for key in ["counts_only", "with_counts"] {
                if args[key] == true {
                    flags[key] = true.into();
                }
            }
            ("phase_changes", flags)
        }
        "phase_changes" => (name, args.clone()),
        "watch_activity" | "activity_changes" => ("activity_changes", json!({})),
        "earnings" | "earnings_changes" => ("earnings_changes", json!({})),
        "demand" | "subscribe" if name == "subscribe" || args.get("since").is_some() => {
            let mut options = if let Some(policy) = page["policy"].as_str() {
                json!({"who":args["who"],"cost":args["cost"],"policy":policy})
            } else {
                args.clone()
            };
            if let Some(token) = page["poll"].as_str() {
                options["since"] = token.into();
            } else if page["unchanged"] != true {
                return None;
            }
            return Some(read_link(slot, name, options, structured));
        }
        "quotes" | "offer_changes" => {
            let mut options = args.clone();
            options["since"] = page["revision"].as_str()?.into();
            return Some(read_link(slot, name, options, structured));
        }
        "phases" | "window_group"
            if page["poll"].is_string() || page["polls"].is_string() || page["polls"].is_array() =>
        {
            let mut next =
                if name == "phases" { json!({"ids":{"poll":page["poll"]}}) } else { json!({"polls":page["polls"]}) };
            if args["delta"] == true || args["delta"] == "runs" {
                next["delta"] = args["delta"].clone();
            }
            return Some(read_link(slot, name, next, structured));
        }
        "phases" if args["windows"].is_array() && (args.get("revision").is_none() || args["revision"] == "latest") => {
            return Some(read_link(slot, name, args.clone(), structured));
        }
        "phase_alerts" => return Some(read_link(slot, name, args.clone(), structured)),
        _ => return None,
    };
    options["watch"] = page["watch"].as_str()?.into();
    Some(read_link(slot, tool, options, structured))
}

pub(super) fn batch<'a>(slot: Option<usize>, ids: impl Iterator<Item = &'a str>, links: &mut Value) {
    let mut ids: Vec<_> = ids.take(super::MAX_ORDERS + 1).collect();
    if ids.len() < 2 {
        return;
    }
    let more = ids.len() > super::MAX_ORDERS;
    ids.truncate(super::MAX_ORDERS);
    let mut link = read_link(slot, "reads", json!({"ids":ids,"max_bytes":super::LIMIT}), true);
    link["retry_payment"] = false.into();
    if more {
        link["next_batch_index"] = ids.len().into();
    }
    links["delivery_batch"] = link;
}

pub(super) fn read_link(slot: Option<usize>, name: &str, args: Value, structured: bool) -> Value {
    let mut link = call(slot, name, args);
    if structured {
        link["params"]["_meta"][STRUCTURED] = true.into();
    }
    link
}

fn text_form(slot: Option<usize>, name: &str, args: Value, structured: bool) -> Value {
    let mut form = read_link(slot, name, args, structured);
    form["fields"] = json!([{"path":"/params/arguments/text","type":"string","minLength":1}]);
    form
}

pub(super) fn group_links(
    slot: Option<usize>,
    sessions: &[Session],
    ticket: &Value,
    who: &str,
    structured: bool,
    links: &mut Value,
) -> Option<()> {
    let order = super::GroupTicket::resolve(sessions, ticket).ok()?;
    let batches = order.iter().map(|&i| sessions[usize::from(i)].pending.as_deref().unwrap());
    let ranges = batches
        .clone()
        .map(|b| {
            if let Some(range) = &b.events.range {
                Some(range.ids.clone())
            } else {
                super::ordered_range(super::published_ids(&b.events.text[..b.end]))
            }
        })
        .collect::<Option<Vec<_>>>();
    let ids = if let Some(ranges) = ranges.filter(|v| super::receipt_ranges(v)) {
        let mut ids = json!({});
        ids["ranges"] = Value::Array(ranges);
        ids
    } else {
        let mut ids = String::new();
        for batch in batches.clone() {
            let events = batch.events.materialize(batch.end, who).ok()?;
            super::append_ids(&mut ids, super::published_ids(&events));
            if ids.len() > super::LIMIT {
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
    if super::json_bytes(&reconcile) + 128 > super::LIMIT {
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

pub(super) fn order_links(slot: Option<usize>, args: &Value, page: &Value, structured: bool, links: &mut Value) {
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
        {"path":ids,"type":"array","items":{"type":"string"},"uniqueItems":true,"minItems":1,"maxItems":super::MAX_ORDERS},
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

pub(super) fn entered(slot: Option<usize>, args: &Value, page: &Value, structured: bool, links: &mut Value) {
    let forms: Vec<_> = page["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["reason"] == "enter")
        .take(super::DEMAND_LIMIT)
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

pub(super) fn draft_forms(slot: Option<usize>, page: &Value, structured: bool, compare: &Value, links: &mut Value) {
    let winner = &page["winner"];
    let (Some(cost), Some(revision), Some(items), Some(who)) = (
        winner["cost"].as_u64(),
        page["revision"].as_str().filter(|r| super::watch_token(r)),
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
            "maxItems":super::MAX_PLANS/items.len(),"items":{"type":"string","minLength":1}}]);
        let mut wrap = super::draft_wrap_schema();
        wrap["path"] = "/params/arguments/plans/wrap".into();
        wrap["optional"] = true.into();
        form["fields"].as_array_mut().unwrap().push(wrap);
        links["compare"] = form;
        return;
    }
    let plans: Vec<_> = items.iter().map(|item| super::assigned_draft(&item["proof"], cost)).collect();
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

pub(super) fn delivery(slot: Option<usize>, page: &Value, args: &Value, structured: bool) -> Option<Value> {
    let revision = page["revision"].as_str().filter(|r| super::watch_token(r))?;
    let index = page["index"].as_u64();
    let plans = &args["plans"];
    let columns = plans.is_object();
    let wrapped = plans.get("wrap").is_some();
    let assigned = if let Some(j) = page["proof_index"].as_u64() {
        let plans = &args["plans"];
        Some(super::assigned_draft(plans["proofs"].get(usize::try_from(j).ok()?)?, plans["cost"].as_u64()?))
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
        full = Value::String(super::draft_text(plans, text.as_str()?).into_owned());
        &full
    } else {
        text
    };
    terms["review_id"] = super::delivery_review(revision, page["who"].as_str()?, &terms, text).into();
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

fn call(slot: Option<usize>, name: &str, args: Value) -> Value {
    let mut link =
        json!({"href":format!("wtn:tool/{name}"),"method":"tools/call","params":{"name":name,"_meta":metadata(slot)}});
    link["params"]["arguments"] = args;
    link
}

const TRANSFER_READS: &[&str] = &["claim", "claims"];

fn transfer_link(slot: Option<usize>, receipt: &str, payer: &str, by: &str, amount: u64) -> Value {
    let mut link = read_link(slot, "claim", json!({"id":receipt}), true);
    link["match"] = json!({"claim":receipt,"phase":"given","payer":payer,"by":by,"amount":amount});
    link["requires_same_market"] = true.into();
    link["retry_payment"] = false.into();
    link["scope"] = "transfer".into();
    link
}

pub(super) fn recovery_reads(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "leave_fund" => Some(&["receipts", "activity"]),
        "review_reward" | "reward_demand" => Some(TRANSFER_READS),
        _ => None,
    }
}

#[cfg(test)]
pub(super) fn tool_meta(name: &str, read: bool, slot: Option<usize>) -> Value {
    let mut links = json!({"self":catalog(slot,&[name])});
    if let Some(reads) = recovery_reads(name) {
        links["reconcile"] = catalog(slot, reads);
    }
    if read || name == "complain" {
        let mut form = call(slot, name, json!({}));
        form["inputSchema"] = json!("#/inputSchema");
        if name == "complain" {
            form["requires_consent"] = true.into();
        }
        links["form"] = form;
    }
    json!({(KEY):{"_links":links}})
}

#[cfg(test)]
pub(super) fn list_meta(slot: Option<usize>) -> Value {
    json!({(KEY):{"_links":{"catalog":catalog(slot,&[])}}})
}

pub(super) fn transitions(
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
        if sponsor && name == "reward_queue" && value["error"] == super::rewards::RESTART {
            links["restart"] = bounded(slot);
        }
        if value["verify_ids"].is_string() || value["verify_ids"].is_object() {
            links["reconcile"] = catalog(slot, &["earnings", "phases", "receipts"]);
        }
    } else {
        match name {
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
                (words.next() == actor && super::name(id)).then_some(id)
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
                            let budget = terms.budget.map_or(super::LIMIT, |n| n.get() as usize);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::Market;
    #[test]
    fn order_links_preserve_slot_terms_and_require_fresh_review() {
        let dir = std::env::temp_dir().join(format!("wtn-order-links-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        std::fs::write(&path, "deposit p 1000\n").unwrap();
        let mut m = Market::connect(dir.to_str().unwrap());
        let mut slots = [0, 1].map(|i| Session { slot: Some(i), ready: true, ..Session::default() });
        let mut cache = Default::default();
        let mut follow = |link: &Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            let mut r = super::super::reply(&mut m, Some("p"), false, &mut slots, &mut cache, req).unwrap();
            assert!(r["result"].is_object(), "{r}");
            r["result"].take()
        };
        let links = |r: &Value| r["_meta"][KEY]["_links"].clone();
        let single =
            read_link(Some(1), "want", json!({"id":"one","maker":"m","reward":20,"rules":"has private-term"}), true);
        let mut batch = links(&follow(&single))["preview_batch"].take();
        assert_eq!(batch["params"]["_meta"][SLOT], 1);
        assert_eq!(batch["params"]["_meta"][STRUCTURED], true);
        assert_eq!(batch["params"]["arguments"], json!({"maker":"m","reward":20}));
        assert!(!batch.to_string().contains("private-term"));
        batch["params"]["arguments"]["ids"] = json!(["two", "three"]);
        batch["params"]["arguments"]["rules"] =
            single.pointer(batch["fields"][1]["from_request"].as_str().unwrap()).unwrap().clone();
        let before = std::fs::read(&path).unwrap();
        let review = |result: Value| {
            assert_eq!(result["structuredContent"]["total"], 40);
            let mut link = links(&result)["review"].take();
            assert_eq!(link["requires_review"], true);
            assert_eq!(link["params"]["arguments"]["commit_revision"], result["structuredContent"]["revision"]);
            for field in link["fields"].as_array().unwrap().clone() {
                let path = field["path"].as_str().unwrap();
                assert_eq!(field["from_request"], path);
                link["params"]["arguments"][path.rsplit('/').next().unwrap()] = batch.pointer(path).unwrap().clone();
            }
            link
        };
        let old = review(follow(&batch));
        assert_eq!(before, std::fs::read(&path).unwrap());
        follow(&read_link(Some(0), "want", json!({"id":"other","reward":10,"rules":"has ok"}), true));
        assert_eq!(follow(&old)["isError"], true);
        let fresh = review(follow(&batch));
        let paid = follow(&fresh);
        assert_eq!(paid["structuredContent"]["status"], "offered");
        assert!(links(&paid).get("review").is_none());
        assert_eq!(follow(&fresh)["isError"], true);
        let text = std::fs::read_to_string(&path).unwrap();
        for id in ["two", "three"] {
            assert_eq!(text.matches(&format!("offer {id} p 20 m ")).count(), 1);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn retained_links_preview_a_larger_batch_and_review_each_ticket_once() {
        let dir = std::env::temp_dir().join(format!("wtn-batch-links-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let hash = format!("sha256-{}", deals::hash(b"x"));
        let initial = format!(
            "deposit p 1000\noffer src p 10 {hash}\nprove src m 78\noffer a p 80 {hash}\noffer b p 60 {hash}\noffer c p 20 {hash}\noffer outside p 200 {hash}\n"
        );
        std::fs::write(&path, &initial).unwrap();
        let mut m = Market::connect(dir.to_str().unwrap());
        let mut slots = [0, 1].map(|i| Session { slot: Some(i), ready: true, ..Session::default() });
        let mut cache = Default::default();
        let mut follow = |link: &Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            let mut r = super::super::reply(&mut m, Some("m"), false, &mut slots, &mut cache, req).unwrap();
            assert!(r["result"].is_object(), "{r}");
            r["result"].take()
        };
        let links = |r: &Value| r["_meta"][KEY]["_links"].clone();
        let first = follow(&call(
            Some(1),
            "reuse_exact",
            json!({"prepare":true,"retain":true,"candidates":["c","a","b"],
            "unit_cost":2,"min_margin":3,"limit":1,"max_event_bytes":28}),
        ));
        let batch = &links(&first)["preview_batch"];
        assert_eq!(batch["params"]["_meta"][SLOT], 1);
        assert_eq!(batch["replaces_ticket"], true);
        let args = &batch["params"]["arguments"];
        assert_eq!(args["limit"], 3);
        assert_eq!(args["max_event_bytes"], 28);
        assert_eq!(args["if_revision"], first["structuredContent"]["revision"]);
        let larger = follow(batch);
        assert_eq!(larger["structuredContent"]["ids"], "a b", "{larger}");
        assert_eq!(follow(&links(&first)["review"])["isError"], true);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), initial);
        let pay = &links(&larger)["review_and_prepare_next"];
        assert_eq!(pay["requires_review"], true);
        let paid = follow(pay);
        assert_eq!(paid["structuredContent"]["next"]["ids"], "c", "{paid}");
        assert_eq!(links(&paid)["review"]["requires_review"], true);
        assert!(links(&paid).get("preview_batch").is_none());
        assert!(links(&paid).get("review_and_prepare_next").is_none());
        assert_eq!(follow(pay)["isError"], true);
        let last = follow(&links(&paid)["review"]);
        assert_eq!(last["structuredContent"]["status"], "paid");
        assert!(links(&last).get("review").is_none());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{initial}reuse a m src\nreuse b m src\nreuse c m src\n")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn navigation_follows_start_without_prior_tool_names() {
        let dir = std::env::temp_dir().join(format!("wtn-nav-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("market.deals"), "").unwrap();
        let mut m = Market::connect(dir.to_str().unwrap());
        let mut slots = [Session::default(), Session::default()];
        let mut cache = Default::default();
        let mut follow = |link: &Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            let res = super::super::reply(&mut m, None, false, &mut slots, &mut cache, req).unwrap();
            assert!(res.get("error").is_none(), "{res}");
            res["result"].clone()
        };
        let init = follow(&json!({"method":"initialize","params":{"_meta":{(SLOT):1}}}));
        let list = follow(&init["capabilities"]["experimental"][KEY]["_links"]["start"]);
        let tools = list["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 5);
        for t in tools {
            let links = &t["_meta"][KEY]["_links"];
            assert_eq!(links["form"]["params"]["_meta"][SLOT], 1);
            assert_eq!(follow(&links["self"])["tools"][0], *t);
        }
        let head = tools.iter().find(|t| t["name"] == "ledger_head").unwrap();
        let res = follow(&head["_meta"][KEY]["_links"]["form"]);
        assert_ne!(res["isError"], true);
        let all = follow(&res["_meta"][KEY]["_links"]["catalog"]);
        assert!(all["tools"].as_array().unwrap().iter().all(|t| t["name"] != "buy"));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn linked_entry_reads_and_pages_without_a_catalog_round_trip() {
        let dir = std::env::temp_dir().join(format!("wtn-direct-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let mut text = String::from("deposit ann 1000\n");
        for i in 0..51 {
            text.push_str(&format!("offer j{i} ann 5\n"));
        }
        std::fs::write(&path, &text).unwrap();
        for count in [1, 2] {
            let mut market = Market::connect(dir.to_str().unwrap());
            let mut slots: Vec<_> = (0..count).map(|_| Session::default()).collect();
            let mut cache = Default::default();
            let mut follow = |link: &Value| {
                let request = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
                let reply = super::super::reply(&mut market, None, false, &mut slots, &mut cache, request).unwrap();
                assert!(reply.get("error").is_none(), "{reply}");
                reply["result"].clone()
            };
            let init = |enabled| json!({"method":"initialize","params":{"_meta":{(SLOT):count-1,(KEY):enabled}}});
            assert!(follow(&init(false))["capabilities"]["experimental"][KEY]["_links"].get("offers").is_none());
            let start = follow(&init(true));
            let links = &start["capabilities"]["experimental"][KEY]["_links"];
            assert_eq!(links.get("phase_alerts").is_some(), count == 2);
            assert_eq!(links["phase_totals"]["method"], "tools/call");
            for (name, link) in links.as_object().unwrap() {
                if link["method"] != "tools/call" {
                    continue;
                }
                assert!(matches!(name.as_str(), "ledger_head" | "phase_totals" | "audit" | "offers" | "phase_alerts"));
                assert_eq!(link["params"]["_meta"][SLOT].as_u64(), (count == 2).then_some(1));
                let result = follow(link);
                assert!(result["structuredContent"].is_object(), "{result}");
                assert_eq!(result["content"], json!([]));
                if name != "offers" {
                    continue;
                }
                let page = &result["structuredContent"];
                let next = &result["_meta"][KEY]["_links"]["next"];
                assert_eq!(next["params"]["_meta"], link["params"]["_meta"]);
                assert_eq!(next["params"]["arguments"]["cursor"], page["next_cursor"]);
                assert_eq!(next["params"]["arguments"]["revision"], page["revision"]);
                assert!(page["revision"].as_str().unwrap().starts_with("snapshot-"));
                let last = follow(next);
                assert_eq!(last["structuredContent"]["offers"].as_array().unwrap().len(), 1);
                assert!(last["_meta"][KEY]["_links"].get("next").is_none());
            }
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn receipt_links_bound_pages_and_preserve_pinned_positions() {
        let dir = std::env::temp_dir().join(format!("wtn-receipt-links-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let mut text = String::from("deposit p 100000\ndeposit m 100000\n");
        for i in 0..60 {
            text.push_str(&format!("offer j{i:02} p {} m\nclaim j{i:02} m\n", i % 15 + 2));
        }
        text.push_str(&"day\n".repeat(10));
        text.push_str("offer j60 p 2\n");
        std::fs::write(&path, &text).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut slots = [Session::default(), Session::default()];
        let mut cache = Default::default();
        let mut follow = |link: &Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            super::super::reply(&mut market, None, false, &mut slots, &mut cache, req).unwrap()
        };
        follow(&json!({"method":"initialize","params":{"_meta":{(SLOT):1}}}));
        let call = |args| read_link(Some(1), "receipts", args, true);
        let suffixes = (0..64).map(|i| format!("{i:02}")).collect::<Vec<_>>();
        let names = suffixes.iter().map(|s| format!("j{s}")).collect::<Vec<_>>();
        let expand = |page: &Value| {
            page["positions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().map_or_else(|| v.clone(), |i| page["rows"][i as usize].clone()))
                .collect::<Vec<_>>()
        };
        let source = follow(&call(json!({"ids":names,"revision":"snapshot"})));
        let whole = &source["result"]["structuredContent"];
        let expected = expand(whole);
        let repeated = [0, 15, 60, 61, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]
            .into_iter()
            .flat_map(|i| std::iter::repeat_n(i, 101))
            .collect::<Vec<_>>();
        let input = repeated.iter().map(|&i| &names[i]).collect::<Vec<_>>();
        for limit in [None, Some(350), Some(512)] {
            let mut args = json!({"ids":input,"runs":true});
            if let Some(n) = limit {
                args["max_bytes"] = n.into();
                args["retain"] = true.into();
            }
            let mut link = call(args);
            let mut seen = 0;
            loop {
                let result = follow(&link);
                let page = &result["result"]["structuredContent"];
                assert!(limit.is_none_or(|n| serde_json::to_vec(page).unwrap().len() <= n));
                for item in page["positions"].as_array().unwrap() {
                    let (value, n) = if let Some(run) = item.as_array() {
                        (&run[0], run[1].as_u64().unwrap() as usize)
                    } else {
                        (item, 1)
                    };
                    let actual = value.as_u64().map_or(value, |i| &page["rows"][i as usize]);
                    for _ in 0..n {
                        assert_eq!(actual, &expected[repeated[seen]]);
                        seen += 1;
                    }
                }
                if page["next_cursor"].is_null() {
                    break;
                }
                assert_eq!(page["next_cursor"], seen.to_string());
                link = result["result"]["_meta"][KEY]["_links"]["next"].clone();
                assert_eq!(link["params"]["arguments"]["runs"], true);
            }
            assert_eq!(seen, input.len());
        }
        let version = &whole["revision"];
        let mut full = whole.clone();
        full["next_cursor"] = Value::Null;
        let exact = serde_json::to_vec(&full).unwrap().len();
        for (limit, n) in [(exact, 64), (exact - 1, 63)] {
            let reply = follow(&call(json!({"ids":names,"max_bytes":limit})));
            let page = &reply["result"]["structuredContent"];
            assert_eq!(expand(page), expected[..n]);
            assert_eq!(page["next_cursor"].is_null(), n == 64);
        }
        std::fs::write(&path, format!("{text}day\n")).unwrap();
        for ids in [
            json!(names),
            json!(names.join(" ")),
            json!({"prefix":"j","suffixes":suffixes.join(" ")}),
            json!({"prefix":"j","first":"00","count":64}),
            json!({"prefix":"j","first":"00","gaps":vec!["1";63].join(" ")}),
        ] {
            let mut link = call(json!({"ids":ids,"max_bytes":300,"revision":version}));
            let mut seen = Vec::new();
            loop {
                let result = follow(&link);
                let page = &result["result"]["structuredContent"];
                assert_eq!(page["revision"], *version, "{result}");
                assert!(serde_json::to_vec(page).unwrap().len() <= 300);
                assert!(!page["positions"].as_array().unwrap().is_empty());
                let positions = page["positions"].as_array().unwrap();
                for i in 0..page["rows"].as_array().unwrap().len() {
                    assert!(positions.contains(&json!(i)));
                }
                seen.extend(expand(page));
                let next = &result["result"]["_meta"][KEY]["_links"]["next"];
                if page["next_cursor"].is_null() {
                    assert!(next.is_null());
                    break;
                }
                assert_eq!(page["next_cursor"], seen.len().to_string());
                assert_eq!(next["params"]["_meta"][SLOT], 1);
                assert_eq!(next["params"]["_meta"][STRUCTURED], true);
                link = next.clone();
            }
            assert_eq!(seen, expected);
        }
        for args in [
            json!({"ids":["j00"],"max_bytes":300,"cursor":"0","revision":version}),
            json!({"ids":["j00"],"max_bytes":300,"cursor":"1","revision":"latest"}),
            json!({"ids":["j00"],"cursor":"1","revision":version}),
            json!({"ids":["j00"],"max_bytes":0}),
        ] {
            assert_eq!(follow(&call(args))["error"]["code"], -32602);
        }
        for args in [
            json!({"ids":["j00"],"max_bytes":1}),
            json!({"ids":["j00"],"max_bytes":300,"cursor":"1","revision":version}),
        ] {
            assert_eq!(follow(&call(args))["result"]["isError"], true);
        }
        assert!(next(None, "receipts", &json!({"ids":vec!["j00";300]}), &json!({"next_cursor":"5"}), true).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn receipt_resume_scopes_links_and_replaces_only_on_success() {
        let dir = std::env::temp_dir().join(format!("wtn-resume-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let text = "deposit p 10000\noffer j00 p 2\n";
        std::fs::write(&path, text).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut slots = [0, 1].map(|slot| Session { slot: Some(slot), ready: true, ..Default::default() });
        let mut cache = Default::default();
        let mut follow = |link: &Value| {
            super::super::reply(
                &mut market,
                None,
                false,
                &mut slots,
                &mut cache,
                json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]}),
            )
            .unwrap()
        };
        let call = |args| read_link(Some(1), "receipts", args, true);
        let ids = ["j00", "한글", "j00", "x"].repeat(8192);
        let initial = call(json!({"ids":ids,"max_bytes":512,"retain":true}));
        let first = follow(&initial);
        let page = &first["result"]["structuredContent"];
        let link = &first["result"]["_meta"][KEY]["_links"]["next"];
        assert_eq!(link["params"]["arguments"]["ids"], json!({"resume":page["resume"]}));
        assert!(serde_json::to_vec(link).unwrap().len() < 512);
        let mut other = link.clone();
        other["params"]["_meta"][SLOT] = 0.into();
        assert_eq!(follow(&other)["result"]["isError"], true);
        let mut args = link["params"]["arguments"].clone();
        args["revision"] = page["revision"].as_str().unwrap().trim_start_matches("snapshot-").into();
        assert_eq!(follow(&call(args))["result"]["isError"], true);
        for bad in [
            json!({"ids":"j00","retain":true}),
            json!({"ids":{"resume":page["resume"]},"max_bytes":512}),
            json!({"ids":{"resume":page["resume"]},"max_bytes":512,"retain":true,"cursor":"1","revision":page["revision"]}),
        ] {
            assert_eq!(follow(&call(bad))["error"]["code"], -32602);
        }
        assert_eq!(follow(&call(json!({"ids":"x","max_bytes":1,"retain":true})))["result"]["isError"], true);
        std::fs::write(&path, format!("{text}day\n")).unwrap();
        let second = follow(link);
        let next = &second["result"]["structuredContent"];
        assert_eq!(next["revision"], page["revision"]);
        assert_eq!(next["resume"], page["resume"]);
        assert!(serde_json::to_vec(next).unwrap().len() <= 512);
        let mut last = link.clone();
        last["params"]["arguments"]["cursor"] = "32764".into();
        let end = follow(&last);
        let end = &end["result"]["structuredContent"];
        assert_eq!(end["positions"].as_array().unwrap(), &page["positions"].as_array().unwrap()[..4]);
        assert!(end["positions"][0].is_string() && end["positions"][1].is_null());
        assert_eq!(end["next_cursor"], Value::Null);
        follow(&call(json!({"ids":"x","max_bytes":512,"retain":true})));
        assert_eq!(follow(link)["result"]["isError"], true);
        let renewed = follow(&initial);
        let fresh = &renewed["result"]["_meta"][KEY]["_links"]["next"];
        assert!(follow(fresh)["result"]["structuredContent"].is_object());
        follow(&json!({"method":"initialize","params":{"_meta":{(SLOT):1}}}));
        assert_eq!(follow(fresh)["result"]["isError"], true);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn delivery_links_keep_session_without_copying_content() {
        let page = json!({"encoding":"wtn-z1"});
        let args = json!({"id":"a","text":"private"});
        for name in ["give", "read"] {
            assert_eq!(
                next(Some(3), name, &args, &page, true),
                Some(read_link(Some(3), "read", json!({"id":"a","zlib":true}), true))
            );
            assert!(next(Some(3), name, &args, &json!({"value":"done"}), true).is_none());
        }
    }

    #[test]
    fn next_links_keep_filters_without_exposing_drafts_or_replaying_writes() {
        let page = json!({"next_cursor":"page2","revision":"r","items":[]});
        let request = json!({"who":"maker","text":["private","other"],"limit":3,"min_earned":1});
        let link = next(Some(1), "match_work", &request, &page, true).unwrap();
        assert_eq!(
            link["params"]["arguments"],
            json!({"who":"maker","cursor":"page2","revision":"r","limit":3,"min_earned":1})
        );
        assert_eq!(link["fields"][0]["from_request"], "/params/arguments/text");
        assert!(!link.to_string().contains("private"));
        let mut wrapped = request.clone();
        wrapped["text"] = json!({"wrap":["private","suffix"],"texts":["one","two"]});
        let mut object = next(Some(1), "match_work", &wrapped, &page, true).unwrap();
        assert_eq!(object["fields"][0]["type"], "object");
        object["fields"][0]["type"] = "array".into();
        assert_eq!(object, link);
        let mut scalar = request.clone();
        scalar["text"] = "private".into();
        let mut single = next(Some(1), "match_work", &scalar, &page, true).unwrap();
        assert_eq!(single["fields"][0]["type"], "string");
        single["fields"][0]["type"] = "array".into();
        assert_eq!(single, link);
        assert!(next(None, "match_work", &json!({"text":"private"}), &page, false).is_none());
        assert!(next(None, "match_work", &scalar, &json!({"next_cursor":"page2"}), false).is_none());
        for name in ["give", "commit_exact", "offer_changes"] {
            assert!(next(None, name, &json!({"text":"private"}), &page, false).is_none());
        }
        for name in ["balance", "plan_work", "match_paid", "reuse_plan", "offers"] {
            let args = json!({"revision":"latest","cursor":"old","min_earned":3});
            let link = next(Some(255), name, &args, &page, false).unwrap();
            assert_eq!(link["params"]["arguments"], json!({"cursor":"page2","revision":"r","min_earned":3}));
            assert_eq!(link["params"]["_meta"], metadata(Some(255)));
            assert!(next(None, name, &args, &json!({"next_cursor":null}), true).is_none());
        }
    }

    #[test]
    fn poll_links_follow_live_tokens_preserve_counts_and_stop_on_expiry() {
        let dir = std::env::temp_dir().join(format!("wtn-poll-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let initial = "deposit ann 100\noffer a ann 10\n";
        std::fs::write(&path, initial).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut slots =
            [0, 1].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
        let mut cache = Default::default();
        let mut follow = |link: &Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            let reply = super::super::reply(&mut market, None, false, &mut slots, &mut cache, request).unwrap();
            assert!(reply.get("error").is_none(), "{reply}");
            reply["result"].clone()
        };
        let windows = read_link(
            Some(1),
            "phases",
            json!({"ids":{"prefix":"j","first":"000","count":256},"windows":[[0,128],[1,128,2]],"revision":"latest"}),
            true,
        );
        let rows = follow(&windows);
        let poll = &rows["_meta"][KEY]["_links"]["poll"];
        assert_eq!(poll, &windows);
        assert_eq!(follow(poll)["structuredContent"]["rows"], json!([[128], [128]]));
        let mut fixed = windows;
        fixed["params"]["arguments"]["revision"] = "snapshot".into();
        assert!(follow(&fixed)["_meta"][KEY]["_links"].get("poll").is_none());
        let start =
            read_link(Some(1), "watch_phases", json!({"ids":["a","b"],"repeat":16384,"counts_only":true}), true);
        let page = follow(&start);
        let link = &page["_meta"][KEY]["_links"]["poll"];
        assert_eq!(link["params"]["_meta"], start["params"]["_meta"]);
        assert_eq!(link["params"]["arguments"], json!({"counts_only":true,"watch":page["structuredContent"]["watch"]}));
        std::fs::write(&path, format!("{initial}cancel a ann\noffer b ann 10\n")).unwrap();
        let changed = follow(link);
        assert_eq!(changed["content"], json!([]));
        assert!(changed["structuredContent"].get("changes").is_none());
        assert_eq!(changed["structuredContent"]["counts"], json!({"cancelled":16384,"offered":16384}));
        let next = &changed["_meta"][KEY]["_links"]["poll"];
        assert_ne!(link, next);
        assert_eq!(next["params"]["arguments"]["watch"], changed["structuredContent"]["watch"]);
        let stale = follow(link);
        assert_eq!(stale["isError"], true);
        assert!(stale["_meta"][KEY]["_links"].get("poll").is_none());
        assert_eq!(follow(next)["structuredContent"], changed["structuredContent"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn poll_links_keep_format_and_drop_inputs_on_watch_creation() {
        let page = json!({"watch":"fresh","revision":"v2"});
        for flags in [
            json!({"compact":true,"distinct":true}),
            json!({"by_id":true,"packed":true,"with_counts":true}),
            json!({"bitmap":true}),
            json!({"ranges":true}),
        ] {
            let mut args = flags;
            args["watch"] = "old".into();
            let link = poll(None, "phase_changes", &args, &page, false).unwrap();
            args["watch"] = "fresh".into();
            assert_eq!(link, call(None, "phase_changes", args));
        }
        let args = json!({"who":"m","costs":[1,2],"min_margins":[2,3],"since":"v1"});
        let link = poll(Some(255), "offer_changes", &args, &page, true).unwrap();
        assert_eq!(link["params"]["arguments"], json!({"who":"m","costs":[1,2],"min_margins":[2,3],"since":"v2"}));
        assert_eq!(
            poll(None, "offer_changes", &json!({}), &page, false).unwrap()["params"]["arguments"],
            json!({"since":"v2"})
        );
        for (source, target) in [("watch_activity", "activity_changes"), ("earnings", "earnings_changes")] {
            assert_eq!(
                poll(None, source, &args, &page, true),
                Some(read_link(None, target, json!({"watch":"fresh"}), true))
            );
        }
        assert!(poll(None, "earnings_changes", &json!({"release":true}), &json!({"watch":null}), true).is_none());
        assert!(poll(None, "commit_exact", &args, &page, true).is_none());
    }

    #[test]
    fn navigation_limits_review_to_matching_funded_actor() {
        let review = |actor, sponsor, shortfall, err| {
            let value = json!({"need":"n","payer":"a","quote_id":"q","shortfall":shortfall});
            transitions(&value, err, "quote", &Session::default(), None, actor, sponsor)[KEY]["_links"]["review"]
                .clone()
        };
        let link = review(Some("a"), false, 0, false);
        assert_eq!(link["requires_review"], true);
        assert_eq!(link["params"]["arguments"], json!({"need":"n","quote_id":"q"}));
        for denied in [
            review(None, false, 0, false),
            review(Some("b"), false, 0, false),
            review(Some("a"), true, 0, false),
            review(Some("a"), false, 1, false),
            review(Some("a"), false, 0, true),
        ] {
            assert!(denied.is_null());
        }
    }
    #[test]
    fn retained_windows_recheck_revisions_and_isolate_slot_links() {
        let dir = std::env::temp_dir().join(format!("wtn-window-poll-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let initial = "deposit ann 100\noffer j001 ann 10\n";
        std::fs::write(&path, initial).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut slots =
            [0, 1].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
        let mut cache = Default::default();
        let mut call = |link: &Value| {
            let request = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            super::super::reply(&mut market, None, false, &mut slots, &mut cache, request).unwrap()
        };
        let start = read_link(
            Some(1),
            "phases",
            json!({"ids":{"prefix":"j","first":"000","count":512},"windows":[[0,512],[1,256,2],[0,256,2]],"repeat":2,"retain":true}),
            true,
        );
        let baseline = call(&start);
        let poll = &baseline["result"]["_meta"][KEY]["_links"]["poll"];
        let token = &baseline["result"]["structuredContent"]["poll"];
        assert_eq!(baseline["result"]["structuredContent"]["rows"], json!([[1022, 2], [510, 2], [512, 0]]));
        assert_eq!(poll, &read_link(Some(1), "phases", json!({"ids":{"poll":token}}), true));
        let idle = call(poll);
        assert_eq!(idle["result"]["structuredContent"]["unchanged"], true);
        assert!(idle["result"]["structuredContent"].get("rows").is_none());
        assert_eq!(&idle["result"]["_meta"][KEY]["_links"]["poll"], poll);
        let mut other = start.clone();
        other["params"]["_meta"][SLOT] = 0.into();
        assert_ne!(&call(&other)["result"]["structuredContent"]["poll"], token);
        let mut wrong = poll.clone();
        wrong["params"]["_meta"][SLOT] = 0.into();
        assert_eq!(call(&wrong)["result"]["isError"], true);
        for args in [
            json!({"ids":{"poll":token},"repeat":1}),
            json!({"ids":{"poll":token,"count":1}}),
            json!({"ids":{"poll":"bad"}}),
            json!({"ids":["a"],"retain":true}),
            json!({"ids":{"prefix":"j","first":"000","count":5},"windows":[[0,1]],"retain":true,"revision":"snapshot"}),
        ] {
            assert_eq!(call(&read_link(Some(1), "phases", args, true))["error"]["code"], -32602);
        }
        std::fs::write(&path, format!("{initial}cancel j001 ann\noffer j002 ann 10\n")).unwrap();
        let changed = call(poll);
        let page = &changed["result"]["structuredContent"];
        assert_eq!(page["columns"], json!(["missing", "cancelled", "offered"]));
        assert_eq!(page["rows"], json!([[1020, 2, 2], [510, 2, 0], [510, 0, 2]]));
        let next = &changed["result"]["_meta"][KEY]["_links"]["poll"];
        assert_ne!(next, poll);
        assert_eq!(call(poll)["result"]["isError"], true);
        assert_eq!(call(next)["result"]["structuredContent"]["unchanged"], true);
        let mut overwrite = start;
        overwrite["params"]["arguments"]["windows"] = json!([[2, 1]]);
        let replacement = call(&overwrite);
        assert_eq!(call(next)["result"]["isError"], true);
        let latest = &replacement["result"]["_meta"][KEY]["_links"]["poll"];
        assert_eq!(call(latest)["result"]["structuredContent"]["unchanged"], true);
        let init = json!({"method":"initialize","params":{"_meta":metadata(Some(1))}});
        assert!(call(&init).get("result").is_some());
        assert_eq!(call(latest)["result"]["isError"], true);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn window_alerts_follow_slot_revisions_without_consuming_polls() {
        let dir = std::env::temp_dir().join(format!("wtn-window-alerts-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let initial = "deposit p 100\noffer j000 p 10\n";
        std::fs::write(&path, initial).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut slots = [0, 1, 2, 3, 4].map(|i| Session {
            slot: Some(i),
            ready: i != 4,
            reset_watches: true,
            ..Session::default()
        });
        let mut cache = Default::default();
        let mut call = |slots: &mut [Session], link: &Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            super::super::reply(&mut market, None, false, slots, &mut cache, req).unwrap()
        };
        let start = |slot, prefix, repeat| {
            read_link(
                Some(slot),
                "phases",
                json!({"ids":{"prefix":prefix,"first":"000","count":256},"windows":[[0,256],[1,128,2]],"retain":true,"repeat":repeat}),
                true,
            )
        };
        let a = call(&mut slots, &start(0, "j", 1));
        let b = call(&mut slots, &start(1, "j", 2));
        let c = call(&mut slots, &start(3, "k", 1));
        let plan = |i: usize| &slots[i].window_poll.as_ref().unwrap().plan;
        assert!(std::rc::Rc::ptr_eq(plan(0), plan(1)));
        assert!(!std::rc::Rc::ptr_eq(plan(0), plan(3)));
        let links = &a["result"]["_meta"][KEY]["_links"];
        let init = entry(Some(0), json!({}), true, None, None);
        let alerts = &init["_links"]["phase_alerts"];
        assert!(links.get("alerts").is_none());
        assert_eq!(
            alerts,
            &read_link(Some(0), "phase_alerts", json!({"with_windows":true,"affected_only":true}), true)
        );
        let all = read_link(Some(0), "phase_alerts", json!({"with_windows":true}), true);
        assert_eq!(
            call(&mut slots, &read_link(Some(0), "phase_alerts", json!({"affected_only":true}), true))["error"]["code"],
            -32602
        );
        let idle = call(&mut slots, alerts);
        assert_eq!(idle["result"]["structuredContent"]["windows"], json!({"pending":[],"inactive":[2]}));
        assert_eq!(&idle["result"]["_meta"][KEY]["_links"]["poll"], alerts);
        assert!(
            call(&mut slots, &read_link(Some(1), "phase_alerts", json!({}), true))["result"]["structuredContent"]
                .get("windows")
                .is_none()
        );
        assert_eq!(
            call(&mut slots, &read_link(Some(1), "phase_alerts", json!({"with_windows":1}), true))["error"]["code"],
            -32602
        );
        std::fs::write(&path, format!("{initial}offer j001 p 10\n")).unwrap();
        let changed = call(&mut slots, alerts);
        assert_eq!(changed, call(&mut slots, alerts));
        assert_eq!(
            call(&mut slots, &all)["result"]["structuredContent"]["windows"],
            json!({"pending":[0,1,3],"inactive":[2]})
        );
        assert_eq!(changed["result"]["structuredContent"]["windows"], json!({"pending":[0,1],"inactive":[2]}));
        assert_eq!(call(&mut slots, &links["poll"])["result"]["structuredContent"]["rows"][0], json!([2, 254]));
        assert_eq!(call(&mut slots, alerts)["result"]["structuredContent"]["windows"]["pending"], json!([1]));
        let other = call(&mut slots, &b["result"]["_meta"][KEY]["_links"]["poll"]);
        assert_eq!(other["result"]["structuredContent"]["rows"][0], json!([4, 508]));
        assert_eq!(
            other["result"]["structuredContent"]["revision"],
            changed["result"]["structuredContent"]["revision"]
        );
        let unrelated = call(&mut slots, &c["result"]["_meta"][KEY]["_links"]["poll"]);
        assert_eq!(unrelated["result"]["structuredContent"]["rows"], c["result"]["structuredContent"]["rows"]);
        call(&mut slots, &json!({"method":"initialize","params":{"_meta":metadata(Some(1))}}));
        assert_eq!(
            call(&mut slots, alerts)["result"]["structuredContent"]["windows"],
            json!({"pending":[],"inactive":[1,2]})
        );
        let mut text = format!("{initial}offer j001 p 10\ndeposit p 10000\n");
        for i in 0..257 {
            text.push_str(&format!("offer other{i} p 10\n"));
        }
        std::fs::write(&path, text).unwrap();
        assert_eq!(
            call(&mut slots, alerts)["result"]["structuredContent"]["windows"],
            json!({"pending":[0,3],"inactive":[1,2]})
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn window_runs_preserve_gaps_and_exclusive_ends() {
        let dir = std::env::temp_dir().join(format!("wtn-window-runs-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let mut log = "deposit p 1000\noffer j000 p 10\n".to_owned();
        std::fs::write(&path, &log).unwrap();
        let mut append = |event: &str| {
            log.push_str(event);
            std::fs::write(&path, &log).unwrap();
        };
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut slots =
            [0, 1].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
        let mut cache = Default::default();
        let mut call = |link: &Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            super::super::reply(&mut market, None, false, &mut slots, &mut cache, req).unwrap()
        };
        let start = |slot, windows: &Value| {
            read_link(
                Some(slot),
                "phases",
                json!({"ids":{"prefix":"j","first":"000","count":256},"windows":windows,"repeat":2,"retain":true,"delta":"runs"}),
                true,
            )
        };
        let page = |r: &Value| r["result"]["structuredContent"].clone();
        let next = |r: &Value| r["result"]["_meta"][KEY]["_links"]["poll"].clone();
        let mut windows = json!(vec![[0, 256]; 256]);
        windows[1] = json!([1, 255]);
        windows[2] = json!([1, 255]);
        windows[3] = json!([50, 2]);
        let initial = call(&start(0, &windows));
        let link = next(&initial);
        assert_eq!(link["params"]["arguments"]["delta"], "runs");
        let mut invalid = link.clone();
        invalid["params"]["arguments"]["delta"] = "bad".into();
        assert_eq!(call(&invalid)["error"]["code"], -32602);
        append("offer j001 p 10\n");
        let changed = call(&link);
        assert_eq!(page(&changed)["base"], page(&initial)["revision"]);
        assert_eq!(page(&changed)["runs"], json!([[0, 1, [4, 508]], [1, 3, [2, 508]], [4, 256, [4, 508]]]));
        assert_eq!(call(&link)["result"]["isError"], true);
        let peer = call(&start(1, &windows));
        let group = read_link(
            Some(0),
            "window_group",
            json!({"polls":[page(&changed)["poll"],page(&peer)["poll"]],"delta":"runs","compact":true}),
            true,
        );
        append("offer j002 p 10\n");
        let grouped = call(&group);
        assert_eq!(page(&grouped)["runs"], json!([[0, 1, [6, 506]], [1, 3, [4, 506]], [4, 256, [6, 506]]]));
        assert_eq!(next(&grouped)["params"]["arguments"]["delta"], "runs");
        append("cancel j002 p\n");
        let full = page(&call(&next(&grouped)));
        assert_eq!(full["columns"].as_array().unwrap().len(), 3);
        assert_eq!(full["rows"].as_array().unwrap().len(), 256);
        let varied = json!((1..=256).map(|n| [0, n]).collect::<Vec<_>>());
        let init = call(&start(0, &varied));
        append("offer j003 p 10\n");
        let full = page(&call(&next(&init)));
        assert_eq!(full["rows"].as_array().unwrap().len(), 256);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_delta_links_bind_rows_to_a_single_base() {
        let dir = std::env::temp_dir().join(format!("wtn-window-delta-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let mut log = "deposit p 1000\noffer j000 p 10\n".to_owned();
        std::fs::write(&path, &log).unwrap();
        let mut append = |event: &str| {
            log.push_str(event);
            std::fs::write(&path, &log).unwrap();
        };
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut slots =
            [0, 1].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
        let mut cache = Default::default();
        let mut call = |link: &Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            super::super::reply(&mut market, None, false, &mut slots, &mut cache, req).unwrap()
        };
        let start = |i| {
            read_link(
                Some(i),
                "phases",
                json!({"ids":{"prefix":"j","first":"000","count":256},"windows":[[5,4,2],[30,4],[0,2],[50,1],[1,6,2],[255,1]],"repeat":2,"retain":true,"delta":true}),
                true,
            )
        };
        let next = |r: &Value| r["result"]["_meta"][KEY]["_links"]["poll"].clone();
        let page = |r: &Value| r["result"]["structuredContent"].clone();
        let initial = call(&start(0));
        let first = next(&initial);
        assert_eq!(first["params"]["arguments"]["delta"], true);
        for fields in [json!({"delta":1}), json!({"delta":true,"repeat":1}), json!({"foo":true})] {
            let mut bad = first.clone();
            bad["params"]["arguments"].as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
            assert_eq!(call(&bad)["error"]["code"], -32602);
        }
        let mut bad = start(0);
        bad["params"]["arguments"]["retain"] = false.into();
        assert_eq!(call(&bad)["error"]["code"], -32602);
        append("offer j007 p 10\n");
        let changed = call(&first);
        assert_eq!(page(&changed)["base"], page(&initial)["revision"]);
        assert_eq!(page(&changed)["patch"], json!([[0, [2, 6]], [4, [2, 10]]]));
        assert!(page(&changed).get("rows").is_none());
        assert_eq!(call(&first)["result"]["isError"], true);
        append("offer j008 p 10\n");
        let idle = call(&next(&changed));
        assert_eq!(page(&idle)["unchanged"], true);
        assert_ne!(page(&idle)["poll"], page(&changed)["poll"]);
        let group = |a: &Value, b: &Value| {
            read_link(
                Some(1),
                "window_group",
                json!({"polls":[page(a)["poll"],page(b)["poll"]],"delta":true,"compact":true}),
                true,
            )
        };
        let peer = call(&start(1));
        append("offer j255 p 10\n");
        let routed = call(&group(&idle, &peer));
        assert_eq!(page(&routed)["patch"], json!([[5, [2, 0]]]));
        assert_eq!(page(&routed)["base"], page(&idle)["revision"]);
        assert_eq!(next(&routed)["params"]["arguments"]["delta"], true);
        append("cancel j007 p\n");
        let expanded = call(&next(&routed));
        assert_eq!(page(&expanded)["columns"].as_array().unwrap().len(), 3);
        assert_eq!(page(&expanded)["rows"].as_array().unwrap().len(), 6);
        assert!(page(&expanded).get("patch").is_none());
        let old = call(&start(0));
        append("offer j031 p 10\n");
        let new = call(&start(1));
        append("offer j032 p 10\n");
        let mixed = call(&group(&old, &new));
        assert_eq!(page(&mixed)["rows"][1], json!([4, 4, 0]));
        assert!(page(&mixed).get("patch").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_group_is_atomic_and_preserves_current_members() {
        let dir = std::env::temp_dir().join(format!("wtn-window-group-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let initial = "deposit p 100\noffer j000 p 10\n";
        std::fs::write(&path, initial).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut slots = [0, 1, 2, 3, 4].map(|i| Session {
            slot: Some(i),
            ready: i != 4,
            reset_watches: true,
            ..Session::default()
        });
        let mut cache = Default::default();
        let mut call = |slots: &mut [Session], link: &Value| {
            let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
            super::super::reply(&mut market, None, false, slots, &mut cache, req).unwrap()
        };
        let start = |slot, prefix, repeat| {
            read_link(
                Some(slot),
                "phases",
                json!({"ids":{"prefix":prefix,"first":"000","count":256},"windows":[[0,256],[1,128,2]],"retain":true,"repeat":repeat}),
                true,
            )
        };

        let tokens = [(0, "j", 1), (1, "j", 1), (2, "j", 2), (3, "k", 1)]
            .map(|(i, p, r)| call(&mut slots, &start(i, p, r))["result"]["structuredContent"]["poll"].clone());
        let group = |polls: Value| read_link(Some(0), "window_group", json!({"polls":polls}), true);
        let single = |i, token: &Value| read_link(Some(i), "phases", json!({"ids":{"poll":token}}), true);
        let original = group(json!([tokens[1], tokens[0]]));
        let idle = call(&mut slots, &original);
        assert_eq!(idle["result"]["structuredContent"]["unchanged"], true);
        assert_eq!(idle["result"]["_meta"][KEY]["_links"]["poll"], original);
        std::fs::write(&path, format!("{initial}offer j001 p 10\n")).unwrap();
        let alerts = read_link(Some(0), "phase_alerts", json!({"with_windows":true}), true);
        let pending = call(&mut slots, &alerts);
        assert_eq!(pending["result"]["_meta"][KEY]["_links"]["window_group"], catalog(Some(0), &["window_group"]));
        for bad in [json!([]), json!([tokens[1], tokens[1]]), json!(["bad"]), json!(vec!["0".repeat(64); 257])] {
            assert_eq!(call(&mut slots, &group(bad))["error"]["code"], -32602);
        }
        for other in [tokens[2].clone(), tokens[3].clone(), json!("0".repeat(64))] {
            assert_eq!(call(&mut slots, &group(json!([tokens[1], other])))["result"]["isError"], true);
            assert_eq!(call(&mut slots, &alerts), pending);
        }
        let current = call(&mut slots, &single(0, &tokens[0]));
        let page = &current["result"]["structuredContent"];
        assert_eq!(call(&mut slots, &original)["result"]["isError"], true);
        let result = call(&mut slots, &group(json!([tokens[1], page["poll"]])));
        let shared = &result["result"]["structuredContent"];
        for key in ["columns", "rows", "day", "revision"] {
            assert_eq!(shared[key], page[key]);
        }
        assert_eq!(shared["polls"][1], page["poll"]);
        assert_ne!(shared["polls"][0], tokens[1]);
        assert_eq!(call(&mut slots, &single(1, &shared["polls"][0]))["result"]["structuredContent"]["unchanged"], true);
        assert_eq!(
            call(&mut slots, &result["result"]["_meta"][KEY]["_links"]["poll"])["result"]["structuredContent"]["unchanged"],
            true
        );
        assert_eq!(call(&mut slots, &alerts)["result"]["structuredContent"]["windows"]["pending"], json!([2, 3]));
        let mut compact = group(shared["polls"].clone());
        compact["params"]["arguments"]["compact"] = true.into();
        let packed = call(&mut slots, &compact);
        let link = &packed["result"]["_meta"][KEY]["_links"]["poll"];
        let key = packed["result"]["structuredContent"]["polls"].as_str().unwrap();
        assert_eq!(key.len(), 68);
        assert_eq!(call(&mut slots, link), packed);
        std::fs::write(&path, format!("{initial}offer j001 p 10\noffer j002 p 10\n")).unwrap();
        let pending = call(&mut slots, &alerts);
        for bad in ["0".repeat(64), "0".repeat(67), "0".repeat(578), "한".repeat(24), "G".repeat(68)] {
            assert_eq!(call(&mut slots, &group(json!(bad)))["error"]["code"], -32602);
        }
        for suffix in ["0001", "0101", "01ff", "0104", "0102"] {
            let changed = format!("{}{suffix}", &key[..64]);
            assert_eq!(call(&mut slots, &group(json!(changed)))["result"]["isError"], true);
            assert_eq!(call(&mut slots, &alerts), pending);
        }
        let updated = call(&mut slots, link);
        let fresh = &updated["result"]["structuredContent"];
        assert_ne!(fresh["polls"], key);
        assert!(fresh["rows"].is_array());
        assert_eq!(call(&mut slots, link)["result"]["isError"], true);
        let mut expand = group(fresh["polls"].clone());
        expand["params"]["arguments"]["compact"] = false.into();
        let restored = call(&mut slots, &expand);
        let array = &restored["result"]["structuredContent"]["polls"];
        for (i, slot) in [1, 0].into_iter().enumerate() {
            assert_eq!(call(&mut slots, &single(slot, &array[i]))["result"]["structuredContent"]["unchanged"], true);
        }
        std::fs::write(&path, format!("{initial}offer j001 p 10\noffer j002 p 10\noffer j003 p 10\n")).unwrap();
        call(&mut slots, &single(0, &array[1]));
        assert_eq!(call(&mut slots, &expand)["result"]["isError"], true);
        assert_eq!(call(&mut slots, &alerts)["result"]["structuredContent"]["windows"]["pending"], json!([1, 2, 3]));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
