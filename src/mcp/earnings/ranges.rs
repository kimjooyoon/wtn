use super::*;

use super::amounts::{claim_label, earnings_rows};
pub(super) fn contiguous_batches(
    ids: &Value,
    batches: &[Value],
    min: usize,
) -> Option<(Value, Vec<usize>, Option<u32>)> {
    let ranges = ids.get("ranges")?.as_array()?;
    if ranges.len() != batches.len() {
        return None;
    }
    let mut order = Vec::with_capacity(ranges.len());
    let mut total = 0;
    for (i, (range, batch)) in ranges.iter().zip(batches).enumerate() {
        let (_, _, JobNumbers::Range(mut numbers)) = job_range(range)? else { return None };
        if range["count"] != batch["count"] {
            return None;
        }
        total += numbers.len();
        order.push((numbers.next()?, i));
    }
    if !(min..=32768).contains(&total) {
        return None;
    }
    order.sort_unstable();
    let (mut next, first) = *order.first()?;
    let base = &ranges[first];
    let width = base["first"].as_str()?.len();
    let step = base["step"].as_u64().unwrap_or(1);
    let lanes = (step == order.len() as u64 && step > 1 && order[1].0 == next + 1).then_some(next);
    let mut digits = String::with_capacity(9);
    for (pos, (number, i)) in order.iter().copied().enumerate() {
        let range = &ranges[i];
        if number != next || range["prefix"] != base["prefix"] || range["step"].as_u64().unwrap_or(1) != step {
            return None;
        }
        digits.clear();
        push_job_number(&mut digits, number, width);
        if range["first"].as_str()? != digits {
            return None;
        }
        let count = range["count"].as_u64()?;
        if lanes.is_some() {
            if count as usize != (total - pos).div_ceil(order.len()) {
                return None;
            }
            next += 1;
        } else {
            next = (u64::from(number) + step * count).try_into().ok()?;
        }
    }
    let mut joined = base.clone();
    if lanes.is_some() {
        joined.as_object_mut()?.remove("step");
    }
    joined["count"] = total.into();
    joined["grow"] = true.into();
    Some((joined, order.into_iter().map(|(_, i)| i).collect(), lanes))
}

impl RangeReceipt {
    pub(super) fn read(
        slot: &mut Option<Self>,
        ledger: &deals::Ledger,
        who: &str,
        ids: &Value,
        cost: Value,
        lane_start: Option<u32>,
    ) -> Result<Value, String> {
        let total = ids["count"].as_u64().unwrap() as usize;
        let batches = cost.as_array();
        let len = batches.map_or(1, Vec::len);
        let size = |i: usize| batches.map_or(total, |list| list[i]["count"].as_u64().unwrap() as usize);
        let current = slot
            .as_mut()
            .filter(|r| {
                r.ids == *ids
                    && r.who == who
                    && r.lane_start == lane_start
                    && (lane_start.is_none() || r.parts.len() == len)
            })
            .and_then(|r| r.refresh(ledger).map(|()| r));
        if let Some(last) = &current
            && last.parts.len() == len
            && last.parts.iter().enumerate().all(|(i, p)| usize::from(p.count) == size(i))
        {
            return Ok(last.result(ledger.day, cost));
        }
        match (0..len).map(size).sum::<usize>().cmp(&total) {
            std::cmp::Ordering::Greater => return Err("Batch counts exceed the number of IDs".into()),
            std::cmp::Ordering::Less => return Err("Batch counts do not cover all IDs".into()),
            std::cmp::Ordering::Equal => {}
        }
        let Some((prefix, width, JobNumbers::Range(mut numbers))) = job_range(ids) else {
            return Err("Invalid job range".into());
        };
        let range = numbers.clone();
        let mut parts = Vec::with_capacity(len);
        for (i, count) in (0..len).map(size).enumerate() {
            let last = match lane_start {
                Some(first) => first + (i + (count - 1) * len) as u32,
                None => numbers.nth(count - 1).unwrap(),
            };
            parts.push(ReceiptPart { last, count: count.try_into().unwrap(), ..ReceiptPart::default() });
        }
        if let Some(last) = current.filter(|_| lane_start.is_none()) {
            last.watches.clear();
            last.bundles.clear();
            last.repartition(ledger, parts, prefix, width);
            return Ok(last.result(ledger.day, cost));
        }
        let marker = ledger.track_claims(prefix, width, range).ok_or("Empty job range")?;
        let step = if lane_start.is_some() { len as u32 } else { ids["step"].as_u64().unwrap_or(1) as u32 };
        let mut read = ledger.claim_views();
        let mut id = String::with_capacity(prefix.len() + 9);
        id.push_str(prefix);
        for part in &mut parts {
            let first = part.last - (u32::from(part.count) - 1) * step;
            for number in (first..=part.last).step_by(step as usize) {
                id.truncate(prefix.len());
                push_job_number(&mut id, number, width);
                part.counts.add(part.amounts.record(read(&id), who));
            }
        }
        let receipt = Self {
            marker,
            watches: Vec::new(),
            bundles: Vec::new(),
            lane_start,
            ids: ids.clone(),
            who: who.into(),
            parts,
        };
        let result = receipt.result(ledger.day, cost);
        *slot = Some(receipt);
        Ok(result)
    }

    fn repartition(&mut self, ledger: &deals::Ledger, mut next: Vec<ReceiptPart>, prefix: &str, width: usize) {
        let step = self.ids["step"].as_u64().unwrap_or(1) as u32;
        let first = |p: &ReceiptPart| p.last - (u32::from(p.count) - 1) * step;
        let mut read = ledger.claim_views();
        let mut id = String::with_capacity(prefix.len() + 9);
        id.push_str(prefix);
        let mut start = 0;
        for mut old in self.parts.drain(..) {
            let low = first(&old);
            let mut end = start;
            while next[end].last < old.last {
                end += 1;
            }
            let targets = &mut next[start..=end];
            let keep =
                targets.iter().enumerate().max_by_key(|(_, p)| p.last.min(old.last) - low.max(first(p))).unwrap().0;
            for (i, target) in targets.iter_mut().enumerate() {
                if i == keep {
                    continue;
                }
                let mut moved = Earnings::default();
                for number in (low.max(first(target))..=old.last.min(target.last)).step_by(step as usize) {
                    id.truncate(prefix.len());
                    push_job_number(&mut id, number, width);
                    let label = moved.record(read(&id), &self.who);
                    old.counts.0[label as usize] -= 1;
                    target.counts.add(label);
                }
                old.amounts.gross -= moved.gross;
                old.amounts.free -= moved.free;
                old.amounts.earned -= moved.earned;
                target.amounts.include(moved);
            }
            let target = &mut targets[keep];
            target.amounts.include(old.amounts);
            for (dest, n) in target.counts.0.iter_mut().zip(old.counts.0) {
                *dest += n;
            }
            start = end + usize::from(next[end].last == old.last);
        }
        self.parts = next;
    }

    pub(super) fn refresh(&mut self, ledger: &deals::Ledger) -> Option<()> {
        let mut dirty = [0u64; 4];
        let mut read = ledger.claim_views();
        ledger.visit_claim_changes(&mut self.marker, |number, id, before| {
            let index = match self.lane_start {
                Some(first) => (number - first) as usize % self.parts.len(),
                None => self.parts.partition_point(|part| part.last < number),
            };
            let part = self.parts.get_mut(index)?;
            let old = before.map_or(ClaimLabel::Missing, |(phase, by)| claim_label(phase, by, &self.who));
            let new = part.amounts.record(read(id), &self.who);
            if old != new {
                let count = &mut part.counts.0[old as usize];
                *count = count.checked_sub(1)?;
                part.counts.add(new);
                dirty[index / 64] |= 1 << (index % 64);
            }
            Some(())
        })?;
        if dirty != [0; 4] {
            let masks =
                self.watches.iter_mut().map(|w| &mut w.dirty).chain(self.bundles.iter_mut().map(|g| &mut g.dirty));
            for mask in masks {
                for (dest, bits) in mask.iter_mut().zip(dirty) {
                    *dest |= bits;
                }
            }
        }
        Some(())
    }

    fn result(&self, day: u64, cost: Value) -> Value {
        if let Value::Array(mut batches) = cost {
            for (batch, part) in batches.iter_mut().zip(&self.parts) {
                let cost = batch["cost"].as_i64().unwrap();
                *batch = Value::Null;
                *batch = part.row(cost);
            }
            return earnings_rows(&self.who, day, batches, true);
        }
        let part = &self.parts[0];
        let mut totals = part.amounts.totals(&self.who, day, cost.as_i64().unwrap());
        totals["count"] = part.count.into();
        totals["counts"] = part.counts.value();
        totals
    }
}
