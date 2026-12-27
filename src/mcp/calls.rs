use super::claims::many;
use super::offers::{reuse_plan, reuse_top};
use super::orders::{give_many, want_many};
use super::rewards::reward;
use super::*;

impl Tool {
    pub(super) fn run(
        &self,
        m: &mut Market,
        actor: Option<&str>,
        args: &mut Value,
        session: &mut Session,
        peers: (&[Session], &[Session]),
        cache: &mut RouterCache,
    ) -> Result<Value, String> {
        let arg = |key: &str| args[key].as_str().unwrap_or_default();
        let first = self.2.first().map_or("", |p| arg(p.0));
        let mut revision = None;
        cache.work = Some(deals::Work::new(MOST_JUDGED));
        let mut answer = match self.0 {
            "product_effect" => product_effect::run(m, actor.ok_or("read-only session")?, args),
            "publish_many" | "publish_need" | "publish_product" => listings::publish_listings(m, actor, args, session),
            "complain" => {
                let who = actor.ok_or("read-only session")?;
                if args["public"] != true {
                    return Ok(json!({"id":first,"status":"private"}));
                }
                let text = arg("text").trim();
                if text.is_empty() || text.starts_with('~') || text.contains('"') || text.chars().any(char::is_control)
                {
                    return Err("Use a single public line without double quotes or leading tilde".into());
                }
                m.needs.add(&format!(r#"complaint {first} by {who} "{text}""#))?;
                Ok(json!({"id":first,"author":who,"status":"published"}))
            }
            "reward_queue" if arg("scan") == "bounded" => {
                rewards::bounded(m, actor.ok_or("sponsor required")?, arg("cursor"), session, cache)
            }
            "reward_queue" => rewards::queue(m, actor.ok_or("sponsor required")?, arg("cursor")),
            "reward_status" => rewards::status(m, actor.ok_or("identity required")?, first),
            "review_reward" | "reward_demand" => reward(
                m,
                actor.ok_or("sponsor required")?,
                first,
                args["reward"].as_u64().unwrap(),
                args["review_id"].as_str(),
                session,
            ),
            "activity" => {
                let ledger = snapshot(m, arg("revision"), &mut revision)?;
                if args["with_balances"] == true {
                    let payers = args["payers"].as_array().unwrap();
                    let rows = payers.iter().filter_map(Value::as_str).map(|p| ledger.activity(p));
                    Ok(activity_rows(ledger.day, rows))
                } else {
                    many(&args["payers"], |payer| Ok(ledger.usage(payer)))
                }
            }
            "earnings_changes" => earnings::changes(m, args, session, cache, first),
            "earnings" => earnings::read(m, args, session, cache, &mut revision),
            "offer_changes" => offers::changes(m, args, session),
            "offers" if args["ids_only"] == true => {
                let ledger = snapshot(m, arg("revision"), &mut revision)?;
                let (ids, next) = ledger.offer_page(arg("cursor"), 32768, LIMIT - 4096);
                let mut page = json!({"next_cursor":next});
                page["ids"] = Value::String(ids);
                Ok(page)
            }
            "receipts" if args.get("purchase").is_some() => purchase::verify(m, actor, args),
            "receipts" => receipts::page(m, args, session, peers, &mut revision),
            "phase_totals" => Ok(phase_totals(snapshot(m, arg("revision"), &mut revision)?)),
            "ledger_head" => {
                let (ledger, current) = m.deals.read_versioned()?;
                match args.get("since") {
                    Some(previous) if previous == &current => Ok(json!({"unchanged":true})),
                    Some(_) => Ok(json!({"unchanged":false,"day":ledger.day,"revision":current})),
                    None => Ok(json!({"day":ledger.day,"revision":current})),
                }
            }
            "watch_activity" => {
                let (ledger, current) = session.watch_view(m)?;
                let (_, payers) = id_parts(&args["payers"]);
                let (token, rows) = ledger.watch_activity(&payers, &current);
                let mut result = activity_rows(ledger.day, rows);
                result["watch"] = Value::String(token);
                result["revision"] = Value::String(current);
                Ok(result)
            }
            "activity_changes" => {
                let (ledger, current) = session.watch_view(m)?;
                let (token, changes) = ledger
                    .activity_changes(first, &current)
                    .ok_or("activity_watch_expired: restart watch_activity with the original payers")?;
                Ok(json!({"day":ledger.day,"revision":current,"watch":token,"changes":changes}))
            }
            "watch_phases" => phases::watch(m, args, session, cache),
            "phases" => phases::read(m, args, session, peers, cache, &mut revision),
            "reads" | "claims" | "claim" => claims::read(m, self.0, first, args, actor, &mut revision),
            "balances" => {
                let ledger = m.deals.read()?;
                let mut accounts = json!({});
                for who in args["people"].as_array().unwrap().iter().filter_map(Value::as_str) {
                    let purse = ledger.purse(&deals::Place::Person(who.into()));
                    accounts[who] = json!({"free":purse.free,"earned":purse.earned});
                }
                let mut result = json!({"day":ledger.day});
                result["accounts"] = accounts;
                Ok(result)
            }
            "demand" => demand::read(m, first, args, session, peers, cache, &mut revision),
            "subscribe" => subscribe::subscribe(m, args, session, cache.input_waiting, cache.inbox.as_deref()),
            "simulate" => {
                let granted = access::granted(m, actor, arg("revision"), strings(&args["sources"]))?;
                let ledger = snapshot(m, arg("revision"), &mut revision)?;
                simulate::simulate(ledger, (actor, &granted), args, cache.work.as_ref().ok_or(TOO_MUCH)?)
            }
            "version_lineage" => lineage::version_lineage(m.needs.read()?, first, args["details"] == true),
            "replay_checks" => lineage::replay_checks(m, actor, args),
            "reuse_checks" => lineage::reuse_checks(m, args),
            "record_checks" => lineage::record_checks(m, actor.ok_or("read-only session")?, args),
            "follow_ups" => lineage::follow_ups::follow_ups(m, args),
            "approve_follow_up" => lineage::follow_ups::approve_follow_up(m, actor.ok_or("sponsor required")?, args),
            "plan_work" => {
                let ledger = snapshot(m, arg("revision"), &mut revision)?;
                let range = (arg("cursor"), args["scan"].as_u64().unwrap_or(256) as usize);
                plan_work(ledger, first, Some(range), false, false)?.page(ledger, first, args, 0)
            }
            "reuse_top" => reuse_top(
                snapshot(m, arg("revision"), &mut revision)?,
                first,
                args["unit_cost"].as_u64().unwrap(),
                args["limit"].as_u64().unwrap_or(10) as usize,
            ),
            "reuse_plan" => reuse_plan(
                snapshot(m, arg("revision"), &mut revision)?,
                first,
                arg("cursor"),
                args["min_earned"].as_u64().unwrap_or(0),
            ),
            "draft_plan" => draft_plan(snapshot(m, arg("revision"), &mut revision)?, first, args, session, cache),
            "draft_plans" => {
                drafts::draft_plans(snapshot(m, arg("revision"), &mut revision)?, first, args, session, cache)
            }
            "match_work" | "match_paid" => {
                matching::matches(snapshot(m, arg("revision"), &mut revision)?, self.0, first, args, cache)
            }
            "work" => matching::work(m.deals.read()?, first, args["limit"].as_u64().unwrap_or(10) as usize),
            "previews" | "preview" => {
                let ledger = m.deals.read()?;
                let who = arg("who");
                let content = market::hex(arg("text"));
                let mut checks = std::collections::HashMap::new();
                let attempt = |id: &str, proof: &str| match &cache.work {
                    Some(work) if !ledger.may_attempt(proof, arg("text").len(), work) => Err(TOO_MUCH.into()),
                    _ => ledger.attempt(id, &content),
                };
                let mut preview = |id: &str| {
                    let c = proof_job(ledger, id, who)?;
                    let matches = if self.0 == "preview" {
                        attempt(id, c.proof)?
                    } else {
                        checks.entry(c.proof).or_insert_with(|| attempt(id, c.proof)).clone()?
                    };
                    Ok(json!({"id":id,"who":who,"day":ledger.day,"matches":matches}))
                };
                if self.0 == "preview" { preview(first) } else { many(&args["ids"], preview) }
            }
            "reuse_exact" => reuse_exact(m, actor.ok_or("read-only session")?, args, session, peers),
            "commit_exact" => {
                let batch = session
                    .pending
                    .as_ref()
                    .filter(|b| b.ticket.as_ref() == first)
                    .ok_or("preview_expired: reconcile before preparing another batch")?;
                let who = actor.ok_or("read-only session")?;
                let prepare_next = args["prepare_next"] == true;
                if prepare_next && batch.retained.is_none() {
                    return Err("prepare_next requires a retained preview. Ticket unchanged.".into());
                }
                let mut result = json!({"ticket":batch.ticket});
                let events = batch.events.materialize(batch.end, who)?;
                let terms = (batch.cost, batch.settlement.as_deref());
                let written = publish_exact(m, &mut result, &batch.revision, who, &events, terms, args);
                drop(events);
                // A ticket that was not used stays, unless its revision is gone.
                if written.as_ref().is_err_and(|e| !e.starts_with("ledger_changed")) {
                    return written.map(|_| result);
                }
                let batch = session.pending.take().unwrap();
                let Some(next) = written? else {
                    return Ok(result);
                };
                if let Some(terms) = batch.retained
                    && let Some(set) = &mut session.retained
                    && set.revision == batch.revision
                {
                    set.paid += usize::from(batch.count);
                    set.revision = next;
                    if prepare_next && result.get("earnings_error").is_none() && result.get("reconcile_ids").is_none() {
                        let range = args["range_ids"] == true;
                        let mut request = json!({"resume":set.token,"if_revision":set.revision,
                            "unit_cost":terms.unit,"min_margin":terms.minimum,"limit":terms.limit,
                            "max_event_bytes":terms.budget,"packed":!range,"range_ids":range,"prepare":true});
                        match reuse_exact(m, who, &mut request, session, peers) {
                            Ok(plan) => result["next"] = plan,
                            Err(error) => result["next_error"] = Value::String(error),
                        }
                    }
                } else if prepare_next {
                    result["next_error"] = json!("Retained set unavailable. Reconcile before preparing again.");
                }
                Ok(result)
            }
            "want_many" | "want_groups" => want_many(m, actor.ok_or("read-only session")?, args),
            "give_many" | "reuse_many" => give_many(m, actor.ok_or("read-only session")?, args),
            "next" => {
                let (instructions, missing) = m.next_guarded(first, market::SHOWN, actor)?;
                let mut response = json!({"instructions":instructions});
                if !missing.is_empty() {
                    response["missing"] = json!(missing);
                }
                Ok(response)
            }
            "buy" => {
                let guard = args
                    .get("guard")
                    .map(<market::BuyGuard as serde::Deserialize>::deserialize)
                    .transpose()
                    .map_err(|e| e.to_string())?;
                let receipt = m.buy(
                    first,
                    Some(arg("quote_id")),
                    actor,
                    guard,
                    cache.buyer_remaining.as_mut().map(|left| (left, cache.ledger_limit)),
                )?;
                let mut result = json!({"receipt":receipt});
                if let Some(left) = cache.buyer_remaining {
                    result["buyer_remaining"] = left.into();
                }
                Ok(result)
            }
            "give" => {
                let who = actor.ok_or("read-only session")?;
                let text = arg("text");
                if args["zlib"] == true {
                    let wire = delivery::encode(text)?;
                    let receipt = m.give(first, who, &wire, true)?;
                    Ok(json!({"receipt":receipt,"wire_bytes":wire.len(),"text_bytes":text.len(),"encoding":"wtn-z1"}))
                } else {
                    m.give(first, who, text, false).map(|s| json!({"receipt":s}))
                }
            }
            "read" => {
                let granted = access::granted(m, actor, "", [first])?;
                let ledger = m.deals.read()?;
                if let Some(refusal) = access::refusal(ledger, actor, &granted, first)? {
                    return Ok(refusal);
                }
                if args["original"] == true {
                    if args["zlib"] == true {
                        return Err("Use original or zlib, not both".into());
                    }
                    return Ok(json!({"value":ledger.original_value(first)?}));
                }
                let value = ledger.content(first)?;
                if args["zlib"] == true {
                    if !ledger.find(first).is_some_and(|c| c.proof.is_empty()) {
                        return Err("zlib delivery requires a judged offer".into());
                    }
                    Ok(json!({"value":delivery::decode(&value)?,"wire_bytes":value.len()}))
                } else if value.starts_with(delivery::PREFIX) && ledger.find(first).is_some_and(|c| c.proof.is_empty())
                {
                    Ok(json!({"value":value,"encoding":"wtn-z1"}))
                } else {
                    Ok(json!({"value":value}))
                }
            }
            "want" => {
                let who = actor.ok_or("read-only session")?;
                let call = format!("{first} {who} {} {}", args["reward"], arg("rules"));
                m.want(&call, args["maker"].as_str()).map(|s| json!({"receipt":s}))
            }
            "fund" => fund::show(m, args),
            "join_fund" => fund::join(m, actor.ok_or("read-only session")?, args),
            "leave_fund" => fund::leave(m, actor.ok_or("read-only session")?, first),
            "cancel_want" => cancel::cancel(m, actor.ok_or("read-only session")?, first),
            "reserve_fund" => fund::reserve(m, actor.ok_or("read-only session")?, args),
            "gaps" if !first.is_empty() || args.get("top").is_some() || args.get("samples").is_some() => {
                demand_gaps(m, first, args)
            }
            "find" | "why" | "gaps" => m.ask(self.0, first).map(|s| json!({"text":s})),
            tool => {
                let question =
                    deals::TOOL.questions.iter().find(|q| q.name == tool).ok_or("unknown ledger question")?;
                if matches!(tool, "balance" | "offers") {
                    let prefix = if tool == "balance" { format!("{first} ") } else { String::new() };
                    let mut page = (question.answer)(
                        snapshot(m, arg("revision"), &mut revision)?,
                        &format!("{prefix}{}", arg("cursor")),
                    )?;
                    let field = if tool == "balance" {
                        "held"
                    } else {
                        page = Value::Object(serde_json::Map::from_iter([("offers".to_owned(), page)]));
                        "offers"
                    };
                    let items = page[field].as_array_mut().ok_or("invalid ledger page")?;
                    let more = items.pop_if(|v| v.get("more").is_some());
                    let next = more
                        .as_ref()
                        .and_then(|v| v["more"].as_str())
                        .and_then(|s| s.strip_prefix(&format!("{tool} {prefix}")));
                    page["next_cursor"] = json!(next);
                    Ok(page)
                } else {
                    let answer = (question.answer)(m.deals.read()?, first)?;
                    Ok(if answer.is_object() { answer } else { json!({"value":answer}) })
                }
            }
        }?;
        // What was not judged looks like a text that nobody takes. Only match_work goes on where it paused.
        if cache.is_spent() && self.0 != "match_work" {
            return Err(TOO_MUCH.into());
        }
        if let Some(version) = revision {
            answer["revision"] = Value::String(version);
        }
        Ok(answer)
    }
}

fn demand_gaps(m: &mut Market, since: &str, args: &Value) -> Result<Value, String> {
    let compact = args.get("top").is_some() || args.get("samples").is_some();
    let top = args["top"].as_u64().unwrap_or(50) as usize;
    let samples = args["samples"].as_u64().unwrap_or(0) as usize;
    let token = |revision: String| {
        if compact { deals::hash(format!("gaps-v1/{top}/{samples}/{revision}").as_bytes()) } else { revision }
    };
    if !matches!(since, "" | "latest") && token(m.needs.read_versioned()?.1) == since {
        return Ok(json!({"unchanged":true}));
    }
    let (document, revision) = m.needs.ready_versioned(["gaps"])?;
    let mut result = if compact {
        gap_rows(document, top, samples)
    } else {
        let question = needs::TOOL.questions.iter().find(|q| q.name == "gaps").ok_or("missing gaps question")?;
        (question.answer)(document, "")?
    };
    result["needs_revision"] = Value::String(token(revision));
    Ok(result)
}

fn gap_rows(document: &needs::Document, top: usize, samples: usize) -> Value {
    let gaps = document.gaps(top, samples);
    let mut result = json!({"missing_count":gaps.missing_count,"too_dear_count":gaps.too_dear_count});
    if top == 0 {
        return result;
    }
    let mut sets = Vec::new();
    let mut ids = std::collections::HashMap::new();
    let mut rows = Vec::with_capacity(gaps.missing.len());
    for item in &gaps.missing {
        if samples == 0 {
            rows.push(json!([item.thing, item.people]));
        } else {
            let index = *ids.entry(&item.needs).or_insert_with(|| {
                sets.push(&item.needs);
                sets.len() - 1
            });
            rows.push(json!([item.thing, item.people, index]));
        }
    }
    result["missing"] = Value::Array(rows);
    result["too_dear"] = json!(gaps.too_dear);
    if samples > 0 {
        result["samples"] = json!(sets);
    }
    result
}

fn activity_rows(day: u64, rows: impl IntoIterator<Item = deals::Activity>) -> Value {
    let mut result = json!({"day":day,"columns":["paid_jobs","gross_rewards","last_paid_day","free","earned"]});
    result["rows"] = Value::Array(rows.into_iter().map(|row| json!(row)).collect());
    result
}
