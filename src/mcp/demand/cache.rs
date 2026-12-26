use super::*;

impl Demand {
    fn compact(&mut self) -> usize {
        self.alternate = None;
        self.rank.rows.truncate(self.keep);
        self.rank.rows.shrink_to_fit();
        self.rank.thresholds.shrink_to_fit();
        for (_, g) in &mut self.rank.rows {
            g.payers = Payers::default();
        }
        self.rank.incremental = false;
        self.rank.tail = None;
        self.id_limit = self.rank.id_bytes().max((self.rank.rows.len() * 256).min(4096));
        let (owner, version) = self.key.as_ref().unwrap();
        size_of::<Self>()
            + owner.capacity()
            + version.capacity()
            + owner.len()
            + self.id_limit
            + self.rank.thresholds.capacity() * size_of::<i64>()
            + self.rank.rows.capacity() * size_of::<(lines::Name, Group)>()
            + self.rank.rows.iter().map(|(name, _)| name.len() + size_of::<OrderIds>()).sum::<usize>()
    }

    pub(in crate::mcp) fn page(
        &mut self,
        ledger: &deals::Ledger,
        who: &str,
        args: &Value,
        top: usize,
    ) -> Result<Value, String> {
        if args["include_ids"] == true
            && let Some(other) = &mut self.alternate
            && self.rank.assigned_only == other.assigned_only
        {
            for (proof, group) in self.rank.rows.iter_mut().take(top) {
                if group.ids.is_none()
                    && let Some((_, prior)) = other.rows.iter_mut().find(|(key, _)| key == proof)
                {
                    group.ids = prior.ids.take();
                }
            }
        }
        self.rank.page_with_alternate(ledger, who, args, top, self.alternate.as_deref_mut(), self.id_limit)
    }
}

impl RouterCache {
    pub(in crate::mcp) fn demand_rank(
        &mut self,
        ledger: &deals::Ledger,
        who: &str,
        screened: bool,
        assigned_only: bool,
        version: Option<&str>,
        rows: usize,
    ) -> Result<&mut Demand, String> {
        let slot = &mut self.demand[usize::from(assigned_only)];
        let matches = |r: &Ranking| r.screened == screened && r.assigned_only == assigned_only;
        let exact = |d: &Demand| d.key.as_ref().is_some_and(|(owner, v)| owner == who && Some(v.as_str()) == version);
        if let Some(revision) = version
            && !slot.as_deref().is_some_and(exact)
        {
            let recent = &mut self.recent_demand;
            if recent.front().and_then(|(_, d)| d.key.as_ref()).is_some_and(|(_, v)| v != revision) {
                recent.clear();
            }
            if let Some(i) = recent.iter().position(|(_, d)| exact(d) && matches(&d.rank)) {
                let rank = &recent[i].1.rank;
                if rank.rows.len() >= rows.min(rank.total) {
                    if i != 0 {
                        let hit = recent.remove(i).unwrap();
                        recent.push_front(hit);
                    }
                    return Ok(&mut recent.front_mut().unwrap().1);
                }
                recent.remove(i);
            }
            if let Some(mut d) =
                slot.take_if(|d| d.key.as_ref().is_some_and(|(owner, v)| owner != who && v == revision))
            {
                let bytes = d.compact();
                if bytes <= RECENT_DEMAND_BYTES {
                    let mut used = recent.iter().map(|(size, _)| size).sum::<usize>();
                    while recent.len() >= RECENT_DEMAND || used + bytes > RECENT_DEMAND_BYTES {
                        used -= recent.pop_back().unwrap().0;
                    }
                    self.demand_admissions = self.demand_admissions.wrapping_add(1);
                    if self.demand_admissions.is_multiple_of(8) {
                        recent.push_front((bytes, d));
                    } else {
                        recent.push_back((bytes, d));
                    }
                }
            }
        }
        let marker = ledger.demand_marker(who);
        let key = || version.map(|v| (who.to_owned(), v.to_owned()));
        let mut alternate = None;
        let mut kept = std::collections::BTreeMap::new();
        if let Some(mut d) = slot.take() {
            if exact(&d) {
                d.marker = marker.clone();
            } else {
                d.key = key();
            }
            let unchanged = marker.skipped_since(&d.marker) == Some(0);
            if !unchanged {
                d.alternate = None;
            }
            if matches(&d.rank) {
                if unchanged || d.rank.refresh(ledger, who, &d.marker, &marker).is_some() {
                    d.marker = marker;
                    return Ok(slot.insert(d));
                }
                if let Some((_, changes)) = ledger.demand_totals_since(&d.marker, &marker) {
                    kept.extend(d.rank.rows.into_iter().filter_map(|(proof, g)| Some((proof, g.ids?))));
                    changes.for_each(|(c, _)| drop(kept.remove(&c.proof)));
                }
            } else if unchanged {
                if d.rank.assigned_only == assigned_only && d.rank.tail.is_none() && d.rank.rows.len() == d.rank.total {
                    d.rank.screened = screened;
                    d.rank.sort(false);
                    d.rank.drop_hidden_ids();
                    return Ok(slot.insert(d));
                }
                if d.rank.rows.len() <= DEMAND_LIMIT && d.rank.budget().1 <= 32 * 1024 {
                    if let Some(other) = &mut d.alternate
                        && matches(other)
                    {
                        std::mem::swap(&mut d.rank, other);
                        return Ok(slot.insert(d));
                    }
                    alternate = Some(Box::new(d.rank));
                }
            }
        }
        let mut rank = shared::shared_work(ledger, who, screened, assigned_only)?;
        for (proof, g) in rank.rows.iter_mut().take(DEMAND_LIMIT) {
            g.ids = kept.remove(proof);
        }
        Ok(slot.insert(Box::new(Demand { keep: 0, id_limit: DEMAND_ID_BYTES, key: key(), marker, rank, alternate })))
    }
}

impl Ranking {
    pub(super) fn budget(&self) -> (usize, usize) {
        let pairs = self.rows.iter().map(|(_, g)| g.accounts).sum::<usize>();
        let names = self.rows.iter().map(|(_, g)| g.payers.name_bytes()).sum::<usize>();
        (pairs, self.rows.len() * 256 + pairs * 16 + names)
    }

    pub(super) fn keep_top(&mut self, budget: usize, partitioned: bool) {
        let boundary = self.rows.get(DEMAND_LIMIT).map(|(proof, g)| (proof.clone(), g.score(self.screened)));
        self.rows.truncate(DEMAND_LIMIT);
        self.rows.shrink_to_fit();
        let (pairs, kept) = self.budget();
        if self.incremental
            && fits_demand_cache(self.rows.len(), pairs, kept)
            && let Some((proof, score)) = boundary
        {
            let bytes = if partitioned { budget } else { budget - kept };
            self.tail = Some(DemandTail { score, proof, bytes });
        } else {
            self.incremental = false;
            for (_, g) in &mut self.rows {
                g.payers = Payers::default();
            }
        }
    }

    pub(super) fn sort_rows(&mut self, partial: bool) {
        let key = |g: &Group| std::cmp::Reverse(g.score(self.screened));
        let compare =
            |(a, x): &(lines::Name, Group), (b, y): &(lines::Name, Group)| key(x).cmp(&key(y)).then_with(|| a.cmp(b));
        if partial && self.rows.len() > DEMAND_LIMIT + 1 {
            let (top, _, _) = self.rows.select_nth_unstable_by(DEMAND_LIMIT, compare);
            top.sort_unstable_by(compare);
            self.rows.truncate(DEMAND_LIMIT + 1);
        } else {
            self.rows.sort_unstable_by(compare);
        }
    }

    pub(super) fn sort(&mut self, partial: bool) {
        if self.screened && partial {
            self.thresholds = self.rows.iter().map(|(_, g)| g.primary(true)).collect();
            self.thresholds.sort_unstable_by(|a, b| b.cmp(a));
        }
        self.sort_rows(partial);
        if self.screened && !partial {
            self.thresholds.clear();
            self.thresholds.extend(self.rows.iter().map(|(_, g)| g.primary(true)));
        }
    }

    pub(super) fn refresh(
        &mut self,
        ledger: &deals::Ledger,
        who: &str,
        previous: &deals::DemandMarker,
        current: &deals::DemandMarker,
    ) -> Option<()> {
        let (delta, changes) = ledger.demand_totals_since(previous, current)?;
        self.scanned = self.scanned.checked_add_signed(delta)?;
        self.skipped = self.skipped.checked_add_signed(delta)?;
        let mut changed = false;
        let mut changes = changes.peekable();
        while let Some((c, n)) = changes.next() {
            let count = isize::try_from(n).ok()?;
            let orders = if c.added { count } else { -count };
            if self.assigned_only && !c.assigned {
                self.scanned = self.scanned.checked_add_signed(orders)?;
                self.skipped = self.skipped.checked_add_signed(orders)?;
                continue;
            }
            if !self.incremental {
                return None;
            }
            let i = match self.rows.iter().position(|(proof, _)| proof == c.proof) {
                Some(i) => i,
                None if ledger.rules(&c.proof).is_none() => {
                    let known = self.programs.entry(c.proof.clone()).or_default();
                    *known = known.checked_add_signed(orders)?;
                    if *known == 0 {
                        self.programs.remove(&c.proof);
                    }
                    if self.programs.len() > MAX_PROGRAMS {
                        return None;
                    }
                    self.scanned = self.scanned.checked_add_signed(orders)?;
                    self.skipped = self.skipped.checked_add_signed(orders)?;
                    continue;
                }
                None => {
                    let mut g = Group::default();
                    if self.tail.is_some() {
                        if changed || changes.peek().is_some() || self.rows.len() >= 640 {
                            return None;
                        }
                        let (mut one, _) =
                            scan_work(ledger, who, None, self.screened, self.assigned_only, None, Some(&c.proof))
                                .ok()??;
                        if !one.incremental {
                            return None;
                        }
                        if let Some((_, group)) = one.rows.pop() {
                            g = group;
                        }
                        g.update(c, -orders)?;
                    } else if !c.added {
                        return None;
                    }
                    self.rows.push((c.proof.clone(), g));
                    self.rows.len() - 1
                }
            };
            self.scanned = self.scanned.checked_add_signed(orders)?;
            let g = &mut self.rows[i].1;
            g.ids = None;
            let old = (g.orders > 0).then(|| g.primary(self.screened));
            g.update(c, orders)?;
            let new = (g.orders > 0).then(|| g.primary(self.screened));
            if new.is_none() {
                self.rows.swap_remove(i);
            }
            if self.tail.is_some() && old != new {
                if let Some(old) = old {
                    self.total = self.total.checked_sub(1)?;
                    if self.screened {
                        let at = self.thresholds.partition_point(|&v| v > old);
                        if self.thresholds.get(at) != Some(&old) {
                            return None;
                        }
                        self.thresholds.remove(at);
                    }
                }
                if let Some(new) = new {
                    self.total += 1;
                    if self.screened {
                        let at = self.thresholds.partition_point(|&v| v > new);
                        self.thresholds.insert(at, new);
                    }
                }
            }
            changed = true;
        }
        if changed {
            let (pairs, bytes) = self.budget();
            if !fits_demand_cache(self.rows.len(), pairs, bytes) {
                return None;
            }
            if self.tail.is_none() {
                self.total = self.rows.len();
                self.sort(false);
            } else {
                self.sort_rows(false);
                let tail = self.tail.as_ref()?;
                let (proof, last) = self.rows.get(DEMAND_LIMIT - 1)?;
                let score = last.score(self.screened);
                if bytes + tail.bytes > LIMIT || score < tail.score || (score == tail.score && proof > &tail.proof) {
                    return None;
                }
            }
            self.drop_hidden_ids();
        }
        Some(())
    }

    pub(super) fn drop_hidden_ids(&mut self) {
        for (_, g) in self.rows.iter_mut().skip(DEMAND_LIMIT) {
            g.ids = None;
        }
    }

    pub(super) fn id_bytes(&self) -> usize {
        self.rows.iter().filter_map(|(_, g)| g.ids.as_deref()).map(OrderIds::capacity).sum()
    }
}

impl RouterCache {
    pub(in crate::mcp) fn demand_group(
        &self,
        proof: &str,
        scope: &str,
        marker: &deals::DemandMarker,
    ) -> Option<&Group> {
        self.demand
            .iter()
            .flatten()
            .filter(|d| (!d.rank.assigned_only || scope == "assigned") && marker.skipped_since(&d.marker).is_some())
            .find_map(|d| d.rank.rows.iter().find(|(p, _)| p == proof).map(|(_, g)| g))
    }
}
