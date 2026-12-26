use super::*;

impl PayerComparison<'_> {
    pub(super) fn choose(&self, cap: usize, minimum: u64, remaining: u64) -> Option<usize> {
        (0..cap.min(self.counts.len()))
            .filter(|&i| {
                self.counts[i] != 0 && self.earned[i] >= minimum && self.assigned_without_largest[i] >= remaining
            })
            .max_by_key(|&i| (self.earned[i], self.assigned_without_largest[i], std::cmp::Reverse(i)))
            .map(|i| i + 1)
    }
}

impl DraftChoices {
    pub(super) fn add(&mut self, id: &str, fee: u64, payout: deals::Purse, payer: &str, assigned: bool, limit: usize) {
        use std::cmp::Reverse;
        self.0.push((Reverse((payout.earned, Reverse(id.into()), fee, payout.free)), payer.into(), assigned));
        if self.0.len() == 1024 {
            self.reduce(limit);
        }
    }

    pub(super) fn reduce(&mut self, limit: usize) {
        DraftCutoff::default().reduce(&mut self.0, limit);
    }

    pub(super) fn compare(rows: Cow<'_, [DraftEntry]>, limit: usize) -> PayerComparison<'_> {
        use std::cmp::Reverse;
        let mut counts = vec![0usize; limit];
        let mut earned = vec![0u64; limit];
        let mut assigned = vec![0u64; limit];
        let mut largest = [0u64; 64];
        let mut payers = std::collections::HashMap::new();
        let (head, tail) = rows.split_at(rows.len().min(limit));
        for (Reverse((amount, ..)), payer, by_maker) in head {
            let (prior, total) = payers.entry(payer).or_insert((0usize, 0u64));
            counts[*prior] += 1;
            earned[*prior] += amount;
            if *by_maker {
                *total += amount;
                assigned[*prior] += amount;
                largest[*prior] = largest[*prior].max(*total);
            }
            *prior += 1;
        }
        for i in 1..limit {
            counts[i] += counts[i - 1];
            earned[i] += earned[i - 1];
            assigned[i] += assigned[i - 1];
            largest[i] = largest[i].max(largest[i - 1]);
        }
        let mut open = limit;
        for (Reverse((amount, ..)), payer, by_maker) in tail {
            while open > 0 && counts[open - 1] == limit {
                open -= 1;
            }
            if open == 0 {
                break;
            }
            let (prior, total) = payers.entry(payer).or_insert((0usize, 0u64));
            if *prior >= open {
                continue;
            }
            if *by_maker {
                *total += amount;
            }
            for i in *prior..open {
                counts[i] += 1;
                earned[i] += amount;
                if *by_maker {
                    assigned[i] += amount;
                    largest[i] = largest[i].max(*total);
                }
            }
            *prior += 1;
        }
        for (sum, top) in assigned.iter_mut().zip(largest) {
            *sum -= top;
        }
        PayerComparison { rows, counts, earned, assigned_without_largest: assigned }
    }

    pub(super) fn finish(mut self, limit: usize) -> PayerComparison<'static> {
        self.0.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Self::compare(Cow::Owned(self.0), limit)
    }
}

impl DraftGroup {
    pub(super) fn compare(
        &self,
        ledger: &deals::Ledger,
        who: &str,
        limit: usize,
        samples: &PayerSamples<'_>,
    ) -> PayerComparison<'_> {
        if self.alternatives.get().is_none() {
            let result = DraftChoices::compare(Cow::Borrowed(&self.prefix), limit);
            if self.prefix.len() == self.positive
                || result
                    .counts
                    .iter()
                    .enumerate()
                    .all(|(i, &count)| count == limit.min(self.payer_bound.saturating_mul(i + 1)))
            {
                return result;
            }
        }
        let DraftChoices(rows) = self.alternatives.get_or_init(|| self.collect_alternatives(ledger, who, samples));
        DraftChoices::compare(Cow::Borrowed(rows), limit)
    }

    fn collect_alternatives(&self, ledger: &deals::Ledger, who: &str, samples: &PayerSamples<'_>) -> DraftChoices {
        let public = self.scope != "assigned";
        let assigned = self.scope != "open";
        let mut covered = std::collections::HashMap::new();
        let mut choices = DraftChoices::default();
        if self.prefix.len() >= 64 {
            let page = DraftChoices::compare(Cow::Borrowed(&self.prefix), 64);
            let needed = page.counts.iter().position(|&n| n == 64).unwrap();
            for (_, payer, _) in &self.prefix {
                *covered.entry(payer.as_str()).or_insert(0usize) += 1;
            }
            covered.retain(|_, n| *n >= needed);
            choices.0.extend(self.prefix.iter().filter(|(_, payer, _)| covered.contains_key(payer.as_str())).cloned());
        }
        let mut consider = |id: &str, c: deals::ClaimView<'_>| {
            rescan::visited();
            if c.proof == self.proof && !covered.contains_key(c.payer) {
                let (fee, payout) = c.reward.split_fee();
                if payout.earned > 0 {
                    choices.add(id, fee.sum(), payout, c.payer, !c.by.is_empty(), 64);
                }
            }
        };
        if !samples.is_empty()
            && samples.len() <= 64
            && samples.iter().filter(|(p, _)| !covered.contains_key(*p)).map(|(_, jobs)| jobs.len()).sum::<usize>()
                <= self.scanned / 8
        {
            use std::cmp::Reverse;
            for (payer, jobs) in samples {
                if !covered.contains_key(payer) {
                    for Reverse((_, Reverse(id))) in jobs {
                        consider(id, ledger.active_claim(id).expect("same ledger scan"));
                    }
                }
            }
        } else if let Some(rows) = ledger.dense_offers(who, public, assigned, None) {
            for (id, c) in rows {
                consider(id, c);
            }
        } else {
            for (side, enabled) in [(false, public), (true, assigned)] {
                if enabled {
                    for (id, c) in ledger.proof_offers(who, side, u64::MAX) {
                        consider(&id, c);
                    }
                }
            }
        }
        choices.reduce(64);
        choices.0.shrink_to_fit();
        choices
    }
}

impl DraftCutoff {
    pub(super) fn reduce(&mut self, rows: &mut Vec<DraftEntry>, limit: usize) {
        self.seen.clear();
        let mut counts = [0u8; 64];
        let mut open = limit;
        rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        rows.retain(|(_, payer, _)| {
            if open == 0 {
                return false;
            }
            let prior = self.seen.entry(payer.clone()).or_default();
            if *prior >= open {
                return false;
            }
            for n in &mut counts[*prior..open] {
                *n += 1;
            }
            *prior += 1;
            while open != 0 && counts[open - 1] as usize == limit {
                open -= 1;
            }
            true
        });
        self.end = rows.len();
        self.prior = open;
    }

    #[inline(always)]
    pub(super) fn consider(
        &mut self,
        choices: &mut DraftChoices,
        limit: usize,
        id: &str,
        c: &deals::ClaimView<'_>,
        fee: u64,
        payout: deals::Purse,
    ) {
        if !self.excludes(&choices.0, c.payer, payout.earned, id) {
            choices.add(id, fee, payout, c.payer, !c.by.is_empty(), limit);
            if choices.0.len() == self.end + limit {
                self.reduce(&mut choices.0, limit);
            }
        }
    }

    pub(super) fn excludes(&self, rows: &[DraftEntry], payer: &str, earned: u64, id: &str) -> bool {
        use std::cmp::Reverse;
        if self.end == 0 {
            return false;
        }
        let Reverse((amount, Reverse(last), ..)) = &rows[self.end - 1].0;
        (earned, Reverse(id)) < (*amount, Reverse(last.as_str()))
            && (self.prior == 0 || self.seen.get(payer).is_some_and(|&n| n >= self.prior))
    }
}
