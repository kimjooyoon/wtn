mod access;
mod amounts;
mod arguments;
mod cancel;
mod catalog;
mod delivery;
mod demand;
mod drafts;
mod earnings;
mod fields;
mod fund;
mod group_pages;
mod lineage;
mod listings;
mod matching;
mod names;
mod navigation;
mod phase_changes;
mod phase_codes;
mod phases;
mod purchase;
mod quotes;
mod receipts;
mod rescan;
mod revision;
mod rewards;
mod schema;
mod simulate;
mod subscribe;
mod tools;
mod turns;
mod watching;
use crate::market::{self, Market};
use amounts::{ClaimCounts, ClaimLabel, Earnings, Jobs, batch_earnings, earnings, published_ids, receipt_ranges};
use catalog::{Catalog, Response};
use demand::{Demand, DemandPolicy, plan_work};
use drafts::{
    DraftCache, assigned_draft, draft_plan, draft_rate, draft_text, draft_texts_schema, draft_wrap, draft_wrap_schema,
    valid_texts, valid_wrap, work_texts, wrap_schema,
};
use earnings::{RangeReceipt, earnings_fork, earnings_group};
use fields::{draft_item, draft_policy, order_schema, proof_ids};
use group_pages::GroupPages;
use lines::Document as _;
use phase_changes::{PositionPage, phase_changes};
use phase_codes::phase_codes;
pub(crate) use phase_codes::{PHASE_ERROR, phase_totals, snapshot_phases};
use phases::{PhaseBaseline, PhasePage, PhaseWindow, WindowPoll, phase_alerts, window_group};
use quotes::{OrderedQuotes, QuoteRow, Quotes};
use revision::Revision;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::io::{self, Write};
use std::rc::Rc;
#[cfg(test)]
use tools::BATCH_TOTAL;
use tools::{CURRENT_READS, DRAFT_PLAN, GROUP_PLAN, PICK, TOOLS, WANT_MANY};
use wtn::job_ids::{JobNumbers, compact_ids, job_range, push_job_number};
use wtn::{MAX_BATCH_COST, id_word as name, ordered_range, profitable_prefix};

macro_rules! mark {
    ($at:literal) => {
        #[cfg(test)]
        settlement::mark($at);
    };
}

const VERSION: &str = "2025-11-25";
pub(super) const LIMIT: usize = 1024 * 1024;
pub(super) const LARGE_FRAME: usize = 64 * 1024;

fn json_bytes(value: &impl serde::Serialize) -> usize {
    wtn::json_size(value).expect("counting a JSON value cannot fail")
}

#[derive(Clone, Copy)]
enum Kind {
    Pick,
    BuyGuard,
    DeliveryReview,
    Name,
    Text,
    WorkText,
    Amount,
    Cost(u64),
    Costs,
    CompareCosts,
    PolicySize,
    Drafts,
    Listings,
    OrderGroups,
    HeadSince,
    IfRevision,
    NeedsRevision,
    DemandSince,
    GapLimit(u64),
    Policy,
    Scan,
    QueueScan,
    Purchase,
    ItemBytes,
    EventBytes,
    Revision,
    CommitRevision,
    Limit(u64),
    MinEarned(u64),
    Tickets,
    EarningsWatches,
    EarningsTargets,
    GroupPlans,
    Conditions,
    Names(usize),
    SomeNames(usize),
    Goods(usize),
    Candidates,
    CompactIds(usize),
    Repeat,
    WindowPolls,
    WindowDelta,
    Windows,
    Cursor,
    OptionalName,
    Flag(&'static str),
}

struct Tool(&'static str, &'static str, &'static [(&'static str, Kind)], bool);
use Kind::*;

const RESERVED_GOODS: [&str; 7] = ["by", "from", "about", "has", "wants", "takes", "gives"];
fn good(word: &str) -> bool {
    !word.is_empty() && !RESERVED_GOODS.contains(&word) && lines::events::name(word, lines::events::NAME).is_ok()
}
const MAX_COST: u64 = 256_000_000_000;
const DEMAND_LIMIT: usize = 50;

const MAX_PLANS: usize = 128;

const MAX_ORDERS: usize = 256;
impl Tool {
    fn run(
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
            "offer_changes" => {
                let maker = args["who"].as_str();
                if let Some(who) = maker {
                    if who.len() > lines::events::LONG_NAME || args.get("since").is_none() {
                        return Err("Rank arrivals with since and a maker of at most 500 bytes".into());
                    }
                } else if args["unit_cost"].as_u64().unwrap_or(0) != 0 || args["limit"].as_u64().unwrap_or(10) != 10 {
                    return Err("Pass who to rank reusable arrivals".into());
                }
                let (ledger, current) = session.watch_view(m)?;
                let (added, removed) = ledger
                    .offer_changes(args["since"].as_str(), &current)
                    .ok_or("offer_watch_expired: restart offer_changes without since and rebuild from offers")?;
                let mut page = json!({"revision":current,"added":added,"removed":removed});
                if let Some(who) = maker {
                    let unit = args["unit_cost"].as_u64().unwrap_or(0);
                    let limit = args["limit"].as_u64().unwrap_or(10) as usize;
                    let costs = args["costs"].as_array();
                    let floor = costs.into_iter().flatten().fold(unit, |low, c| low.min(c.as_u64().unwrap()));
                    let mut scratch = Vec::new();
                    let ranked =
                        rank_changes(&mut scratch, ledger, who, floor, limit, &added, false).map(|(order, _)| order);
                    page["reuse"] = if let Some(costs) = costs {
                        let mut orders: Vec<_> = ranked.collect();
                        let mut sum = 0;
                        let totals: Vec<_> = orders
                            .iter()
                            .map(|order| {
                                sum += order.2;
                                sum
                            })
                            .collect();
                        let mut comparison = json!({"orders":orders});
                        compare_costs(Some(&mut comparison), costs.clone(), &totals, |i| {
                            args["min_margins"][i].as_u64().unwrap_or(0)
                        });
                        page["comparison"] = comparison;
                        orders.truncate(profitable_prefix(&totals, unit).0);
                        reuse_summary(ledger.day, who, unit, added.len(), orders.into_iter())
                    } else {
                        reuse_summary(ledger.day, who, unit, added.len(), ranked)
                    };
                }
                Ok(page)
            }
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
            "reads" | "claims" | "claim" => {
                let shows_text = self.0 == "reads" || args["include_text"] == true;
                let shown = strings(&args["ids"]).filter(|_| shows_text);
                let granted = access::granted(m, actor, arg("revision"), shown)?;
                let may_read = |id: &str, payer: &str, maker: &str| access::may_read(actor, &granted, id, payer, maker);
                let ledger = snapshot(m, arg("revision"), &mut revision)?;
                let mut originals = std::collections::HashMap::new();
                let same_text = args["same_text"] == true;
                let mut texts = Vec::<usize>::new();
                let is_withheld = std::cell::Cell::new(false);
                // `of`: whether this session may read it, its proof and where its original is.
                let mut read = |rows: &[Value], id: &str, of: Option<(bool, &str, u64)>| -> Result<Value, String> {
                    if let Some((true, _, at)) = of
                        && let Some(first) = originals.get(&at)
                    {
                        return Ok(Value::from(*first));
                    }
                    let value = ledger.content(id)?;
                    if let Some((false, proof, _)) = of {
                        is_withheld.set(true);
                        return Ok(access::withheld(&value, proof));
                    }
                    if let Some((_, _, at)) = of {
                        if same_text {
                            let slot = texts.binary_search_by(|&i| {
                                let row = &rows[i];
                                row.as_str().or_else(|| row["text"].as_str()).cmp(&Some(value.as_str()))
                            });
                            match slot {
                                Ok(i) => {
                                    originals.insert(at, texts[i]);
                                    return Ok(texts[i].into());
                                }
                                Err(i) => texts.insert(i, rows.len()),
                            }
                        }
                        originals.insert(at, rows.len());
                    }
                    Ok(Value::String(value))
                };
                let mut claims = ledger.claim_views();
                let mut item = |rows: &[Value], id: &str| {
                    if self.0 == "reads" {
                        let of = claims(id).and_then(|c| Some((may_read(id, c.payer, c.by), c.proof, c.content?)));
                        return read(rows, id, of);
                    }
                    let (c, mut answer) = ledger.inspect(id)?;
                    if args["include_text"] == true {
                        answer["text"] = match c.content {
                            Some(at) => read(rows, id, Some((may_read(id, &c.payer, &c.by), &c.proof, at)))?,
                            None => Value::Null,
                        };
                    }
                    if c.phase == deals::Phase::Offered {
                        let gross = c.reward.sum();
                        let fee = deals::fee(gross);
                        answer["if_paid"] = json!({"gross":gross,"fee":fee,"net":gross-fee});
                        answer["proof"] = json!((!c.proof.is_empty()).then_some(c.proof));
                    } else if let Some(net) = c.payout() {
                        answer["paid"] = json!({"gross":c.amount,"fee":deals::fee(c.amount),"net":net.sum(),"free":net.free,"earned":net.earned,"day":c.since});
                    }
                    Ok(answer)
                };
                if self.0 == "claim" {
                    item(&[], first)
                } else {
                    let mut page = indexed(&args["ids"], args["max_bytes"].as_u64().map(|n| n as usize), item)?;
                    if is_withheld.get() {
                        page["access"] = access::note(actor).into();
                    }
                    Ok(page)
                }
            }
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
                simulate::simulate(ledger, (actor, &granted), args, cache.work.as_ref())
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
            "next" => Ok(json!({"instructions":m.next_guarded(first,market::SHOWN)?.lines().collect::<Vec<_>>()})),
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

fn ticket_hash(domain: &[u8]) -> sha2::Sha256 {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU64, Ordering};
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(std::process::id().to_le_bytes());
    hash.update(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos().to_le_bytes(),
    );
    hash.update(SERIAL.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    hash
}

fn strings(list: &Value) -> impl Iterator<Item = &str> {
    list.as_array().into_iter().flatten().filter_map(Value::as_str)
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

fn snapshot<'a>(m: &'a mut Market, expected: &str, revision: &mut Option<String>) -> Result<&'a deals::Ledger, String> {
    if expected.is_empty() {
        return m.deals.read();
    }
    if let Some(key) = expected.strip_prefix("snapshot-") {
        let ledger = m
            .deals
            .retained(key)?
            .ok_or("snapshot_expired: discard previous pages and restart with revision snapshot")?;
        *revision = Some(expected.to_owned());
        return Ok(ledger);
    }
    let (ledger, current) = m.deals.read_versioned()?;
    if expected == "snapshot" {
        *revision = Some(format!("snapshot-{current}"));
        return Ok(ledger);
    }
    if expected != "latest" && expected != current {
        return Err("ledger_changed: discard previous pages and restart with revision latest".into());
    }
    *revision = Some(current);
    Ok(ledger)
}

fn disjoint_candidates(plans: &[Value]) -> bool {
    disjoint_ranges(plans.iter().map(|plan| &plan["candidates"]))
}

fn disjoint_ranges<'a>(ranges: impl ExactSizeIterator<Item = &'a Value>) -> bool {
    let mut prefix = None;
    let mut bounds = Vec::with_capacity(ranges.len());
    let mut common = None;
    for range in ranges {
        let Some((name, _, mut numbers)) = job_range(range) else { return false };
        if *prefix.get_or_insert(name) != name {
            return false;
        }
        let last = numbers.maximum().unwrap();
        let first = numbers.next().unwrap();
        let step = range["step"].as_u64().unwrap_or(1) as u32;
        if *common.get_or_insert(step) != step {
            common = Some(1);
        }
        bounds.push((first, last));
    }
    bounds.sort_unstable();
    if bounds.windows(2).all(|pair| pair[0].1 < pair[1].0) {
        return true;
    }
    let Some(step @ 2..) = common else { return false };
    bounds.sort_unstable_by_key(|&(start, _)| (start % step, start));
    bounds.windows(2).all(|p| p[0].0 % step != p[1].0 % step || p[0].1 < p[1].0)
}

fn group_overlaps<'a>(events: impl ExactSizeIterator<Item = &'a str> + Clone, jobs: usize) -> bool {
    if jobs > 2 * events.len() {
        let mut bounds = Vec::with_capacity(events.len());
        for text in events.clone() {
            let mut names = published_ids(text);
            let Some(first) = names.next() else { continue };
            let mut low = first;
            let mut high = first;
            for id in names {
                if id < low {
                    low = id;
                } else if id > high {
                    high = id;
                }
            }
            if bounds.last().is_some_and(|&(start, end)| low <= end && start <= high) {
                break;
            }
            bounds.push((low, high));
        }
        if bounds.len() == events.len() {
            bounds.sort_unstable();
            if bounds.windows(2).all(|w| w[0].1 < w[1].0) {
                return false;
            }
        }
    }
    let mut ids = Vec::with_capacity(jobs);
    for text in events {
        ids.extend(published_ids(text));
    }
    ids.sort_unstable();
    ids.windows(2).any(|w| w[0] == w[1])
}

fn sparse_group(ledger: &deals::Ledger, who: &str, plans: &[Value]) -> Option<Vec<u32>> {
    let sample = &plans.first()?["candidates"];
    let prefix = sample["prefix"].as_str()?;
    let width = sample["first"].as_str()?.len();
    let mut count = 0;
    for plan in plans {
        let ids = &plan["candidates"];
        if ids["prefix"] != prefix || ids["first"].as_str()?.len() != width {
            return None;
        }
        count += if let Some(gaps) = ids["gaps"].as_str() {
            2 + gaps.bytes().filter(|&b| b == b' ').count()
        } else {
            ids["count"].as_u64()? as usize
        };
    }
    if count < 4096 {
        return None;
    }
    let mut active = Vec::new();
    ledger.visit_proof_ids_below(who, count / 32, |id| {
        if let Some(suffix) = id.strip_prefix(prefix)
            && suffix.len() == width
            && suffix.as_bytes()[0].is_ascii_digit()
            && let Ok(n) = suffix.parse::<u32>()
        {
            active.push(n);
        }
    })?;
    active.sort_unstable();
    Some(active)
}

fn selected_numbers<'a>(
    mut numbers: JobNumbers<'a>,
    active: Option<&'a [u32]>,
    ids: &Value,
) -> impl Iterator<Item = u32> + use<'a> {
    let mut subset = active.map(|ids_in_market| {
        let first = ids["first"].as_str().unwrap().parse::<u32>().unwrap();
        let last = numbers.maximum().unwrap();
        let step = ids["step"].as_u64().unwrap_or(1) as u32;
        let start = ids_in_market.partition_point(|&n| n < first);
        let end = ids_in_market.partition_point(|&n| n <= last);
        (first, step, ids_in_market[start..end].iter().copied().peekable())
    });
    std::iter::from_fn(move || {
        let Some((first, step, hits)) = &mut subset else { return numbers.next() };
        if matches!(numbers, JobNumbers::Range(_)) {
            return hits.find(|n| (n - *first).is_multiple_of(*step));
        }
        loop {
            hits.peek()?;
            let n = numbers.next()?;
            while *hits.peek()? < n {
                hits.next();
            }
            if hits.peek() == Some(&n) {
                return hits.next();
            }
        }
    })
}

#[derive(PartialEq)]
struct RangeReview {
    maker: Rc<str>,
    position: usize,
    facts: BatchTotals,
    lowest: u64,
}

fn reviewed_ranges<'a>(
    sessions: &'a [Session],
    plans: &[Value],
    who: &str,
    revision: &str,
) -> Option<Vec<&'a Prepared>> {
    let mut origin = None;
    let mut matches = Vec::with_capacity(plans.len());
    for (position, plan) in plans.iter().enumerate() {
        let limit = plan["limit"].as_u64().unwrap_or(10) as usize;
        let unit = plan["unit_cost"].as_u64()?;
        let (batch, maker) = sessions.iter().find_map(|session| {
            let batch = session.pending.as_deref()?;
            let range = batch.events.range.as_ref()?;
            let checked = range.review.as_ref()?;
            (checked.position == position
                && checked.facts.count <= limit
                && unit < checked.lowest
                && batch.revision == revision
                && checked.maker.as_ref() == who
                && origin.is_none_or(|prior| Rc::ptr_eq(prior, &checked.maker))
                && wtn::same_job_ids(&plan["candidates"], &range.ids))
            .then_some((batch, &checked.maker))
        })?;
        origin = Some(maker);
        matches.push(batch);
    }
    Some(matches)
}

fn prepare_group(
    m: &mut Market,
    who: &str,
    sessions: &mut [Session],
    pages: &mut Option<Box<GroupPages>>,
    args: &mut Value,
) -> Result<Value, String> {
    if args.get("cursor").is_some() {
        return group_pages::go_on(m, sessions, pages.as_deref(), args);
    }
    let (ledger, revision) = m.deals.read_versioned()?;
    if args["if_revision"].as_str().is_some_and(|r| r != revision) {
        return Err("ledger_changed: review the current group again".into());
    }
    let Value::Array(plans) = args["plans"].take() else { unreachable!() };
    let compact = args["compact"] == true;
    let range_ids = args["range_ids"] == true;
    let columns = || {
        let ids: &[&str] = if range_ids { &["ids"] } else { &["prefix", "suffixes"] };
        Earnings::COLUMNS
            .into_iter()
            .chain(["scanned", "slot"])
            .chain(ids.iter().copied())
            .chain(["source", "sources", "ticket"])
    };
    let mut staged = Vec::with_capacity(plans.len());
    let mut results = Vec::with_capacity(plans.len());
    let mut seen = [false; 256];
    let mut bytes = 0;
    let mut jobs = 0;
    let mut ranking = Vec::new();
    let previous = range_ids.then(|| reviewed_ranges(sessions, &plans, who, &revision)).flatten();
    let check_overlaps = previous.is_none() && !(range_ids && disjoint_candidates(&plans));
    let origin = (range_ids && previous.is_none()).then(|| Rc::<str>::from(who));
    let active = if previous.is_none() { sparse_group(ledger, who, &plans) } else { None };
    for (position, mut item) in plans.into_iter().enumerate() {
        let slot = item["slot"].as_u64().unwrap() as usize;
        let Some(session) = sessions.get(slot).filter(|s| s.ready) else {
            return Err(format!("slot {slot}: initialize first"));
        };
        if std::mem::replace(&mut seen[slot], true) {
            return Err(format!("slot {slot}: duplicate plan"));
        }
        if session.pending.as_ref().is_some_and(|p| !p.groupable) {
            return Err(format!("slot {slot}: private ticket pending"));
        }
        let (mut plan, mut batch) = if let Some(prior) = &previous {
            let old = prior[position];
            let range = old.events.range.as_ref().unwrap();
            let facts = &range.review.as_ref().unwrap().facts;
            let unit = item["unit_cost"].as_u64().unwrap();
            let minimum = item["min_margin"].as_u64().unwrap();
            let (mut plan, cost, _, eligible) = facts.render(compact, who, &revision, ledger.day, unit, minimum);
            if !eligible {
                return Err(format!("slot {slot}: no eligible batch"));
            }
            let ticket = exact_ticket(&revision, unit, minimum, &old.events.hash, session, true);
            if let Value::Array(fields) = &mut plan {
                fields.extend([
                    facts.scanned.into(),
                    slot.into(),
                    range.ids.clone(),
                    range.source.clone().into(),
                    Value::Null,
                    ticket.clone().into(),
                ]);
            } else {
                plan["ids"] = range.ids.clone();
                plan["source"] = range.source.clone().into();
                plan["ticket"] = ticket.clone().into();
            }
            (
                plan,
                Box::new(Prepared {
                    count: old.count,
                    groupable: true,
                    group: None,
                    settlement: Settlement::review(ledger, who, facts),
                    retained: None,
                    cost: cost as i64,
                    ticket: ticket.into_boxed_str(),
                    revision: revision.clone(),
                    events: old.events.clone(),
                    end: old.end,
                    summary: None,
                }),
            )
        } else {
            let mut temp = Session { slot: session.slot, epoch: session.epoch, ..Session::default() };
            let view = ExactView::Shared {
                ledger,
                revision: &revision,
                compact,
                review: origin.as_ref().map(|o| (o, position)),
                ranking: &mut ranking,
                active: active.as_deref(),
            };
            let plan =
                exact_plan(view, who, &mut item, &mut temp, (&[], &[])).map_err(|e| format!("slot {slot}: {e}"))?;
            let batch = temp.pending.ok_or_else(|| format!("slot {slot}: no eligible batch"))?;
            (plan, batch)
        };
        jobs += usize::from(batch.count);
        bytes += batch.end;
        if bytes > LIMIT || jobs > 32768 {
            return Err("Group exceeds 32768 jobs or 1048576 event bytes".into());
        }
        if !check_overlaps {
            batch.release_range_text();
        }
        staged.push((slot, batch));
        if !compact {
            plan["slot"] = slot.into();
        }
        results.push(plan);
    }
    drop(ranking);
    drop(active);
    if check_overlaps && group_overlaps(staged.iter().map(|(_, batch)| batch.events.text.as_str()), jobs) {
        return Err("Overlapping jobs in group".into());
    }
    let mut reply = json!({"revision":revision});
    let group = (args["group_ticket"] == true).then(|| GroupTicket::issue(&staged));
    if compact {
        reply["status"] = "preview".into();
        reply["eligible"] = true.into();
        reply["who"] = who.into();
        reply["day"] = ledger.day.into();
        reply["columns"] = columns().map(Value::from).collect();
    }
    let field = if compact { "rows" } else { "results" };
    let mut parts = None;
    // Before any slot changes: a limit too small for a part refuses the whole preview.
    if let Some(max) = args["max_bytes"].as_u64() {
        (reply, parts) = GroupPages::new(reply, field, results, group.clone(), &staged).first(max as usize)?;
    } else {
        reply[field] = Value::Array(results);
        if let Some(group) = &group {
            reply["group_ticket"] = group.key.as_str().into();
        }
    }
    if let Some(group) = group {
        for (_, batch) in &mut staged {
            batch.group = Some(group.clone());
        }
    }
    for (slot, mut batch) in staged {
        if check_overlaps {
            batch.release_range_text();
        }
        sessions[slot].pending = Some(batch);
        sessions[slot].declined = None;
    }
    *pages = parts;
    Ok(reply)
}

struct GroupTicket {
    key: String,
    slots: Box<[u8]>,
}

impl GroupTicket {
    fn issue(staged: &[(usize, Box<Prepared>)]) -> Rc<Self> {
        use sha2::Digest;
        let mut hash = ticket_hash(b"wtn group v1");
        let slots = staged
            .iter()
            .map(|(slot, batch)| {
                hash.update(batch.ticket.as_bytes());
                *slot as u8
            })
            .collect();
        Rc::new(Self { key: lines::to_hex(&hash.finalize()), slots })
    }

    fn holds(self: &Rc<Self>, sessions: &[Session]) -> bool {
        self.slots.iter().all(|&slot| {
            sessions
                .get(usize::from(slot))
                .and_then(|s| s.pending.as_ref())
                .filter(|b| b.groupable)
                .and_then(|b| b.group.as_ref())
                .is_some_and(|g| Rc::ptr_eq(g, self))
        })
    }

    fn resolve<'a>(sessions: &'a [Session], tickets: &Value) -> Result<Cow<'a, [u8]>, String> {
        let expired = "preview_expired: expected a pending groupable ticket";
        if let Some(key) = tickets.as_str() {
            let group = sessions
                .iter()
                .filter_map(|s| s.pending.as_ref()?.group.as_ref())
                .find(|g| g.key == key)
                .ok_or(expired)?;
            if !group.holds(sessions) {
                return Err(expired.into());
            }
            return Ok(Cow::Borrowed(&group.slots));
        }
        let mut pending = sessions
            .iter()
            .enumerate()
            .filter_map(|(slot, s)| {
                let batch = s.pending.as_ref().filter(|b| b.groupable)?;
                Some((batch.ticket.as_ref(), slot as u8))
            })
            .collect::<std::collections::HashMap<_, _>>();
        let slots = tickets
            .as_array()
            .unwrap()
            .iter()
            .map(|ticket| pending.remove(ticket.as_str().unwrap()).ok_or(expired))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Cow::Owned(slots))
    }
}

fn commit_group(m: &mut Market, who: &str, sessions: &mut [Session], args: &Value) -> Result<Value, String> {
    mark!("start");
    let order = GroupTicket::resolve(sessions, &args["tickets"])?;
    let mut slots = Vec::with_capacity(order.len());
    let mut events = Vec::with_capacity(order.len());
    let mut bytes = 0;
    let mut revision = None;
    let mut cost = 0;
    let mut count = 0;
    for &index in order.iter() {
        let slot = usize::from(index);
        let batch = sessions[slot].pending.as_ref().unwrap();
        if *revision.get_or_insert(&batch.revision) != &batch.revision {
            return Err("preview_expired: group revisions differ".into());
        }
        bytes += batch.end;
        if bytes > LIMIT {
            return Err("Group exceeds 1048576 event bytes".into());
        }
        let text = batch.events.materialize(batch.end, who)?;
        let jobs = usize::from(batch.count);
        debug_assert_eq!(jobs, text.lines().count());
        count += jobs;
        if count > 32768 {
            return Err("Group exceeds 32768 jobs".into());
        }
        slots.push((slot, batch.cost, jobs));
        events.push(text);
        cost += batch.cost;
    }
    let revision = revision.unwrap().clone();
    let parts: Vec<&str> = events.iter().map(|text| text.as_ref()).collect();
    // A write refused halfway has the whole ledger read again. A group ticket was checked when it was prepared.
    if args["tickets"].is_array() && group_overlaps(parts.iter().copied(), count) {
        return Err("Overlapping jobs in group".into());
    }
    let mut receipts = Vec::with_capacity(parts.len());
    let maker = deals::Place::Person(who.into());
    let reviewed = slots.iter().any(|&(slot, _, _)| sessions[slot].pending.as_ref().unwrap().settlement.is_some());
    mark!("built");
    let write = m.deals.add_parts_observed(
        &parts,
        &revision,
        |ledger| {
            mark!("locked");
            reviewed.then(|| (ledger.purse(&maker), ledger.fees.sum()))
        },
        |ledger, balances| {
            mark!("applied");
            let mut read = ledger.claim_views();
            for (i, (&(slot, _, jobs), text)) in slots.iter().zip(&parts).enumerate() {
                if let Some(review) = &sessions[slot].pending.as_ref().unwrap().settlement
                    && balances[0] == Some((review.before, review.fees))
                    && jobs == review.count
                    && let (Some(start), Some(end)) = (balances[i], balances[i + 1])
                    && let Some(amounts) = review.delta(start, end)
                {
                    let mut counts = ClaimCounts::default();
                    counts.0[ClaimLabel::Paid as usize] = jobs as u16;
                    receipts.push((amounts, counts));
                    continue;
                }
                let mut amounts = Earnings::default();
                let mut counts = ClaimCounts::default();
                for id in published_ids(text) {
                    counts.add(amounts.record(read(id), who));
                }
                receipts.push((amounts, counts));
            }
            mark!("receipted");
            ledger.day
        },
    );
    mark!("published");
    #[cfg(test)]
    let write = settlement::faulted(write);
    let (next, day) = match write {
        Ok(pair) => pair,
        Err(error) => {
            let mut result =
                uncertain_receipt(error, &revision, who, cost, || verification_ids(&parts, args["range_ids"] == true))?;
            result["verify_costs"] =
                Value::Array(slots.iter().map(|&(_, cost, count)| json!({"count":count,"cost":cost})).collect());
            result["tickets"] = Value::Array(
                slots
                    .into_iter()
                    .map(|(slot, _, _)| Value::String(sessions[slot].pending.take().unwrap().ticket.into_string()))
                    .collect(),
            );
            return Ok(result);
        }
    };
    let compact = args["compact"] == true
        && receipts
            .iter()
            .zip(&slots)
            .all(|((_, counts), (_, _, n))| usize::from(counts.0[ClaimLabel::Paid as usize]) == *n);
    let mut results = Vec::with_capacity(slots.len());
    for ((&(slot, cost, count), text), (amounts, counts)) in slots.iter().zip(parts).zip(receipts) {
        if compact {
            results.push(amounts.row(cost, [count.into(), slot.into()]));
        } else {
            let mut item = json!({"slot":slot});
            let mut totals = amounts.totals(who, day, cost);
            totals["count"] = count.into();
            totals["counts"] = counts.value();
            attach_earnings(&mut item, &next, text, true, Ok(totals));
            results.push(item);
        }
    }
    for ((slot, _, _), item) in slots.into_iter().zip(&mut results) {
        let session = &mut sessions[slot];
        let batch = session.pending.take().unwrap();
        if batch.retained.is_some()
            && let Some(set) = &mut session.retained
            && set.revision == revision
        {
            set.paid += usize::from(batch.count);
            set.revision.clone_from(&next);
        }
        if !compact {
            item["ticket"] = Value::String(batch.ticket.into_string());
        }
    }
    let mut reply = json!({"status":"paid","next_revision":next});
    if compact {
        let columns: Vec<_> = Earnings::COLUMNS.into_iter().chain(["count", "slot"]).collect();
        reply["columns"] = json!(columns);
        reply["who"] = who.into();
        reply["day"] = day.into();
        reply["rows"] = Value::Array(results);
    } else {
        reply["results"] = Value::Array(results);
    }
    Ok(reply)
}

fn publish_exact(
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

fn uncertain_receipt(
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

fn ordered_groups(text: &str) -> Option<Value> {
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

fn published_names(events: &str, range: bool) -> Value {
    if range && let Some(ids) = ordered_range(published_ids(events)) {
        return ids;
    }
    joined_ids(published_ids(events))
}

fn observe_uncertain(m: &mut Market, result: &Value) -> Result<Value, String> {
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

fn verification_ids(parts: &[&str], range_ids: bool) -> Value {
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

fn joined_ids<'a>(names: impl Iterator<Item = &'a str>) -> Value {
    let mut ids = String::new();
    append_ids(&mut ids, names);
    Value::String(ids)
}

fn append_ids<'a>(ids: &mut String, names: impl Iterator<Item = &'a str>) {
    for id in names {
        if !ids.is_empty() {
            ids.push(' ');
        }
        ids.push_str(id);
    }
}

fn attach_earnings(result: &mut Value, next: &str, events: &str, summary: bool, receipt: Result<Value, String>) {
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

fn reuse_top(ledger: &deals::Ledger, who: &str, unit_cost: u64, limit: usize) -> Result<Value, String> {
    let (scanned, orders) = ledger.ranked_reuse(who, unit_cost, limit);
    Ok(reuse_summary(ledger.day, who, unit_cost, scanned, orders))
}

type ReuseOrder = (lines::Name, lines::Name, u64, bool);

fn lookup_id<'a>(buffer: &'a mut String, prefix: &str, id: &'a str) -> &'a str {
    if prefix.is_empty() {
        return id;
    }
    buffer.truncate(prefix.len());
    buffer.push_str(id);
    buffer
}

type ArrivalRow<K> = std::cmp::Reverse<(u64, u64, std::cmp::Reverse<K>, lines::Name, bool)>;

fn rank_changes<'a, 'id: 'a>(
    scratch: &'a mut Vec<ArrivalRow<&'id str>>,
    ledger: &deals::Ledger,
    who: &str,
    unit: u64,
    limit: usize,
    added: &'id std::collections::BTreeSet<lines::Name>,
    exact: bool,
) -> impl ExactSizeIterator<Item = (ReuseOrder, u64)> + 'a {
    let names = added.iter().map(|id| (id.as_str(), id.as_str()));
    rank_arrivals(scratch, ledger, who, (unit, limit), ("", exact), names, std::convert::identity)
}

trait ArrivalId {
    fn expand<'a>(&'a self, buffer: &'a mut String, prefix: &str) -> &'a str;
}

impl ArrivalId for &str {
    fn expand<'a>(&'a self, buffer: &'a mut String, prefix: &str) -> &'a str {
        lookup_id(buffer, prefix, self)
    }
}

impl ArrivalId for (u32, usize) {
    fn expand<'a>(&'a self, buffer: &'a mut String, prefix: &str) -> &'a str {
        buffer.truncate(prefix.len());
        push_job_number(buffer, self.0, self.1);
        buffer
    }
}

fn rank_arrivals<'s, K: Ord, I: ArrivalId + 's>(
    scratch: &'s mut Vec<ArrivalRow<K>>,
    ledger: &deals::Ledger,
    who: &str,
    terms: (u64, usize),
    query: (&'s str, bool),
    added: impl IntoIterator<Item = (K, I)>,
    resolve: impl Fn(K) -> I + 's,
) -> impl ExactSizeIterator<Item = (ReuseOrder, u64)> + 's {
    use std::cmp::Reverse;
    let (prefix, exact) = query;
    let (unit, limit) = terms;
    let mut best = std::collections::BinaryHeap::from(std::mem::take(scratch));
    let mut buffer = prefix.to_owned();
    let mut sources = ledger.paid_sources(who);
    for (key, id) in added {
        let Some(c) = available_offer(ledger, id.expand(&mut buffer, prefix), who) else { continue };
        let earned = c.reward.split_fee().1.earned;
        if earned <= unit || c.proof.is_empty() || (exact && !c.proof.starts_with("sha256-")) {
            continue;
        }
        if best.len() == limit && best.peek().is_some_and(|Reverse((e, g, _, _, _))| (earned, c.amount) <= (*e, *g)) {
            continue;
        }
        let Some(source) = sources.lookup(c.proof).cloned() else { continue };
        let row = Reverse((earned, c.amount, Reverse(key), source, !c.by.is_empty()));
        if best.len() == limit {
            *best.peek_mut().unwrap() = row;
        } else {
            best.push(row);
        }
    }
    *scratch = best.into_vec();
    scratch.sort_unstable();
    scratch.drain(..).map(move |Reverse((earned, amount, Reverse(key), src, assigned))| {
        ((src, resolve(key).expand(&mut buffer, prefix).into(), earned, assigned), amount)
    })
}

fn reuse_summary(
    day: u64,
    who: &str,
    unit_cost: u64,
    scanned: usize,
    orders: impl ExactSizeIterator<Item = (lines::Name, lines::Name, u64, bool)>,
) -> Value {
    use std::cmp::Reverse;
    let matched = orders.len();
    let mut total = 0u64;
    let mut batches = std::collections::BTreeMap::new();
    for (source, id, earned, assigned) in orders {
        let (ids, sum, count) = batches.entry(source).or_insert_with(|| (Vec::new(), 0u64, 0usize));
        ids.push(id);
        *sum += earned;
        *count += usize::from(assigned);
        total += earned;
    }
    let mut items: Vec<_> = batches
        .into_iter()
        .map(|(source, (ids, earned, assigned))| {
            let margin = earned - unit_cost * ids.len() as u64;
            json!({"source":source,"ids":ids,"assigned":assigned,"earned":earned,"margin":margin})
        })
        .collect();
    items.sort_by_key(|b| Reverse(b["margin"].as_u64()));
    let mut result = json!({"who":who,"day":day,"scanned":scanned,"matched":matched,
        "unit_cost":unit_cost,"earned":total,"margin":total-unit_cost*matched as u64});
    result["items"] = Value::Array(items);
    result
}

fn reuse_plan(ledger: &deals::Ledger, who: &str, from: &str, minimum: u64) -> Result<Value, String> {
    #[derive(serde::Serialize)]
    struct Batch {
        source: lines::Name,
        ids: Vec<lines::Name>,
        assigned: usize,
        earned: u64,
    }
    let mut groups = std::collections::BTreeMap::new();
    let mut jobs = ledger.proof_views(who, from);
    let (mut scanned, mut matched) = (0, 0);
    for (_, id, c) in jobs.by_ref().take(256) {
        scanned += 1;
        let earned = c.reward.split_fee().1.earned;
        if c.payer == who || earned < minimum {
            continue;
        }
        let batch = groups.entry(c.proof).or_insert_with_key(|proof| {
            ledger.paid_source(who, proof).map(|source| Batch { source, ids: Vec::new(), assigned: 0, earned: 0 })
        });
        if let Some(batch) = batch {
            batch.ids.push(id);
            batch.earned += earned;
            batch.assigned += usize::from(!c.by.is_empty());
            matched += 1;
            if matched == 64 {
                break;
            }
        }
    }
    let mut items = groups.into_values().flatten().collect::<Vec<_>>();
    items.sort_by_key(|b| std::cmp::Reverse(b.earned));
    let next = jobs.next().map(|(place, ..)| place);
    Ok(json!({"day":ledger.day,"who":who,"scanned":scanned,"matched":matched,"items":items,"next_cursor":next}))
}

fn id_parts(ids: &Value) -> (&str, Vec<&str>) {
    if let Some((prefix, text)) = compact_ids(ids) {
        (prefix, text.split(' ').collect())
    } else {
        ("", ids.as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect())
    }
}

fn compact_jobs(value: &Value) -> Option<(&str, JobIds<'_>)> {
    if let Some((prefix, text)) = compact_ids(value) {
        return Some((prefix, JobIds::Borrowed(Box::new(text.split(' ')))));
    }
    let (prefix, width, numbers) = job_range(value)?;
    Some(("", JobIds::Sequence { id: prefix.to_owned(), start: prefix.len(), width, numbers, present: None }))
}

const JOB_WORDS: usize = 1024;

enum JobIds<'a> {
    Borrowed(Box<dyn Iterator<Item = &'a str> + 'a>),
    Sequence { id: String, start: usize, width: usize, numbers: JobNumbers<'a>, present: Option<Box<[u64]>> },
}

impl JobIds<'_> {
    fn next(&mut self) -> Option<&str> {
        match self {
            Self::Borrowed(ids) => ids.next(),
            Self::Sequence { id, start, width, numbers, present } => {
                let n = match present {
                    Some(bits) => {
                        numbers.find(|&n| bits[(n as usize / 64) & (bits.len() - 1)] & (1 << (n % 64)) != 0)?
                    }
                    None => numbers.next()?,
                };
                id.truncate(*start);
                push_job_number(id, n, *width);
                Some(id)
            }
        }
    }
}

fn job_sequence(text: &str) -> Option<JobIds<'_>> {
    let first = text.split(' ').next()?;
    let mut width = first.bytes().rev().take(9).take_while(u8::is_ascii_digit).count();
    if width == 0 {
        return None;
    }
    let start = first.len() - width;
    let stem = &first[..start];
    let mut storage = [0u64; JOB_WORDS];
    let words = ((text.len() + 1) / (first.len() + 1)).div_ceil(8).next_power_of_two().min(JOB_WORDS);
    let seen = &mut storage[..words];
    let (mut low, mut high, mut count) = (u32::MAX, 0, 0);
    let mut padded = 0;
    for id in text.split(' ') {
        let digits = id.strip_prefix(stem)?;
        if !(1..=9).contains(&digits.len()) || !digits.as_bytes()[0].is_ascii_digit() {
            return None;
        }
        width = width.min(digits.len());
        if digits.starts_with('0') {
            padded = padded.max(digits.len());
        }
        if padded > width {
            return None;
        }
        let n = digits.parse::<u32>().ok()?;
        let word = &mut seen[(n as usize / 64) & (words - 1)];
        let bit = 1 << (n % 64);
        if *word & bit != 0 {
            return None;
        }
        *word |= bit;
        low = low.min(n);
        high = high.max(n);
        count += 1;
    }
    let span = high - low + 1;
    if span as usize > words * 64 || span > count * 8 {
        return None;
    }
    let present = (span != count).then(|| Box::<[u64]>::from(&*seen));
    Some(JobIds::Sequence {
        id: first.into(),
        start,
        width,
        numbers: JobNumbers::Range((low..high + 1).step_by(1)),
        present,
    })
}

fn ordered_slices<'a, T: Copy + 'a>(
    text: &'a str,
    mut positions: Vec<T>,
    span: impl Fn(T) -> std::ops::Range<usize> + 'a,
) -> Result<JobIds<'a>, String> {
    let key = |i| &text.as_bytes()[span(i)];
    positions.sort_unstable_by(|&a, &b| key(a).cmp(key(b)));
    if positions.windows(2).any(|pair| key(pair[0]) == key(pair[1])) {
        return Err("Duplicate job ID".into());
    }
    Ok(JobIds::Borrowed(Box::new(positions.into_iter().map(move |i| &text[span(i)]))))
}

fn distinct_job_ids(value: &Value) -> Result<(&str, JobIds<'_>), String> {
    if value.get("first").is_some() {
        return compact_jobs(value).ok_or_else(|| "Invalid job range".into());
    }
    if let Some((prefix, text)) = compact_ids(value) {
        let ids = text.split(' ');
        if ids.clone().is_sorted_by(|a, b| a < b) {
            return Ok((prefix, JobIds::Borrowed(Box::new(ids))));
        }
        if ids.clone().is_sorted_by(|a, b| a > b) {
            return Ok((prefix, JobIds::Borrowed(Box::new(ids.rev()))));
        }
        if text.len() >= 1024
            && let Some(sequence) = job_sequence(text)
        {
            return Ok((prefix, sequence));
        }
        let width = text.split(' ').next().unwrap().len();
        let stride = width + 1;
        let count = (text.len() + 1) / stride;
        if (256..=32768).contains(&count) && text.split(' ').all(|s| s.len() == width) {
            let sorted = ordered_slices(text, (0..count as u16).collect(), move |i| {
                let at = i as usize * stride;
                at..at + width
            })?;
            return Ok((prefix, sorted));
        }
        const LENGTH_BITS: u32 = 12;
        const LENGTH_MASK: u32 = (1 << LENGTH_BITS) - 1;
        if (1024..=1 << (u32::BITS - LENGTH_BITS)).contains(&text.len()) {
            let mut at = 0usize;
            let mut spans = Vec::new();
            for id in text.split(' ') {
                if id.len() > LENGTH_MASK as usize {
                    break;
                }
                spans.push(((at << LENGTH_BITS) | id.len()) as u32);
                at += id.len() + 1;
            }
            if at == text.len() + 1 {
                let sorted = ordered_slices(text, spans, |span| {
                    let start = (span >> LENGTH_BITS) as usize;
                    start..start + (span & LENGTH_MASK) as usize
                })?;
                return Ok((prefix, sorted));
            }
        }
    }
    let (prefix, mut ids) = id_parts(value);
    ids.sort_unstable();
    if ids.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("Duplicate job ID".into());
    }
    Ok((prefix, JobIds::Borrowed(Box::new(ids.into_iter()))))
}

#[derive(Default)]
struct AssignedPayout<'a>(std::collections::BTreeMap<&'a str, u64>);

impl<'a> AssignedPayout<'a> {
    fn add(&mut self, payer: &'a str, assigned: bool, earned: u64) {
        if assigned {
            *self.0.entry(payer).or_default() += earned;
        }
    }

    fn without_largest(&self) -> u64 {
        self.0.values().sum::<u64>() - self.0.values().max().copied().unwrap_or(0)
    }
}

fn available_offer<'a>(ledger: &'a deals::Ledger, id: &str, who: &str) -> Option<deals::ClaimView<'a>> {
    ledger
        .active_claim(id)
        .filter(|c| c.phase == deals::Phase::Offered && c.payer != who && (c.by.is_empty() || c.by == who))
}

fn proof_job<'a>(ledger: &'a deals::Ledger, id: &str, who: &str) -> Result<deals::ClaimView<'a>, String> {
    let c = available_offer(ledger, id, who)
        .ok_or_else(|| if ledger.has(id) { "Job unavailable to this maker" } else { "unknown job" })?;
    if c.proof.is_empty() {
        return Err(format!("{id} has no hash, so people have to judge it"));
    }
    Ok(c)
}

#[derive(PartialEq)]
enum RetainedIds {
    Names(Vec<lines::Name>),
    Range { first: u32, step: u32, count: usize, width: usize },
    Numbers { values: Box<[u32]>, width: usize },
}

impl Default for RetainedIds {
    fn default() -> Self {
        Self::Names(Vec::new())
    }
}

impl RetainedIds {
    fn len(&self) -> usize {
        match self {
            Self::Names(ids) => ids.len(),
            Self::Range { count, .. } => *count,
            Self::Numbers { values, .. } => values.len(),
        }
    }

    fn get<'a>(&'a self, prefix: &'a str, i: usize) -> RetainedId<'a> {
        match self {
            Self::Names(ids) => RetainedId::Name(prefix, &ids[i]),
            Self::Range { first, step, width, .. } => RetainedId::Number(prefix, first + step * i as u32, *width),
            Self::Numbers { values, width } => RetainedId::Number(prefix, values[i], *width),
        }
    }

    fn decimal_key(n: u32, width: usize) -> (u32, usize) {
        let len = width.max(n.max(1).ilog10() as usize + 1);
        (n * 10u32.pow((9 - len) as u32), len)
    }

    fn position(&self, suffix: &str) -> Option<usize> {
        let number = |width: usize| {
            if !(width..=9).contains(&suffix.len())
                || suffix.starts_with('+')
                || (suffix.len() > width && suffix.starts_with('0'))
            {
                return None;
            }
            suffix.parse::<u32>().ok()
        };
        match self {
            Self::Names(ids) => ids.binary_search_by(|id| id.as_str().cmp(suffix)).ok(),
            Self::Range { first, step, count, width } => {
                let offset = number(*width)?.checked_sub(*first)?;
                if offset == 0 {
                    return Some(0);
                }
                let i = offset.checked_div(*step)? as usize;
                (i < *count && offset.is_multiple_of(*step)).then_some(i)
            }
            Self::Numbers { values, width } => {
                let key = |&n: &u32| Self::decimal_key(n, *width);
                values.binary_search_by_key(&key(&number(*width)?), key).ok()
            }
        }
    }

    fn numbers(first: &str, step: i64, ranks: Vec<usize>) -> Self {
        let width = first.len();
        let start = first.parse::<i64>().unwrap();
        let number = |i: usize| u32::try_from(start + step * i as i64).unwrap();
        let low = number(ranks[0]);
        let high = number(*ranks.last().unwrap());
        if Self::decimal_key(low, width).1 != Self::decimal_key(high, width).1 {
            let mut values: Box<[u32]> = ranks.into_iter().map(number).collect();
            values.sort_unstable_by_key(|&n| Self::decimal_key(n, width));
            return Self::Numbers { values, width };
        }
        let stride = ranks.get(1).map_or(0, |&i| number(i) - low);
        if ranks.windows(2).all(|w| number(w[1]) - number(w[0]) == stride) {
            Self::Range { first: low, step: stride, count: ranks.len(), width }
        } else {
            Self::Numbers { values: ranks.into_iter().map(number).collect(), width }
        }
    }
}

#[derive(Default)]
struct Arrivals {
    curve: Option<Box<RewardCurve>>,
    token: String,
    prefix: String,
    ids: Rc<RetainedIds>,
    revision: String,
    phases: Option<deals::PhaseMarker>,
    marker: Option<deals::ExactMarker>,
    ranked: Rc<[u16]>,
    paid: usize,
    sequential: Option<bool>,
}

enum RetainedId<'a> {
    Name(&'a str, &'a lines::Name),
    Number(&'a str, u32, usize),
}

impl<'a> RetainedId<'a> {
    fn resolve(self, buffer: &'a mut lines::Name) -> &'a lines::Name {
        buffer.clear();
        match self {
            Self::Name("", suffix) => return suffix,
            Self::Name(prefix, suffix) => {
                buffer.push_str(prefix);
                buffer.push_str(suffix);
            }
            Self::Number(prefix, n, width) => {
                buffer.push_str(prefix);
                push_job_number(buffer, n, width);
            }
        }
        buffer
    }
}

impl Arrivals {
    fn watched(group: deals::PhaseIds, token: String) -> Self {
        let (prefix, ids) = match group {
            deals::PhaseIds::Names { mut prefix, mut tails } => {
                if tails.first().is_some_and(String::is_empty)
                    && let Some(last) = prefix.pop()
                {
                    for tail in &mut tails {
                        tail.insert(0, last);
                    }
                }
                (prefix, RetainedIds::Names(tails.into_iter().map(lines::Name::from).collect()))
            }
            deals::PhaseIds::Numbers { prefix, first, step, ranks } => {
                (prefix, RetainedIds::numbers(&first, step, ranks))
            }
        };
        Self { token, prefix, ids: Rc::new(ids), ..Self::default() }
    }

    fn share_rank(&mut self, peers: (&[Session], &[Session]), revision: &str, marker: &deals::ExactMarker) {
        if self.revision == revision || self.marker.as_ref() == Some(marker) {
            return;
        }
        if let Some(other) = peers.0.iter().chain(peers.1).filter_map(|s| s.retained.as_deref()).find(|r| {
            r.paid == 0
                && r.token == self.token
                && r.revision == revision
                && r.marker.as_ref() == Some(marker)
                && r.prefix == self.prefix
                && r.ids == self.ids
        }) {
            self.ids = other.ids.clone();
            self.ranked = other.ranked.clone();
            self.sequential = other.sequential;
            self.paid = 0;
            self.marker = Some(marker.clone());
        }
    }

    fn outside_only(&self, ledger: &deals::Ledger) -> bool {
        let (Some(marker), Some(phases)) = (&self.marker, &self.phases) else { return false };
        ledger.exact_changes_since(marker).is_some()
            && ledger.phase_ids_since(phases).is_some_and(|ids| {
                ids.iter().all(|id| id.strip_prefix(&self.prefix).and_then(|s| self.ids.position(s)).is_none())
            })
    }

    fn rank(&mut self, ledger: &deals::Ledger, revision: &str, who: &str) -> impl Iterator<Item = RetainedId<'_>> {
        let full_key = |net: u32, gross: u32, i: u16| ((!net).to_be_bytes(), (!gross).to_be_bytes(), i);
        let marker = ledger.exact_marker(who);
        if self.revision != revision && self.marker.as_ref() != Some(&marker) && !self.outside_only(ledger) {
            watching::searched(watching::Search::Watched);
            let mut small = Vec::<u32>::new();
            let mut wide = Vec::new();
            let mut sources = ledger.paid_sources(who);
            let mut consider = |i: usize, id: &str| {
                watching::searched(watching::Search::Job);
                let Some(c) = available_offer(ledger, id, who) else { return };
                let earned = c.reward.split_fee().1.earned;
                if earned == 0 || !c.proof.starts_with("sha256-") {
                    return;
                }
                if sources.lookup(c.proof).is_none() {
                    return;
                }
                let i = u16::try_from(i).unwrap();
                if let (Ok(net), Ok(gross)) = (u8::try_from(earned), u8::try_from(c.amount)) {
                    let [hi, lo] = i.to_be_bytes();
                    small.push(u32::from_be_bytes([!net, !gross, hi, lo]));
                } else {
                    wide.push(full_key(u32::try_from(earned).unwrap(), u32::try_from(c.amount).unwrap(), i));
                }
            };
            let count = self.ids.len();
            if count < 4096
                || ledger
                    .visit_proof_ids_below(who, count / 8, |id| {
                        if let Some(i) = id.strip_prefix(&self.prefix).and_then(|s| self.ids.position(s)) {
                            consider(i, id);
                        }
                    })
                    .is_none()
            {
                let mut buffer = lines::Name::default();
                for i in 0..count {
                    consider(i, self.ids.get(&self.prefix, i).resolve(&mut buffer));
                }
            }
            fn store(set: &mut Arrivals, positions: impl ExactSizeIterator<Item = u16> + Clone) {
                set.sequential = None;
                if positions.len() == set.ids.len() {
                    let reverse = positions.clone().next().is_some_and(|i| i != 0);
                    if positions
                        .clone()
                        .enumerate()
                        .all(|(i, k)| usize::from(k) == if reverse { positions.len() - 1 - i } else { i })
                    {
                        set.sequential = Some(reverse);
                    }
                }
                set.ranked = if set.sequential.is_some() { Rc::default() } else { positions.collect() };
            }
            small.sort_unstable();
            wide.sort_unstable();
            if wide.is_empty() {
                store(self, small.iter().map(|&k| k as u16));
            } else if small.is_empty() {
                store(self, wide.iter().map(|k| k.2));
            } else {
                let len = small.len() + wide.len();
                let mut compact = small
                    .iter()
                    .map(|key| {
                        let [e, a, hi, lo] = key.to_be_bytes();
                        full_key(u32::from(!e), u32::from(!a), u16::from_be_bytes([hi, lo]))
                    })
                    .peekable();
                let mut full = wide.iter().copied().peekable();
                store(
                    self,
                    (0..len).map(move |_| match (compact.peek(), full.peek()) {
                        (Some(x), Some(y)) if x < y => compact.next().unwrap().2,
                        (_, Some(_)) => full.next().unwrap().2,
                        _ => compact.next().unwrap().2,
                    }),
                );
            }
            self.paid = 0;
        }
        if self.ids.len() >= 256 && (self.phases.is_none() || self.marker.as_ref() != Some(&marker)) {
            self.phases = Some(ledger.phase_marker());
        }
        self.marker = Some(marker);
        if self.revision != revision {
            revision.clone_into(&mut self.revision);
        }
        let len = if self.sequential.is_some() { self.ids.len() } else { self.ranked.len() };
        let set = &*self;
        (set.paid..len).map(move |pos| {
            let index = match set.sequential {
                Some(false) => pos,
                Some(true) => len - 1 - pos,
                None => usize::from(set.ranked[pos]),
            };
            set.ids.get(&set.prefix, index)
        })
    }
}

type ExactRow = (lines::Name, lines::Name, u64, u64, usize);

enum ExactOrder<'a> {
    Retained(RetainedId<'a>),
    Ranked(ExactRow),
}

impl ExactOrder<'_> {
    fn candidate(((source, id, reward, _), amount): (ReuseOrder, u64)) -> Self {
        Self::Ranked((source, id, reward, amount, 0))
    }
}

struct RetainedBatch {
    unit: u64,
    minimum: u64,
    limit: std::num::NonZeroU16,
    budget: Option<std::num::NonZeroU32>,
}

struct Settlement {
    before: deals::Purse,
    fees: u64,
    count: usize,
    gross: u64,
    fee: u64,
    earned: u64,
}

impl Settlement {
    fn review(ledger: &deals::Ledger, who: &str, totals: &BatchTotals) -> Option<Box<Self>> {
        (totals.count >= 256).then(|| {
            Box::new(Self {
                before: ledger.purse(&deals::Place::Person(who.into())),
                fees: ledger.fees.sum(),
                count: totals.count,
                gross: totals.gross,
                fee: totals.fee,
                earned: totals.earned,
            })
        })
    }

    fn delta(&self, (before, fees): (deals::Purse, u64), (after, total): (deals::Purse, u64)) -> Option<Earnings> {
        let earned = after.earned.checked_sub(before.earned)?;
        let free = after.free.checked_sub(before.free)?;
        let fee = total.checked_sub(fees)?;
        let gross = earned.checked_add(free)?.checked_add(fee)?;
        ((gross, fee, earned) == (self.gross, self.fee, self.earned)).then_some(Earnings { gross, earned, free })
    }

    fn receipt(&self, ledger: &deals::Ledger, who: &str, cost: i64) -> Option<Value> {
        let after = ledger.purse(&deals::Place::Person(who.into()));
        let amounts = self.delta((self.before, self.fees), (after, ledger.fees.sum()))?;
        let mut result = amounts.totals(who, ledger.day, cost);
        result["count"] = json!(self.count);
        result["counts"] = json!({"paid":self.count});
        Some(result)
    }
}

struct Prepared {
    count: u16,
    groupable: bool,
    group: Option<Rc<GroupTicket>>,
    settlement: Option<Box<Settlement>>,
    retained: Option<RetainedBatch>,
    cost: i64,
    ticket: Box<str>,
    revision: String,
    events: Rc<BatchEvents>,
    end: usize,
    summary: Option<Rc<BatchSummary>>,
}

impl Prepared {
    fn release_range_text(&mut self) {
        if let Some(events) = Rc::get_mut(&mut self.events)
            && events.range.is_some()
        {
            events.text = String::new();
        }
    }
}

#[derive(PartialEq)]
struct RangeEvents {
    review: Option<RangeReview>,
    ids: Value,
    source: String,
}

struct BatchEvents {
    text: String,
    range: Option<Box<RangeEvents>>,
    hash: String,
    prefixes: Option<Box<PrefixIndex>>,
}

struct PrefixRun {
    count: usize,
    scanned: usize,
    end: usize,
    width: usize,
    amount: u64,
    gross: u64,
    fee: u64,
}

struct PrefixIndex {
    revision: String,
    runs: Vec<PrefixRun>,
    hashes: std::cell::OnceCell<Vec<sha2::Sha256>>,
}

impl PrefixIndex {
    fn new(revision: &str) -> Self {
        Self { revision: revision.to_owned(), runs: Vec::new(), hashes: Default::default() }
    }

    fn record(&mut self, i: usize, scanned: usize, amount: u64, earned: u64, width: usize) {
        let last = self.runs.last();
        let charge = deals::fee(amount);
        if last.map_or(0, |r| r.count) != i || earned != amount - charge {
            return;
        }
        let end = last.map_or(0, |r| r.end) + width;
        let gross = last.map_or(0, |r| r.gross) + amount;
        let fee = last.map_or(0, |r| r.fee) + charge;
        let row = PrefixRun { count: i + 1, scanned, end, width, amount, gross, fee };
        if let Some(r) = self.runs.last_mut()
            && r.scanned + 1 == scanned
            && r.width == width
            && r.amount == amount
        {
            *r = row;
        } else if self.runs.len() < 256 {
            self.runs.push(row);
        }
    }
}

impl BatchEvents {
    const BLOCK: usize = 16384;

    fn materialize(&self, end: usize, who: &str) -> Result<Cow<'_, str>, String> {
        let Some(range) = &self.range else { return Ok(Cow::Borrowed(&self.text[..end])) };
        let mismatch = "preview_expired: stored range does not match the reviewed events";
        let (prefix, width, numbers) = job_range(&range.ids).ok_or(mismatch)?;
        let mut text = String::with_capacity(end);
        let head = format!("reuse {prefix}");
        let tail = format!(" {who} {}\n", range.source);
        for n in numbers {
            text.push_str(&head);
            push_job_number(&mut text, n, width);
            text.push_str(&tail);
        }
        if text.len() != end || deals::hash(text.as_bytes()) != self.hash {
            return Err(mismatch.into());
        }
        Ok(Cow::Owned(text))
    }

    fn digest(&self, end: usize) -> Cow<'_, str> {
        use sha2::{Digest, Sha256};
        if end == self.text.len() {
            return Cow::Borrowed(&self.hash);
        }
        let blocks = end / Self::BLOCK;
        let mut hash = if blocks == 0 {
            Sha256::new()
        } else {
            let index = self.prefixes.as_ref().unwrap();
            let hashes = index.hashes.get_or_init(|| {
                let mut hash = Sha256::new();
                self.text.as_bytes()[..index.runs.last().unwrap().end]
                    .as_chunks::<{ Self::BLOCK }>()
                    .0
                    .iter()
                    .map(|block| {
                        hash.update(block);
                        hash.clone()
                    })
                    .collect()
            });
            hashes[blocks - 1].clone()
        };
        hash.update(&self.text.as_bytes()[blocks * Self::BLOCK..end]);
        Cow::Owned(lines::to_hex(&hash.finalize()))
    }
}

impl BatchEvents {
    fn ahead(
        ledger: &deals::Ledger,
        who: &str,
        revision: &str,
        unit: u64,
        limit: usize,
        budget: Option<usize>,
    ) -> Option<Self> {
        use std::fmt::Write;
        let cap = (limit + limit.min(256)).min(32768);
        watching::searched(watching::Search::Market);
        let (scanned, orders) = ledger.exact_matches(who, unit, cap);
        if orders.len() <= limit || scanned > orders.len() * 4 {
            return None;
        }
        let mut text = String::new();
        let total = orders.len();
        let mut index = PrefixIndex::new(revision);
        for (i, deals::ExactMatch { source, id, earned, amount, scanned }) in orders.enumerate() {
            let width = "reuse   \n".len() + id.len() + who.len() + source.len();
            if text.len() + width > budget.unwrap_or(LIMIT).min(LIMIT) {
                if i <= limit {
                    return None;
                }
                break;
            }
            index.record(i, scanned, amount, earned, width);
            reserve_record(&mut text, width, i, total);
            writeln!(text, "reuse {id} {who} {source}").unwrap();
        }
        Some(Self { hash: deals::hash(text.as_bytes()), text, range: None, prefixes: Some(Box::new(index)) })
    }

    fn prefix(
        &self,
        revision: &str,
        limit: usize,
        budget: Option<usize>,
        (unit, minimum): (u64, u64),
    ) -> Option<(Rc<BatchSummary>, usize)> {
        let index = self.prefixes.as_ref()?;
        if index.revision != revision {
            return None;
        }
        let run = index.runs.get(index.runs.partition_point(|r| r.count < limit))?;
        let charge = deals::fee(run.amount);
        let last_reward = run.amount - charge;
        if unit >= last_reward {
            return None;
        }
        let tail = run.count - limit;
        let end = run.end - tail * run.width;
        if end == self.text.len() {
            return None;
        }
        let gross = run.gross - tail as u64 * run.amount;
        let fee = run.fee - tail as u64 * charge;
        let totals = BatchTotals {
            count: limit,
            scanned: run.scanned - tail + 1,
            gross,
            fee,
            earned: gross - fee,
            event_bytes: budget.map(|_| end),
            next_event_bytes: None,
        };
        Some((
            Rc::new(BatchSummary {
                totals,
                revision: revision.to_owned(),
                limit,
                budget,
                policy: None,
                unit,
                minimum,
                last_reward,
            }),
            end,
        ))
    }
}

#[derive(Clone, Copy, PartialEq)]
struct BatchTotals {
    count: usize,
    scanned: usize,
    gross: u64,
    fee: u64,
    earned: u64,
    event_bytes: Option<usize>,
    next_event_bytes: Option<usize>,
}

impl BatchTotals {
    fn render(
        &self,
        row: bool,
        who: &str,
        revision: &str,
        day: u64,
        unit: u64,
        minimum: u64,
    ) -> (Value, u64, u64, bool) {
        if !row {
            return self.preview(who, revision, day, unit, minimum);
        }
        let (cost, margin, eligible) = self.terms(unit, minimum);
        let amounts = Earnings { gross: self.gross, earned: self.earned, free: self.gross - self.fee - self.earned };
        let mut fields = Vec::with_capacity(Earnings::COLUMNS.len() + 7);
        fields.extend(amounts.amounts(cost as i64));
        (Value::Array(fields), cost, margin, eligible)
    }

    fn terms(&self, unit: u64, minimum: u64) -> (u64, u64, bool) {
        let cost = unit * self.count as u64;
        let margin = self.earned - cost;
        (cost, margin, self.count > 0 && margin >= minimum)
    }

    fn preview(&self, who: &str, revision: &str, day: u64, unit: u64, minimum: u64) -> (Value, u64, u64, bool) {
        let (cost, margin, eligible) = self.terms(unit, minimum);
        let net = self.gross - self.fee;
        let mut result = json!({"status":"preview","revision":revision,"who":who,"day":day,"scanned":self.scanned,
            "gross":self.gross,"fee":self.fee,"net":net,"earned":self.earned,
            "free":net-self.earned,"cost":cost,"margin":margin,"eligible":eligible});
        if let Some(bytes) = self.event_bytes {
            result["event_bytes"] = json!(bytes);
        }
        if let Some(bytes) = self.next_event_bytes {
            result["next_event_bytes"] = json!(bytes);
        }
        (result, cost, margin, eligible)
    }
}

struct BatchSummary {
    totals: BatchTotals,
    revision: String,
    limit: usize,
    budget: Option<usize>,
    policy: Option<(String, usize)>,
    unit: u64,
    minimum: u64,
    last_reward: u64,
}

impl BatchSummary {
    fn covers(&self, limit: usize, budget: Option<usize>) -> bool {
        self.budget == budget
            && (limit == self.limit
                || (self.policy.is_none()
                    && self.totals.next_event_bytes.is_none()
                    && self.totals.count < self.limit.min(limit)))
    }

    fn reprice(&self, unit: u64, minimum: u64, saved: Option<&SavedPolicy>) -> Option<Terms> {
        let count = self.totals.count as u64;
        let full = self.totals.count == self.limit;
        let Some(policy) = saved else {
            return (self.policy.is_none() && self.unit == unit || full && unit < self.last_reward)
                .then_some((0, unit, minimum));
        };
        if let Some((token, index)) = &self.policy
            && *token == policy.token
        {
            return Some((*index, self.unit, self.minimum));
        }
        if !full {
            return None;
        }
        for &terms @ (_, cost, floor) in &policy.choices {
            if cost >= self.last_reward {
                return None;
            }
            if self.totals.earned - count * cost >= floor {
                return Some(terms);
            }
        }
        Some(policy.choices[0])
    }

    fn render(&self, who: &str, day: u64, (index, unit, minimum): Terms, policy: bool) -> Value {
        let mut result = self.totals.preview(who, &self.revision, day, unit, minimum).0;
        result["count"] = json!(self.totals.count);
        if policy {
            result["policy_index"] = json!(index);
            result["unit_cost"] = json!(unit);
            result["min_margin"] = json!(minimum);
        }
        result
    }
}

fn exact_ticket(revision: &str, unit: u64, minimum: u64, hash: &str, session: &Session, groupable: bool) -> String {
    use std::fmt::Write;
    let mut binding = format!("{revision} {unit} {minimum} {hash}");
    if let Some(slot) = session.slot {
        use sha2::Digest;
        static ROUTER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let router = ROUTER.get_or_init(|| lines::to_hex(&ticket_hash(b"wtn router v1").finalize()));
        write!(binding, " session {router} {slot} {}", session.epoch).unwrap();
    }
    if groupable {
        binding.push_str(" groupable");
    }
    deals::hash(binding.as_bytes())
}

fn keep_arrivals(slot: &mut Option<Box<Arrivals>>, arrivals: Arrivals) -> &mut Arrivals {
    let set = slot.get_or_insert_with(Box::default);
    **set = arrivals;
    set
}

fn retained_set<'a>(retained: &'a mut Option<Box<Arrivals>>, token: &str) -> Result<&'a mut Arrivals, String> {
    retained
        .as_deref_mut()
        .filter(|set| set.token == token)
        .ok_or_else(|| "arrivals_expired: reconcile outstanding offers before restarting the watch".into())
}

struct RewardCurve {
    marker: deals::ExactMarker,
    floor: u64,
    limit: usize,
    totals: Vec<u64>,
}

impl RewardCurve {
    fn new(marker: deals::ExactMarker, floor: u64, limit: usize, mut totals: Vec<u64>) -> Self {
        let mut sum = 0;
        for reward in &mut totals {
            sum += *reward;
            *reward = sum;
        }
        Self { marker, floor, limit, totals }
    }

    fn insert(&mut self, earned: u64) {
        if earned <= self.floor {
            return;
        }
        let (position, sum) = profitable_prefix(&self.totals, earned);
        if position == self.limit {
            return;
        }
        if self.totals.len() == self.limit {
            self.totals.pop();
        }
        for total in &mut self.totals[position..] {
            *total += earned;
        }
        self.totals.insert(position, sum + earned);
    }

    fn remove(&mut self, earned: u64) {
        let (position, sum) = profitable_prefix(&self.totals, earned);
        if self.totals.get(position) != Some(&(sum + earned)) {
            return;
        }
        if self.totals.len() == self.limit {
            let last = self.totals[self.limit - 1];
            let previous = if self.limit == 1 { 0 } else { self.totals[self.limit - 2] };
            self.floor = self.floor.max(last - previous);
        }
        self.totals.remove(position);
        for total in &mut self.totals[position..] {
            *total -= earned;
        }
    }

    fn covers(&self, floor: u64, limit: usize) -> bool {
        limit <= self.totals.len() || (self.totals.len() < self.limit && floor >= self.floor)
    }
}

#[derive(Default)]
struct MarketCurves {
    misses: u8,
    revision: String,
    rows: Vec<(Box<str>, RewardCurve)>,
}

impl MarketCurves {
    fn get(&mut self, ledger: &deals::Ledger, revision: &str, who: &str, floor: u64, limit: usize) -> &RewardCurve {
        let same = self.revision == revision;
        let pos = self.rows.iter().position(|(name, _)| name.as_ref() == who);
        if same
            && let Some(i) = pos
            && self.rows[i].1.covers(floor, limit)
        {
            return &self.rows[i].1;
        }
        let old = pos.map(|i| self.rows.remove(i));
        if !same {
            self.rows.clear();
            self.misses = 0;
            revision.clone_into(&mut self.revision);
        } else if self.rows.len() == 8 {
            self.misses = (self.misses + 1) % 4;
            self.rows.remove(if self.misses == 0 { 0 } else { 7 });
        }
        let (name, mut prior) = old.map_or_else(|| (who.into(), None), |(name, c)| (name, Some(c)));
        let marker = ledger.exact_marker(who);
        let mut search_limit = limit;
        if let Some(curve) = prior.as_mut()
            && curve.marker != marker
            && let Some(changes) = ledger.exact_changes_since(&curve.marker)
        {
            let covered = curve.covers(floor, limit);
            for change in changes {
                match change {
                    deals::ExactChange::Added(v) => curve.insert(u64::from(v)),
                    deals::ExactChange::Removed(v) => curve.remove(u64::from(v)),
                }
            }
            if covered && !curve.covers(floor, limit) {
                search_limit += 16;
            }
            curve.marker = marker.clone();
        }
        let prior = prior.filter(|c| same || c.marker == marker);
        let bounds = prior.as_ref().map(|c| (c.floor, c.limit));
        let curve = if let Some(c) = prior.filter(|c| c.covers(floor, limit)) {
            c
        } else {
            let (low, n) = bounds.map_or((floor, search_limit), |(f, n)| (floor.min(f), search_limit.max(n)));
            RewardCurve::new(marker, low, n, ledger.exact_rewards(who, low, n).collect())
        };
        self.rows.push((name, curve));
        &self.rows.last().unwrap().1
    }
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum Payload {
    Plain(Value),
    Columns(Box<Ceilings>),
    Repeated(RepeatedPhases),
    Positions(Box<PositionPage>),
    Quotes {
        items: OrderedQuotes,
        #[serde(flatten)]
        fields: Value,
    },
    CompactQuotes {
        items: Vec<QuoteRow>,
        positions: Vec<u8>,
        #[serde(flatten)]
        fields: Value,
    },
}

struct RepeatedPhases(Value, usize);

impl serde::Serialize for RepeatedPhases {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        struct Rows<'a>(&'a [Value], usize);
        impl serde::Serialize for Rows<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_seq(std::iter::repeat_n(self.0, self.1).flatten())
            }
        }
        let fields = self.0.as_object().unwrap();
        let mut map = serializer.serialize_map(Some(fields.len()))?;
        for (key, value) in fields {
            if key == "phases" {
                map.serialize_entry(key, &Rows(value.as_array().unwrap(), self.1))?;
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

#[derive(serde::Serialize)]
struct Ceilings {
    count: Vec<u16>,
    day: u64,
    earned: Vec<u64>,
    limit: Value,
    margin: Vec<u64>,
    max_unit_cost: Vec<Option<u64>>,
    min_margin: Value,
    revision: String,
    who: String,
}

fn reuse_costs(
    m: &mut Market,
    actor: Option<&str>,
    args: &mut Value,
    session: &mut Session,
    market: &mut MarketCurves,
) -> Result<Payload, String> {
    let costs = args["costs"].take();
    let who = args["who"].as_str().unwrap();
    lines::events::name(who, lines::events::LONG_NAME)?;
    let floor = costs.as_array().and_then(|list| list.iter().filter_map(Value::as_u64).min()).unwrap_or(0);
    let limits = args["limit"].as_array();
    let minima = args["min_margin"].as_array();
    let limit = limits
        .and_then(|xs| xs.iter().filter_map(Value::as_u64).max())
        .or_else(|| args["limit"].as_u64())
        .unwrap_or(10) as usize;
    let minimum = args["min_margin"].as_u64().unwrap_or(0);
    let (ledger, revision) = m.deals.read_versioned()?;
    let curve = if let Some(token) = args["resume"].as_str() {
        if actor != Some(who) {
            return Err("Use resume only for this session's maker".into());
        }
        let set = retained_set(&mut session.retained, token)?;
        let marker = ledger.exact_marker(who);
        if !set.curve.as_ref().is_some_and(|c| c.marker == marker && c.covers(floor, limit)) {
            let mut rewards = Vec::new();
            let mut buffer = lines::Name::default();
            for id in set.rank(ledger, &revision, who).take(limit) {
                let reward = proof_job(ledger, id.resolve(&mut buffer), who)?.reward.split_fee().1.earned;
                if reward <= floor {
                    break;
                }
                rewards.push(reward);
            }
            set.curve = Some(Box::new(RewardCurve::new(marker, floor, limit, rewards)));
        }
        set.curve.as_deref().unwrap()
    } else {
        market.get(ledger, &revision, who, floor, limit)
    };
    let totals = &curve.totals;
    let totals = &totals[..limit.min(totals.len())];
    if let Some(rows) = limits.or(minima) {
        let size = rows.len();
        let mut columns = Box::new(Ceilings {
            count: Vec::with_capacity(size),
            day: ledger.day,
            earned: Vec::with_capacity(size),
            limit: limit.into(),
            margin: Vec::with_capacity(size),
            max_unit_cost: Vec::with_capacity(size),
            min_margin: minimum.into(),
            revision,
            who: who.into(),
        });
        for i in 0..size {
            let n = limits.map_or(limit, |xs| xs[i].as_u64().unwrap() as usize);
            let min = minima.map_or(minimum, |xs| xs[i].as_u64().unwrap());
            let (cost, count, earned, margin) = ceiling_row(&totals[..n.min(totals.len())], min);
            columns.count.push(count);
            columns.earned.push(earned);
            columns.margin.push(margin);
            columns.max_unit_cost.push(cost);
        }
        if limits.is_some() {
            columns.limit = args["limit"].take();
        }
        if args["min_margin"].is_array() {
            columns.min_margin = args["min_margin"].take();
        }
        return Ok(Payload::Columns(columns));
    }
    let mut result = json!({"who":who,"revision":revision,"day":ledger.day,"limit":limit,"min_margin":minimum});
    if let Value::Array(costs) = costs {
        compare_costs(Some(&mut result), costs, totals, |_| minimum);
    } else if costs == "ceiling" {
        let (cost, count, earned, margin) = ceiling_row(totals, minimum);
        result["max_unit_cost"] = cost.into();
        result["count"] = count.into();
        result["earned"] = earned.into();
        result["margin"] = margin.into();
    } else {
        result["totals"] = json!(totals);
    }
    Ok(Payload::Plain(result))
}

fn ceiling_row(totals: &[u64], minimum: u64) -> (Option<u64>, u16, u64, u64) {
    match wtn::ceiling_prefix(totals, minimum) {
        Some((unit, count, earned)) => {
            (Some(unit), u16::try_from(count).unwrap(), earned, earned - unit * count as u64)
        }
        None => (None, 0, 0, 0),
    }
}

fn compare_costs(
    result: Option<&mut Value>,
    mut costs: Vec<Value>,
    totals: &[u64],
    minimum: impl Fn(usize) -> u64,
) -> (usize, u64, u64) {
    let capacity = if result.is_some() { costs.len() } else { 0 };
    let mut earned = Vec::with_capacity(capacity);
    let mut margins = Vec::with_capacity(capacity);
    let mut eligible = Vec::with_capacity(capacity);
    let mut best = (false, 0);
    let mut selected = (0, 0, 0);
    for (i, cost) in costs.iter_mut().enumerate() {
        let unit = cost.as_u64().unwrap();
        let (n, amount) = profitable_prefix(totals, unit);
        let margin = amount - unit * n as u64;
        let required = minimum(i);
        let score = (n > 0 && margin >= required, margin);
        if i == 0 || score > best {
            best = score;
            selected = (i, unit, required);
        }
        if result.is_some() {
            *cost = Value::from(n);
            earned.push(Value::from(amount));
            margins.push(Value::from(margin));
            eligible.push(Value::Bool(score.0));
        }
    }
    if let Some(out) = result {
        out["counts"] = Value::Array(costs);
        out["earned"] = Value::Array(earned);
        out["margins"] = Value::Array(margins);
        out["eligible"] = Value::Array(eligible);
    }
    selected
}

fn reserve_record(text: &mut String, bytes: usize, index: usize, total: usize) {
    if text.capacity() - text.len() < bytes {
        let average = (text.len() + bytes).div_ceil(index + 1);
        let remaining = average * (total - index);
        text.reserve_exact(bytes.max(remaining.min(text.capacity())));
    }
}

#[derive(Default)]
struct PolicyPrefix {
    ranked: Vec<ExactRow>,
    totals: Vec<u64>,
    winner: Option<Terms>,
}

impl PolicyPrefix {
    fn accept(&mut self, reward: u64, width: usize, remaining: &mut usize, target: Option<Terms>) -> bool {
        let Some(left) = remaining.checked_sub(width) else { return false };
        *remaining = left;
        let earned = self.totals.last().copied().unwrap_or(0) + reward;
        if let Some((_, floor, minimum)) = target
            && earned - (self.totals.len() + 1) as u64 * floor >= minimum
        {
            self.winner = target;
            return false;
        }
        self.totals.push(earned);
        true
    }

    fn market(orders: &deals::ExactMatches, who: &str, budget: Option<usize>, target: Option<Terms>) -> Self {
        let mut prefix = Self::default();
        let mut remaining = budget.unwrap_or(usize::MAX);
        for (reward, names) in orders.prices() {
            if !prefix.accept(reward, "reuse   \n".len() + who.len() + names, &mut remaining, target) {
                break;
            }
        }
        prefix
    }
}

fn policy_orders<'a>(
    orders: impl Iterator<Item = ExactOrder<'a>>,
    ledger: &deals::Ledger,
    who: &str,
    floor: u64,
    budget: Option<usize>,
    target: Option<Terms>,
) -> Result<PolicyPrefix, String> {
    let mut sources = ledger.paid_sources(who);
    let mut prefix = PolicyPrefix::default();
    let mut remaining = budget.unwrap_or(usize::MAX);
    let mut buffer = lines::Name::default();
    for order in orders {
        let row = match order {
            ExactOrder::Ranked(row) => row,
            ExactOrder::Retained(key) => {
                let id = key.resolve(&mut buffer);
                let claim = proof_job(ledger, id, who)?;
                let reward = claim.reward.split_fee().1.earned;
                if reward <= floor {
                    break;
                }
                let source = sources.lookup(claim.proof).cloned().ok_or("Retained proof unavailable")?;
                (source, id.clone(), reward, claim.amount, 0)
            }
        };
        let width = "reuse   \n".len() + row.1.len() + who.len() + row.0.len();
        let reward = row.2;
        prefix.ranked.push(row);
        if !prefix.accept(reward, width, &mut remaining, target) {
            break;
        }
    }
    Ok(prefix)
}

type Terms = (usize, u64, u64);
struct SavedPolicy {
    token: String,
    first: Terms,
    choices: Box<[Terms]>,
}

impl SavedPolicy {
    fn compile(args: &Value) -> Self {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"wtn exact policy v1");
        let mut choices: Vec<_> = args["unit_cost"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, cost)| {
                let unit = cost.as_u64().unwrap();
                let minimum = args["min_margin"][i].as_u64().unwrap();
                hash.update(unit.to_be_bytes());
                hash.update(minimum.to_be_bytes());
                (i, unit, minimum)
            })
            .collect();
        let first = choices[0];
        choices.sort_unstable_by_key(|&(i, unit, _)| (unit, i));
        let mut low = u64::MAX;
        choices.retain(|&(_, _, minimum)| {
            if minimum >= low {
                return false;
            }
            low = minimum;
            true
        });
        Self { token: lines::to_hex(&hash.finalize()), first, choices: choices.into_boxed_slice() }
    }

    fn select(&self, totals: &[u64]) -> Terms {
        if totals.is_empty() {
            return self.first;
        }
        for &terms @ (_, unit, minimum) in &self.choices {
            let (n, amount) = profitable_prefix(totals, unit);
            if n == 0 {
                break;
            }
            if amount - n as u64 * unit >= minimum {
                return terms;
            }
        }
        self.choices[0]
    }
}

fn reuse_exact(
    m: &mut Market,
    who: &str,
    args: &mut Value,
    session: &mut Session,
    peers: (&[Session], &[Session]),
) -> Result<Value, String> {
    exact_plan(ExactView::Single(m), who, args, session, peers)
}

enum ExactView<'a> {
    Single(&'a mut Market),
    Shared {
        ledger: &'a deals::Ledger,
        revision: &'a str,
        compact: bool,
        review: Option<(&'a Rc<str>, usize)>,
        ranking: &'a mut Vec<ArrivalRow<usize>>,
        active: Option<&'a [u32]>,
    },
}

fn exact_plan(
    mut view: ExactView<'_>,
    who: &str,
    args: &mut Value,
    session: &mut Session,
    peers: (&[Session], &[Session]),
) -> Result<Value, String> {
    let grouped = matches!(view, ExactView::Shared { .. });
    let review = match &view {
        ExactView::Shared { review, .. } => *review,
        _ => None,
    };
    let group_ranges = review.is_some();
    let active = match &view {
        ExactView::Shared { active, .. } => *active,
        _ => None,
    };
    let row = matches!(view, ExactView::Shared { compact: true, .. });
    let prepare = grouped || args["prepare"] == true;
    let groupable = grouped || args["groupable"] == true;
    if groupable && (session.slot.is_none() || !prepare) {
        return Err("groupable requires --sessions and prepare:true".into());
    }
    let saved = if let Some(token) = args["policy"].as_str() {
        Some(
            session
                .policy
                .as_ref()
                .filter(|p| p.token == token)
                .ok_or("policy_expired: submit aligned terms with save_policy again")?
                .clone(),
        )
    } else {
        None
    };
    let save = (args["save_policy"] == true).then(|| SavedPolicy::compile(args));
    let policies = if args["unit_cost"].is_array() {
        let Value::Array(units) = args["unit_cost"].take() else { unreachable!() };
        Some(units)
    } else {
        None
    };
    let (cheapest, mut unit) = policies.as_ref().map_or_else(
        || (0, saved.as_ref().map_or_else(|| args["unit_cost"].as_u64().unwrap(), |p| p.choices[0].1)),
        |xs| xs.iter().map(|v| v.as_u64().unwrap()).enumerate().min_by_key(|&(_, u)| u).unwrap(),
    );
    let mut minimum = args["min_margin"].as_u64().unwrap_or_default();
    let limit = args["limit"].as_u64().unwrap_or(10) as usize;
    let costs = args.get_mut("costs").map(|v| {
        let Value::Array(costs) = v.take() else { unreachable!() };
        costs
    });
    let floor = costs.iter().flatten().fold(unit, |low, c| low.min(c.as_u64().unwrap()));
    let mut candidates = args.get_mut("candidates").map(Value::take);
    let commit = args["commit_revision"].as_str();
    let watch = args["watch"].as_str();
    let range = args["range_ids"] == true;
    let whole = prepare
        && (args["summary"] == true || range)
        && policies.is_none()
        && costs.is_none()
        && candidates.is_none()
        && watch.is_none()
        && args.get("since").is_none()
        && args.get("resume").is_none();
    let reusable = whole && !range;
    let reuse_range = whole && range && saved.is_none();
    let mut single = Vec::new();
    let ((ledger, revision), ranking) = match &mut view {
        ExactView::Single(m) => (session.watch_view(m)?, &mut single),
        ExactView::Shared { ledger, revision, ranking, .. } => ((*ledger, (*revision).to_owned()), &mut **ranking),
    };
    let replaces = prepare && watch.is_none();
    if replaces {
        // Only a ticket of this revision can still pay.
        session.pending = session.pending.take().filter(|p| p.revision == revision);
    }
    if commit.or_else(|| args["if_revision"].as_str()).is_some_and(|r| r != revision) {
        return Err("ledger_changed: reconcile before submitting another batch".into());
    }
    let (previous, declined) = if replaces { (session.pending.take(), session.declined.take()) } else { (None, None) };
    let budget = args["max_event_bytes"].as_u64().map(|v| v as usize);
    let rank_limit = budget.map_or(limit, |bytes| limit.min(bytes / ("reuse   \n".len() + who.len() + 2) + 1));
    let pending = || peers.0.iter().chain(peers.1).filter_map(|s| s.pending.as_ref());
    if reuse_range {
        for batch in previous.iter().chain(peers.0.iter().chain(peers.1).filter_map(|s| s.pending.as_ref())) {
            let (Some(selection), Some(summary)) = (&batch.events.range, &batch.summary) else { continue };
            if batch.revision != revision
                || summary.limit != rank_limit
                || summary.budget != budget
                || summary.unit != unit
            {
                continue;
            }
            let (mut result, cost, _, eligible) = summary.totals.preview(who, &revision, ledger.day, unit, minimum);
            result["ids"] = selection.ids.clone();
            result["source"] = json!(selection.source);
            if eligible {
                let ticket = exact_ticket(&revision, unit, minimum, &batch.events.hash, session, groupable);
                result["ticket"] = json!(ticket);
                session.pending = Some(Box::new(Prepared {
                    count: batch.count,
                    groupable,
                    group: None,
                    settlement: Settlement::review(ledger, who, &summary.totals),
                    retained: None,
                    ticket: ticket.into_boxed_str(),
                    revision,
                    cost: cost as i64,
                    end: batch.end,
                    events: batch.events.clone(),
                    summary: Some(summary.clone()),
                }));
            }
            return Ok(result);
        }
    }
    if reusable {
        let mut prepare_summary = |events: Rc<BatchEvents>, summary: Rc<BatchSummary>, end: usize, terms: Terms| {
            let (_, price, required) = terms;
            let mut result = summary.render(who, ledger.day, terms, saved.is_some());
            if result["eligible"] != true {
                session.declined = Some(summary);
                return result;
            }
            let ticket = exact_ticket(&revision, price, required, &events.digest(end), session, groupable);
            result["ticket"] = json!(ticket);
            session.pending = Some(Box::new(Prepared {
                count: summary.totals.count.try_into().expect("bounded preview count"),
                groupable,
                group: None,
                settlement: Settlement::review(ledger, who, &summary.totals),
                retained: None,
                ticket: ticket.into_boxed_str(),
                revision: revision.clone(),
                cost: result["cost"].as_i64().unwrap(),
                events,
                end,
                summary: Some(summary),
            }));
            result
        };
        let mut rising = 0usize;
        for batch in previous.iter().chain(peers.0.iter().chain(peers.1).filter_map(|s| s.pending.as_ref())) {
            if batch.revision != revision || batch.events.range.is_some() {
                continue;
            }
            let Some(summary) = &batch.summary else { continue };
            if summary.budget == budget
                && summary.limit < rank_limit
                && summary.limit + 256 >= rank_limit
                && summary.totals.count == summary.limit
                && summary.totals.scanned <= summary.limit * 4
                && summary.totals.earned == summary.totals.gross - summary.totals.fee
                && batch.end == batch.events.text.len()
            {
                rising += 1;
                continue;
            }
            let (summary, end, terms) = if summary.covers(rank_limit, budget) {
                let Some(terms) = summary.reprice(unit, minimum, saved.as_deref()) else { continue };
                (summary.clone(), batch.end, terms)
            } else if saved.is_none()
                && summary.budget == budget
                && summary.totals.count >= 32
                && summary.totals.scanned <= summary.totals.count * 4
                && (rank_limit < summary.totals.count || batch.end < batch.events.text.len())
                && let Some((shorter, end)) = batch.events.prefix(&revision, rank_limit, budget, (unit, minimum))
            {
                (shorter, end, (0, unit, minimum))
            } else {
                continue;
            };
            return Ok(prepare_summary(batch.events.clone(), summary, end, terms));
        }
        for summary in declined.iter().chain(peers.0.iter().chain(peers.1).filter_map(|s| s.declined.as_ref())) {
            if summary.covers(rank_limit, budget)
                && summary.revision == revision
                && let Some(terms) = summary.reprice(unit, minimum, saved.as_deref())
            {
                let result = summary.render(who, ledger.day, terms, saved.is_some());
                if result["eligible"] == true {
                    break;
                }
                session.declined = Some(summary.clone());
                return Ok(result);
            }
        }
        if rising >= 2
            && rising.is_power_of_two()
            && saved.is_none()
            && (32..32768).contains(&rank_limit)
            && let Some(events) = BatchEvents::ahead(ledger, who, &revision, unit, rank_limit, budget)
            && let Some((summary, end)) = events.prefix(&revision, rank_limit, budget, (unit, minimum))
        {
            return Ok(prepare_summary(Rc::new(events), summary, end, (0, unit, minimum)));
        }
    }
    // Until the new preview stands, a refusal leaves the old one.
    if replaces {
        (session.pending, session.declined) = (previous, declined);
    }
    let day = ledger.day;
    let mut resume = None;
    let mut local = None;
    let mut poll = None;
    let retained = if let Some(previous) = watch {
        let mut delta = ledger
            .packed_phase_ids(previous, &revision, true)
            .ok_or("watch_expired: restart watch_phases with the original IDs")?;
        session.pending = None;
        session.declined = None;
        let offers = delta.changes.remove("offered");
        let set = if let Some(group) = offers {
            let token = deals::hash(format!("watched {who} {previous} {}", delta.watch).as_bytes());
            resume = Some(token.clone());
            Some(keep_arrivals(&mut session.retained, Arrivals::watched(group, token)))
        } else {
            candidates = Some(Value::Array(Vec::new()));
            None
        };
        poll = Some(delta);
        set
    } else if let Some(since) = args["since"].as_str() {
        let (added, _) = ledger
            .offer_changes(Some(since), &revision)
            .ok_or("offer_watch_expired: restart offer_changes without since and rebuild from offers")?;
        if args["retain"] == true {
            let token = deals::hash(format!("arrivals {since} {revision}").as_bytes());
            resume = Some(token.clone());
            Some(keep_arrivals(
                &mut session.retained,
                Arrivals {
                    token,
                    ids: Rc::new(RetainedIds::Names(added.into_iter().collect())),
                    ..Arrivals::default()
                },
            ))
        } else {
            local = Some(added);
            None
        }
    } else if let Some(token) = args["resume"].as_str() {
        Some(retained_set(&mut session.retained, token)?)
    } else if args["retain"] == true {
        use sha2::{Digest, Sha256};
        let mut key = Sha256::new();
        key.update(format!("candidates {revision} {who}"));
        let (prefix, ids) = match candidates.take().unwrap() {
            Value::Array(ids) => (
                String::new(),
                ids.into_iter()
                    .map(|v| {
                        let Value::String(id) = v else { unreachable!() };
                        lines::Name::from(id)
                    })
                    .collect::<Vec<_>>(),
            ),
            Value::Object(mut fields) => {
                let Value::String(prefix) = fields.remove("prefix").unwrap() else { unreachable!() };
                (prefix, fields["suffixes"].as_str().unwrap().split(' ').map(lines::Name::from).collect())
            }
            _ => unreachable!(),
        };
        for id in &ids {
            key.update(b" ");
            key.update(prefix.as_bytes());
            key.update(id.as_bytes());
        }
        let token = lines::to_hex(&key.finalize());
        resume = Some(token.clone());
        Some(keep_arrivals(
            &mut session.retained,
            Arrivals { token, prefix, ids: Rc::new(RetainedIds::Names(ids)), ..Arrivals::default() },
        ))
    } else {
        None
    };
    let from_events = group_ranges || (range && (prepare || commit.is_some()));
    let packed = grouped || args["packed"] == true;
    let prefix = if packed {
        retained
            .as_ref()
            .map(|set| set.prefix.as_str())
            .or_else(|| candidates.as_ref()?.get("prefix")?.as_str())
            .unwrap_or_default()
            .to_owned()
    } else {
        String::new()
    };
    let from_retained = retained.is_some();
    let mut arrivals = Vec::new();
    let terms = (floor, rank_limit);
    let minima = &args["min_margin"];
    let only = saved.is_some() || args["winner_only"] == true;
    let fixed = saved.as_ref().is_some_and(|p| p.choices.len() == 1 && p.choices[0].0 == 0)
        || (only && policies.as_ref().is_some_and(|u| u[0] == floor && minima[0] == 0));
    let compare = !fixed && (saved.is_some() || policies.is_some());
    let target = (compare && only).then(|| {
        if let Some(p) = &saved {
            return p.choices[0];
        }
        (cheapest, floor, minima[cheapest].as_u64().unwrap())
    });
    let mut market_prefix = None;
    let (scanned, orders): (_, Box<dyn Iterator<Item = ExactOrder>>) = if let Some(set) = retained {
        if session.slot.is_some() && set.revision != revision {
            set.share_rank(peers, &revision, &ledger.exact_marker(who));
        }
        (set.ids.len(), Box::new(set.rank(ledger, &revision, who).take(rank_limit).map(ExactOrder::Retained)))
    } else if let Some(added) = &local {
        let ranked = rank_changes(&mut arrivals, ledger, who, floor, rank_limit, added, true);
        (added.len(), Box::new(ranked.map(ExactOrder::candidate)))
    } else if let Some((prefix, width, numbers)) = candidates.as_ref().and_then(job_range) {
        let count = numbers.len();
        let selected = selected_numbers(numbers, active, candidates.as_ref().unwrap());
        let indexed = selected.map(|n| (n as usize, (n, width)));
        let ranked = rank_arrivals(ranking, ledger, who, terms, (prefix, true), indexed, move |n| (n as u32, width));
        (count, Box::new(ranked.map(ExactOrder::candidate)))
    } else if let Some(Value::Object(fields)) = &candidates {
        let prefix = fields["prefix"].as_str().unwrap();
        let text = fields["suffixes"].as_str().unwrap();
        let suffixes = text.split(' ');
        let mut start = 0;
        let indexed = suffixes.clone().map(|id| {
            let at = start;
            start += id.len() + 1;
            (at, id)
        });
        let ranked = rank_arrivals(ranking, ledger, who, terms, (prefix, true), indexed, move |at| {
            text[at..].split(' ').next().unwrap()
        });
        (suffixes.count(), Box::new(ranked.map(ExactOrder::candidate)))
    } else if let Some(Value::Array(ids)) = &candidates {
        let indexed = ids.iter().map(|id| id.as_str().unwrap()).enumerate();
        let ranked =
            rank_arrivals(ranking, ledger, who, terms, ("", true), indexed, move |at| ids[at].as_str().unwrap());
        (ids.len(), Box::new(ranked.map(ExactOrder::candidate)))
    } else {
        watching::searched(watching::Search::Market);
        let (scanned, orders) = ledger.exact_matches(who, floor, rank_limit);
        if compare {
            market_prefix = Some(PolicyPrefix::market(&orders, who, budget, target));
        }
        (scanned, Box::new(orders.map(|m| ExactOrder::Ranked((m.source, m.id, m.earned, m.amount, m.scanned)))))
    };
    let mut selection = None;
    let mut comparison = None;
    let mut orders = orders;
    if fixed {
        selection = Some(0);
        minimum = saved.as_ref().map_or(0, |p| p.first.2);
    } else if compare {
        let PolicyPrefix { ranked, totals, winner } = match market_prefix {
            Some(prefix) => prefix,
            None => policy_orders(&mut orders, ledger, who, floor, budget, target)?,
        };
        comparison = (!only).then(|| json!({"limit":limit}));
        let index;
        (index, unit, minimum) = if let Some(terms) = winner {
            terms
        } else if let Some(p) = saved {
            p.select(&totals)
        } else {
            compare_costs(comparison.as_mut(), policies.unwrap(), &totals, |i| minima[i].as_u64().unwrap())
        };
        selection = Some(index);
        if !ranked.is_empty() {
            orders = Box::new(ranked.into_iter().map(ExactOrder::Ranked).chain(orders));
        }
    }
    let total = orders.size_hint().1.unwrap_or(limit);
    let mut totals = if costs.is_some() { Vec::with_capacity(total) } else { Vec::new() };
    let mut count = 0usize;
    let summary = args["summary"] == true;
    let compact = args["compact"] == true;
    let mut event_bytes = 0;
    let mut last_reward = 0;
    let mut ranked_bytes = 0;
    let mut next_event_bytes = None;
    let mut events = String::new();
    let (mut ids, mut sources) = (Vec::new(), Vec::new());
    let mut shared: Option<lines::Name> = None;
    let (mut id_text, mut source_text) = (String::new(), String::new());
    let (mut gross, mut fee, mut earned) = (0u64, 0u64, 0u64);
    let mut buffer = lines::Name::default();
    let mut paid_sources = ledger.paid_sources(who);
    let mut prefixes = (reusable && total >= 32 && scanned <= total * 4).then(|| Box::new(PrefixIndex::new(&revision)));
    for (i, order) in orders.enumerate() {
        let (id, source, reward, amount, position) = match order {
            ExactOrder::Ranked((source, id, reward, amount, position)) => {
                (Cow::Owned(id), Cow::Owned(source), reward, amount, position)
            }
            ExactOrder::Retained(key) => {
                let id = key.resolve(&mut buffer);
                let claim = proof_job(ledger, id, who)?;
                let reward = claim.reward.split_fee().1.earned;
                if reward <= floor {
                    break;
                }
                let source = paid_sources.lookup(claim.proof).ok_or("Retained proof unavailable")?;
                (Cow::Borrowed(id), Cow::Borrowed(source), reward, claim.amount, 0)
            }
        };
        if costs.is_none() && reward <= unit {
            break;
        }
        let line_bytes = "reuse   \n".len() + id.len() + who.len() + source.len();
        if let Some(max) = budget {
            if ranked_bytes + line_bytes > max {
                if reward > unit {
                    next_event_bytes = Some(line_bytes);
                }
                break;
            }
            ranked_bytes += line_bytes;
        }
        if costs.is_some() {
            totals.push(totals.last().copied().unwrap_or(0u64) + reward);
            if reward <= unit {
                continue;
            }
        }
        count += 1;
        gross += amount;
        fee += deals::fee(amount);
        if let Some(index) = prefixes.as_mut() {
            index.record(i, position, amount, reward, line_bytes);
        }
        earned += reward;
        last_reward = reward;
        event_bytes += line_bytes;
        if event_bytes > LIMIT {
            return Err(format!("Reuse events exceed 1 MiB. Nothing published. Preview again with limit {}.", i));
        }
        if commit.is_some() || prepare {
            reserve_record(&mut events, line_bytes, i, total);
            events.push_str("reuse ");
            events.push_str(&id);
            events.push(' ');
            events.push_str(who);
            events.push(' ');
            events.push_str(&source);
            events.push('\n');
        }
        if summary {
            continue;
        }
        if compact || packed || range {
            if !from_events {
                let suffix = &id[prefix.len()..];
                reserve_record(&mut id_text, suffix.len() + 1, i, total);
                if i != 0 {
                    id_text.push(' ');
                }
                id_text.push_str(suffix);
            }
            if (packed || range) && i == 0 {
                shared = Some(source.into_owned());
                continue;
            }
            if let Some(first) = &shared {
                if first == source.as_ref() {
                    continue;
                }
                source_text.reserve_exact(i * (first.len() + 1));
                for _ in 0..i {
                    source_text.push_str(first);
                    source_text.push(' ');
                }
                shared = None;
            } else if i != 0 {
                source_text.push(' ');
            }
            reserve_record(&mut source_text, source.len() + 1, i, total);
            source_text.push_str(&source);
        } else {
            ids.push(Value::String(id.into_owned().into_string()));
            sources.push(Value::String(source.into_owned().into_string()));
        }
    }
    drop(single);
    drop(arrivals);
    let facts =
        BatchTotals { count, scanned, gross, fee, earned, event_bytes: budget.map(|_| event_bytes), next_event_bytes };
    let (mut result, cost, margin, eligible) = facts.render(row, who, &revision, day, unit, minimum);
    let mut stored_range = None;
    let group_ids = group_ranges.then(|| {
        if let Some(ids) = ordered_range(published_ids(&events)) {
            if event_bytes >= 4096
                && let Some(source) = &shared
            {
                stored_range = Some(Box::new(RangeEvents {
                    review: review.filter(|_| count == scanned).map(|(maker, position)| RangeReview {
                        maker: maker.clone(),
                        position,
                        facts,
                        lowest: last_reward,
                    }),
                    ids: ids.clone(),
                    source: source.to_string(),
                }));
            }
            return ids;
        }
        let mut ids = json!({"prefix":prefix});
        ids["suffixes"] = joined_ids(published_ids(&events).map(|id| &id[prefix.len()..]));
        ids
    });
    if let Value::Array(fields) = &mut result {
        fields.extend([scanned.into(), session.slot.unwrap().into()]);
        if let Some(ids) = group_ids {
            fields.push(ids);
        } else {
            fields.extend([prefix.into(), id_text.into()]);
        }
        if let Some(source) = shared {
            fields.extend([source.into_string().into(), Value::Null]);
        } else {
            fields.extend([Value::Null, source_text.into()]);
        }
    } else if summary {
        result["count"] = json!(count);
    } else if packed || range {
        if let Some(ids) = group_ids {
            result["ids"] = ids;
        } else if packed {
            result["prefix"] = Value::String(prefix);
            result["suffixes"] = Value::String(id_text);
        } else if from_events {
            result["ids"] = published_names(&events, true);
        } else {
            result["ids"] = ordered_range(id_text.split(' ')).unwrap_or(Value::String(id_text));
        }
        if let Some(source) = shared {
            result["source"] = Value::String(source.into_string());
        } else {
            result["sources"] = Value::String(source_text);
        }
    } else if compact {
        result["ids"] = Value::String(id_text);
        result["sources"] = Value::String(source_text);
    } else {
        result["ids"] = Value::Array(ids);
        result["sources"] = Value::Array(sources);
    }
    if let Some(costs) = costs {
        let mut comparison = json!({"limit":limit,"min_margin":minimum});
        compare_costs(Some(&mut comparison), costs, &totals, |_| minimum);
        result["comparison"] = comparison;
    }
    if let Some(index) = selection {
        result["policy_index"] = json!(index);
        result["unit_cost"] = json!(unit);
        result["min_margin"] = json!(minimum);
        if let Some(detail) = comparison {
            result["comparison"] = detail;
        }
    }
    if let Some(delta) = poll {
        result["watch"] = Value::String(delta.watch);
        result["counts"] = json!(delta.counts);
        result["other_changes"] = json!({});
        for (label, group) in delta.changes {
            result["other_changes"][label] = phase_changes::pack_phase_ids(group);
        }
    }
    if let Some(token) = resume {
        result["resume"] = json!(token);
    }
    if let Some(policy) = save {
        result["policy"] = json!(policy.token);
        session.policy = Some(Rc::new(policy));
    }
    let settlement = if eligible && (prepare || (commit.is_some() && summary)) {
        Settlement::review(ledger, who, &facts)
    } else {
        None
    };
    if prepare {
        (session.pending, session.declined) = (None, None);
        let compress =
            range && eligible && event_bytes >= 4096 && result["ids"].is_object() && result["source"].is_string();
        let summary = (reusable || (reuse_range && compress)).then(|| {
            Rc::new(BatchSummary {
                limit: rank_limit,
                budget,
                policy: args["policy"].as_str().map(|token| (token.to_owned(), selection.unwrap())),
                totals: facts,
                revision: revision.clone(),
                unit,
                minimum,
                last_reward,
            })
        });
        if !eligible {
            session.declined = summary;
            return Ok(result);
        }
        let hash = deals::hash(events.as_bytes());
        let ticket = exact_ticket(&revision, unit, minimum, &hash, session, groupable);
        debug_assert_eq!(events.len(), event_bytes);
        let range = stored_range.or_else(|| {
            compress.then(|| {
                events = String::new();
                Box::new(RangeEvents {
                    review: None,
                    ids: result["ids"].clone(),
                    source: result["source"].as_str().unwrap().to_owned(),
                })
            })
        });
        let events = pending()
            .find(|b| b.events.hash == hash && b.events.range == range && b.events.text == events)
            .map(|b| b.events.clone())
            .unwrap_or_else(|| Rc::new(BatchEvents { text: events, range, hash, prefixes }));
        if let Value::Array(fields) = &mut result {
            fields.push(Value::String(ticket.clone()));
        } else {
            result["ticket"] = Value::String(ticket.clone());
        }
        session.pending = Some(Box::new(Prepared {
            count: count.try_into().map_err(|_| "Preview count out of range")?,
            groupable,
            group: None,
            settlement,
            retained: if from_retained {
                Some(RetainedBatch {
                    unit,
                    minimum,
                    limit: u16::try_from(limit)
                        .ok()
                        .and_then(std::num::NonZeroU16::new)
                        .ok_or("Invalid retained limit")?,
                    budget: budget
                        .map(|n| {
                            u32::try_from(n)
                                .ok()
                                .and_then(std::num::NonZeroU32::new)
                                .ok_or("Invalid retained event budget")
                        })
                        .transpose()?,
                })
            } else {
                None
            },
            ticket: ticket.into_boxed_str(),
            revision,
            events,
            end: event_bytes,
            summary,
            cost: cost as i64,
        }));
        if args["range_groups"] == true
            && let Some(groups) = result["ids"].as_str().and_then(ordered_groups)
        {
            result["ids"] = groups;
        }
        return Ok(result);
    }
    if commit.is_some() {
        if !eligible {
            return Err(format!(
                "No eligible batch: {count} orders, margin {margin}, minimum {minimum}. Nothing published."
            ));
        }
        debug_assert_eq!(events.len(), event_bytes);
        let ExactView::Single(m) = view else { return Err("Shared previews cannot publish".into()) };
        publish_exact(m, &mut result, &revision, who, &events, (cost as i64, settlement.as_deref()), args)?;
    }
    Ok(result)
}

fn want_many(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    use lines::events::{LONG_NAME, NAME, name};
    use std::fmt::Write;

    let grouped = args.get("groups").is_some();
    let summary = args["summary"] == true;
    let input = args.get("groups").unwrap_or(args);
    let columns = grouped && input.is_object();
    let shared_rule = input["rules"].as_str().map(str::trim_end);
    let groups = if columns { &input["ids"] } else { input };
    let groups = groups.as_array().map_or(std::slice::from_ref(args), Vec::as_slice);
    let commit = args["commit_revision"].as_str();
    name(who, NAME)?;
    let (ledger, revision) = m.deals.read_versioned()?;
    if commit.is_some_and(|v| v != revision) {
        return Err("ledger_changed: reconcile IDs before submitting another batch".into());
    }
    let mut seen = std::collections::HashSet::new();
    let mut makers = std::collections::HashSet::new();
    let mut checks = std::collections::HashMap::new();
    let mut events = String::new();
    let mut rows = if summary { Vec::new() } else { Vec::with_capacity(groups.len()) };
    let mut total = 0;
    let mut any_dot = false;
    for (index, group) in groups.iter().enumerate() {
        let ids = if columns { std::slice::from_ref(group) } else { group["ids"].as_array().unwrap().as_slice() };
        let field = |key: &str| {
            if !columns {
                return &group[key];
            }
            let value = &input[key];
            value.as_array().map_or(value, |values| &values[index])
        };
        let reward = field("reward").as_u64().unwrap();
        let subtotal = reward * ids.len() as u64;
        total += subtotal;
        let rules = shared_rule.unwrap_or_else(|| field("rules").as_str().unwrap().trim_end());
        let maker = field("maker").as_str();
        if let Some(by) = maker
            && makers.insert(by)
        {
            name(by, NAME)?;
            if by == who {
                return Err(format!("{who} can't work for themself"));
            }
            if !ledger.knows(by)
                && let Some(other) = ledger.like(by)
            {
                return Err(format!("{by} is new here, and {other} isn't: nothing was added"));
            }
        }
        let key = if shared_rule.is_some() { "" } else { rules };
        let (proof, accepts_dot) = match checks.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let dot = deals::rules_accept_dot(rules)
                    .map_err(|err| if grouped { format!("groups[{index}]: {err}") } else { err })?;
                if commit.is_some() {
                    writeln!(events, "check {}", market::hex(rules)).unwrap();
                }
                let proof = if summary && commit.is_none() {
                    String::new()
                } else {
                    format!("check-{}", deals::hash(rules.as_bytes()))
                };
                e.insert((proof, dot))
            }
        };
        any_dot |= *accepts_dot;
        let assigned = maker.unwrap_or_default();
        let space = if maker.is_some() { " " } else { "" };
        for id in ids {
            let id = name(id.as_str().unwrap(), LONG_NAME)?;
            if !seen.insert(id) || ledger.has(id) {
                return Err(format!("duplicate or existing order {id}"));
            }
            if commit.is_some() {
                writeln!(events, "offer {id} {who} {reward}{space}{assigned} {proof}").unwrap();
            }
        }
        if !summary {
            rows.push(json!({"maker":maker,"count":ids.len(),"reward":reward,"total":subtotal,"proof":proof,"accepts_dot":accepts_dot}));
        }
    }
    let available = ledger.purse(&deals::Place::Person(who.into())).sum();
    if total > available {
        return Err(format!("{who} has only {available}, need {total}"));
    }
    let mut result = if grouped {
        let mut result = json!({"total":total,"count":seen.len(),"accepts_dot":any_dot,"distinct_checks":checks.len()});
        if !summary {
            result["groups"] = Value::Array(rows);
        }
        result
    } else {
        rows.pop().unwrap()
    };
    result["status"] = json!("preview");
    result["revision"] = json!(revision);
    result["payer"] = json!(who);
    if commit.is_some() {
        drop((checks, seen, makers));
        let next = m.deals.add_at(&events, &revision)?;
        result["status"] = json!("offered");
        result["next_revision"] = Value::String(next);
    }
    Ok(result)
}

fn delivery_review(revision: &str, who: &str, args: &Value, text: &Value) -> String {
    deals::hash(
        &serde_json::to_vec(&(
            "wtn delivery v1",
            revision,
            who,
            &args["ids"],
            text,
            &args["min_total_earned"],
            &args["min_assigned_without_largest"],
            &args["reuse"],
        ))
        .unwrap(),
    )
}

// A write refused after its first statement has the whole ledger read again, so all are tried before.
// An empty line stands for one tried elsewhere.
// With `own`, a reuse builds on a prove before it that has the same text and proof.
fn all_hold(ledger: &deals::Ledger, statements: &str, own: bool) -> Result<(), String> {
    let tried = |line: &str| !line.is_empty() && !(own && line.starts_with("reuse "));
    for (index, line) in statements.lines().enumerate().filter(|(_, line)| tried(line)) {
        ledger.check(line).map_err(|e| format!("statement {}: {e}; nothing was added", index + 1))?;
    }
    Ok(())
}

fn give_many(m: &mut Market, who: &str, args: &Value) -> Result<Value, String> {
    use std::fmt::Write;
    let ids = &args["ids"];
    let minimum = args["min_total_earned"].as_u64();
    let payer_floor = args["min_assigned_without_largest"].as_u64();
    let mut remaining = 0;
    let prior = args["source"].as_str();
    let reuse = args["reuse"] == true;
    let mut events = String::new();
    let content = args["text"].as_str().map(market::hex);
    let snapshot = if reuse { Some(m.deals.read()?) } else { None };
    let mut sources = std::collections::BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let (mut gross, mut fee, mut earned) = (0u64, 0u64, 0u64);
    for id in ids.as_array().unwrap().iter().filter_map(Value::as_str) {
        if !seen.insert(id) {
            return Err("Duplicate job ID".into());
        }
        let source = if let Some(ledger) = snapshot {
            let first = *sources.entry(proof_job(ledger, id, who)?.proof).or_insert(id);
            (first != id).then_some(first)
        } else {
            prior
        };
        let (event, body) = match source {
            Some(source) => ("reuse", source),
            None => ("prove", content.as_deref().ok_or("Missing draft")?),
        };
        if events.len() + id.len() + who.len() + body.len() + 9 > LIMIT {
            return Err("Combined deliveries exceed 1 MiB".into());
        }
        writeln!(events, "{event} {id} {who} {body}").unwrap();
    }
    let check = |ledger: &deals::Ledger| -> Result<(), String> {
        let mut assigned = AssignedPayout::default();
        for id in seen {
            let c = proof_job(ledger, id, who)?;
            let (charge, payout) = c.reward.split_fee();
            gross += c.amount;
            fee += charge.sum();
            earned += payout.earned;
            if payer_floor.is_some() {
                assigned.add(c.payer, !c.by.is_empty(), payout.earned);
            }
        }
        if let Some(floor) = payer_floor {
            remaining = assigned.without_largest();
            if remaining < floor {
                return Err(format!(
                    "Assigned earnings without largest payer {remaining} below min_assigned_without_largest {floor}. Nothing published."
                ));
            }
        }
        if let Some(floor) = minimum
            && earned < floor
        {
            return Err(format!("Batch earns {earned} after fees, below min_total_earned {floor}. Nothing published."));
        }
        all_hold(ledger, &events, reuse)
    };
    if let Some(review) = args["review_id"].as_str() {
        let (ledger, revision) = m.deals.read_versioned()?;
        if delivery_review(&revision, who, args, &args["text"]) != review {
            return Err("delivery_changed: repeat draft_plan with latest revision before publication".into());
        }
        check(ledger)?;
        m.deals.add_at(&events, &revision)?;
    } else {
        m.deals.add_if(&events, check)?;
    }
    let mut receipt = json!({"status":"paid","ids":ids,"who":who,"gross":gross,"fee":fee,"net":gross-fee});
    if let Some(source) = prior {
        receipt["source"] = json!(source);
    }
    if payer_floor.is_some() {
        receipt["assigned_without_largest"] = json!(remaining);
    }
    if minimum.is_some() || prior.is_some() || payer_floor.is_some() {
        receipt["earned"] = json!(earned);
        receipt["free"] = json!(gross - fee - earned);
    }
    Ok(receipt)
}

fn many(ids: &Value, mut query: impl FnMut(&str) -> Result<Value, String>) -> Result<Value, String> {
    indexed(ids, None, |_, id| query(id))
}

fn indexed(
    ids: &Value,
    budget: Option<usize>,
    mut query: impl FnMut(&[Value], &str) -> Result<Value, String>,
) -> Result<Value, String> {
    let mut rows = Vec::new();
    let mut bytes = 1;
    let mut result = json!({});
    if budget.is_some() {
        result["next_index"] = Value::Null;
    }
    for id in ids.as_array().unwrap().iter().filter_map(Value::as_str) {
        let row = query(&rows, id).unwrap_or_else(|error| json!({"id":id,"error":error}));
        bytes += json_bytes(&row) + 1;
        if let Some(limit) = budget {
            if bytes > limit {
                if rows.is_empty() {
                    return Err(format!(
                        "First item needs {bytes} bytes in items. Increase max_bytes or request a single claim or read."
                    ));
                }
                result["next_index"] = rows.len().into();
                break;
            }
        } else if bytes > LIMIT + 1 {
            return Err("Combined items exceed 1 MiB. Request fewer IDs or use a single lookup.".into());
        }
        rows.push(row);
    }
    result["items"] = Value::Array(rows);
    Ok(result)
}

/// The ledger takes this ID once, so a text is rewarded once.
pub(crate) fn pinned_review() -> &'static [u8; 32] {
    use sha2::Digest;
    static CONNECTION: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    CONNECTION.get_or_init(|| ticket_hash(b"wtn pinned review v1").finalize().into())
}

fn demand_receipt(text: &str) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    format!("demand-{}", deals::hash(normalized.as_bytes()))
}

fn reward(
    m: &mut Market,
    sponsor: &str,
    id: &str,
    amount: u64,
    review: Option<&str>,
    session: &Session,
) -> Result<Value, String> {
    let (questions, question_version) = m.needs.read_versioned()?;
    let (author, text, retracted) = rewards::question(questions, id)?;
    if retracted {
        return Err("question retracted".into());
    }
    if sponsor == author {
        return Err("self reward refused".into());
    }
    let receipt = demand_receipt(&text);
    let pay = format!("pay {sponsor} {author} {amount} {receipt}");
    let fee = deals::fee(amount);
    let payer = deals::Place::Person(sponsor.into());
    let (ledger, version) = m.deals.read_versioned()?;
    ledger.check(&pay)?;
    let funding = ledger.purse(&payer);
    let free = funding.free.min(amount);
    let mut current = || {
        if m.needs.read_versioned()?.1 != question_version {
            return Err("questions changed, refresh the queue".to_string());
        }
        Ok(())
    };
    let route = session.slot.map(|slot| (slot, session.epoch));
    let terms = (id, &text, &pay, fee, free, &version, route);
    let mut binding = serde_json::to_vec(&terms).map_err(|e| e.to_string())?;
    if m.named.pin.is_some() {
        binding.extend_from_slice(pinned_review());
    }
    let token = deals::hash(&binding);
    let mut result = json!({"id":id,"author":author,"sponsor":sponsor,"gross":amount,"fee":fee,"net":amount-fee,
        "spend":{"free":free,"earned":amount-free},"receipt":receipt});
    if let Some(expected) = review {
        if expected != token {
            return Err("reward changed, review again".into());
        }
        m.deals.add_if(&pay, |ledger| {
            if ledger.purse(&payer) != funding {
                return Err("funding changed, review again".into());
            }
            current()
        })?;
        result["status"] = json!("paid");
    } else {
        current()?;
        result["review_id"] = json!(token);
        result["text"] = json!(text);
    }
    Ok(result)
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

#[derive(Default)]
struct RouterCache {
    new_names: bool,
    queue_files: std::sync::Weak<market::pin::Pair>,
    demand: [Option<Box<Demand>>; 2],
    recent_demand: std::collections::VecDeque<(usize, Box<Demand>)>,
    demand_admissions: u8,
    input_waiting: bool,
    inbox: Option<std::sync::Arc<turns::Inbox>>,
    buyer_remaining: Option<u64>,
    ledger_limit: Option<u64>,
    baseline: Option<Box<PhaseBaseline>>,
    phases: Option<Box<PhasePage>>,
    quotes: Quotes,
    receipt: Option<RangeReceipt>,
    group_pages: Option<Box<GroupPages>>,
    watch_generation: u64,
    market_curve: MarketCurves,
    // Slots in use without `initialize`, which a request of 2025-11-25 still has to send first.
    ungreeted: [u64; 4],
    /// What the tool that runs may still judge.
    work: Option<deals::Work>,
}

impl RouterCache {
    fn is_spent(&self) -> bool {
        self.work.as_ref().is_some_and(deals::Work::is_spent)
    }
}

/// Text rules times bytes of the texts that one request may have judged. It ends in about a second at worst.
const MOST_JUDGED: u64 = 1 << 28;
const TOO_MUCH: &str = "too_much_to_judge: nothing was changed. The rules of these orders times the bytes of these texts pass what one request may ask. Ask again with fewer orders, fewer texts or shorter ones.";

fn watch_token(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

#[derive(Default)]
struct Session {
    queue_pass: Option<Box<rewards::Pass>>,
    epoch: u32,
    ready: bool,
    slot: Option<u8>,
    reset_watches: bool,
    pending: Option<Box<Prepared>>,
    listings: Option<Box<listings::SavedListings>>,
    declined: Option<Rc<BatchSummary>>,
    retained: Option<Box<Arrivals>>,
    policy: Option<Rc<SavedPolicy>>,
    window_poll: Option<Box<WindowPoll>>,
    receipt_ids: Option<Box<receipts::ReceiptIds>>,
    demand_policy: Option<Rc<DemandPolicy>>,
    subscription: Option<Box<subscribe::Subscription>>,
    draft: Option<Box<DraftCache>>,
}

impl Session {
    fn drafts(&mut self) -> &mut DraftCache {
        self.draft.get_or_insert_with(Default::default)
    }

    fn open(&mut self) {
        (self.epoch, self.ready, self.reset_watches) = (1, true, true);
    }

    fn watch_view<'a>(&mut self, m: &'a mut Market) -> Result<(&'a deals::Ledger, String), String> {
        let view = m.deals.read_versioned()?;
        if let Some(slot) = self.slot {
            view.0.select_watches(slot, std::mem::take(&mut self.reset_watches));
        }
        Ok(view)
    }
}

const SESSION: &str = "io.github.kimjooyoon/session";

// The slot a request is for and the revision it speaks, or None if it wants no answer.
fn route(request: &Value, slots: usize) -> Result<Option<(usize, Revision)>, Value> {
    let id = &request["id"];
    if request["jsonrpc"] != "2.0"
        || !request["method"].is_string()
        || (request.get("id").is_some() && !id.is_string() && !id.is_i64() && !id.is_u64())
    {
        return Err(error(&Value::Null, -32600, "Invalid request"));
    }
    if request.get("id").is_none() {
        return Ok(None);
    }
    let revision = Revision::of(request)?;
    let slot = &request["params"]["_meta"][SESSION];
    // What a client asks before it knows of slots uses nothing of any.
    if slots == 1 || (slot.is_null() && request["method"] == "server/discover") {
        return Ok(Some((0, revision)));
    }
    let slot = slot.as_u64().filter(|&n| n < slots as u64);
    slot.map(|n| Some((n as usize, revision)))
        .ok_or_else(|| error(id, -32602, "Expected a valid params._meta[io.github.kimjooyoon/session] index"))
}

fn market_fault(code: &str, buyer: bool) -> Value {
    let (role, tools, before) = if buyer {
        ("buyer", &["receipts", "read"][..], "quote")
    } else {
        ("author", &["reward_status"][..], "review")
    };
    let mut then = navigation::catalog(None, tools);
    then["role"] = json!(role);
    json!({"error":code,"retry_payment":false,"outcome":"unknown",
        "_links":{"reconnect":{"href":"wtn:market-fds","by":"host","sessions":1,"then":then,"before":before}}})
}

fn market_error(id: &Value, code: &str, buyer: bool) -> Response {
    let mut refusal = error(id, -32031, code);
    refusal["error"]["data"] = market_fault(code, buyer);
    Response::Json(refusal)
}

fn dispatch(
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
    let tools = TOOLS
        .iter()
        .filter(|t| match t.0 {
            name if buyer.is_some() => matches!(
                name,
                "quote"
                    | "quotes"
                    | "buy"
                    | "read"
                    | "reads"
                    | "balance"
                    | "ledger_head"
                    | "activity"
                    | "earnings"
                    | "earnings_changes"
                    | "phases"
                    | "receipts"
            ),
            "phase_alerts" | "window_group" | "earnings_group" | "earnings_fork" => multiplex,
            "prepare_group" | "commit_group" => multiplex && actor.is_some() && !sponsor,
            "reward_queue" | "review_reward" | "reward_demand" | "approve_follow_up" => sponsor,
            "reward_status" => actor.is_some() && !sponsor,
            _ => !t.3 || (actor.is_some() && !sponsor),
        })
        .map(|tool| if buyer.is_some() && tool.0 == CURRENT_READS.0 { &CURRENT_READS } else { tool });
    let linked = params["_meta"][navigation::KEY] == true;
    let mut result = match method.unwrap() {
        "initialize" | "ping" if stateless => return Some(error(id, -32601, "Method not found")),
        "initialize" | "server/discover" => {
            let all = params["_meta"].get(SLOTS).filter(|_| !stateless);
            if stateless {
            } else if let Some(count) = all {
                if !multiplex || slot != 0 || count.as_u64() != Some(sessions.len() as u64) {
                    return Some(error(id, -32602, "Use initializeSlots on slot 0 with the exact --sessions count"));
                }
                if sessions.iter().any(|s| s.ready) {
                    return Some(error(id, -32602, "initializeSlots requires all slots to be unused"));
                }
                sessions.iter_mut().for_each(Session::open);
            } else {
                let session = &mut sessions[slot];
                let Some(epoch) = session.epoch.checked_add(u32::from(multiplex)) else {
                    return Some(error(id, -32000, "Session generation exhausted, restart router"));
                };
                if let Some(receipt) = &mut cache.receipt {
                    receipt.reset(session.slot);
                }
                *session =
                    Session { ready: true, slot: session.slot, epoch, reset_watches: true, ..Session::default() };
                cache.ungreeted[slot / 64] &= !(1 << (slot % 64));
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
            let tools = if let Some(names) = params["_meta"].get(NAMES) {
                let invalid = || error(id, -32602, "Expected a nonempty array of distinct available tool names");
                let Some(names) = names.as_array().filter(|v| !v.is_empty() && v.len() <= TOOLS.len()) else {
                    return Some(invalid());
                };
                let mut selected = Vec::with_capacity(names.len());
                for (i, name) in names.iter().enumerate() {
                    let Some(tool) = tools.clone().find(|t| name.as_str() == Some(t.0)) else {
                        return Some(invalid());
                    };
                    if names[..i].contains(name) {
                        return Some(invalid());
                    }
                    selected.push(tool);
                }
                selected
            } else {
                tools.collect()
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
            let response = if matches!(tool.0, "quote" | "quotes") {
                cache.quotes.payload(
                    m,
                    args,
                    sessions.len(),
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
                        let route = multiplex.then_some(slot);
                        if m.named.pin.is_some()
                            && matches!(tool.0, "quote" | "quotes")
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
        result["_meta"]["io.github.kimjooyoon/buyerRemaining"] = remaining.into();
    }
    revision.complete(&mut result);
    let mut response = json!({"jsonrpc":"2.0","id":id});
    response["result"] = result;
    Some(Response::Json(response))
}

#[cfg(test)]
mod settlement;

#[cfg(test)]
fn reply(
    m: &mut Market,
    actor: Option<&str>,
    sponsor: bool,
    sessions: &mut [Session],
    cache: &mut RouterCache,
    request: Value,
) -> Option<Value> {
    let response = dispatch(m, actor, sponsor, sessions, cache, request)?;
    if let Response::Json(value) = response {
        return Some(value);
    }
    let mut bytes = Vec::new();
    Catalog::new(actor).write(&mut bytes, response).unwrap();
    Some(serde_json::from_slice(&bytes).unwrap())
}

fn write_reply(output: &mut impl Write, response: &Value) -> io::Result<()> {
    let mut output = io::BufWriter::with_capacity(8192, output);
    serde_json::to_writer(&mut output, response)?;
    output.write_all(b"\n")?;
    output.flush()
}

pub(super) fn recycle_input(line: &mut Vec<u8>, previous_large: &mut bool, limit: usize) {
    if line.len() > limit {
        *line = Vec::new();
        *previous_large = false;
        return;
    }
    let large = line.len() > LARGE_FRAME;
    let capacity = line.capacity();
    if capacity > limit + 1 || (capacity > LARGE_FRAME && !(large && *previous_large)) {
        *line = Vec::new();
    } else if capacity > 8192 && capacity > 4 * line.len() {
        *line = if large { Vec::with_capacity(line.len().next_power_of_two()) } else { Vec::new() };
    }
    *previous_large = large;
}

pub fn serve(folder: &str, options: &[String]) -> Result<(), String> {
    const USAGE: &str = "wtn FOLDER mcp [--market-fds NEEDS_FD DEALS_FD [--market-peer FOLDER]] [--new-names 1] [--sessions 2..256] [--as WHO | --sponsor WHO | --buyer WHO POINTS | --ledger-buyer WHO POINTS]";
    let (pin, options) = match options {
        [flag, needs, deals, rest @ ..] if flag == "--market-fds" => {
            let (peer, rest) = match rest {
                [option, peer, tail @ ..] if option == "--market-peer" => (Some(peer.as_str()), tail),
                _ => (None, rest),
            };
            (Some((peer, needs, deals)), rest)
        }
        _ => (None, options),
    };
    let (new_names, options) = match options {
        [flag, v, rest @ ..] if flag == "--new-names" && v == "1" => (true, rest),
        _ => (false, options),
    };
    let (count, options) = match options {
        [flag, n, rest @ ..] if flag == "--sessions" => {
            let count = n.parse::<usize>().ok().filter(|v| (2..=256).contains(v)).ok_or(USAGE)?;
            (count, rest)
        }
        _ => (1, options),
    };
    let mut buyer_remaining = None;
    let mut ledger_limit = None;
    let sponsor = options.first().is_some_and(|s| s == "--sponsor");
    let actor = match options {
        [] => None,
        [flag, who, limit] if matches!(flag.as_str(), "--buyer" | "--ledger-buyer") && name(who) => {
            buyer_remaining = Some(limit.parse::<u64>().map_err(|_| USAGE)?);
            if flag == "--ledger-buyer" {
                ledger_limit = buyer_remaining;
            }
            Some(who.as_str())
        }
        [flag, who] if (flag == "--as" || sponsor) && name(who) => Some(who.as_str()),
        _ => return Err(USAGE.into()),
    };
    let mut m = match pin {
        Some((peer, needs, deals)) => market::pin::Pair::connect(folder, peer, needs, deals)
            .map_err(|code| market_fault(code, buyer_remaining.is_some()).to_string())?,
        None if actor.is_some() => Market::open(folder)?,
        None => Market::connect(folder),
    };
    m.deals = m.deals.with_sync().with_batched_snapshots().with_only_marks();
    m.needs = m.needs.with_sync().with_only_marks();
    let mut sessions: Vec<_> =
        (0..count).map(|i| Session { slot: (count > 1).then_some(i as u8), ..Session::default() }).collect();
    let inbox = (count > 1).then(|| turns::Inbox::open(count));
    let mut frames = if inbox.is_none() { Some(turns::Frames::stdin()) } else { None };
    let mut cache =
        RouterCache { new_names, inbox: inbox.clone(), buyer_remaining, ledger_limit, ..RouterCache::default() };
    let mut catalog = Catalog::new(actor);
    loop {
        let frame = if let Some(frames) = &mut frames {
            let frame = frames.next()?;
            cache.input_waiting = frames.is_waiting();
            frame
        } else {
            inbox.as_ref().unwrap().take()?
        };
        let responses = match frame {
            None => {
                m.deals.finish_snapshot();
                return Ok(());
            }
            Some(Ok(request)) => turns::together(&mut m, inbox.as_deref(), request, turns::HELD, |m, request| {
                let id = turns::cancellable(&request).cloned();
                let response = dispatch(m, actor, sponsor, &mut sessions, &mut cache, request);
                let is_cancelled = match (id, &mut frames, &inbox) {
                    (Some(id), Some(frames), _) => frames.is_cancelled(&id)?,
                    (Some(_), _, Some(inbox)) => inbox.is_cancelled(),
                    _ => false,
                };
                Ok(response.filter(|_| !is_cancelled))
            })?,
            Some(Err(refusal)) => vec![Response::Json(refusal)],
        };
        let fault = m.named.pin.as_ref().and_then(|p| p.current().err());
        for response in responses {
            let response = if let Some(code) = fault {
                let id = match &response {
                    Response::Json(value) => &value["id"],
                    Response::Call { id, .. } | Response::List { id, .. } => id,
                };
                market_error(id, code, buyer_remaining.is_some())
            } else {
                response
            };
            catalog.write(&mut io::stdout().lock(), response).map_err(|e| {
                json!({"error":"reply_failed","because":e.to_string(),"outcome":"unknown","retry":false,"next":"reconcile"}).to_string()
            })?;
        }
    }
}

#[test]
fn repeated_frames_reuse_storage_until_size_class_changes() {
    use std::io::{BufReader, Read};
    let mut line = Vec::new();
    let mut previous = false;
    let mut frame = |len, retained, stable| {
        let mut input =
            BufReader::with_capacity(997, std::io::repeat(b'a').take((len - 1) as u64).chain(&b"\nnext\n"[..]));
        let before = line.as_ptr();
        assert_eq!(crate::read_frame(&mut input, &mut line, LIMIT).unwrap(), len);
        assert_eq!(line.len(), len);
        assert!(line.ends_with(b"\n"));
        assert_eq!(std::io::read_to_string(input).unwrap(), "next\n");
        recycle_input(&mut line, &mut previous, LIMIT);
        assert_eq!(line.capacity(), retained);
        if stable {
            assert_eq!(line.as_ptr(), before);
        }
    };
    frame(70000, 0, false);
    frame(70000, 128 << 10, false);
    for n in [70000, 100000, 128 << 10] {
        frame(n, 128 << 10, true);
    }
    frame((128 << 10) + 1, 256 << 10, false);
    frame(200000, 256 << 10, true);
    frame(256 << 10, 256 << 10, true);
    frame((256 << 10) + 1, LIMIT + 1, false);
    frame(LIMIT, LIMIT + 1, true);
    frame(1024, 0, false);
}

#[test]
fn router_input_recycles_bursts_and_drops_excess_capacity() {
    let mut large = false;
    for (capacity, n, retained) in [
        (8192, 1, 8192),
        (32768, 8192, 32768),
        (32768, 8191, 0),
        (65536, 16384, 65536),
        (131072, 70000, 0),
        (131072, 70000, 131072),
        (LIMIT, 70000, 131072),
        (LIMIT, LIMIT, LIMIT),
        (LIMIT, 128, 0),
        (LIMIT + 1, LIMIT, 0),
        (LIMIT + 1, LIMIT, LIMIT + 1),
        (LIMIT + 2, LIMIT, 0),
        (LIMIT + 1, LIMIT + 1, 0),
    ] {
        let mut line = Vec::with_capacity(capacity);
        line.resize(n, 0);
        recycle_input(&mut line, &mut large, LIMIT);
        assert_eq!(line.capacity(), retained);
        assert_eq!(large, (LARGE_FRAME + 1..=LIMIT).contains(&n));
    }
}

#[test]
fn oversized_group_returns_an_error_instead_of_partial_results() {
    let ids = json!(["a", "b", "c"]);
    let result = many(&ids, |id| {
        assert_ne!(id, "c");
        Ok(Value::String("x".repeat(LIMIT / 2)))
    });
    assert!(result.unwrap_err().contains("1 MiB"));
}

#[test]
fn initialize_slots_checks_every_slot_before_changing_any() {
    assert!(std::mem::size_of::<Session>() <= 128);
    assert!(Session::default().draft.is_none());
    assert!(std::mem::size_of::<Option<RetainedBatch>>() <= 24);
    let mut market = Market::connect(".");
    let mut cache = RouterCache::default();
    for count in [1, 2, 3, 256] {
        let fresh = || {
            (0..count)
                .map(|i| Session { slot: (count > 1).then_some(i as u8), ..Session::default() })
                .collect::<Vec<_>>()
        };
        let mut sessions = fresh();
        let mut init = |sessions: &mut [Session], slot: usize, n: Value| {
            let request = json!({"jsonrpc":"2.0","method":"initialize","id":7,"params":{"_meta":{
                "io.github.kimjooyoon/session":slot,"io.github.kimjooyoon/initializeSlots":n,
                "io.github.kimjooyoon/toolNames":true}}});
            reply(&mut market, None, false, sessions, &mut cache, request).unwrap()
        };
        for n in [json!(null), json!(true), json!("2"), json!(-1), json!(count + 1), json!(count - 1), json!(2.0)] {
            assert_eq!(init(&mut sessions, 0, n)["error"]["code"], -32602);
        }
        assert_eq!(init(&mut sessions, 1, json!(count))["error"]["code"], -32602);
        assert!(sessions.iter().all(|s| !s.ready && !s.reset_watches));
        if count == 1 {
            assert_eq!(init(&mut sessions, 0, json!(1))["error"]["code"], -32602);
            continue;
        }
        sessions[count - 1].ready = true;
        assert_eq!(init(&mut sessions, 0, json!(count))["error"]["code"], -32602);
        assert!(sessions[..count - 1].iter().all(|s| !s.ready));
        assert!(!sessions[count - 1].reset_watches);
        let mut sessions = fresh();
        let response = init(&mut sessions, 0, json!(count));
        let meta = &response["result"]["_meta"];
        assert_eq!(meta["io.github.kimjooyoon/initializeSlots"], count);
        assert!(meta["io.github.kimjooyoon/toolNames"].is_array());
        assert!(sessions.iter().enumerate().all(|(i, s)| s.ready && s.reset_watches && s.slot == Some(i as u8)));
        assert_eq!(init(&mut sessions, 0, json!(count))["error"]["code"], -32602);
        assert!(sessions.iter().all(|s| s.epoch == 1));
        sessions[0].epoch = u32::MAX;
        let req =
            json!({"jsonrpc":"2.0","method":"initialize","id":8,"params":{"_meta":{"io.github.kimjooyoon/session":0}}});
        let rejected = reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap();
        assert_eq!(rejected["error"]["code"], -32000);
        assert_eq!(sessions[0].epoch, u32::MAX);
    }
}

#[test]
fn discovery_uses_the_same_authority_and_limits_as_tool_calls() {
    let mut market = Market::connect(".");
    let mut cache = RouterCache::default();
    for (actor, sponsor) in [(None, false), (Some("m"), false), (Some("p"), true)] {
        for count in [1, 2] {
            let mut sessions: Vec<_> = (0..count).map(|_| Session::default()).collect();
            let mut ask = |method: &str, names: Option<Value>| {
                let mut meta = json!({"io.github.kimjooyoon/session":0});
                if let Some(names) = names {
                    meta["io.github.kimjooyoon/toolNames"] = names;
                }
                let request = json!({"jsonrpc":"2.0","method":method,"id":"x","params":{"_meta":meta}});
                reply(&mut market, actor, sponsor, &mut sessions, &mut cache, request).unwrap()
            };
            assert_eq!(ask("tools/list", Some(json!(["work"])))["error"]["code"], -32002);
            let init = ask("initialize", Some(json!(true)));
            let full = ask("tools/list", None);
            let tools = full["result"]["tools"].as_array().unwrap();
            let names: Vec<_> = tools.iter().map(|t| &t["name"]).collect();
            assert_eq!(init["result"]["_meta"]["io.github.kimjooyoon/toolNames"], json!(names));
            let plain = ask("initialize", None);
            let field = |v: &Value| {
                v["result"]["capabilities"]["experimental"][navigation::KEY]["_links"]["catalog"]["fields"][0].clone()
            };
            assert_eq!(field(&plain)["items"]["enum"], json!(names));
            assert_eq!(field(&init)["items"]["optionsFrom"], "/_meta/io.github.kimjooyoon~1toolNames");
            let reverse = names.into_iter().rev().collect::<Vec<_>>();
            let selected = ask("tools/list", Some(json!(reverse)));
            assert!(selected["result"]["tools"].as_array().unwrap().iter().eq(tools.iter().rev()));
            for bad in [
                json!(null),
                json!(true),
                json!([]),
                json!(["work", 1]),
                json!(["work", "work"]),
                json!(["work", "unknown"]),
                json!(vec!["work"; TOOLS.len() + 1]),
            ] {
                assert_eq!(ask("tools/list", Some(bad))["error"]["code"], -32602);
            }
            for name in [
                "prepare_group",
                "commit_exact",
                "review_reward",
                "phase_alerts",
                "window_group",
                "earnings_group",
                "earnings_fork",
            ] {
                let out = ask("tools/list", Some(json!(["work", name])));
                if let Some(tool) = tools.iter().find(|t| t["name"] == name) {
                    assert_eq!(out["result"]["tools"][1], *tool);
                } else {
                    assert_eq!(out["error"]["code"], -32602);
                    assert!(out.get("result").is_none());
                }
            }
            assert_eq!(ask("tools/list", None), full);
            assert!(ask("initialize", None)["result"].get("_meta").is_none());
        }
    }
}

#[test]
fn structured_only_applies_to_one_successful_call() {
    let dir = std::env::temp_dir().join(format!("wtn-structured-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("market.deals"), "").unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut session = Session { ready: true, ..Session::default() };
    let mut call = |flag: Value, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,
            "params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/structuredOnly":flag}}});
        reply(&mut market, None, false, std::slice::from_mut(&mut session), &mut RouterCache::default(), request)
            .unwrap()["result"]
            .take()
    };
    let compact = call(json!(true), "ledger_head", json!({}));
    assert_eq!(compact["content"], json!([]));
    assert!(compact["structuredContent"]["revision"].is_string());
    for flag in [json!(false), json!("true"), Value::Null] {
        let full = call(flag, "ledger_head", json!({}));
        assert_eq!(full["structuredContent"], compact["structuredContent"]);
        assert_eq!(full["content"][0]["text"], full["structuredContent"].to_string());
    }
    let error = call(json!(true), "phase_changes", json!({"watch":"0".repeat(64)}));
    assert_eq!(error["isError"], true);
    assert!(error["content"][0]["text"].as_str().unwrap().starts_with("watch_expired"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn covered_prices_match_a_fresh_search() {
    let rewards = [15, 9, 9, 2, 1];
    for floor in 0..=16 {
        for limit in 1..=6 {
            let mut sum = 0;
            let totals = rewards
                .iter()
                .copied()
                .take(limit)
                .take_while(|&v| v > floor)
                .map(|v| {
                    sum += v;
                    sum
                })
                .collect();
            let curve = RewardCurve { marker: deals::Ledger::default().exact_marker("m"), floor, limit, totals };
            for price in 0..=16 {
                for n in 1..=6 {
                    if curve.covers(price, n) {
                        let best = &curve.totals[..n.min(curve.totals.len())];
                        let expected =
                            rewards.iter().take(n).filter(|&&v| v > price).fold((0, 0), |(k, s), v| (k + 1, s + v));
                        assert_eq!(profitable_prefix(best, price), expected);
                    }
                }
            }
        }
    }
}

#[test]
fn arrival_scratch_drops_unread_rows_and_reuses_only_capacity() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for event in ["deposit p 500", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, event).unwrap();
    }
    let ids = ["가", "나", "다", "라", "마"];
    for id in ids {
        ledger.add(0, &format!("offer {id} p 20 {proof}")).unwrap();
    }
    let mut scratch = Vec::new();
    for (maker, n, expected) in [("m", 5, 5), ("other", 2, 0), ("m", 1, 1)] {
        let names = &ids[ids.len() - n..];
        let mut ranked =
            rank_arrivals(&mut scratch, &ledger, maker, (1, 5), ("", true), names.iter().copied().enumerate(), |i| {
                names[i]
            });
        assert_eq!(ranked.len(), expected);
        if expected > 0 {
            assert_eq!(ranked.next().unwrap().0.1.as_str(), names[0]);
        }
        drop(ranked);
        assert!(scratch.is_empty());
        assert!(scratch.capacity() >= ids.len());
    }
}

#[test]
fn retained_rank_shares_only_current_unpaid_orders_and_never_tickets() {
    let dir = std::env::temp_dir().join(format!("wtn-shared-retained-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\noffer b p 60 {h}\noffer c p 40 {h}\n"
    );
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots = [0, 1, 2].map(|i| Session { ready: true, slot: Some(i), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slots: &mut [Session], i: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":i}}});
        reply(&mut market, Some("m"), false, slots, &mut cache, request).unwrap()["result"].take()
    };
    let plan = |limit| json!({"candidates":["a","b","c"],"prepare":true,"retain":true,"unit_cost":1,"min_margin":1,"limit":limit});
    let first = ask(&mut slots, 0, "reuse_exact", plan(1))["structuredContent"].take();
    let second = ask(&mut slots, 1, "reuse_exact", plan(3))["structuredContent"].take();
    assert_eq!(second["ids"], json!(["b", "c", "a"]));
    let original = slots[0].retained.as_ref().unwrap();
    let peer = slots[1].retained.as_ref().unwrap();
    assert!(Rc::ptr_eq(&original.ids, &peer.ids));
    assert!(Rc::ptr_eq(&original.ranked, &peer.ranked));
    let old = original.ranked.clone();
    let pay = json!({"ticket":first["ticket"]});
    assert_eq!(ask(&mut slots, 1, "commit_exact", pay.clone())["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(ask(&mut slots, 0, "commit_exact", pay)["structuredContent"]["status"], "paid");
    assert_eq!(slots[0].retained.as_ref().unwrap().paid, 1);
    assert_eq!(slots[1].retained.as_ref().unwrap().paid, 0);
    let resume = json!({"resume":second["resume"],"prepare":true,"unit_cost":1,"min_margin":1});
    let next = ask(&mut slots, 1, "reuse_exact", resume.clone())["structuredContent"].take();
    assert_eq!(next["ids"], json!(["c", "a"]));
    assert!(!Rc::ptr_eq(&old, &slots[1].retained.as_ref().unwrap().ranked));
    assert_eq!(ask(&mut slots, 0, "reuse_exact", resume)["structuredContent"]["ids"], next["ids"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{text}reuse b m src\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retained_rank_keeps_the_last_position_and_rebuilds_after_cancellation() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for event in ["deposit p 1000000000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, event).unwrap();
    }
    let mut arrivals = Arrivals::default();
    for i in 0..1024 {
        let id = format!("j{i:04}");
        let amount = if i == 1023 { 999_000_000 } else { 20 };
        ledger.add(0, &format!("offer {id} p {amount} {proof}")).unwrap();
        let RetainedIds::Names(ids) = Rc::get_mut(&mut arrivals.ids).unwrap() else { unreachable!() };
        ids.push(id.into());
    }
    let names = arrivals
        .rank(&ledger, "one", "m")
        .map(|id| id.resolve(&mut lines::Name::default()).to_string())
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 1024);
    assert_eq!(&names[..3], &["j1023", "j0000", "j0001"]);
    assert_eq!(std::mem::size_of_val(&*arrivals.ranked), 2048);
    arrivals.paid = 1023;
    assert_eq!(
        arrivals.rank(&ledger, "one", "m").next().unwrap().resolve(&mut lines::Name::default()).as_str(),
        "j1022"
    );
    ledger.add(0, "cancel j1023 p").unwrap();
    let mut ranked = arrivals.rank(&ledger, "two", "m");
    assert_eq!(ranked.next().unwrap().resolve(&mut lines::Name::default()).as_str(), "j0000");
    assert_eq!(ranked.count(), 1022);
}

#[test]
fn maker_prices_reuse_only_matching_revisions_and_bound_history() {
    let mut ledger = deals::Ledger::default();
    let hash = format!("sha256-{}", deals::hash(b"x"));
    ledger.add(0, "deposit p 500").unwrap();
    ledger.add(0, &format!("offer src p 10 {hash}")).unwrap();
    ledger.add(0, "prove src m 78").unwrap();
    ledger.add(0, &format!("offer a p 20 {hash}")).unwrap();
    ledger.add(0, &format!("offer b p 30 m {hash}")).unwrap();
    ledger.settle();
    let mut curves = MarketCurves::default();
    let first = curves.get(&ledger, "one", "m", 20, 1).marker.clone();
    for i in 1..8 {
        assert!(curves.get(&ledger, "one", &format!("r{i}"), 0, 512).totals.is_empty());
    }
    assert_eq!(curves.get(&ledger, "one", "m", 20, 1).marker, first);
    assert_eq!(curves.get(&ledger, "one", "m", 0, 512).totals, [28, 47]);
    let saved = curves.get(&ledger, "one", "r1", 0, 512).marker.clone();
    assert!(curves.get(&ledger, "one", "r8", 0, 512).totals.is_empty());
    assert_eq!(curves.get(&ledger, "one", "r1", 0, 512).marker, saved);
    for i in 9..24 {
        assert!(curves.get(&ledger, "one", &format!("r{i}"), 0, 512).totals.is_empty());
        assert_eq!(curves.rows.len(), 8);
    }
    assert_eq!(curves.get(&ledger, "one", "m", 0, 512).totals, [28, 47]);
    assert!(curves.get(&ledger, "one", "other", 0, 512).totals.is_empty());
    ledger.add(0, "cancel b p").unwrap();
    ledger.settle();
    assert_eq!(curves.get(&ledger, "two", "m", 0, 512).totals, [19]);
    assert_eq!(curves.rows.len(), 1);
    ledger.add(0, "cancel a p").unwrap();
    ledger.settle();
    assert!(curves.get(&ledger, "three", "m", 0, 512).totals.is_empty());
}

#[test]
fn router_shares_market_prices_but_retained_prices_follow_their_own_set() {
    let dir = std::env::temp_dir().join(format!("wtn-market-curve-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let text =
        format!("deposit p 500\noffer src p 10 {hash}\nprove src m 78\noffer a p 20 {hash}\noffer b p 30 m {hash}\n");
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, Some("m"), false, &mut sessions, &mut cache, request).unwrap()["result"].take()
    };
    let costs = json!({"who":"m","costs":"curve","limit":512});
    let mut retained = Vec::new();
    for (i, id) in ["a", "b"].into_iter().enumerate() {
        let preview =
            ask(i, "reuse_exact", json!({"candidates":[id],"prepare":true,"retain":true,"unit_cost":0,"min_margin":1}));
        let mut query = costs.clone();
        query["resume"] = preview["structuredContent"]["resume"].clone();
        assert!(query["resume"].is_string());
        retained.push(query);
    }
    for (i, expected) in [19, 28].into_iter().enumerate() {
        assert_eq!(ask(i, "reuse_costs", costs.clone())["structuredContent"]["totals"], json!([28, 47]));
        assert_eq!(ask(i, "reuse_costs", retained[i].clone())["structuredContent"]["totals"], json!([expected]));
        assert_eq!(ask(i, "reuse_costs", retained[1 - i].clone())["isError"], true);
        let mut ceiling = retained[i].clone();
        ceiling["costs"] = json!("ceiling");
        assert_eq!(ask(i, "reuse_costs", ceiling.clone())["structuredContent"]["max_unit_cost"], expected - 1);
        ceiling["min_margin"] = json!([expected, expected + 1, 0]);
        assert_eq!(
            ask(i, "reuse_costs", ceiling.clone())["structuredContent"]["max_unit_cost"],
            json!([0, null, expected - 1])
        );
        assert_eq!(ask(1 - i, "reuse_costs", ceiling)["isError"], true);
    }
    std::fs::write(&path, format!("{text}cancel b p\n")).unwrap();
    assert_eq!(ask(1, "reuse_costs", costs.clone())["structuredContent"]["totals"], json!([19]));
    assert_eq!(ask(1, "reuse_costs", retained[1].clone())["structuredContent"]["totals"], json!([]));
    retained[1]["costs"] = json!("ceiling");
    let empty = ask(1, "reuse_costs", retained[1].clone());
    assert_eq!(empty["structuredContent"].get("max_unit_cost"), Some(&Value::Null));
    assert_eq!(ask(0, "reuse_costs", json!({"who":"rival","costs":"curve"}))["structuredContent"]["totals"], json!([]));
    assert_eq!(ask(0, "reuse_costs", costs)["structuredContent"]["totals"], json!([19]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn market_policy_borrows_ranked_rows_at_every_byte_boundary() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    ledger.add(0, "deposit p 500000").unwrap();
    ledger.add(0, &format!("offer 증명 p 10 {proof}")).unwrap();
    ledger.add(0, "prove 증명 m 78").unwrap();
    for i in 0..512 {
        ledger.add(0, &format!("offer 일{i} p {} {proof}", 20 + i % 29)).unwrap();
    }
    ledger.settle();
    let (_, orders) = ledger.exact_matches("m", 3, 512);
    assert_eq!(orders.len(), 512);
    let mut budgets = vec![None, Some(0)];
    let mut bytes = 0;
    for (_, names) in orders.prices().take(8) {
        bytes += names + "reuse   \n".len() + 1;
        budgets.extend([Some(bytes - 1), Some(bytes), Some(bytes + 1)]);
    }
    for budget in budgets {
        for target in [None, Some((1, 3, 0)), Some((2, 3, 80)), Some((2, 3, 50000))] {
            let borrowed = PolicyPrefix::market(&orders, "m", budget, target);
            assert_eq!(borrowed.ranked.capacity(), 0);
            let (_, fresh) = ledger.exact_matches("m", 3, 512);
            let rows = fresh.map(|m| ExactOrder::Ranked((m.source, m.id, m.earned, m.amount, m.scanned)));
            let copied = policy_orders(rows, &ledger, "m", 3, budget, target).unwrap();
            assert_eq!(borrowed.totals, copied.totals);
            assert_eq!(borrowed.winner, copied.winner);
        }
    }
    assert_eq!(orders.count(), 512);
}

#[test]
fn policy_prefix_stops_only_after_the_cheapest_terms_fit() {
    let ledger = deals::Ledger::default();
    let rows = || (0..512).map(|i| ExactOrder::Ranked(("s".into(), "j".into(), 10, 11, i)));
    let bytes = "reuse j m s\n".len();
    for (minimum, budget, expected) in [
        (0, 0, None),
        (1, 1, Some(1)),
        (14, 1, None),
        (14, 2, Some(2)),
        (15, 512, Some(3)),
        (3584, 512, Some(512)),
        (3585, 512, None),
    ] {
        let mut orders = rows();
        let target = (2, 3, minimum);
        let prefix = policy_orders(&mut orders, &ledger, "m", 3, Some(bytes * budget), Some(target)).unwrap();
        let read = expected.unwrap_or((budget + 1).min(512));
        assert_eq!(prefix.winner, expected.map(|_| target));
        assert_eq!(prefix.ranked.len(), read);
        assert_eq!(orders.len(), 512 - read);
        if expected.is_none() {
            assert_eq!(prefix.totals.len(), budget);
        }
    }
    let full = policy_orders(rows(), &ledger, "m", 3, None, None).unwrap();
    assert_eq!(full.ranked.len(), 512);
    assert_eq!(full.totals.last(), Some(&5120));
    assert!(full.winner.is_none());
}

#[test]
fn profitable_prefix_matches_every_linear_cut_including_equal_rewards() {
    let mut totals = Vec::new();
    let mut rewards = Vec::new();
    for n in 0..=512 {
        for cost in (0..=130).chain([999_999_999, 1_000_000_000, MAX_COST]) {
            let active = rewards.iter().copied().take_while(|&v| v > cost);
            assert_eq!(profitable_prefix(&totals, cost), (active.clone().count(), active.sum()), "n={n} cost={cost}");
        }
        let next = if n < 4 { 1_000_000_000 } else { 129 - n / 4 };
        rewards.push(next);
        totals.push(totals.last().copied().unwrap_or(0) + next);
    }
}

#[test]
fn retained_prefix_stays_shared_across_repricing_and_rebuilds() {
    let prefix = "한".repeat(165);
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for event in ["deposit p 1000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, event).unwrap();
    }
    let mut set = Arrivals {
        prefix: prefix.clone(),
        ids: Rc::new(RetainedIds::Names(vec!["1".into(), "1가".into(), "2".into()])),
        ..Default::default()
    };
    for suffix in ["1가", "2"] {
        ledger.add(0, &format!("offer {prefix}{suffix} p 20 {proof}")).unwrap();
    }
    let rank = |set: &mut Arrivals, l: &deals::Ledger, rev: &str| {
        set.rank(l, rev, "m").map(|id| id.resolve(&mut lines::Name::default()).to_string()).collect::<Vec<_>>()
    };
    let first = rank(&mut set, &ledger, "one");
    assert_eq!(first, [format!("{prefix}1가"), format!("{prefix}2")]);
    assert_eq!(rank(&mut set, &ledger, "one"), first);
    ledger.add(0, &format!("cancel {prefix}1가 p")).unwrap();
    ledger.add(0, &format!("offer {prefix}1 p 40 {proof}")).unwrap();
    assert_eq!(rank(&mut set, &ledger, "two"), [format!("{prefix}1"), format!("{prefix}2")]);
    let RetainedIds::Names(ids) = &*set.ids else { panic!() };
    assert_eq!(ids.as_slice(), ["1", "1가", "2"]);
}

#[test]
fn incremental_rewards_match_fresh_prefixes_with_ties_and_changing_prices() {
    let marker = deals::Ledger::default().exact_marker("maker");
    for floor in [0, 5, 20, 99] {
        for limit in [1, 2, 10, 512] {
            let mut curve = RewardCurve { marker: marker.clone(), floor, limit, totals: vec![] };
            let mut rewards = Vec::new();
            for i in 0..530 {
                let value = (i * 37) % 101;
                curve.insert(value);
                rewards.push(value);
                rewards.sort_unstable_by(|a, b| b.cmp(a));
                for price in [0, 5, 20, 42, 100] {
                    for k in [1, limit, 512] {
                        if !curve.covers(price, k) {
                            continue;
                        }
                        let active: Vec<_> = rewards.iter().take(k).copied().take_while(|&v| v > price).collect();
                        assert_eq!(
                            profitable_prefix(&curve.totals[..k.min(curve.totals.len())], price),
                            (active.len(), active.iter().sum())
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn removing_tied_and_displaced_rewards_never_exposes_an_unknown_tail() {
    let marker = deals::Ledger::default().exact_marker("m");
    for limit in 1..=8 {
        for floor in 0..=5 {
            let mut curve = RewardCurve { marker: marker.clone(), floor, limit, totals: vec![] };
            let mut all = vec![];
            for i in 0..300 {
                if i % 5 < 3 || all.is_empty() {
                    let reward = (i * 13 % 9) as u64;
                    curve.insert(reward);
                    all.push(reward);
                } else {
                    let index = if i % 5 == 3 { 0 } else { (i * 17) % all.len() };
                    curve.remove(all.remove(index));
                }
                all.sort_unstable_by(|a, b| b.cmp(a));
                for price in 0..=9 {
                    for k in 1..=10 {
                        if curve.covers(price, k) {
                            let expected = all
                                .iter()
                                .take(k)
                                .take_while(|&&p| p > price)
                                .fold((0, 0), |(n, s), &p| (n + 1, s + p));
                            assert_eq!(profitable_prefix(&curve.totals[..k.min(curve.totals.len())], price), expected);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn job_numbers_preserve_padding_growth_and_utf8_prefixes() {
    for width in 1..=9 {
        for exponent in 0..=9 {
            let boundary = 10u32.pow(exponent);
            for n in [0, boundary - 1, boundary, boundary + 1, u32::MAX] {
                let mut id = String::from("한-7-");
                push_job_number(&mut id, n, width);
                assert_eq!(id, format!("한-7-{n:0width$}"));
            }
        }
    }
}

#[test]
fn sparse_group_keeps_exact_width_stride_and_visible_maker() {
    let mut ledger = deals::Ledger::default();
    ledger.add(0, "deposit p 10000").unwrap();
    let proof = format!("sha256-{}", "a".repeat(64));
    for (id, by) in [
        ("한01", ""),
        ("한0001", ""),
        ("한0000", ""),
        ("한0005", " m"),
        ("한0011", " mm"),
        ("한0003", ""),
        ("한0009", ""),
        ("한0013", ""),
        ("한00001", ""),
        ("다0001", ""),
    ] {
        ledger.add(0, &format!("offer {id} p 20{by} {proof}")).unwrap();
    }
    ledger.settle();
    let mut plans = vec![json!({"candidates":{"prefix":"한","first":"0001","step":4,"count":1024}}); 4];
    let ids = sparse_group(&ledger, "m", &plans).unwrap();
    assert_eq!(ids, [0, 1, 3, 5, 9, 13]);
    let spec = &plans[0]["candidates"];
    let selected = selected_numbers(job_range(spec).unwrap().2, Some(&ids), spec);
    assert_eq!(selected.collect::<Vec<_>>(), [1, 5, 9, 13]);
    plans[0]["candidates"]["prefix"] = json!("다");
    assert!(sparse_group(&ledger, "m", &plans).is_none());
}

#[test]
fn exact_ranges_reproduce_order_padding_and_growth_or_keep_the_text() {
    for (prefix, first, step, count) in [("한-7-", "0098", 7, 32), ("", "999", 1, 512), ("x000", "00000", 2, 32768)] {
        let names = (0..count)
            .map(|i| format!("{prefix}{:0width$}", first.parse::<usize>().unwrap() + i * step, width = first.len()))
            .collect::<Vec<_>>();
        let encoded = ordered_range(names.iter().map(String::as_str)).unwrap();
        let (_, mut ids) = compact_jobs(&encoded).unwrap();
        for name in &names {
            assert_eq!(ids.next(), Some(name.as_str()));
        }
        assert!(ids.next().is_none());
    }
    let base = (0..100).map(|i| format!("job{i:03}")).collect::<Vec<_>>();
    for end in ["099", "098", "102", "0100", "+100", "10", "100a", "1000000000"] {
        let last = format!("job{end}");
        assert!(ordered_range(base.iter().map(String::as_str).chain([last.as_str()])).is_none());
    }
    assert!(ordered_range(["x1", "x2"].into_iter()).is_none());
}

#[test]
fn uncertain_observations_bind_visible_jobs_to_the_read_revision_only() {
    let dir = std::env::temp_dir().join(format!("wtn-observe-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let initial = format!("deposit p 500\noffer a p 20 {hash}\noffer b p 30 {hash}\nprove b m 78\n");
    std::fs::write(&path, &initial).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut result = uncertain_exact(
        "written but revision uncertain: test".into(),
        "old",
        "m",
        "reuse b m src\nreuse a m src\nreuse c m src\n",
        7,
        false,
    )
    .unwrap();
    let first = observe_uncertain(&mut m, &result).unwrap();
    assert_eq!(first["counts"], json!({"paid":1,"offered":1,"missing":1}));
    assert_eq!(first["cost"], 7);
    assert_eq!(first["gross"], 30);
    result["verify_costs"] = json!([{"count":1,"cost":2},{"count":2,"cost":5}]);
    let grouped = observe_uncertain(&mut m, &result).unwrap();
    assert_eq!(grouped["revision"], first["revision"]);
    assert_eq!(grouped["rows"][0][8], json!({"paid":1}));
    assert_eq!(grouped["rows"][1][8], json!({"offered":1,"missing":1}));
    let changed = format!("{initial}reuse a m b\n");
    std::fs::write(&path, &changed).unwrap();
    let later = observe_uncertain(&mut m, &result).unwrap();
    assert_ne!(later["revision"], first["revision"]);
    assert_eq!(later["rows"][1][8], json!({"paid":1,"missing":1}));
    assert_eq!(result["retry"], false);
    assert_eq!(result["status"], "revision_uncertain");
    assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn uncertain_writes_identify_only_attempted_ids_and_never_signal_payment() {
    let events = "reuse x m src\nreuse 누락 m src\nreuse later m src\n";
    for status in ["durability", "revision"] {
        let message = format!("written but {status} uncertain: test");
        let value =
            uncertain_exact(message, "old", "m", &events[..events.find("reuse later").unwrap()], 5, true).unwrap();
        assert_eq!(value["status"], format!("{status}_uncertain"));
        assert_eq!(value["previous_revision"], "old");
        assert_eq!(value["verify_ids"], "x 누락");
        assert_eq!(value["who"], "m");
        assert_eq!(value["cost"], 5);
        assert_eq!(value["retry"], false);
        for key in ["next", "next_revision", "earnings", "reconcile_ids", "ticket"] {
            assert!(value.get(key).is_none());
        }
    }
    for error in ["ledger_changed", "statement 2: written but durability uncertain: test"] {
        assert_eq!(uncertain_exact(error.into(), "old", "m", events, 5, true).unwrap_err(), error);
    }
}

#[test]
fn reviewed_payments_match_individual_receipts_and_reject_balance_drift() {
    let dir = std::env::temp_dir().join(format!("wtn-balance-receipt-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 50000\noffer src p 10 {h}\nprove src m 78\ngrant m 17\ngrant p 6\n");
    let mut events = String::new();
    for i in 0..256 {
        text.push_str(&format!("offer j{i} p 20 {h}\n"));
        events.push_str(&format!("reuse j{i} m src\n"));
    }
    std::fs::write(dir.join("market.deals"), text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let (before, revision) = market.deals.read_versioned().unwrap();
    let mut totals = BatchTotals {
        count: 255,
        scanned: 256,
        gross: 5120,
        fee: 256,
        earned: 256 * 19 - 5,
        event_bytes: None,
        next_event_bytes: None,
    };
    assert!(Settlement::review(before, "m", &totals).is_none());
    totals.count = 256;
    let mut review = Settlement::review(before, "m", &totals).unwrap();
    assert!(review.receipt(before, "m", 512).is_none());
    let (next, expected) = market
        .deals
        .add_at_with(&events, &revision, |ledger| earnings(ledger, "m", Jobs::Published(&events), 512, true).unwrap())
        .unwrap();
    let (after, actual) = market.deals.read_versioned().unwrap();
    assert_eq!(actual, next);
    assert_eq!(expected["free"], 5);
    assert_eq!(review.receipt(after, "m", 512).unwrap(), expected);
    assert!(review.receipt(after, "other", 512).is_none());
    review.earned -= 1;
    assert!(review.receipt(after, "m", 512).is_none());
    review.earned += 1;
    review.before.free += 1;
    assert!(review.receipt(after, "m", 512).is_none());
    review.before.free -= 1;
    review.fees += 1;
    assert!(review.receipt(after, "m", 512).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn summary_keeps_paid_state_and_reconciliation_ids_on_receipt_failures() {
    let dir = std::env::temp_dir().join(format!("wtn-reconcile-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("market.deals"), "deposit p 100\noffer x p 10\n").unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let (_, rev) = market.deals.read_versioned().unwrap();
    let events = "reuse x m src\nreuse 누락 m src\n";
    let mut partial = json!({"status":"paid"});
    let receipt = earnings(market.deals.read().unwrap(), "m", Jobs::Published(events), 0, true);
    attach_earnings(&mut partial, &rev, events, true, receipt);
    assert_eq!(partial["earnings"]["counts"], json!({"offered":1,"missing":1}));
    let mut absent = json!({"status":"paid"});
    attach_earnings(&mut absent, &rev, events, true, Err("receipt unavailable".into()));
    assert!(absent["earnings_error"].is_string());
    for r in [partial, absent] {
        assert_eq!(r["status"], "paid");
        assert_eq!(r["reconcile_ids"], "x 누락");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn response_budget_counts_escaped_utf8_and_exact_boundaries() {
    for value in
        [json!({"nested":[null,true,false,123,-7,"\n\t\r\"\\\u{0001}","한글 🚀"]}), json!({"items":vec!["한\n\"";128]})]
    {
        assert_eq!(json_bytes(&value), value.to_string().len());
    }
    for len in [LIMIT / 2 - 1, LIMIT / 2, LIMIT / 2 + 1] {
        let value = Value::String("x".repeat(len - 2));
        assert_eq!(json_bytes(&value), len);
    }
}

#[test]
fn shuffled_decimal_jobs_prove_completeness_before_reconstructing_a_range() {
    let mut keys = (0..32768).map(|i| format!("일-{:06}", 31000 + (i * 997) % 32768)).collect::<Vec<_>>();
    let text = keys.join(" ");
    let mut sequence = job_sequence(&text).unwrap();
    for i in 31000..63768 {
        assert_eq!(sequence.next().unwrap(), format!("일-{i:06}"));
    }
    assert!(sequence.next().is_none());
    let first = keys[0].clone();
    keys[0] = "일-063769".into();
    let text = keys.join(" ");
    let mut sparse = job_sequence(&text).unwrap();
    for i in (31001..63768).chain([63769]) {
        assert_eq!(sparse.next().unwrap(), format!("일-{i:06}"));
    }
    assert!(sparse.next().is_none());
    for replacement in ["일-096537", "일-+31000", "일-31000", "일-03100a", "월-031000"] {
        keys[0] = replacement.into();
        let input = json!(keys.join(" "));
        assert!(job_sequence(input.as_str().unwrap()).is_none());
        assert!(distinct_job_ids(&input).is_ok());
    }
    keys[0] = first;
    keys[32767] = keys[0].clone();
    assert!(distinct_job_ids(&json!(keys.join(" "))).is_err());
}

#[test]
fn decimal_jobs_wrap_only_within_a_single_span_and_sort_fixed_width_fallbacks() {
    for (n, stride) in [(256, 8), (257, 9), (32768, 2), (32768, 3)] {
        let mut keys = (0..n).map(|i| format!("한{:08}", 65530 + i * stride)).collect::<Vec<_>>();
        keys.rotate_left(n / 2);
        let value = json!(keys.join(" "));
        assert_eq!(job_sequence(value.as_str().unwrap()).is_some(), stride <= 8 && (n - 1) * stride < 65536);
        let (_, mut ids) = distinct_job_ids(&value).unwrap();
        keys.sort_unstable();
        for expected in &keys {
            assert_eq!(ids.next(), Some(expected.as_str()));
        }
        assert!(ids.next().is_none());
        keys[0] = keys[n - 1].clone();
        assert!(distinct_job_ids(&json!(keys.join(" "))).is_err());
    }
}

#[test]
fn decimal_jobs_preserve_variable_width_names_and_long_utf8_boundaries() {
    for width in [1, 3] {
        let names = (0..2000).map(|i| format!("일-{:0width$}", (i * 997) % 2000)).collect::<Vec<_>>();
        let text = names.join(" ");
        let mut sequence = job_sequence(&text).unwrap();
        for i in 0..2000 {
            assert_eq!(sequence.next().unwrap(), format!("일-{i:0width$}"));
        }
        assert!(sequence.next().is_none());
    }
    for input in ["1 02 3", "01 2 3", "00 0 1", "001 02 003", "10 09 8"] {
        assert!(job_sequence(input).is_none());
    }
    for bytes in [4095, 4096] {
        let long = "한".repeat(bytes / 3) + &"a".repeat(bytes % 3);
        let value = json!(format!("z {long} x 9 09"));
        let (_, mut ids) = distinct_job_ids(&value).unwrap();
        for key in ["09", "9", "x", "z", long.as_str()] {
            assert_eq!(ids.next(), Some(key));
        }
        assert!(ids.next().is_none());
        assert!(distinct_job_ids(&json!(format!("z {long} x {long}"))).is_err());
    }
}

#[test]
fn wire_reply_handles_short_writes_and_flushes_each_line() {
    #[derive(Default)]
    struct Sink {
        bytes: Vec<u8>,
        flushes: usize,
        fail_at: Option<usize>,
        fail_flush: bool,
    }
    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let left = self.fail_at.unwrap_or(usize::MAX) - self.bytes.len();
            if left == 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let n = buf.len().min(7).min(left);
            self.bytes.extend_from_slice(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            if self.fail_flush {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(())
        }
    }
    let large = json!({"name":"a".repeat(20000),"nested":["한글\n\t\\\"\u{0001}".repeat(2000)]});
    let mut sink = Sink::default();
    for (i, value) in [large.clone(), json!({"id":42})].iter().enumerate() {
        write_reply(&mut sink, value).unwrap();
        assert_eq!(sink.flushes, i + 1);
        assert_eq!(sink.bytes, format!("{value}\n").as_bytes());
        sink.bytes.clear();
    }
    for (fail_at, fail_flush) in [(Some(0), false), (Some(8193), false), (None, true)] {
        let mut sink = Sink { fail_at, fail_flush, ..Sink::default() };
        assert_eq!(write_reply(&mut sink, &large).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }
}

#[test]
fn wire_reply_paging_counts_escape_bytes_at_exact_limits() {
    let ids = json!(["a", "b", "c"]);
    let first = json!({"text":"한글\n\"\\\u{0000}".repeat(1024)});
    let second = json!(0);
    let size = json!([first, second]).to_string().len();
    let query = |rows: &[Value], _: &str| Ok([first.clone(), second.clone(), Value::Null][rows.len()].clone());
    for (limit, expected) in [(size - 1, 1), (size, 2), (size + 4, 2), (size + 5, 3)] {
        let page = indexed(&ids, Some(limit), query).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), expected);
        assert_eq!(page["next_index"], if expected < 3 { json!(expected) } else { Value::Null });
    }
    let one = first.to_string().len() + 2;
    assert!(indexed(&ids, Some(one - 1), query).unwrap_err().contains(&format!("needs {one} bytes")));
}

#[test]
fn retained_numeric_storage_preserves_padding_and_lexical_ties() {
    for (first, step, ranks) in [
        ("0", 1, vec![0]),
        ("9", 1, vec![1, 13, 15]),
        ("00001", 2, vec![0, 7, 14, 21]),
        ("00001", 7, vec![0, 7, 14, 30]),
        ("098", 1, vec![1, 2, 7, 9999]),
        ("000", 1, vec![0, 1, 10, 100, 101, 999, 1000, 1001, 10000, 100000000, 999999999]),
        ("0", 1, (0..32768).collect()),
        ("999999999", 1, vec![0]),
        ("0", 1, vec![1, 9, 10, 11]),
        ("000000000", 1, vec![0, 4, 999999999]),
    ] {
        let mut expected = ranks
            .iter()
            .map(|&rank| {
                format!("고객-{:0width$}", first.parse::<i64>().unwrap() + rank as i64 * step, width = first.len())
            })
            .collect::<Vec<_>>();
        expected.sort();
        let ids = RetainedIds::numbers(first, step, ranks);
        assert!(!matches!(ids, RetainedIds::Names(_)));
        let mut buffer = lines::Name::default();
        let actual = (0..ids.len()).map(|i| ids.get("고객-", i).resolve(&mut buffer).to_string()).collect::<Vec<_>>();
        for (i, id) in expected.iter().enumerate() {
            let suffix = id.strip_prefix("고객-").unwrap();
            assert_eq!(ids.position(suffix), Some(i));
            assert_eq!(ids.position(&format!("0{suffix}")), None);
            assert_eq!(ids.position(&format!("+{suffix}")), None);
        }
        assert_eq!(actual, expected);
    }
}

#[test]
fn sparse_retained_positions_match_direct_scan_after_cancellation() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for line in ["deposit p 10000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, line).unwrap();
    }
    for (id, by) in [
        ("한001", ""),
        ("한003", " m"),
        ("한005", " n"),
        ("한007", ""),
        ("한0001", ""),
        ("한01", ""),
        ("한002", ""),
        ("다003", ""),
        ("한8191", ""),
    ] {
        ledger.add(0, &format!("offer {id} p 30{by} {proof}")).unwrap();
    }
    ledger.add(0, "cancel 한001 p").unwrap();
    let mut names: Vec<_> = (0..4096).map(|i| lines::name!("{:03}", 2 * i + 1)).collect();
    names.sort_unstable();
    let sets = [
        RetainedIds::Names(names),
        RetainedIds::numbers("001", 2, (0..4096).collect()),
        RetainedIds::numbers("0001", 2, (0..4096).collect()),
    ]
    .map(Rc::new);
    let read = |ledger: &deals::Ledger| {
        sets.each_ref().map(|ids| {
            let mut set = Arrivals { prefix: "한".into(), ids: ids.clone(), ..Default::default() };
            set.rank(ledger, "v", "m").map(|id| id.resolve(&mut lines::Name::default()).to_string()).collect::<Vec<_>>()
        })
    };
    assert!(ledger.proof_ids_below("m", 512).is_none());
    let direct = read(&ledger);
    assert_eq!(direct[0], ["한003", "한007", "한8191"]);
    assert_eq!(direct[1], direct[0]);
    assert_eq!(direct[2], ["한0001", "한8191"]);
    ledger.settle();
    assert!(ledger.proof_ids_below("m", 512).is_some());
    assert_eq!(read(&ledger), direct);
}

#[test]
fn retained_rank_skips_only_disjoint_edits_with_complete_history() {
    let mut ledger = deals::Ledger::default();
    let proof = |text| format!("sha256-{}", deals::hash(text));
    let x = proof(b"x");
    let y = proof(b"y");
    for line in [
        "deposit p 1000000",
        &format!("offer src p 10 {x}"),
        "prove src m 78",
        &format!("offer 한003 p 30 {x}"),
        &format!("offer 한005 p 50 {y}"),
        &format!("offer 한999 p 70 {x}"),
    ] {
        ledger.add(0, line).unwrap();
    }
    let mut set = Arrivals::watched(
        deals::PhaseIds::Numbers { prefix: "한".into(), first: "001".into(), step: 2, ranks: (0..4096).collect() },
        String::new(),
    );
    let read = |set: &mut Arrivals, l: &deals::Ledger, rev: &str| {
        set.rank(l, rev, "m").map(|id| id.resolve(&mut lines::Name::default()).to_string()).collect::<Vec<_>>()
    };
    assert_eq!(read(&mut set, &ledger, "a"), ["한999", "한003"]);
    let prior = set.ranked.clone();
    for id in ["한0003", "한004", "한8193", "한-03", "다003"] {
        ledger.add(0, &format!("offer {id} p 99 {x}")).unwrap();
        assert_eq!(read(&mut set, &ledger, id), ["한999", "한003"]);
        assert!(Rc::ptr_eq(&prior, &set.ranked));
    }
    ledger.add(0, &format!("offer src2 p 10 {y}")).unwrap();
    ledger.add(0, "prove src2 m 79").unwrap();
    assert_eq!(read(&mut set, &ledger, "b"), ["한999", "한005", "한003"]);
    ledger.add(0, "cancel 한999 p").unwrap();
    assert_eq!(read(&mut set, &ledger, "c"), ["한005", "한003"]);
    ledger.add(0, &format!("offer 한8191 p 100 {x}")).unwrap();
    for i in 0..256 {
        ledger.add(0, &format!("offer outside{i} p 10 {x}")).unwrap();
    }
    assert_eq!(read(&mut set, &ledger, "d"), ["한8191", "한005", "한003"]);
}

#[test]
fn retained_rank_matches_full_sort_and_preserves_deep_pages() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for line in ["deposit p 1000000000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, line).unwrap();
    }
    let mut set = Arrivals::watched(
        deals::PhaseIds::Numbers { prefix: "j".into(), first: "0000".into(), step: 1, ranks: (0..4097).collect() },
        String::new(),
    );
    let mut expected = Vec::new();
    for i in 0..4097usize {
        let value = match i {
            4096 => 800000000,
            511 | 512 => 255,
            513 => 254,
            514 => 256,
            _ => 10 + (i * 7919) % 97,
        };
        if i == 514 {
            ledger.add(0, "grant p 250").unwrap();
        }
        ledger.add(0, &format!("offer j{i:04} p {value} {proof}")).unwrap();
        let c = ledger.active_claim(&format!("j{i:04}")).unwrap();
        expected.push((std::cmp::Reverse(c.reward.split_fee().1.earned), std::cmp::Reverse(c.amount), i as u16));
    }
    expected.sort_unstable();
    let mut expected: Vec<_> = expected.into_iter().map(|x| x.2).collect();
    assert_eq!(set.rank(&ledger, "a", "m").count(), expected.len());
    assert_eq!(&*set.ranked, expected);
    ledger.add(0, "cancel j4096 p").unwrap();
    expected.remove(0);
    assert_eq!(set.rank(&ledger, "b", "m").count(), expected.len());
    assert_eq!(&*set.ranked, expected);
    for &i in &expected[..10] {
        ledger.add(0, &format!("reuse j{i:04} m src")).unwrap();
    }
    set.paid = 10;
    set.revision = "c".into();
    assert_eq!(set.rank(&ledger, "c", "m").count(), expected.len() - 10);
    assert_eq!(&*set.ranked, expected);
    assert_eq!(set.paid, 10);
}

#[test]
fn range_tickets_bind_reviewed_order_and_keep_repricing_local() {
    let dir = std::env::temp_dir().join(format!("wtn-range-review-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 50000\noffer src p 10 {h}\nprove src m 78\n");
    let mut expected = String::new();
    for i in 0..512 {
        text.push_str(&format!("offer j{i:04} p 20 {h}\n"));
        expected.push_str(&format!("reuse j{i:04} m src\n"));
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], slot: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap()["result"].take()
    };
    let mut args = json!({"prepare":true,"range_ids":true,"unit_cost":2,"min_margin":1,"limit":512});
    let a = ask(&mut sessions, 0, "reuse_exact", args.clone());
    let b = ask(&mut sessions, 1, "reuse_exact", args.clone());
    assert_ne!(a["structuredContent"]["ticket"], b["structuredContent"]["ticket"]);
    let batch = sessions[0].pending.as_ref().unwrap();
    let peer = sessions[1].pending.as_ref().unwrap();
    assert!(Rc::ptr_eq(&batch.events, &peer.events));
    assert!(Rc::ptr_eq(batch.summary.as_ref().unwrap(), peer.summary.as_ref().unwrap()));
    assert_eq!(batch.events.text.capacity(), 0);
    assert_eq!(batch.events.materialize(batch.end, "m").unwrap(), expected);
    assert!(batch.events.materialize(batch.end, "x").is_err());
    assert!(batch.events.materialize(batch.end - 1, "m").is_err());
    args["min_margin"] = json!(99999);
    let declined = ask(&mut sessions, 1, "reuse_exact", args);
    assert_eq!(declined["structuredContent"]["eligible"], false);
    assert!(sessions[1].pending.is_none());
    let batch = sessions[0].pending.as_mut().unwrap();
    let events = Rc::get_mut(&mut batch.events).unwrap();
    events.range.as_mut().unwrap().ids["first"] = json!("0001");
    let err = ask(&mut sessions, 0, "commit_exact", json!({"ticket":a["structuredContent"]["ticket"]}));
    assert_eq!(err["isError"], true);
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_keeps_ticket_terms_and_revision_local() {
    let dir = std::env::temp_dir().join(format!("wtn-shared-summary-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!("deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\n");
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 3] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], i: usize, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"reuse_exact","arguments":args,"_meta":{"io.github.kimjooyoon/session":i}}});
        let mut response = reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap();
        response["result"].take()
    };
    let args = json!({"prepare":true,"summary":true,"unit_cost":1,"min_margin":1});
    let a = ask(&mut sessions, 0, args.clone());
    let b = ask(&mut sessions, 1, args.clone());
    assert_ne!(a["structuredContent"]["ticket"], b["structuredContent"]["ticket"]);
    let first = sessions[0].pending.as_ref().unwrap();
    let second = sessions[1].pending.as_ref().unwrap();
    assert!(Rc::ptr_eq(&first.events, &second.events));
    assert!(Rc::ptr_eq(first.summary.as_ref().unwrap(), second.summary.as_ref().unwrap()));
    let mut larger = args.clone();
    larger["limit"] = json!(256);
    let same = ask(&mut sessions, 1, larger);
    assert_eq!(same, b);
    assert!(Rc::ptr_eq(
        sessions[0].pending.as_ref().unwrap().summary.as_ref().unwrap(),
        sessions[1].pending.as_ref().unwrap().summary.as_ref().unwrap()
    ));
    let mut other = args.clone();
    other["unit_cost"] = json!(2);
    let c = ask(&mut sessions, 2, other);
    assert_eq!(c["structuredContent"]["margin"], 26);
    let third = sessions[2].pending.as_ref().unwrap();
    assert!(Rc::ptr_eq(&sessions[0].pending.as_ref().unwrap().events, &third.events));
    assert_eq!(third.cost, 2);
    let mut repriced = args.clone();
    repriced["min_margin"] = json!(28);
    let rejected = ask(&mut sessions, 2, repriced.clone());
    assert_eq!(rejected["structuredContent"]["eligible"], false);
    assert!(rejected["structuredContent"].get("ticket").is_none());
    assert!(sessions[2].pending.is_none());
    repriced["min_margin"] = json!(27);
    let accepted = ask(&mut sessions, 2, repriced);
    assert_eq!(accepted["structuredContent"]["margin"], 27);
    assert_ne!(accepted["structuredContent"]["ticket"], a["structuredContent"]["ticket"]);
    assert!(Rc::ptr_eq(
        sessions[0].pending.as_ref().unwrap().summary.as_ref().unwrap(),
        sessions[2].pending.as_ref().unwrap().summary.as_ref().unwrap()
    ));
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "offer b p 20 {h}").unwrap();
    let fresh = ask(&mut sessions, 1, args.clone());
    assert_eq!(fresh["structuredContent"]["count"], 2);
    assert_eq!(fresh["structuredContent"]["margin"], 45);
    assert!(!Rc::ptr_eq(&sessions[0].pending.as_ref().unwrap().events, &sessions[1].pending.as_ref().unwrap().events));
    let mut stale = args.clone();
    stale["if_revision"] = a["structuredContent"]["revision"].clone();
    assert_eq!(ask(&mut sessions, 0, stale)["isError"], true);
    assert!(sessions[0].pending.is_none());
    let mut full = args.clone();
    full["limit"] = json!(2);
    ask(&mut sessions, 0, full.clone());
    full["unit_cost"] = json!(18);
    let changed = ask(&mut sessions, 2, full.clone());
    assert_eq!(changed["structuredContent"]["margin"], 11);
    assert_eq!(sessions[2].pending.as_ref().unwrap().cost, 36);
    assert!(Rc::ptr_eq(
        sessions[0].pending.as_ref().unwrap().summary.as_ref().unwrap(),
        sessions[2].pending.as_ref().unwrap().summary.as_ref().unwrap()
    ));
    full["unit_cost"] = json!(19);
    let cut = ask(&mut sessions, 2, full);
    assert_eq!(cut["structuredContent"]["count"], 1);
    assert_eq!(cut["structuredContent"]["margin"], 9);
    let mut scoped = args;
    scoped["candidates"] = json!(["a"]);
    let scoped = ask(&mut sessions, 0, scoped);
    assert_eq!(scoped["structuredContent"]["count"], 1);
    assert!(sessions[0].pending.as_ref().unwrap().summary.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_declined_previews_never_authorize_a_payment() {
    let dir = std::env::temp_dir().join(format!("wtn-declined-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    std::fs::write(&path, format!("deposit p 5000\noffer src p 10 {h}\nprove src m 78\n")).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], slot: usize, unit: u64, minimum: u64| {
        let args = json!({"prepare":true,"summary":true,"limit":1,"unit_cost":unit,"min_margin":minimum});
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"reuse_exact","arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap()["result"]["structuredContent"].take()
    };
    let empty = ask(&mut sessions, 0, 0, 1);
    let zero = ask(&mut sessions, 1, 0, 0);
    assert_eq!(zero, empty);
    assert_eq!(zero["eligible"], false);
    assert!(Rc::ptr_eq(sessions[0].declined.as_ref().unwrap(), sessions[1].declined.as_ref().unwrap()));
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "offer a p 30 {h}").unwrap();
    let low = ask(&mut sessions, 0, 0, 29);
    assert_eq!(low["margin"], 28);
    let lower = ask(&mut sessions, 1, 9, 20);
    assert_eq!(lower["margin"], 19);
    assert!(lower.get("ticket").is_none());
    assert!(sessions.iter().all(|s| s.pending.is_none()));
    assert!(Rc::ptr_eq(sessions[0].declined.as_ref().unwrap(), sessions[1].declined.as_ref().unwrap()));
    let hit = ask(&mut sessions, 1, 9, 19);
    assert!(hit["ticket"].is_string());
    assert!(sessions[1].declined.is_none());
    let events = Rc::downgrade(&sessions[1].pending.as_ref().unwrap().events);
    assert_eq!(ask(&mut sessions, 1, 9, 20)["eligible"], false);
    assert!(events.upgrade().is_none());
    assert!(sessions[1].pending.is_none());
    writeln!(file, "offer b p 50 {h}").unwrap();
    let fresh = ask(&mut sessions, 0, 0, 29);
    assert_eq!(fresh["eligible"], true);
    assert_ne!(fresh["revision"], low["revision"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_limit_changes_require_a_proven_end_of_scan() {
    let mut summary = BatchSummary {
        totals: BatchTotals {
            count: 2,
            scanned: 5,
            gross: 50,
            fee: 3,
            earned: 47,
            event_bytes: Some(28),
            next_event_bytes: None,
        },
        revision: "r".into(),
        limit: 4,
        budget: Some(100),
        policy: None,
        unit: 0,
        minimum: 0,
        last_reward: 19,
    };
    assert!(summary.covers(3, Some(100)));
    assert!(summary.covers(512, Some(100)));
    assert!(!summary.covers(2, Some(100)));
    assert!(!summary.covers(1, Some(100)));
    assert!(!summary.covers(4, None));
    assert!(!summary.covers(4, Some(101)));
    summary.totals.next_event_bytes = Some(80);
    assert!(!summary.covers(512, Some(100)));
    summary.totals.next_event_bytes = None;
    summary.policy = Some(("policy".into(), 0));
    assert!(!summary.covers(512, Some(100)));
    summary.policy = None;
    summary.limit = 2;
    assert!(!summary.covers(512, Some(100)));
    assert!(summary.covers(2, Some(100)));
}

#[test]
fn shared_summary_shorter_tickets_match_fresh_selection_and_hash_only_their_events() {
    let dir = std::env::temp_dir().join(format!("wtn-shorter-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 500000\ndeposit m 50000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..1400 {
        let payer = if i % 41 == 0 { "m" } else { "p" };
        text.push_str(&format!("offer j{i:04} {payer} {} {h}\n", 80 - i / 100));
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], slot: usize, limit: usize| {
        let args = json!({"prepare":true,"summary":true,"limit":limit,"unit_cost":slot+1,"min_margin":1,"max_event_bytes":1048576});
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"reuse_exact","arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap()["result"]["structuredContent"].take()
    };
    let long = ask(&mut sessions, 0, 1300);
    assert_eq!(long["count"], 1300);
    for limit in [1, 39, 40, 41, 96, 97, 98, 512, 862, 863, 1100, 1299] {
        let short = ask(&mut sessions, 1, limit);
        let first = sessions[0].pending.as_ref().unwrap();
        let second = sessions[1].pending.as_ref().unwrap();
        assert!(Rc::ptr_eq(&first.events, &second.events));
        assert!(second.end < first.end);
        assert_eq!(second.events.text[..second.end].lines().count(), limit);
        assert_eq!(second.events.digest(second.end), deals::hash(&second.events.text.as_bytes()[..second.end]));
        let mut clean = [Session::default(), Session { ready: true, slot: Some(1), ..Session::default() }];
        assert_eq!(short, ask(&mut clean, 1, limit));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_rising_limits_approve_only_the_requested_events() {
    let dir = std::env::temp_dir().join(format!("wtn-rising-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 500000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..1100 {
        text.push_str(&format!("offer j{i:04} p 30 {h}\n"));
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 6] = std::array::from_fn(|i| Session { slot: Some(i as u8), ..Session::default() });
    for (slot, limit) in [850, 851, 852, 911, 1099, 1100].into_iter().enumerate() {
        let mut args = json!({"prepare":true,"summary":true,"limit":limit,"unit_cost":slot+1,"min_margin":1,"max_event_bytes":1048576});
        let mut clean = Session { slot: Some(slot as u8), ..Session::default() };
        let expected = reuse_exact(&mut m, "m", &mut args.clone(), &mut clean, (&[], &[])).unwrap();
        let (before, rest) = sessions.split_at_mut(slot);
        let (session, after) = rest.split_first_mut().unwrap();
        let actual = reuse_exact(&mut m, "m", &mut args, session, (before, after)).unwrap();
        assert_eq!(actual, expected);
        let batch = session.pending.as_ref().unwrap();
        assert_eq!(batch.events.text[..batch.end].lines().count(), limit);
        if (2..=4).contains(&slot) {
            assert_eq!(batch.events.text.lines().count(), 1100);
            assert!(batch.end < batch.events.text.len());
            if slot > 2 {
                assert!(Rc::ptr_eq(&batch.events, &before[2].pending.as_ref().unwrap().events));
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn interleaved_first_slots_still_check_all_later_jobs() {
    let a = "reuse a m src\nreuse c m src\nreuse e m src\n";
    let b = "reuse b m src\nreuse d m src\nreuse f m src\n";
    let c = "reuse x m src\nreuse y m src\nreuse z m src\n";
    assert!(!group_overlaps([a, b, c].into_iter(), 9));
    assert!(group_overlaps([a, b, c, c].into_iter(), 12));
    assert!(group_overlaps([a, b, c, a].into_iter(), 12));
}

#[test]
fn group_bounds_use_interior_extremes_and_resolve_interleaved_jobs() {
    let a = "reuse 한3 m src\nreuse 한1 m src\nreuse 한9 m src\nreuse 한5 m src\n";
    let b = "reuse 한8 m src\nreuse 한2 m src\nreuse 한4 m src\n";
    let c = "reuse 가 m src\nreuse 나 m src\nreuse 다 m src\n";
    let d = "reuse 한99 m src\nreuse 한9 m src\nreuse 한91 m src\n";
    let e = "reuse 한0 m src\nreuse 한1 m src\nreuse 한01 m src\n";
    assert!(!group_overlaps([a, c].into_iter(), 7));
    assert!(!group_overlaps([c, b, a].into_iter(), 10));
    assert!(group_overlaps([d, c, a].into_iter(), 10));
    assert!(group_overlaps([c, a, e].into_iter(), 10));
    assert!(group_overlaps([a, a].into_iter(), 8));
}

#[test]
fn repriced_ranges_keep_one_disjoint_origin_and_recheck_terms() {
    let dir = std::env::temp_dir().join(format!("wtn-reprice-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 50000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..900 {
        text += &format!("offer j{i:04} p 20 {h}\n");
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 6] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let plan = |slot, first, unit| json!({"slot":slot,"candidates":{"prefix":"j","first":first,"count":300},"unit_cost":unit,"min_margin":1,"limit":300});
    let group = |a, b| json!({"plans":[a,b],"range_ids":true,"group_ticket":true});
    let first =
        prepare_group(&mut m, "m", &mut sessions, &mut None, &mut group(plan(0, "0000", 1), plan(1, "0300", 2)))
            .unwrap();
    let mut next = group(plan(2, "0000", 3), plan(3, "0300", 4));
    let rev = first["revision"].as_str().unwrap();
    let plans = next["plans"].as_array().unwrap();
    assert!(reviewed_ranges(&sessions, plans, "m", rev).is_some());
    assert!(reviewed_ranges(&sessions, plans, "other", rev).is_none());
    assert!(reviewed_ranges(&sessions, plans, "m", "other").is_none());
    for (field, bad) in [("limit", 299), ("unit_cost", 19)] {
        let mut invalid = next.clone();
        invalid["plans"][1][field] = bad.into();
        assert!(reviewed_ranges(&sessions, invalid["plans"].as_array().unwrap(), "m", rev).is_none());
    }
    let mut rejected = next.clone();
    rejected["plans"][1]["min_margin"] = 100000.into();
    assert!(prepare_group(&mut m, "m", &mut sessions, &mut None, &mut rejected).is_err());
    assert!(sessions[2].pending.is_none());
    let priced = prepare_group(&mut m, "m", &mut sessions, &mut None, &mut next).unwrap();
    assert_eq!(priced["results"][0]["margin"], 4800);
    assert!(Rc::ptr_eq(&sessions[0].pending.as_ref().unwrap().events, &sessions[2].pending.as_ref().unwrap().events));
    prepare_group(&mut m, "m", &mut sessions, &mut None, &mut group(plan(4, "0600", 1), plan(5, "0000", 2))).unwrap();
    let mut mixed = group(plan(2, "0000", 3), plan(3, "0000", 4));
    assert!(prepare_group(&mut m, "m", &mut sessions, &mut None, &mut mixed).unwrap_err().contains("Overlapping"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let args = json!({"tickets":priced["group_ticket"]});
    assert_eq!(commit_group(&mut m, "m", &mut sessions, &args).unwrap()["status"], "paid");
    assert!(commit_group(&mut m, "m", &mut sessions, &json!({"tickets":first["group_ticket"]})).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap().matches("reuse ").count(), 600);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn group_ranges_check_overlaps_before_releasing_events_and_preserve_review_order() {
    let dir = std::env::temp_dir().join(format!("wtn-group-ranges-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 50000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..600 {
        text += &format!("offer j{i:04} p 20 {h}\n");
    }
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let plan = |slot, first| json!({"slot":slot,"candidates":{"prefix":"j","first":first,"step":2,"count":300},"unit_cost":1,"min_margin":1,"limit":300});
    let plans = json!([plan(1, "0001"), plan(0, "0000")]);
    let ordinary = prepare_group(&mut market, "m", &mut sessions, &mut None, &mut json!({"plans":plans})).unwrap();
    let ranged =
        prepare_group(&mut market, "m", &mut sessions, &mut None, &mut json!({"plans":plans,"range_ids":true}))
            .unwrap();
    for i in 0..2 {
        assert_eq!(ranged["results"][i]["ids"], plans[i]["candidates"]);
        assert_eq!(ranged["results"][i]["ticket"], ordinary["results"][i]["ticket"]);
        let batch = sessions[i].pending.as_ref().unwrap();
        assert_eq!(batch.events.text.capacity(), 0);
        assert!(batch.events.range.is_some());
    }
    let compact = prepare_group(
        &mut market,
        "m",
        &mut sessions,
        &mut None,
        &mut json!({"plans":plans,"range_ids":true,"compact":true,"group_ticket":true}),
    )
    .unwrap();
    for (i, row) in compact["rows"].as_array().unwrap().iter().enumerate() {
        let columns = compact["columns"].as_array().unwrap();
        assert_eq!(columns.len(), row.as_array().unwrap().len());
        for (key, value) in columns.iter().zip(row.as_array().unwrap()) {
            assert_eq!(value, &ranged["results"][i][key.as_str().unwrap()]);
        }
    }
    let mut conflict = json!({"plans":[plan(0,"0000"),plan(1,"0000")],"range_ids":true});
    assert!(
        prepare_group(&mut market, "m", &mut sessions, &mut None, &mut conflict).unwrap_err().contains("Overlapping")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let args = json!({"tickets":compact["group_ticket"]});
    let paid = commit_group(&mut market, "m", &mut sessions, &args).unwrap();
    assert_eq!(paid["status"], "paid");
    for start in [1, 0] {
        for i in (start..600).step_by(2) {
            text += &format!("reuse j{i:04} m src\n");
        }
    }
    assert!(commit_group(&mut market, "m", &mut sessions, &args).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn group_ticket_binds_each_preparation_and_preserves_review_order() {
    let dir = std::env::temp_dir().join(format!("wtn-one-ticket-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 500\noffer src p 10 {h}\nprove src m 78\noffer a p 20 {h}\noffer b p 25 {h}\noffer c p 30 {h}\noffer d p 40 {h}\n"
    );
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 4] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":3}}});
        reply(&mut m, Some("m"), false, &mut sessions, &mut RouterCache::default(), request).unwrap()
    };
    let plan = |slot: usize, id: &str| json!({"slot":slot,"candidates":[id],"unit_cost":slot+1,"min_margin":1});
    let group = |a: Value, b: Value| json!({"plans":[a,b],"group_ticket":true});
    let first = group(plan(2, "a"), plan(0, "b"));
    let second = group(plan(1, "c"), plan(3, "d"));
    let key = |v: Value| {
        let k = v["result"]["structuredContent"]["group_ticket"].clone();
        assert_eq!(k.as_str().unwrap().len(), 64);
        k
    };
    let commit = |k: &Value| json!({"tickets":k,"compact":true});
    let old = key(ask("prepare_group", first.clone()));
    let unrelated = key(ask("prepare_group", second));
    let partial = key(ask("prepare_group", group(plan(0, "b"), plan(1, "c"))));
    for expired in [&old, &unrelated] {
        assert_eq!(ask("commit_group", commit(expired))["result"]["isError"], true);
    }
    let current = key(ask("prepare_group", first));
    assert_ne!(current, old);
    for expired in [&old, &partial] {
        assert_eq!(ask("commit_group", commit(expired))["result"]["isError"], true);
    }
    assert_eq!(ask("commit_group", commit(&json!("short")))["error"]["code"], -32602);
    let other = key(ask("prepare_group", group(plan(1, "c"), plan(3, "d"))));
    assert_eq!(ask("prepare_group", group(plan(2, "a"), plan(1, "a")))["result"]["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let r = ask("commit_group", commit(&current));
    let rows = &r["result"]["structuredContent"]["rows"];
    assert_eq!(rows[0][8], 2);
    assert_eq!(rows[1][8], 0);
    for expired in [&current, &other] {
        assert_eq!(ask("commit_group", commit(expired))["result"]["isError"], true);
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{text}reuse a m src\nreuse b m src\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn compact_group_rows_follow_ticket_order_and_match_full_receipts() {
    let run = |compact: bool| {
        let dir = std::env::temp_dir().join(format!("wtn-group-rows-{}-{compact}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("market.deals");
        let h = format!("sha256-{}", deals::hash(b"x"));
        let text = format!(
            "deposit p 500\noffer src p 10 {h}\nprove src m 78\nday\noffer a p 20 {h}\noffer b p 25 {h}\noffer c p 30 {h}\n"
        );
        std::fs::write(&path, &text).unwrap();
        let mut m = Market::connect(dir.to_str().unwrap());
        let mut sessions: [Session; 2] =
            std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
        let mut ask = |name: &str, args: Value| {
            let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":0}}});
            reply(&mut m, Some("m"), false, &mut sessions, &mut RouterCache::default(), request).unwrap()
        };
        let plans = json!({"plans":[{"slot":0,"candidates":["a","b"],"unit_cost":1,"min_margin":1},{"slot":1,"candidates":["c"],"unit_cost":3,"min_margin":1}]});
        let prepared = ask("prepare_group", plans);
        let items = &prepared["result"]["structuredContent"]["results"];
        let tickets = json!([items[1]["ticket"], items[0]["ticket"]]);
        assert_eq!(ask("commit_group", json!({"tickets":tickets,"compact":"yes"}))["error"]["code"], -32602);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let args = json!({"tickets":tickets,"compact":compact});
        let mut paid = ask("commit_group", args.clone());
        let ledger = std::fs::read_to_string(&path).unwrap();
        assert_eq!(ledger.matches("reuse ").count(), 3);
        assert_eq!(ask("commit_group", args)["result"]["isError"], true);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ledger);
        std::fs::remove_dir_all(dir).unwrap();
        (paid["result"]["structuredContent"].take(), ledger)
    };
    let (full, ledger) = run(false);
    let (small, other) = run(true);
    assert_eq!(ledger, other);
    assert_eq!(small["status"], "paid");
    assert_eq!(small["next_revision"], full["next_revision"]);
    assert!(small.get("results").is_none());
    assert_eq!(small["columns"], json!(["gross", "fee", "net", "free", "earned", "cost", "margin", "count", "slot"]));
    assert_eq!(small["rows"].as_array().unwrap().len(), 2);
    for i in 0..2 {
        let row = &small["rows"][i];
        let item = &full["results"][i];
        assert_eq!(row[8], 1 - i);
        assert_eq!(row[8], item["slot"]);
        let earnings = &item["earnings"];
        assert_eq!(earnings["counts"]["paid"], row[7]);
        for field in ["who", "day"] {
            assert_eq!(small[field], earnings[field]);
        }
        for (j, key) in small["columns"].as_array().unwrap()[..8].iter().enumerate() {
            assert_eq!(row[j], earnings[key.as_str().unwrap()]);
        }
    }
}

#[test]
fn commit_group_requires_delegation_one_revision_and_disjoint_reviewed_jobs() {
    let dir = std::env::temp_dir().join(format!("wtn-group-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 500\noffer src p 10 {h}\nprove src m 78\noffer a p 20 {h}\noffer b p 25 {h}\noffer c p 30 {h}\noffer d p 40 {h}\n"
    );
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 3] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |slot: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, &mut sessions, &mut RouterCache::default(), request).unwrap()
    };
    let preview = |id: &str, cost: usize, groupable: bool| json!({"prepare":true,"candidates":[id],"unit_cost":cost,"min_margin":1,"groupable":groupable});
    let ticket = |r: Value| {
        assert!(r["result"]["structuredContent"]["ticket"].is_string(), "{r}");
        r["result"]["structuredContent"]["ticket"].clone()
    };
    let group = |a: &Value, b: &Value| json!({"tickets":[a,b]});
    let private = ticket(ask(0, "reuse_exact", preview("a", 1, false)));
    let b = ticket(ask(1, "reuse_exact", preview("b", 2, true)));
    assert_eq!(ask(2, "commit_group", group(&private, &b))["result"]["isError"], true);
    let a = ticket(ask(0, "reuse_exact", preview("a", 1, true)));
    assert_ne!(a, private);
    assert_eq!(ask(2, "commit_group", group(&a, &a))["error"]["code"], -32602);
    let overlap = ticket(ask(2, "reuse_exact", preview("a", 3, true)));
    assert_eq!(ask(2, "commit_group", group(&a, &overlap))["result"]["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let paid = ask(2, "commit_group", group(&b, &a));
    let receipt = &paid["result"]["structuredContent"];
    assert_eq!(receipt["status"], "paid", "{paid}");
    for (i, (slot, t)) in [(1, &b), (0, &a)].into_iter().enumerate() {
        let item = &receipt["results"][i];
        assert_eq!(item["slot"], slot);
        assert_eq!(&item["ticket"], t);
        assert_eq!(item["earnings"]["cost"], slot + 1);
        assert_eq!(item["earnings"]["counts"]["paid"], 1);
        assert_eq!(item["earnings"]["revision"], receipt["next_revision"]);
    }
    assert_eq!(ask(2, "commit_group", group(&b, &a))["result"]["isError"], true);
    assert_eq!(ask(0, "commit_exact", json!({"ticket":a}))["result"]["isError"], true);
    let c = ticket(ask(0, "reuse_exact", preview("c", 3, true)));
    assert_eq!(ask(1, "commit_group", group(&c, &overlap))["result"]["isError"], true);
    let d = ticket(ask(1, "reuse_exact", preview("d", 4, true)));
    let expected = format!("{text}reuse b m src\nreuse a m src\ndeposit p 1\n");
    std::fs::write(&path, &expected).unwrap();
    assert_eq!(ask(1, "commit_group", group(&c, &d))["result"]["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn prepare_group_matches_individual_reviews_and_only_replaces_complete_groups() {
    let dir = std::env::temp_dir().join(format!("wtn-prepare-group-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 500\noffer src p 10 {h}\nprove src m 78\noffer a p 20 {h}\noffer b1 p 25 {h}\noffer b2 p 30 {h}\noffer c p 40 {h}\n"
    );
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 3] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |slot: usize, tool: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":tool,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, &mut sessions, &mut RouterCache::default(), request).unwrap()
    };
    let a = json!({"slot":1,"candidates":["a"],"unit_cost":1,"min_margin":1});
    let b = json!({"slot":0,"candidates":{"prefix":"b","first":"1","count":2},"unit_cost":3,"min_margin":2});
    let mut expected = vec![];
    for item in [&a, &b] {
        let mut args = item.clone();
        let slot = args.as_object_mut().unwrap().remove("slot").unwrap();
        for flag in ["groupable", "packed", "prepare"] {
            args[flag] = json!(true);
        }
        let mut result =
            ask(slot.as_u64().unwrap() as usize, "reuse_exact", args)["result"]["structuredContent"].take();
        result["slot"] = slot;
        expected.push(result);
    }
    let plans = json!({"plans":[a,b],"if_revision":expected[0]["revision"]});
    let r = ask(2, "prepare_group", plans.clone());
    assert_eq!(r["result"]["structuredContent"]["results"], json!(expected), "{r}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let mut small = plans.clone();
    small["compact"] = json!("true");
    assert_eq!(ask(2, "prepare_group", small.clone())["error"]["code"], -32602);
    small["compact"] = true.into();
    let packed = ask(2, "prepare_group", small);
    let content = &packed["result"]["structuredContent"];
    assert!(content.get("results").is_none());
    let columns = content["columns"].as_array().unwrap();
    let rows = content["rows"].as_array().unwrap();
    assert_eq!(rows.len(), expected.len());
    for (row, full) in rows.iter().zip(&expected) {
        let mut item = json!({});
        for key in ["status", "eligible", "who", "day", "revision"] {
            item[key] = content[key].clone();
        }
        assert_eq!(row.as_array().unwrap().len(), columns.len());
        for (key, value) in columns.iter().zip(row.as_array().unwrap()) {
            if !value.is_null() {
                item[key.as_str().unwrap()] = value.clone();
            }
        }
        assert_eq!(&item, full);
    }
    let mut other = a.clone();
    other["candidates"] = json!(["c"]);
    for last in [
        a.clone(),
        json!({"slot":0,"candidates":["c"],"unit_cost":1,"min_margin":1}),
        json!({"slot":0,"candidates":["missing"],"unit_cost":1,"min_margin":1}),
    ] {
        assert_eq!(ask(2, "prepare_group", json!({"plans":[other,last]}))["result"]["isError"], true);
    }
    for invalid in
        [json!([]), json!({"plans":[a]}), json!({"plans":[a,{}]}), json!({"plans":[a,b],"commit_revision":"bad"})]
    {
        assert_eq!(ask(2, "prepare_group", invalid)["error"]["code"], -32602);
    }
    let tickets: Vec<_> = expected.iter().map(|r| r["ticket"].clone()).collect();
    let paid = ask(2, "commit_group", json!({"tickets":tickets}));
    assert_eq!(paid["result"]["structuredContent"]["status"], "paid", "{paid}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{text}reuse a m src\nreuse b2 m src\nreuse b1 m src\n")
    );
    assert_eq!(ask(2, "prepare_group", plans)["result"]["isError"], true);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn router_candidates_round_trip_exactly_or_keep_the_original_array() {
    let encode = |ids: &[String]| serde_json::to_value(wtn::Candidates(ids)).unwrap();
    for (prefix, first, width, step, count) in [
        ("한-7-", 98, 2, 7, 40),
        ("", 0, 5, 1, 1024),
        ("x", 999999968, 9, 1, 32),
        ("job", 9, 1, 11, 30),
        ("x", 7, 4, 5, 63),
    ] {
        let mut ids = (0..count).map(|i| format!("{prefix}{:0width$}", first + i * step)).collect::<Vec<_>>();
        let value = encode(&ids);
        assert!(value.is_object());
        assert!(json_bytes(&value) < json_bytes(&json!(&ids)));
        let (_, mut decoded) = compact_jobs(&value).unwrap();
        for id in &ids {
            assert_eq!(decoded.next(), Some(id.as_str()));
        }
        assert!(decoded.next().is_none());
        ids.swap(1, 2);
        assert_eq!(encode(&ids), json!(ids));
        ids.swap(1, 2);
        ids.remove(2);
        let gaps = encode(&ids);
        assert!(gaps["gaps"].is_string());
        assert!(json_bytes(&gaps) < json_bytes(&json!(&ids)));
        let (_, mut decoded) = compact_jobs(&gaps).unwrap();
        for id in &ids {
            assert_eq!(decoded.next(), Some(id.as_str()));
        }
        assert!(decoded.next().is_none());
        ids[2] = ids[1].clone();
        assert_eq!(encode(&ids), json!(ids));
    }
    for (prefix, count) in [("a".repeat(498), 32), ("bad#".into(), 30), ("x".into(), 1025), ("짧".into(), 2)] {
        let ids = (0..count).map(|i| format!("{prefix}{i:04}")).collect::<Vec<_>>();
        assert_eq!(encode(&ids), json!(ids));
    }
}

#[test]
fn settlement_checks_each_ticket_even_when_group_totals_match() {
    let balance = |earned, free, fee| (deals::Purse { earned, free }, fee);
    let a = balance(50, 10, 5);
    let b = balance(350, 12, 8);
    let c = balance(650, 14, 11);
    let review = Settlement { before: a.0, fees: a.1, count: 256, gross: 305, earned: 300, fee: 3 };
    assert_eq!(review.delta(a, b).unwrap().free, 2);
    assert_eq!(review.delta(b, c).unwrap().earned, 300);
    for wrong in [balance(349, 13, 8), balance(350, 11, 9), balance(351, 12, 8), balance(49, 12, 8)] {
        assert!(review.delta(a, wrong).is_none());
        assert!(review.delta(wrong, c).is_none());
    }
}

#[test]
fn disjoint_candidates_require_a_common_prefix_and_nonintersecting_bounds() {
    let plan = |prefix: &str, first: &str, count: u32| json!({"candidates":{"prefix":prefix,"first":first,"count":count,"grow":true}});
    let gaps = json!({"candidates":{"prefix":"j","first":"09","gaps":"1 5"}});
    assert!(disjoint_candidates(&[plan("j", "16", 2), gaps.clone(), plan("j", "1", 8)]));
    assert!(!disjoint_candidates(&[plan("j", "015", 2), gaps.clone()]));
    assert!(!disjoint_candidates(&[plan("j", "11", 1), gaps]));
    assert!(!disjoint_candidates(&[plan("j", "9", 2), plan("j1", "0", 1)]));
    assert!(!disjoint_candidates(&[plan("j", "9", 2), plan("j", "10", 1)]));
    assert!(!disjoint_candidates(&[plan("j", "1", 0)]));
    assert!(!disjoint_candidates(&[json!({"candidates":["j1"]})]));
}

#[test]
fn ordered_groups_preserve_rank_and_reject_overlapping_or_irregular_runs() {
    let run = |first: usize| (first..first + 96).step_by(3).map(|n| format!("한{n:03}")).collect::<Vec<_>>().join(" ");
    let (a, b, c) = (run(2), run(1), run(0));
    let grouped = ordered_groups(&format!("{a} {b} {c}")).unwrap();
    let expected = [2, 1, 0].map(|i| json!({"prefix":"한","first":format!("{i:03}"),"count":32,"step":3}));
    assert_eq!(grouped["ranges"], json!(expected));
    for input in [format!("{a} {a}"), format!("{a} {b} x"), format!("{a}  {b}"), a] {
        assert!(ordered_groups(&input).is_none());
    }
}

#[test]
fn reconciliation_ranges_keep_ticket_order_across_interleaved_lanes() {
    let events = |start: usize, step: usize| {
        (0..32).map(|i| format!("reuse 일{:04} m src\n", start + i * step)).collect::<String>()
    };
    let (a, b) = (events(100, 2), events(0, 1));
    let ranges = verification_ids(&[&a, &b], true);
    assert_eq!(ranges["ranges"][0], json!({"prefix":"일","first":"0100","step":2,"count":32}));
    assert_eq!(ranges["ranges"][1], json!({"prefix":"일","first":"0000","count":32}));
    assert_eq!(verification_ids(&[&a, &b], false), joined_ids(published_ids(&a).chain(published_ids(&b))));
    let c = events(101, 2);
    let lanes = verification_ids(&[&c, &a], true);
    assert_eq!(lanes["ranges"][0]["first"], "0101");
    assert_eq!(lanes["ranges"][1]["first"], "0100");
    assert_eq!(verification_ids(&[&a, &events(162, 2)], true), verification_ids(&[&a, &events(162, 2)], false));
    assert!(verification_ids(&[&a, "reuse x m src\n"], true).is_string());
}

#[test]
fn strided_ranges_match_expanded_numbers_and_reject_hidden_collisions() {
    let lane = |start: u32, step: u32, count: u32| json!({"prefix":"j","first":start.to_string(),"count":count,"step":step,"grow":true});
    for step in 2..=12 {
        for offset in 0..=4 * step {
            let a = lane(8, step, 5);
            let b = lane(8 + offset, step, 3);
            let expanded = |r| job_range(r).unwrap().2.collect::<Vec<_>>();
            let left = expanded(&a);
            let right = expanded(&b);
            assert_eq!(disjoint_ranges([&b, &a].into_iter()), left.iter().all(|n| !right.contains(n)));
        }
    }
    let a = lane(9, 3, 4);
    let b = lane(10, 3, 4);
    let c = lane(21, 3, 2);
    assert!(disjoint_ranges([&c, &b, &a].into_iter()));
    assert!(!disjoint_ranges([&a, &b, &lane(18, 3, 2)].into_iter()));
    assert!(!disjoint_ranges([&a, &b, &lane(11, 2, 4)].into_iter()));
    assert!(!disjoint_ranges([&a, &b, &json!({"prefix":"j","first":"11","gaps":"1 4"})].into_iter()));
    let ledger = deals::Ledger::default();
    let costs = || vec![json!({"count":4,"cost":1}), json!({"count":4,"cost":2})];
    for summary in [true, false] {
        let read = |ids: Value| batch_earnings(&ledger, "m", &ids, costs(), summary).unwrap();
        assert_eq!(read(json!({"ranges":[b,a]})), read(json!("j10 j13 j16 j19 j9 j12 j15 j18")));
    }
}

#[test]
fn graph_covers_the_live_tools_and_their_write_scope() {
    let graph: Value = serde_json::from_str(include_str!("../spec/graph.json")).unwrap();
    let mut expected = std::collections::BTreeMap::new();
    for tool in TOOLS {
        expected.insert(tool.0, if tool.3 { "mcp.write" } else { "mcp.read" });
    }
    let mut closures = std::collections::BTreeMap::<&str, std::collections::BTreeSet<&str>>::new();
    for node in graph["nodes"].as_array().unwrap() {
        let id = node["id"].as_str().unwrap();
        let mut inputs = std::collections::BTreeSet::new();
        if let Some(parents) = node["in"].as_array() {
            for parent in parents {
                let key = parent.as_str().unwrap();
                inputs.insert(key);
                inputs.extend(closures[key].iter().copied());
            }
        }
        if let Some(op) = node["op"].as_str().filter(|s| s.starts_with("mcp.")) {
            assert_eq!(expected.remove(id), Some(op), "{id}");
            assert!(inputs.contains("mcp"), "{id}");
            if op == "mcp.write" {
                assert!(inputs.contains("actor") || inputs.contains("sponsor"), "{id}");
            }
            assert!(!(inputs.contains("actor") && inputs.contains("sponsor")), "{id}");
        }
        assert!(closures.insert(id, inputs).is_none());
    }
    assert!(expected.is_empty(), "{expected:?}");
}

#[test]
fn overlapping_slot_watches_match_independent_ranked_proofs() {
    let dir = std::env::temp_dir().join(format!("wtn-overlap-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let delta = format!(
        "offer j01 p 50 {x}\noffer j02 p 800 {x}\noffer j03 p 90 m {y}\noffer j05 p 120 n {x}\noffer j07 p 50 {y}\n"
    );
    let sets = [
        (json!({"prefix":"j","first":"01","gaps":"2 2 4"}), json!(["j01", "j03", "j05"])),
        (json!({"prefix":"j","first":"03","gaps":"2 2"}), json!(["j03", "j05", "j07"])),
        (json!(["j08", "j10"]), json!([])),
    ];
    let mut previous = None;
    for actor in ["m", "n"] {
        let base = format!(
            "deposit p 5000\noffer sx p 20 {x}\nprove sx {actor} 78\noffer sy p 20 {y}\nprove sy {actor} 79\noffer outside p 900 {x}\n"
        );
        std::fs::write(&path, &base).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut cache = RouterCache::default();
        let mut slots =
            [0, 1, 2].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
        let mut calls = 0;
        let mut bytes = 0;
        let mut send = |i: usize, name: &str, args: Value| {
            let mut req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":i,"io.github.kimjooyoon/structuredOnly":true}}});
            if name == "initialize" {
                req["method"] = json!(name);
                req["params"] = json!({"_meta":{"io.github.kimjooyoon/session":i}});
            }
            calls += 1;
            bytes += json_bytes(&req) + 1;
            let mut out = reply(&mut market, Some(actor), false, &mut slots, &mut cache, req).unwrap();
            bytes += json_bytes(&out) + 1;
            assert!(out["result"].is_object(), "{out}");
            out["result"].take()
        };
        if let Some(token) = previous {
            let stale = send(0, "reuse_exact", json!({"unit_cost":1,"min_margin":1,"prepare":true,"watch":token}));
            assert!(stale["content"][0]["text"].as_str().is_some_and(|s| s.starts_with("watch_expired")), "{stale}");
        }
        let watches = [0, 1, 2].map(|i| {
            send(i, "watch_phases", json!({"ids":sets[i].0,"counts_only":true}))["structuredContent"]["watch"].take()
        });
        previous = Some(watches[0].clone());
        std::fs::write(&path, format!("{base}{delta}")).unwrap();
        let alerts = send(0, "phase_alerts", json!({}));
        assert_eq!(alerts["structuredContent"]["pending"], json!([0, 1]), "{alerts}");
        let mut independent = Market::connect(dir.to_str().unwrap());
        for i in [1, 2, 0] {
            let mut args = json!({"unit_cost":1,"min_margin":1,"prepare":true,"limit":10,"watch":watches[i]});
            let mut actual = send(i, "reuse_exact", args.clone());
            let a = &mut actual["structuredContent"];
            assert!(a["watch"].is_string(), "{a}");
            args.as_object_mut().unwrap().remove("watch");
            args["candidates"] = sets[i].1.clone();
            let req =
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"reuse_exact","arguments":args}});
            let single = Session { ready: true, ..Session::default() };
            let expected =
                reply(&mut independent, Some(actor), false, &mut [single], &mut RouterCache::default(), req).unwrap();
            let b = &expected["result"]["structuredContent"];
            assert!(b["ids"].is_array(), "{expected}");
            for field in ["revision", "ids", "sources", "earned", "margin", "eligible"] {
                assert_eq!(a[field], b[field], "{field} {actor} {i} {a} {b}");
            }
            if i == 2 {
                assert_eq!(a["ids"], json!([]));
            } else {
                let (first, source) = if actor == "m" { ("j03", "sy") } else { ("j05", "sx") };
                assert_eq!(a["ids"], json!([first, if i == 0 { "j01" } else { "j07" }]));
                assert_eq!(a["sources"], json!([source, if i == 0 { "sx" } else { "sy" }]));
            }
            send(i, "initialize", json!({}));
            let expired =
                send(i, "reuse_exact", json!({"unit_cost":1,"min_margin":1,"prepare":true,"watch":a["watch"]}));
            assert!(
                expired["content"][0]["text"].as_str().is_some_and(|s| s.starts_with("watch_expired")),
                "{expired}"
            );
        }
        println!("actor={actor} calls={calls} bytes={bytes}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
