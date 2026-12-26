use super::*;

pub(in crate::mcp) fn plan_work(
    ledger: &deals::Ledger,
    who: &str,
    range: Option<(&str, usize)>,
    screened: bool,
    assigned_only: bool,
) -> Result<Ranking, String> {
    if let Some((rank, _)) = scan_work(ledger, who, range, screened, assigned_only, None, None)? {
        return Ok(rank);
    }
    let part = |i| {
        scan_work(ledger, who, range, screened, assigned_only, Some(i), None)?.ok_or_else(|| TOO_MANY_KEYS.to_string())
    };
    let (mut rank, mut largest) = part(0)?;
    for i in 1..4 {
        let (other, bytes) = part(i)?;
        largest = largest.max(bytes);
        rank.incremental &= other.incremental;
        rank.scanned += other.scanned;
        rank.skipped += other.skipped;
        rank.total += other.total;
        rank.rows.extend(other.rows);
        rank.programs.extend(other.programs);
        rank.thresholds.extend(other.thresholds);
    }
    rank.sort_rows(true);
    rank.thresholds.sort_unstable_by(|a, b| b.cmp(a));
    rank.keep_top(largest, true);
    Ok(rank)
}

pub(super) fn scan_work(
    ledger: &deals::Ledger,
    who: &str,
    range: Option<(&str, usize)>,
    screened: bool,
    assigned_only: bool,
    partition: Option<u8>,
    only: Option<&str>,
) -> Result<Option<(Ranking, usize)>, String> {
    let summary = range.is_none();
    let (from, scan) = range.unwrap_or(("", usize::MAX));
    let streaming;
    let mut jobs: Box<dyn Iterator<Item = _> + '_> = if summary {
        let (grouped, all) = ledger.demand_views(who);
        streaming = grouped;
        Box::new(all.map(|c| (lines::Name::default(), lines::Name::default(), c)))
    } else {
        streaming = false;
        Box::new(ledger.proof_views(who, from))
    };
    let mut index = std::collections::HashMap::new();
    let mut local = Vec::new();
    let mut rows: Vec<(lines::Name, Group)> = Vec::new();
    let mut hints = [u16::MAX; 4096];
    let (mut scanned, mut skipped) = (0, 0);
    let mut bytes = 0;
    for (_, id, c) in jobs.by_ref().take(scan) {
        rescan::visited();
        if only.is_some_and(|proof| c.proof != proof) {
            continue;
        }
        if partition.is_some_and(|part| proof_part(c.proof) != part) {
            continue;
        }
        scanned += 1;
        if (assigned_only && c.by.is_empty()) || c.payer == who || !c.proof.starts_with("check-") {
            skipped += 1;
            continue;
        }
        let bucket = (c.proof.as_ptr().addr() >> 3) % hints.len();
        let hint = &mut hints[bucket];
        let slot = if rows.get(usize::from(*hint)).is_some_and(|(p, _)| p == c.proof) {
            usize::from(*hint)
        } else {
            let slot = *index.entry(c.proof).or_insert_with(|| {
                local.push([("", (0i64, 0usize)); 2]);
                rows.push((lines::Name::from(c.proof), Group::default()));
                rows.len() - 1
            });
            *hint = u16::try_from(slot).unwrap_or(u16::MAX);
            slot
        };
        let g = &mut rows[slot].1;
        g.most = g.most.max(c.amount);
        let (charge, payout) = c.reward.split_fee();
        let earned = payout.earned as i64;
        if !summary {
            bytes += id.len() + c.payer.len();
            if bytes > LIMIT {
                return Err("Plan inputs too large. Reduce scan.".into());
            }
            g.ids.get_or_insert_default().push(&id, !c.by.is_empty());
        } else if g.orders == 0 {
            bytes += 256;
        }
        let len = c.payer.len();
        let [a, b] = &mut local[slot];
        let (subtotal, count) = if streaming {
            if a.0 != c.payer {
                *a = (c.payer, (0, 0));
            }
            &mut a.1
        } else if a.0 == c.payer || a.0.is_empty() {
            a.0 = c.payer;
            &mut a.1
        } else if b.0 == c.payer || b.0.is_empty() {
            b.0 = c.payer;
            &mut b.1
        } else {
            let payers = g.payers.map();
            match payers.get_mut(c.payer) {
                Some(pair) => pair,
                None => payers.entry(c.payer.into()).or_default(),
            }
        };
        let first = *count == 0;
        *count += 1;
        if first {
            g.accounts += 1;
            if summary {
                bytes += 16 + len;
            }
        }
        if *subtotal == 0 && earned > 0 {
            g.paying += 1;
        }
        *subtotal += earned;
        g.largest = g.largest.max(*subtotal);
        if bytes > LIMIT {
            return Ok(None);
        }
        g.orders += 1;
        let fee = charge.sum();
        g.gross += c.amount;
        g.fee += fee;
        g.earned += earned;
        if !c.by.is_empty() {
            g.assigned_count += 1;
            g.assigned_earned += earned;
        }
    }
    let next = jobs.next().map(|(place, ..)| place);
    let mut incremental = summary && !streaming && (partition.is_some() || only.is_some() || scanned >= 256);
    let mut programs = std::collections::BTreeMap::new();
    rows.retain(|(proof, g)| {
        if ledger.rules(proof).is_some() {
            return true;
        }
        skipped += g.orders;
        programs.insert(proof.clone(), g.orders);
        false
    });
    incremental &= programs.len() <= MAX_PROGRAMS;
    let mut rank = Ranking {
        screened,
        assigned_only,
        scanned,
        skipped,
        total: rows.len(),
        next,
        rows,
        thresholds: Vec::new(),
        incremental,
        tail: None,
        programs,
    };
    let partial = summary
        && (partition.is_some()
            || !(incremental && fits_demand_cache(rank.total, rank.rows.iter().map(|(_, g)| g.accounts).sum(), bytes)));
    rank.sort(partial);
    if partition.is_some() {
        rank.rows.shrink_to_fit();
    }
    if !summary || rank.incremental {
        for (proof, group) in rank.rows.iter_mut().take(if partial { DEMAND_LIMIT } else { usize::MAX }) {
            let pairs = local[index[proof.as_str()]];
            if summary && group.accounts <= 2 {
                group.payers = Payers::Small(Box::new(pairs.map(|(name, pair)| (name.into(), pair))));
            } else {
                let payers = group.payers.map();
                for (payer, pair) in pairs {
                    if pair.1 != 0 {
                        payers.insert(payer.into(), pair);
                    }
                }
            }
        }
    }
    if partial && partition.is_none() {
        rank.keep_top(bytes, false);
    }
    Ok(Some((rank, bytes)))
}
