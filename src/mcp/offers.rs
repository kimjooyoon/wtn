use super::*;

pub(super) fn changes(m: &mut Market, args: &Value, session: &mut Session) -> Result<Value, String> {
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
        let ranked = rank_changes(&mut scratch, ledger, who, floor, limit, &added, false).map(|(order, _)| order);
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

pub(super) fn reuse_top(ledger: &deals::Ledger, who: &str, unit_cost: u64, limit: usize) -> Result<Value, String> {
    let (scanned, orders) = ledger.ranked_reuse(who, unit_cost, limit);
    Ok(reuse_summary(ledger.day, who, unit_cost, scanned, orders))
}

pub(super) type ReuseOrder = (lines::Name, lines::Name, u64, bool);

pub(super) type ArrivalRow<K> = std::cmp::Reverse<(u64, u64, std::cmp::Reverse<K>, lines::Name, bool)>;

pub(super) fn rank_changes<'a, 'id: 'a>(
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

pub(super) trait ArrivalId {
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

pub(super) fn rank_arrivals<'s, K: Ord, I: ArrivalId + 's>(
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

pub(super) fn reuse_plan(ledger: &deals::Ledger, who: &str, from: &str, minimum: u64) -> Result<Value, String> {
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

pub(super) fn available_offer<'a>(ledger: &'a deals::Ledger, id: &str, who: &str) -> Option<deals::ClaimView<'a>> {
    ledger
        .active_claim(id)
        .filter(|c| c.phase == deals::Phase::Offered && c.payer != who && (c.by.is_empty() || c.by == who))
}

pub(super) fn proof_job<'a>(ledger: &'a deals::Ledger, id: &str, who: &str) -> Result<deals::ClaimView<'a>, String> {
    let c = available_offer(ledger, id, who)
        .ok_or_else(|| if ledger.has(id) { "Job unavailable to this maker" } else { "unknown job" })?;
    if c.proof.is_empty() {
        return Err(format!("{id} has no hash, so people have to judge it"));
    }
    Ok(c)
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
