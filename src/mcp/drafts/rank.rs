use super::*;

impl<P: Ord + Clone + AsRef<str>> DraftRank<P> {
    pub(super) fn new(capacity: usize, max_per_payer: usize) -> Self {
        Self { best: Default::default(), capacity, max_per_payer }
    }

    pub(super) fn add<'a>(&mut self, id: &str, fee: u64, payout: deals::Purse, payer: &'a str, assigned: bool)
    where
        P: From<&'a str>,
    {
        use std::cmp::Reverse;
        let Self { ref mut best, capacity, max_per_payer } = *self;
        let beats = |Reverse((e, Reverse(last), _, _)): &DraftOrder| {
            payout.earned > *e || (payout.earned == *e && id < last.as_str())
        };
        if best.len() == capacity && !beats(&best.peek().unwrap().0) {
            return;
        }
        if max_per_payer < capacity && best.len() >= max_per_payer {
            let mut seen = 0;
            let worst = best
                .iter()
                .filter(|(_, account, _)| account.as_ref() == payer)
                .take(max_per_payer)
                .inspect(|_| seen += 1)
                .max();
            if seen == max_per_payer {
                let (worst, ..) = worst.unwrap();
                if !beats(worst) {
                    return;
                }
                let remove = worst.clone();
                best.retain(|(job, ..)| *job != remove);
            }
        }
        let job =
            (Reverse((payout.earned, Reverse(lines::Name::from(id)), fee, payout.free)), P::from(payer), assigned);
        if best.len() == capacity {
            *best.peek_mut().unwrap() = job;
        } else {
            if best.len() == best.capacity() && (best.len() * 2).max(4) > capacity {
                best.reserve_exact(capacity - best.len());
            }
            best.push(job);
        }
    }

    pub(super) fn floor(&self) -> (u64, std::cmp::Reverse<&str>) {
        use std::cmp::Reverse;
        if self.best.len() < self.capacity {
            return (0, Reverse(""));
        }
        let Reverse((earned, Reverse(id), ..)) = &self.best.peek().unwrap().0;
        (*earned, Reverse(id.as_str()))
    }

    pub(super) fn past_cutoff(&self, amount: u64, id: &str) -> bool {
        use std::cmp::Reverse;
        if self.best.len() < self.capacity {
            return false;
        }
        let Reverse((cutoff, Reverse(last), ..)) = &self.best.peek().unwrap().0;
        let net = |gross| gross - deals::fee(gross);
        let upper = net(amount);
        upper < *cutoff || (upper == *cutoff && id >= last.as_str() && net(amount.saturating_sub(1)) < *cutoff)
    }
}

impl DraftRank<&str> {
    pub(super) fn sorted(self) -> Vec<DraftEntry> {
        self.best.into_sorted_vec().into_iter().map(|(job, payer, assigned)| (job, payer.into(), assigned)).collect()
    }
}

impl SweepGroup<'_> {
    pub(super) fn new(n: usize) -> Self {
        Self { scanned: 0, positive: 0, rank: DraftRank::new(n, n), payers: Default::default() }
    }
}

impl<'a> DraftSweep<'a> {
    pub(super) fn add(&mut self, id: &str, c: &deals::ClaimView<'a>, n: usize, cache: &DraftCache) {
        if !c.proof.starts_with("check-") {
            return;
        }
        let group = if self.0.len() < DRAFT_GROUPS && (self.0.len() + 1) * n <= SWEEP_SLOTS {
            self.0.entry(c.proof).or_insert_with(|| {
                if cache.recent.iter().any(|(_, g)| g.proof == c.proof) {
                    return None;
                }
                Some(SweepGroup::new(n))
            })
        } else if let Some(group) = self.0.get_mut(c.proof) {
            group
        } else {
            return;
        };
        Self::collect(group, id, c);
    }

    pub(super) fn collect(group: &mut Option<SweepGroup<'a>>, id: &str, c: &deals::ClaimView<'a>) {
        if id.len() > size_of::<lines::Name>() || c.payer.len() > size_of::<lines::Name>() {
            *group = None;
        }
        if let Some(SweepGroup { scanned, positive, rank, payers }) = group {
            *scanned += 1;
            let (fee, payout) = c.reward.split_fee();
            if payout.earned > 0 {
                *positive += 1;
                if payers.len() < 64 {
                    payers.insert(c.payer);
                }
                rank.add(id, fee.sum(), payout, c.payer, !c.by.is_empty());
            }
        }
    }

    pub(super) fn save(
        self,
        cache: &mut DraftCache,
        marker: &deals::DemandMarker,
        who: &str,
        scope: &str,
        first: Option<&str>,
    ) {
        let mut left = LIMIT - cache.recent.iter().map(|(n, _)| n).sum::<usize>();
        for (proof, group) in self.0 {
            let Some(SweepGroup { scanned, positive, rank, payers }) = group else { continue };
            if positive == 0 && first.is_none() {
                continue;
            }
            let mut prefix = rank.best.into_sorted_vec();
            prefix.shrink_to_fit();
            let mut g = Box::new(DraftGroup {
                maker_bytes: who.len(),
                marker: marker.clone(),
                proof: proof.into(),
                scope: scope.into(),
                scanned,
                positive,
                max_per_payer: 64,
                orders: Vec::new(),
                prefix,
                payer_bound: if payers.len() < 64 { payers.len() } else { usize::MAX },
                alternatives: Default::default(),
            });
            if first == Some(proof) {
                cache.active = Some(g);
                continue;
            }
            let bytes = g.park();
            if bytes > left || cache.recent.len() == DRAFT_GROUPS - 1 {
                continue;
            }
            left -= bytes;
            cache.recent.push_front((bytes, g));
        }
    }
}

impl<'a> DraftSet<'a> {
    pub(super) fn collect(ledger: &'a deals::Ledger, who: &str, plans: &[Value]) -> Option<Self> {
        Self::collect_up_to(ledger, who, plans, SHARED_RULES)
    }

    pub(super) fn collect_up_to(ledger: &'a deals::Ledger, who: &str, plans: &[Value], most: usize) -> Option<Self> {
        let input = &plans[0]["ids"];
        let cap = |plan: &Value| plan["max_per_payer"].as_u64().unwrap_or(64) as usize;
        let first = cap(&plans[0]);
        let mut fixed = true;
        let mut limit = 0;
        for plan in plans.iter().take_while(|p| p["ids"] == *input) {
            limit = limit.max(plan["limit"].as_u64().unwrap_or(10) as usize);
            fixed &= cap(plan) == first
                && plan["compare_payers"] != true
                && plan.get("min_total_earned").is_none()
                && plan.get("min_assigned_without_largest").is_none();
        }
        let (prefix, mut ids) = distinct_job_ids(input).ok()?;
        let mut buffer = prefix.to_owned();
        let mut scanned = 0;
        let mut groups = Vec::new();
        let mut complete = true;
        while let Some(suffix) = ids.next() {
            scanned += 1;
            let id = lookup_id(&mut buffer, prefix, suffix);
            rescan::visited();
            let Some(c) = available_offer(ledger, id, who) else { continue };
            let (fee, payout) = c.reward.split_fee();
            if payout.earned == 0 || c.proof.is_empty() {
                continue;
            }
            let i = groups.iter().position(|(proof, _, _)| *proof == c.proof).unwrap_or(groups.len());
            if i == groups.len() {
                if i == most {
                    scanned -= 1;
                    complete = false;
                    break;
                }
                let pool = if fixed {
                    DraftPool::Fixed(DraftRank::new(limit, first))
                } else {
                    DraftPool::Varying(DraftChoices::default(), DraftCutoff::default())
                };
                groups.push((c.proof, 0usize, pool));
            }
            let (_, count, pool) = &mut groups[i];
            *count += 1;
            match pool {
                DraftPool::Fixed(rank) => rank.add(id, fee.sum(), payout, c.payer, !c.by.is_empty()),
                DraftPool::Varying(choices, cutoff) => {
                    cutoff.consider(choices, limit, id, &c, fee.sum(), payout);
                }
            }
        }
        let single = complete && groups.len() == 1;
        let mut ordinals = Vec::new();
        let groups = groups
            .into_iter()
            .map(|(proof, count, pool)| {
                let rows = match pool {
                    DraftPool::Fixed(rank) => rank.sorted(),
                    DraftPool::Varying(mut choices, mut cutoff) => {
                        if choices.0.len() != cutoff.end {
                            cutoff.reduce(&mut choices.0, limit);
                        }
                        choices.0.shrink_to_fit();
                        if single {
                            ordinals.resize(choices.0.len(), 0);
                            for (j, (_, payer, _)) in ordinals.iter_mut().zip(&choices.0).rev() {
                                let n = cutoff.seen.get_mut(payer).unwrap();
                                *j = *n as u8;
                                *n -= 1;
                            }
                        }
                        choices.0
                    }
                };
                (proof, count, rows)
            })
            .collect();
        Some(Self { scanned, groups, complete, ordinals })
    }
}
