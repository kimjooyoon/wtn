#[cfg(test)]
mod overlap;
#[cfg(test)]
mod payments;
mod ranges;
mod review;
#[cfg(test)]
mod tickets;

use super::*;
pub(super) use ranges::{RangeReview, disjoint_ranges, selected_numbers};
use ranges::{disjoint_candidates, group_overlaps, reviewed_ranges, sparse_group};
pub(super) use review::{Settlement, exact_ticket};

macro_rules! mark {
    ($at:literal) => {
        #[cfg(test)]
        settlement::mark($at);
    };
}

pub(super) fn prepare_group(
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

pub(super) struct GroupTicket {
    pub(super) key: String,
    pub(super) slots: Box<[u8]>,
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

    pub(super) fn holds(self: &Rc<Self>, sessions: &[Session]) -> bool {
        self.slots.iter().all(|&slot| {
            sessions
                .get(usize::from(slot))
                .and_then(|s| s.pending.as_ref())
                .filter(|b| b.groupable)
                .and_then(|b| b.group.as_ref())
                .is_some_and(|g| Rc::ptr_eq(g, self))
        })
    }

    pub(super) fn resolve<'a>(sessions: &'a [Session], tickets: &Value) -> Result<Cow<'a, [u8]>, String> {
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

pub(super) fn commit_group(m: &mut Market, who: &str, sessions: &mut [Session], args: &Value) -> Result<Value, String> {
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
