use super::*;

impl DraftCache {
    pub(super) fn prepare(&mut self, ledger: &deals::Ledger, who: &str, plans: &[Value], current: &str) -> bool {
        if plans.len() < 2 {
            return false;
        }
        let Some(scope) = plans[0]["ids"]["scope"].as_str() else { return false };
        let mut sweep = DraftSweep::default();
        for plan in plans {
            let Some(proof) = plan["ids"]["proof"].as_str() else { return false };
            if plan["ids"]["scope"] != scope || plan["max_per_payer"].as_u64().unwrap_or(64) != 64 {
                return false;
            }
            let n = if plan["compare_payers"] == true
                || plan.get("min_total_earned").is_some()
                || plan.get("min_assigned_without_largest").is_some()
            {
                128
            } else {
                plan["limit"].as_u64().unwrap_or(10) as usize
            };
            let group = sweep.0.entry(proof).or_default();
            if group.as_ref().is_none_or(|g| g.rank.capacity < n) {
                *group = Some(SweepGroup::new(n));
            }
        }
        if sweep.0.len() < 2 || sweep.0.values().flatten().map(|g| g.rank.capacity).sum::<usize>() > SWEEP_SLOTS {
            return false;
        }
        let Some(rows) = ledger.dense_offers(who, scope != "assigned", scope != "open", None) else { return false };
        for (id, c) in rows {
            rescan::visited();
            if let Some(group) = sweep.0.get_mut(c.proof) {
                DraftSweep::collect(group, id, &c);
            }
        }
        self.active = None;
        let mut old = std::mem::take(&mut self.recent);
        old.retain(|(_, g)| g.scope != scope || !sweep.0.contains_key(g.proof.as_str()));
        sweep.save(self, &ledger.demand_marker(who), who, scope, Some(current));
        let mut left = LIMIT - self.recent.iter().map(|(n, _)| n).sum::<usize>();
        for (bytes, group) in old.into_iter().rev() {
            if self.recent.len() == DRAFT_GROUPS - 1 {
                break;
            }
            if bytes <= left {
                self.recent.push_front((bytes, group));
                left -= bytes;
            }
        }
        self.active.is_some()
    }

    pub(super) fn select(&mut self, proof: &str, scope: &str) -> Option<&mut DraftGroup> {
        let matches = |g: &DraftGroup| g.proof == proof && g.scope == scope;
        if !self.active.as_deref().is_some_and(matches) {
            let next = self.recent.iter().position(|(_, g)| matches(g)).and_then(|i| self.recent.remove(i));
            if let Some(mut old) = self.active.take()
                && old.positive > 0
                && let bytes = old.park()
                && bytes <= LIMIT
            {
                let mut total = bytes + self.recent.iter().map(|(n, _)| n).sum::<usize>();
                while self.recent.len() >= DRAFT_GROUPS - 1 || total > LIMIT {
                    let removed = if self.evict_oldest { self.recent.pop_front() } else { self.recent.pop_back() };
                    self.evict_oldest = !self.evict_oldest;
                    total -= removed.unwrap().0;
                }
                self.recent.push_back((bytes, old));
            }
            self.active = next.map(|(_, g)| g);
        }
        self.active.as_deref_mut()
    }
}

impl DraftGroup {
    pub(super) fn earnings_ceiling(&self, limit: usize) -> Option<u64> {
        let page = self.prefix.get(..self.positive.min(limit))?;
        Some(page.iter().map(|(std::cmp::Reverse((earned, ..)), ..)| earned).sum())
    }

    pub(super) fn winners(&self) -> &[DraftEntry] {
        if self.orders.is_empty() { &self.prefix[..self.prefix.len().min(64)] } else { &self.orders }
    }

    pub(in crate::mcp) fn park(&mut self) -> usize {
        if self.max_per_payer == 64 && self.prefix.len() >= self.positive.min(64) {
            self.orders = Vec::new();
        }
        let entries = |rows: &Vec<DraftEntry>| {
            let heap = |s: &lines::Name| if s.is_heap_allocated() { s.capacity() } else { 0 };
            rows.capacity() * size_of::<DraftEntry>()
                + rows
                    .iter()
                    .map(|(std::cmp::Reverse((_, std::cmp::Reverse(id), ..)), payer, _)| heap(id) + heap(payer))
                    .sum::<usize>()
        };
        size_of::<Self>()
            + self.maker_bytes
            + self.proof.capacity()
            + self.scope.capacity()
            + entries(&self.orders)
            + entries(&self.prefix)
            + self.alternatives.get().map_or(0, |rows| entries(&rows.0))
    }

    pub(super) fn select_prefix(&self, cap: usize, positive: usize) -> Option<Vec<DraftEntry>> {
        if let Some(DraftChoices(rows)) = self.alternatives.get() {
            return Some(pick_cap(rows, cap, 64));
        }
        let complete = positive == self.prefix.len();
        if !complete && self.prefix.len() < 64 {
            return None;
        }
        let picks = pick_cap(&self.prefix, cap, 64);
        (complete || picks.len() == 64.min(cap.saturating_mul(self.payer_bound))).then_some(picks)
    }

    pub(super) fn refill(
        &mut self,
        ledger: &deals::Ledger,
        who: &str,
        cap: usize,
        positive: usize,
    ) -> Option<Vec<DraftEntry>> {
        if self.orders.len() < 64 && cap <= self.max_per_payer && self.scanned > 256 {
            return None;
        }
        let restore = self.prefix.len() < 64 && positive >= 64;
        let mut rank = if restore { DraftRank::new(128, 128) } else { DraftRank::new(64, cap) };
        let mut budget = (self.scanned / 16).clamp(256, 4096);
        for assigned in [false, true] {
            if self.scope == if assigned { "open" } else { "assigned" } {
                continue;
            }
            for (id, c) in ledger.proof_offers(who, assigned, u64::MAX) {
                rescan::visited();
                if rank.past_cutoff(c.amount, &id) {
                    break;
                }
                budget = budget.checked_sub(1)?;
                if c.proof == self.proof {
                    let (fee, payout) = c.reward.split_fee();
                    if payout.earned > 0 {
                        rank.add(&id, fee.sum(), payout, c.payer, !c.by.is_empty());
                    }
                }
            }
        }
        if restore {
            self.prefix = rank.sorted();
            return self.select_prefix(cap, positive);
        }
        Some(rank.sorted())
    }

    pub(super) fn refresh<'a>(
        &mut self,
        ledger: &'a deals::Ledger,
        who: &str,
        marker: &deals::DemandMarker,
        cap: usize,
        limit: usize,
    ) -> Option<Vec<&'a str>> {
        use std::cmp::Reverse;
        let mut arrivals = Vec::new();
        let mut refill = self.max_per_payer != cap;
        let mut extended = false;
        if !refill && marker.skipped_since(&self.marker).is_some() {
            return (!self.orders.is_empty() || self.prefix.len() >= self.positive.min(limit)).then_some(arrivals);
        }
        let short = self.orders.is_empty() && self.prefix.len() < self.positive.min(64);
        let (mut scanned, mut positive) = (self.scanned, self.positive);
        for (id, c) in ledger.demand_edits_since(&self.marker, marker)? {
            if c.proof != self.proof || self.scope == if c.assigned { "open" } else { "assigned" } {
                continue;
            }
            if !short && self.orders.is_empty() && self.positive > 0 {
                self.orders = self.winners().to_vec();
            }
            let (fee, payout) = c.reward.split_fee();
            let earned = payout.earned;
            let known = self.prefix.iter().any(|(_, payer, _)| *payer == c.payer);
            if earned > 0 && !self.prefix.is_empty() {
                let order = Reverse((earned, Reverse(lines::Name::from(id)), fee.sum(), payout.free));
                match self.prefix.binary_search_by(|(old, ..)| old.cmp(&order)) {
                    Ok(at) if !c.added => {
                        self.prefix.remove(at);
                    }
                    Err(at) if c.added && at < self.prefix.len() => {
                        self.prefix.pop();
                        self.prefix.insert(at, (order, c.payer.clone(), c.assigned));
                    }
                    _ => {}
                }
            }
            if c.added {
                scanned += 1;
                if earned != 0 {
                    positive += 1;
                    if !known {
                        self.payer_bound = self.payer_bound.saturating_add(1);
                    }
                    if let Some(choices) = self.alternatives.get_mut() {
                        choices.add(id, fee.sum(), payout, &c.payer, c.assigned, 64);
                        extended = true;
                    }
                    if !short
                        && (self.orders.len() < 64
                            || self.orders.last().is_some_and(|(Reverse((cutoff, ..)), ..)| earned >= *cutoff))
                    {
                        arrivals.push(id);
                    }
                }
            } else {
                let removed = |(Reverse((_, Reverse(old), _, _)), ..): &DraftEntry| old == id;
                if let Some(choices) = self.alternatives.get_mut()
                    && choices.0.iter().any(removed)
                {
                    if prefix_covers_removal(&self.prefix, &c.payer) {
                        let last = &self.prefix.last().unwrap().0;
                        choices.0.retain(|row| !removed(row) && row.0 > *last);
                        choices.0.extend_from_slice(&self.prefix);
                        choices.reduce(64);
                        refill = true;
                    } else {
                        self.alternatives.take();
                    }
                }
                refill |= self.orders.iter().any(removed);
                scanned = scanned.checked_sub(1)?;
                positive = positive.checked_sub(usize::from(earned != 0))?;
            }
        }
        refill |= short && self.prefix.len() < positive.min(limit);
        if extended && let Some(choices) = self.alternatives.get_mut() {
            choices.reduce(64);
            refill = true;
        }
        if refill {
            self.orders = self.select_prefix(cap, positive).or_else(|| self.refill(ledger, who, cap, positive))?;
            self.max_per_payer = cap;
            arrivals.clear();
        }
        self.marker = marker.clone();
        self.scanned = scanned;
        self.positive = positive;
        Some(arrivals)
    }
}

pub(super) fn prefix_covers_removal(prefix: &[DraftEntry], payer: &str) -> bool {
    if prefix.len() < 64 {
        return false;
    }
    let n = prefix.iter().filter(|(_, p, _)| p == payer).take(32).count();
    n == 32 || capped(prefix, n + 1).nth(63).is_some()
}
