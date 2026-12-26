use super::*;

pub(super) fn draft_above(
    ledger: &deals::Ledger,
    who: &str,
    Draft { policy: args, text, cost }: Draft<'_>,
    (session, cache): (&mut Session, &RouterCache),
    above: i64,
    batch: &mut Option<&[Value]>,
    shared: Option<&DraftSet>,
) -> Result<Option<Value>, String> {
    use std::cmp::Reverse;
    let mut accepts = ledger.draft_within(text, cache.work.as_ref())?;
    let limit = args["limit"].as_u64().unwrap_or(10) as usize;
    let input = &args["ids"];
    let capacity = if input.get("proof").is_some() { 64 } else { limit };
    let max_per_payer = args["max_per_payer"].as_u64().unwrap_or(64) as usize;
    let mut rank = DraftRank::new(capacity, max_per_payer);
    let (mut scanned, mut eligible, mut programs) = (0usize, 0usize, 0usize);
    let minimum = args["min_total_earned"].as_u64();
    let remaining = args["min_assigned_without_largest"].as_u64();
    let choose = minimum.is_some() || remaining.is_some();
    let compare = choose || args["compare_payers"] == true;
    let mut comparison = None;
    let mut samples = PayerSamples::new();
    let explicit;
    let mut ordinals: &[u8] = &[];
    let orders: &[DraftEntry] = if let Some(proof) = input["proof"].as_str() {
        let scope = input["scope"].as_str().unwrap();
        let marker = ledger.demand_marker(who);
        let drafts = session.drafts();
        if let Some(g) = drafts.select(proof, scope)
            && let Some(arrivals) = g.refresh(ledger, who, &marker, max_per_payer, limit)
        {
            if !arrivals.is_empty() {
                let winners = g.orders.iter().map(|(Reverse((_, Reverse(id), _, _)), ..)| id.as_str());
                for id in winners.chain(arrivals) {
                    if let Some(c) = available_offer(ledger, id, who) {
                        let (fee, payout) = c.reward.split_fee();
                        rank.add(id, fee.sum(), payout, c.payer, !c.by.is_empty());
                    }
                }
                g.orders = rank.sorted();
            }
        } else if !batch
            .take_if(|_| {
                !drafts.active.as_ref().is_some_and(|g| {
                    ledger.demand_edits_since(&g.marker, &marker).is_some_and(|mut edits| {
                        edits.next().is_some_and(|(_, e)| !e.added && e.proof == proof) && edits.next().is_none()
                    })
                })
            })
            .is_some_and(|plans| drafts.prepare(ledger, who, plans, proof))
        {
            let cached = cache.demand_group(proof, scope, &marker);
            let mut positive = 0;
            let mut prefix = DraftRank::new(128, 128);
            let mut count_reward = |reward: deals::Purse| {
                scanned += 1;
                let (fee, payout) = reward.split_fee();
                positive += usize::from(payout.earned > 0);
                (fee.sum(), payout)
            };
            let public = scope != "assigned";
            let assigned = scope != "open";
            let counts = cached.map(|g| [g.orders - g.assigned_count, g.assigned_count]);
            let sides = [public, assigned];
            let matches = counts.map(|n| (0..2).filter(|&i| sides[i]).map(|i| n[i]).sum());
            let mut payer_bound = usize::MAX;
            if let Some(rows) = ledger.dense_offers(who, public, assigned, matches) {
                let track_payers = compare || max_per_payer < 64 || !drafts.recent.is_empty();
                let mut sweep = (max_per_payer == 64
                    && drafts.recent.len() == 2
                    && drafts
                        .recent
                        .iter()
                        .all(|(_, g)| g.scope == scope && marker.skipped_since(&g.marker).is_some()))
                .then(DraftSweep::default);
                const BLOCK: usize = 512;
                let mut cutoff = None;
                let mut matches = rows
                    .filter(|(id, c)| {
                        rescan::visited();
                        if c.proof == proof {
                            return true;
                        }
                        if let Some(batch) = &mut sweep {
                            batch.add(id, c, if compare { 128 } else { limit }, drafts);
                        }
                        false
                    })
                    .map(|(id, c)| {
                        let (fee, payout) = count_reward(c.reward);
                        if track_payers && samples.len() <= 64 && payout.earned > 0 {
                            let next = Reverse((payout.earned, Reverse(id)));
                            if cutoff.is_none_or(|last| next < last) {
                                let jobs = samples.entry(c.payer).or_default();
                                if compare {
                                    if jobs.len() < 64 {
                                        jobs.push(next);
                                    } else if jobs.peek().is_some_and(|worst| next < *worst) {
                                        *jobs.peek_mut().unwrap() = next;
                                    }
                                    if cutoff.is_none() && samples.len() == 64 {
                                        cutoff = samples.values().filter_map(|jobs| jobs.iter().min()).copied().max();
                                    }
                                }
                            }
                        }
                        (id, payout, fee, c.payer, !c.by.is_empty())
                    });
                let mut block = Vec::with_capacity(BLOCK);
                loop {
                    let mut floor = prefix.floor();
                    if max_per_payer < 64 {
                        floor = floor.min(rank.floor());
                    }
                    block.extend(matches.by_ref().filter(|row| (row.1.earned, Reverse(row.0)) > floor).take(BLOCK));
                    let done = block.len() < BLOCK;
                    if block.first().zip(block.last()).is_some_and(|(a, b)| a.1.earned < b.1.earned) {
                        block.reverse();
                    }
                    for (id, payout, fee, payer, assigned) in block.drain(..) {
                        prefix.add(id, fee, payout, payer, assigned);
                        if max_per_payer < 64 {
                            rank.add(id, fee, payout, payer, assigned);
                        }
                    }
                    if done {
                        break;
                    }
                }
                if let Some(batch) = sweep {
                    batch.save(drafts, &marker, who, scope, None);
                }
                if track_payers && samples.len() <= 64 && cutoff.is_none() {
                    payer_bound = samples.len();
                }
            } else {
                for (i, enabled) in sides.into_iter().enumerate() {
                    let count = counts.map_or(usize::MAX, |n| n[i]);
                    if !enabled || count == 0 {
                        continue;
                    }
                    let offers = ledger.proof_offers(who, i == 1, cached.map_or(u64::MAX, |g| g.most));
                    for (id, c) in offers.inspect(|_| rescan::visited()).filter(|(_, c)| c.proof == proof).take(count) {
                        let (fee, payout) = count_reward(c.reward);
                        if payout.earned > 0 {
                            prefix.add(&id, fee, payout, c.payer, !c.by.is_empty());
                            if max_per_payer < 64 {
                                rank.add(&id, fee, payout, c.payer, !c.by.is_empty());
                            }
                        }
                    }
                }
            }
            let prefix = prefix.sorted();
            let orders = if max_per_payer < 64 { rank.sorted() } else { Vec::new() };
            drafts.active = Some(Box::new(DraftGroup {
                maker_bytes: who.len(),
                marker,
                proof: proof.into(),
                scope: scope.into(),
                scanned,
                positive,
                max_per_payer,
                orders,
                prefix,
                payer_bound,
                alternatives: Default::default(),
            }));
        }
        let group = drafts.active.as_deref().unwrap();
        if above >= 0
            && let Some(ceiling) = group.earnings_ceiling(limit)
            && (ceiling as i64 - cost <= above || ceiling < minimum.unwrap_or(0) || ceiling < remaining.unwrap_or(0))
        {
            return Ok(None);
        }
        scanned = group.scanned;
        if group.positive > 0 {
            match accepts(proof) {
                Some(true) => eligible = group.positive,
                None => programs = group.positive,
                Some(false) => {}
            }
        }
        if compare {
            comparison = Some(if eligible == 0 {
                DraftChoices::compare(Cow::Borrowed(&[]), limit)
            } else {
                group.compare(ledger, who, limit, &samples)
            });
        }
        let winners = group.winners();
        &winners[..eligible.min(limit).min(winners.len())]
    } else if let Some(set) = shared
        && set.complete
        && let [(proof, count, orders)] = set.groups.as_slice()
    {
        scanned = set.scanned;
        let rows: &[DraftEntry] = match accepts(proof) {
            Some(true) => {
                eligible = *count;
                orders
            }
            None => {
                programs = *count;
                &[]
            }
            Some(false) => &[],
        };
        if compare {
            comparison = Some(DraftChoices::compare(Cow::Borrowed(rows), limit));
        }
        ordinals = &set.ordinals;
        rows
    } else {
        let mut choices = DraftChoices::default();
        if let Some(set) = shared {
            scanned = set.scanned;
            for (proof, count, orders) in &set.groups {
                match accepts(proof) {
                    Some(true) => {
                        eligible += count;
                        if !set.complete && !compare {
                            for (Reverse((earned, Reverse(id), fee, free)), payer, assigned) in orders {
                                rank.add(
                                    id.as_str(),
                                    *fee,
                                    deals::Purse { earned: *earned, free: *free },
                                    payer.as_str(),
                                    *assigned,
                                );
                            }
                        }
                        if compare || set.complete {
                            choices.0.extend_from_slice(orders);
                            if choices.0.len() >= 1024 {
                                choices.reduce(limit);
                            }
                        }
                    }
                    None => programs += count,
                    Some(false) => {}
                }
            }
        }
        if shared.is_some_and(|set| set.complete) {
            let mut rows = choices.0;
            rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            explicit = if choose { Vec::new() } else { pick_cap(&rows, max_per_payer, limit) };
            if compare {
                comparison = Some(DraftChoices::compare(Cow::Owned(rows), limit));
            }
        } else {
            let (prefix, mut ids) = distinct_job_ids(input)?;
            for _ in 0..scanned {
                ids.next();
            }
            let mut cutoff = DraftCutoff::default();
            if compare && choices.0.len() >= limit {
                cutoff.reduce(&mut choices.0, limit);
            }
            let mut previous = None;
            let mut buffer = prefix.to_owned();
            while let Some(suffix) = ids.next() {
                scanned += 1;
                let id = lookup_id(&mut buffer, prefix, suffix);
                rescan::visited();
                let Some(c) = available_offer(ledger, id, who) else { continue };
                let (fee, payout) = c.reward.split_fee();
                if payout.earned == 0 || c.proof.is_empty() {
                    continue;
                }
                let accepted = match previous {
                    Some((proof, accepted)) if proof == c.proof => accepted,
                    _ => {
                        let result = accepts(c.proof);
                        previous = Some((c.proof, result));
                        result
                    }
                };
                match accepted {
                    Some(true) => {
                        eligible += 1;
                        if compare {
                            cutoff.consider(&mut choices, limit, id, &c, fee.sum(), payout);
                        } else {
                            rank.add(id, fee.sum(), payout, c.payer, !c.by.is_empty());
                        }
                    }
                    None => programs += 1,
                    Some(false) => {}
                }
            }
            drop(ids);
            explicit = if compare {
                let values = choices.finish(limit);
                let rows = if choose { Vec::new() } else { pick_cap(&values.rows, max_per_payer, limit) };
                comparison = Some(values);
                rows
            } else {
                rank.sorted()
            };
        }
        &explicit
    };
    let mut selected = None;
    let chosen_orders;
    let orders = if choose {
        let values = comparison.as_ref().unwrap();
        selected = values.choose(max_per_payer, minimum.unwrap_or(0), remaining.unwrap_or(0));
        if selected.map_or(0, |cap| values.earned[cap - 1] as i64) - cost <= above {
            return Ok(None);
        }
        match selected {
            None => &[][..],
            Some(_) if !ordinals.is_empty() => orders,
            Some(cap) => {
                chosen_orders = pick_cap(&values.rows, cap, limit);
                &chosen_orders[..]
            }
        }
    } else {
        orders
    };
    let cap = selected.unwrap_or(max_per_payer) as u8;
    let page = || {
        orders
            .iter()
            .enumerate()
            .filter_map(|(i, row)| (ordinals.is_empty() || ordinals[i] <= cap).then_some(row))
            .take(limit)
    };
    let (mut earned, mut fee, mut free) = (0u64, 0u64, 0u64);
    for (Reverse((e, _, charge, f)), ..) in page() {
        earned += e;
        fee += charge;
        free += f;
    }
    let margin = earned as i64 - cost;
    if margin <= above {
        return Ok(None);
    }
    let mut chosen = Vec::with_capacity(orders.len().min(limit));
    chosen.extend(page().map(|(Reverse((_, Reverse(id), ..)), ..)| Value::String(id.to_string())));
    let mut result = json!({"who":who,"day":ledger.day,"scanned":scanned,"eligible":eligible,
        "skipped_programs":programs,"gross":earned+fee+free,"fee":fee,"free":free,"earned":earned,
        "cost":cost,"margin":margin});
    result["ids"] = Value::Array(chosen);
    if args["compare_payers"] == true {
        result["payer_comparison"] = json!(comparison);
    }
    if choose {
        result["selected_max_per_payer"] = json!(selected);
    }
    if args.get("max_per_payer").is_some() {
        result["max_per_payer"] = json!(max_per_payer);
    }
    if choose || args["payer_summary"] == true {
        let mut assigned = AssignedPayout::default();
        for (Reverse((earned, ..)), payer, by_maker) in page() {
            assigned.add(payer, *by_maker, *earned);
        }
        let remaining = assigned.without_largest();
        result["assigned_without_largest"] = json!(remaining);
        result["assigned_margin_without_largest"] = json!(remaining as i64 - cost);
    }
    Ok(Some(result))
}
