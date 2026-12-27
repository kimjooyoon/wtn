use super::*;

pub(super) fn dispatch(
    m: &mut Market,
    actor: Option<&str>,
    sponsor: bool,
    sessions: &mut [Session],
    cache: &mut RouterCache,
    mut request: Value,
) -> Option<Response> {
    let multiplex = sessions.len() > 1;
    let (slot, revision) = match route(&request, sessions.len()) {
        Ok(route) => route?,
        Err(refusal) => return Some(Response::Json(refusal)),
    };
    if let Some(pin) = &m.named.pin
        && let Err(code) = pin.current()
    {
        return Some(market_error(&request["id"], code, cache.buyer_remaining.is_some()));
    }
    let stateless = revision.is_stateless();
    let error = |id: &Value, code, message: &str| Response::Json(error(id, code, message));
    let mut params = request.get_mut("params").map(Value::take).unwrap_or_default();
    let id = &request["id"];
    let method = request["method"].as_str();
    const SLOTS: &str = "io.github.kimjooyoon/initializeSlots";
    const NAMES: &str = "io.github.kimjooyoon/toolNames";
    const REMAINING: &str = "io.github.kimjooyoon/buyerRemaining";
    if let Some(limit) = cache.ledger_limit
        && !(method == Some("tools/call") && matches!(params["name"].as_str(), Some("quote" | "quotes")))
    {
        let ledger = match m.deals.read() {
            Ok(ledger) => ledger,
            Err(reason) => return Some(error(id, -32603, &reason)),
        };
        cache.buyer_remaining = Some(limit.saturating_sub(ledger.committed(actor.unwrap())));
    }
    let buyer = cache.buyer_remaining;
    let tools = discovery::visible_tools(actor, sponsor, multiplex, buyer);
    let linked = params["_meta"][navigation::KEY] == true;
    let mut result = match method.unwrap() {
        "initialize" | "ping" if stateless => return Some(error(id, -32601, "Method not found")),
        "initialize" | "server/discover" => {
            let all = params["_meta"].get(SLOTS).filter(|_| !stateless);
            if !stateless && let Err((code, reason)) = discovery::initialize(sessions, slot, all, cache) {
                return Some(error(id, code, reason));
            }
            let mut result = if stateless {
                revision::discovered(sessions.len())
            } else {
                json!({"protocolVersion":VERSION,"capabilities":{"tools":{}},"serverInfo":revision::server()})
            };
            // Points that are left change with each purchase.
            revision.cache(&mut result, buyer.is_none());
            if all.is_some() {
                result["_meta"][SLOTS] = Value::from(sessions.len());
            }
            let names = Value::Array(tools.map(|t| Value::from(t.0)).collect());
            let choices = if params["_meta"][NAMES] == true {
                result["_meta"][NAMES] = names;
                json!({"type":"string","optionsFrom":"/_meta/io.github.kimjooyoon~1toolNames"})
            } else {
                json!({"enum":names})
            };
            let is_routed = multiplex && !params["_meta"][SESSION].is_null();
            let group = if stateless { "extensions" } else { "experimental" };
            result["capabilities"][group][navigation::KEY] = navigation::entry(
                is_routed.then_some(slot),
                choices,
                linked,
                buyer.map(|left| (left, cache.ledger_limit)),
                actor.map(|_| sponsor),
            );
            if cache.new_names {
                result["capabilities"][group][navigation::KEY]["new_names"] = names::contract();
            }
            if m.named.pin.is_some() {
                result["capabilities"][group][navigation::KEY]["market"] =
                    json!({"scope":"pinned_pair","review":"connection","retry_payment":false});
            }
            result
        }
        "ping" => json!({}),
        _ if !stateless && (!sessions[slot].ready || cache.ungreeted[slot / 64] >> (slot % 64) & 1 == 1) => {
            return Some(error(id, -32002, "Initialize first"));
        }
        "tools/list" => {
            let Some(tools) = discovery::selected_tools(tools, params["_meta"].get(NAMES)) else {
                return Some(error(id, -32602, "Expected a nonempty array of distinct available tool names"));
            };
            return Some(Response::List { id: id.clone(), tools, linked, route: multiplex.then_some(slot), revision });
        }
        "tools/call" => {
            let Some(tool) = tools.into_iter().find(|t| params["name"] == t.0) else {
                return Some(error(id, -32602, "Tool unavailable in this session. Use tools/list"));
            };
            let structured_only = params["_meta"][navigation::STRUCTURED] == true;
            let compare_drafts = match &params["_meta"][navigation::COMPARE] {
                value if tool.0 == "demand" && (value == true || value == "shared") => value.clone(),
                _ => Value::Null,
            };
            let mut empty = json!({});
            let args = params.get_mut("arguments").unwrap_or(&mut empty);
            if cache.new_names
                && let Some((path, limit)) = names::violation(m, tool.0, args, actor)
            {
                let mut refusal = self::error(id, -32602, names::INVALID);
                refusal["error"]["data"] = json!({"code":names::INVALID,"path":path,"max_bytes":limit,"v":lines::events::NEW_NAME_V1,"_links":{"schema":navigation::catalog(multiplex.then_some(slot),&[tool.0])}});
                return Some(Response::Json(revision.wrong_arguments(refusal)));
            }
            if !tool.accepts(args) {
                if tool.0 == "draft_plans"
                    && let Some(plans) = args["plans"].as_array()
                    && plans.len() <= MAX_PLANS
                {
                    for (index, plan) in plans.iter().enumerate() {
                        for &(field, kind) in draft_item().2 {
                            if let Limit(max) = kind
                                && let Some(value) = plan.get(field)
                                && !value.as_u64().is_some_and(|n| (1..=max).contains(&n))
                            {
                                let path = format!("/plans/{index}/{field}");
                                let mut response =
                                    self::error(id, -32602, &format!("{path}: expected integer 1..={max}"));
                                response["error"]["data"] = json!({"path":path,"minimum":1,"maximum":max});
                                return Some(Response::Json(revision.wrong_arguments(response)));
                            }
                        }
                    }
                }
                let expected =
                    format!("Invalid arguments for {}. Expected {}", tool.0, tool.schema(actor)["inputSchema"]);
                return Some(Response::Json(revision.wrong_arguments(self::error(id, -32602, &expected))));
            }
            // Nothing a client sent before may matter, so all slots are there for its first call.
            if stateless {
                for (slot, session) in sessions.iter_mut().enumerate().filter(|(_, s)| !s.ready) {
                    session.open();
                    cache.ungreeted[slot / 64] |= 1 << (slot % 64);
                }
            }
            if linked
                && args.get("revision").is_none()
                && ((tool.0 == "draft_plans" && args["best_only"] == true) || tool.0 == "match_work")
            {
                args["revision"] = "latest".into();
            }
            let quoting = matches!(tool.0, "quote" | "quotes");
            let response = if quoting {
                cache.quotes.payload_as(
                    m,
                    args,
                    sessions.len(),
                    actor,
                    actor.zip(cache.buyer_remaining.as_mut()).map(|(who, left)| (who, left, cache.ledger_limit)),
                )
            } else if tool.0 == "phase_changes" {
                phase_changes(m, args, &mut sessions[slot])
            } else if tool.0 == "reuse_costs" {
                reuse_costs(m, actor, args, &mut sessions[slot], &mut cache.market_curve)
            } else {
                if tool.0 == "phase_alerts" {
                    phase_alerts(m, sessions, args, cache)
                } else if tool.0 == "window_group" {
                    window_group(m, sessions, args, cache)
                } else if tool.0 == "earnings_fork" {
                    earnings_fork(cache, sessions, slot, args)
                } else if tool.0 == "earnings_group" {
                    earnings_group(m, cache, args)
                } else if tool.0 == "prepare_group" {
                    prepare_group(m, actor.unwrap(), sessions, &mut cache.group_pages, args)
                } else if tool.0 == "commit_group" {
                    commit_group(m, actor.unwrap(), sessions, args)
                } else {
                    let (left, rest) = sessions.split_at_mut(slot);
                    let (current, right) = rest.split_first_mut().unwrap();
                    tool.run(m, actor, args, current, (left, right), cache)
                }
                .map(|value| {
                    if matches!(tool.0, "phases" | "watch_phases")
                        && value["phases"].is_array()
                        && let Some(repeat @ 2..) = args["repeat"].as_u64()
                    {
                        Payload::Repeated(RepeatedPhases(value, repeat as usize))
                    } else {
                        Payload::Plain(value)
                    }
                })
            };
            match response {
                Ok(Payload::Plain(mut value))
                    if matches!(tool.0, "commit_exact" | "reuse_exact" | "commit_group")
                        && value.get("verify_ids").is_some() =>
                {
                    if args["observe_on_error"] == true {
                        match observe_uncertain(m, &value) {
                            Ok(observed) => value["observed"] = observed,
                            Err(error) => value["observation_error"] = error.into(),
                        }
                    }
                    let action = if value.get("observed").is_some() {
                        "Observed earnings do not confirm durability"
                    } else {
                        "Check earnings for verify_ids at the latest revision"
                    };
                    if let Value::String(error) = &mut value["error"] {
                        error.push_str(&format!(". {action}. Do not resubmit."));
                    }
                    let text = if structured_only { value["error"].clone() } else { Value::String(value.to_string()) };
                    let mut result = json!({"isError":true,"content":[{"type":"text","text":text}]});
                    result["structuredContent"] = value;
                    result
                }
                Ok(Payload::Plain(value)) if value.get("refusal").is_some() => {
                    json!({"isError":true,"content":[{"type":"text","text":value.to_string()}],"structuredContent":value})
                }
                Ok(value) => {
                    let fields = match &value {
                        Payload::Plain(v) | Payload::Repeated(RepeatedPhases(v, _)) => v,
                        Payload::Quotes { fields, .. } | Payload::CompactQuotes { fields, .. } => fields,
                        Payload::Columns(_) => &Value::Null,
                        Payload::Positions(page) => &page.fields,
                    };
                    if multiplex && tool.0 == "reuse_exact" && args["save_policy"] == true {
                        let other = sessions
                            .iter()
                            .enumerate()
                            .filter(|(i, _)| *i != slot)
                            .filter_map(|(_, s)| s.policy.as_ref())
                            .find(|p| p.token == fields["policy"])
                            .cloned();
                        if let Some(shared) = other {
                            sessions[slot].policy = Some(shared);
                        }
                    }
                    let meta = linked.then(|| {
                        let mut meta = navigation::transitions(
                            fields,
                            false,
                            tool.0,
                            &sessions[slot],
                            multiplex.then_some(slot),
                            actor,
                            sponsor,
                        );
                        if quoting && let Some(left) = cache.buyer_remaining {
                            meta[REMAINING] = left.into();
                        }
                        let route = multiplex.then_some(slot);
                        if m.named.pin.is_some()
                            && quoting
                            && meta[navigation::KEY]["_links"]["review"].is_object()
                            && let Some(who) = actor
                        {
                            let (quote, parent) = if tool.0 == "quote" {
                                (fields, "/structuredContent")
                            } else {
                                (&fields["winner"], "/structuredContent/winner")
                            };
                            if let Some(check) = purchase::link(route, quote, who, parent) {
                                meta[navigation::KEY]["_links"]["verify_purchase"] = check;
                            }
                        }
                        if tool.0 == "receipts"
                            && fields["purchase"]["payment"] == "paid"
                            && let Some(ids) = args["ids"].as_array()
                        {
                            navigation::batch(
                                route,
                                ids.iter().filter_map(Value::as_str),
                                &mut meta[navigation::KEY]["_links"],
                            );
                        }
                        if tool.0 == "want" && fields["receipt"].is_string() && actor.is_some() && !sponsor {
                            meta[navigation::KEY]["_links"]["delivery"] =
                                json!([navigation::read_link(route, "read", json!({"id":args["id"]}), true)]);
                        }
                        if tool.0 == "prepare_group"
                            && fields["group_ticket"].is_string()
                            && let Some(who) = actor
                        {
                            navigation::group_links(
                                route,
                                sessions,
                                &fields["group_ticket"],
                                who,
                                structured_only,
                                &mut meta[navigation::KEY]["_links"],
                            );
                        }
                        if matches!(tool.0, "want" | "want_many") && actor.is_some() && !sponsor {
                            navigation::order_links(
                                route,
                                args,
                                fields,
                                structured_only,
                                &mut meta[navigation::KEY]["_links"],
                            );
                        }
                        if tool.0 == "demand" && fields["winner"].is_object() && fields["winner"].get("items").is_none()
                        {
                            let winner = &fields["winner"];
                            meta[navigation::KEY]["_links"]["details"] = navigation::read_link(
                                route,
                                "demand",
                                json!({"who":fields["who"],"screened":true,"assigned_only":fields["assigned_only"],
                                "revision":fields["revision"],"cost":winner["cost"],"limit":winner["limit"]}),
                                structured_only,
                            );
                        }
                        if tool.0 == "subscribe" {
                            navigation::entered(
                                route,
                                args,
                                fields,
                                structured_only,
                                &mut meta[navigation::KEY]["_links"],
                            );
                        }
                        if tool.0 == "demand" && fields["assigned_only"] == true {
                            navigation::draft_forms(
                                route,
                                fields,
                                structured_only,
                                &compare_drafts,
                                &mut meta[navigation::KEY]["_links"],
                            );
                        }
                        if matches!(tool.0, "draft_plan" | "draft_plans")
                            && !sponsor
                            && actor.is_some()
                            && args["who"].as_str() == actor
                            && let Some(review) = navigation::delivery(route, fields, args, structured_only)
                        {
                            meta[navigation::KEY]["_links"]["review"] = review;
                        }
                        if matches!(tool.0, "draft_plan" | "draft_plans" | "match_work" | "match_paid")
                            && let Some(revision) = fields["revision"].as_str().filter(|r| watch_token(r))
                        {
                            meta[navigation::KEY]["_links"]["check"] =
                                navigation::read_link(route, "ledger_head", json!({"since":revision}), structured_only);
                        }
                        if tool.0 == "quotes"
                            && let Some(check) = fields["snapshot"].as_str()
                        {
                            meta[navigation::KEY]["_links"]["check"] = navigation::read_link(
                                route,
                                "quotes",
                                json!({"needs":{"check":check}}),
                                structured_only,
                            );
                        }
                        if let Some(next) = navigation::next(route, tool.0, args, fields, structured_only) {
                            meta[navigation::KEY]["_links"]["next"] = next;
                        } else if let Some(mut poll) = navigation::poll(route, tool.0, args, fields, structured_only) {
                            if !compare_drafts.is_null() {
                                poll["params"]["_meta"][navigation::COMPARE] = compare_drafts;
                            }
                            meta[navigation::KEY]["_links"]["poll"] = poll;
                        }
                        meta
                    });
                    return Some(Response::Call { id: id.clone(), value, meta, structured_only, revision });
                }
                Err(message) if tool.0 == "reward_queue" && message == rewards::RESTART => {
                    json!({"isError":true,"structuredContent":{"error":rewards::RESTART,"scan":"bounded"},"content":[{"type":"text","text":message}]})
                }
                Err(message) => json!({"isError":true,"content":[{"type":"text","text":message}]}),
            }
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    if linked && method == Some("tools/call") {
        result["_meta"] = navigation::transitions(
            &result["structuredContent"],
            true,
            params["name"].as_str().unwrap(),
            &sessions[slot],
            multiplex.then_some(slot),
            actor,
            sponsor,
        );
    }
    if let Some(remaining) = cache.buyer_remaining {
        result["_meta"][REMAINING] = remaining.into();
    }
    revision.complete(&mut result);
    let mut response = json!({"jsonrpc":"2.0","id":id});
    response["result"] = result;
    Some(Response::Json(response))
}
