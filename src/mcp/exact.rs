use super::*;

#[cfg(test)]
mod candidates;
mod preview;
mod sharing;

struct Plan<'a> {
    ledger: &'a deals::Ledger,
    who: &'a str,
    args: &'a Value,
    revision: String,
    groupable: bool,
    prepare: bool,
    limit: usize,
    rank_limit: usize,
    budget: Option<usize>,
    unit: u64,
    minimum: u64,
    floor: u64,
    reusable: bool,
    reuse_range: bool,
}

struct Layout<'a> {
    prefix: String,
    packed: bool,
    row: bool,
    slot: Option<u8>,
    review: Option<(&'a Rc<str>, usize)>,
}

struct Preview {
    result: Value,
    facts: BatchTotals,
    eligible: bool,
    cost: u64,
    margin: u64,
    events: String,
    event_bytes: usize,
    last_reward: u64,
    stored_range: Option<Box<RangeEvents>>,
    prefixes: Option<Box<PrefixIndex>>,
}
pub(super) fn reuse_exact(
    m: &mut Market,
    who: &str,
    args: &mut Value,
    session: &mut Session,
    peers: (&[Session], &[Session]),
) -> Result<Value, String> {
    exact_plan(ExactView::Single(m), who, args, session, peers)
}

pub(super) enum ExactView<'a> {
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

pub(super) fn exact_plan(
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

    let mut plan = Plan {
        ledger,
        who,
        args,
        revision,
        groupable,
        prepare,
        limit,
        rank_limit,
        budget,
        unit,
        minimum,
        floor,
        reusable,
        reuse_range,
    };
    if (reuse_range || reusable)
        && let Some(result) = plan.share(session, peers, previous.as_deref(), declined.as_ref(), saved.as_deref())
    {
        return Ok(result);
    }
    let revision = &plan.revision;
    // Until the new preview stands, a refusal leaves the old one.
    if replaces {
        (session.pending, session.declined) = (previous, declined);
    }
    let mut resume = None;
    let mut local = None;
    let mut poll = None;
    let retained = if let Some(previous) = watch {
        let mut delta = ledger
            .packed_phase_ids(previous, revision, true)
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
            .offer_changes(Some(since), revision)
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
        if session.slot.is_some() && set.revision != *revision {
            set.share_rank(peers, revision, &ledger.exact_marker(who));
        }
        (set.ids.len(), Box::new(set.rank(ledger, revision, who).take(rank_limit).map(ExactOrder::Retained)))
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

    plan.unit = unit;
    plan.minimum = minimum;
    let layout = Layout { prefix, packed, row, slot: session.slot, review };
    let mut preview = plan.preview(orders, scanned, costs, layout)?;
    drop(single);
    drop(arrivals);
    let result = &mut preview.result;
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

    if prepare {
        return plan.prepare(session, peers, preview, selection, from_retained);
    }
    if commit.is_some() {
        let Preview { eligible, cost, margin, events, event_bytes, facts, .. } = preview;
        let count = facts.count;
        if !eligible {
            return Err(format!(
                "No eligible batch: {count} orders, margin {margin}, minimum {minimum}. Nothing published."
            ));
        }
        debug_assert_eq!(events.len(), event_bytes);
        let settlement = if args["summary"] == true { Settlement::review(ledger, who, &facts) } else { None };
        let revision = plan.revision;
        let ExactView::Single(m) = view else { return Err("Shared previews cannot publish".into()) };
        publish_exact(m, result, &revision, who, &events, (cost as i64, settlement.as_deref()), args)?;
    }
    Ok(preview.result)
}
