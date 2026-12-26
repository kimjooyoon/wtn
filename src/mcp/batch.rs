use super::*;

pub(super) struct RetainedBatch {
    pub(super) unit: u64,
    pub(super) minimum: u64,
    pub(super) limit: std::num::NonZeroU16,
    pub(super) budget: Option<std::num::NonZeroU32>,
}

pub(super) struct Prepared {
    pub(super) count: u16,
    pub(super) groupable: bool,
    pub(super) group: Option<Rc<GroupTicket>>,
    pub(super) settlement: Option<Box<Settlement>>,
    pub(super) retained: Option<RetainedBatch>,
    pub(super) cost: i64,
    pub(super) ticket: Box<str>,
    pub(super) revision: String,
    pub(super) events: Rc<BatchEvents>,
    pub(super) end: usize,
    pub(super) summary: Option<Rc<BatchSummary>>,
}

impl Prepared {
    pub(super) fn release_range_text(&mut self) {
        if let Some(events) = Rc::get_mut(&mut self.events)
            && events.range.is_some()
        {
            events.text = String::new();
        }
    }
}

#[derive(PartialEq)]
pub(super) struct RangeEvents {
    pub(super) review: Option<RangeReview>,
    pub(super) ids: Value,
    pub(super) source: String,
}

pub(super) struct BatchEvents {
    pub(super) text: String,
    pub(super) range: Option<Box<RangeEvents>>,
    pub(super) hash: String,
    pub(super) prefixes: Option<Box<PrefixIndex>>,
}

struct PrefixRun {
    count: usize,
    scanned: usize,
    end: usize,
    width: usize,
    amount: u64,
    gross: u64,
    fee: u64,
}

pub(super) struct PrefixIndex {
    revision: String,
    runs: Vec<PrefixRun>,
    hashes: std::cell::OnceCell<Vec<sha2::Sha256>>,
}

impl PrefixIndex {
    pub(super) fn new(revision: &str) -> Self {
        Self { revision: revision.to_owned(), runs: Vec::new(), hashes: Default::default() }
    }

    pub(super) fn record(&mut self, i: usize, scanned: usize, amount: u64, earned: u64, width: usize) {
        let last = self.runs.last();
        let charge = deals::fee(amount);
        if last.map_or(0, |r| r.count) != i || earned != amount - charge {
            return;
        }
        let end = last.map_or(0, |r| r.end) + width;
        let gross = last.map_or(0, |r| r.gross) + amount;
        let fee = last.map_or(0, |r| r.fee) + charge;
        let row = PrefixRun { count: i + 1, scanned, end, width, amount, gross, fee };
        if let Some(r) = self.runs.last_mut()
            && r.scanned + 1 == scanned
            && r.width == width
            && r.amount == amount
        {
            *r = row;
        } else if self.runs.len() < 256 {
            self.runs.push(row);
        }
    }
}

impl BatchEvents {
    const BLOCK: usize = 16384;

    pub(super) fn materialize(&self, end: usize, who: &str) -> Result<Cow<'_, str>, String> {
        let Some(range) = &self.range else { return Ok(Cow::Borrowed(&self.text[..end])) };
        let mismatch = "preview_expired: stored range does not match the reviewed events";
        let (prefix, width, numbers) = job_range(&range.ids).ok_or(mismatch)?;
        let mut text = String::with_capacity(end);
        let head = format!("reuse {prefix}");
        let tail = format!(" {who} {}\n", range.source);
        for n in numbers {
            text.push_str(&head);
            push_job_number(&mut text, n, width);
            text.push_str(&tail);
        }
        if text.len() != end || deals::hash(text.as_bytes()) != self.hash {
            return Err(mismatch.into());
        }
        Ok(Cow::Owned(text))
    }

    pub(super) fn digest(&self, end: usize) -> Cow<'_, str> {
        use sha2::{Digest, Sha256};
        if end == self.text.len() {
            return Cow::Borrowed(&self.hash);
        }
        let blocks = end / Self::BLOCK;
        let mut hash = if blocks == 0 {
            Sha256::new()
        } else {
            let index = self.prefixes.as_ref().unwrap();
            let hashes = index.hashes.get_or_init(|| {
                let mut hash = Sha256::new();
                self.text.as_bytes()[..index.runs.last().unwrap().end]
                    .as_chunks::<{ Self::BLOCK }>()
                    .0
                    .iter()
                    .map(|block| {
                        hash.update(block);
                        hash.clone()
                    })
                    .collect()
            });
            hashes[blocks - 1].clone()
        };
        hash.update(&self.text.as_bytes()[blocks * Self::BLOCK..end]);
        Cow::Owned(lines::to_hex(&hash.finalize()))
    }
}

impl BatchEvents {
    pub(super) fn ahead(
        ledger: &deals::Ledger,
        who: &str,
        revision: &str,
        unit: u64,
        limit: usize,
        budget: Option<usize>,
    ) -> Option<Self> {
        use std::fmt::Write;
        let cap = (limit + limit.min(256)).min(32768);
        watching::searched(watching::Search::Market);
        let (scanned, orders) = ledger.exact_matches(who, unit, cap);
        if orders.len() <= limit || scanned > orders.len() * 4 {
            return None;
        }
        let mut text = String::new();
        let total = orders.len();
        let mut index = PrefixIndex::new(revision);
        for (i, deals::ExactMatch { source, id, earned, amount, scanned }) in orders.enumerate() {
            let width = "reuse   \n".len() + id.len() + who.len() + source.len();
            if text.len() + width > budget.unwrap_or(LIMIT).min(LIMIT) {
                if i <= limit {
                    return None;
                }
                break;
            }
            index.record(i, scanned, amount, earned, width);
            reserve_record(&mut text, width, i, total);
            writeln!(text, "reuse {id} {who} {source}").unwrap();
        }
        Some(Self { hash: deals::hash(text.as_bytes()), text, range: None, prefixes: Some(Box::new(index)) })
    }

    pub(super) fn prefix(
        &self,
        revision: &str,
        limit: usize,
        budget: Option<usize>,
        (unit, minimum): (u64, u64),
    ) -> Option<(Rc<BatchSummary>, usize)> {
        let index = self.prefixes.as_ref()?;
        if index.revision != revision {
            return None;
        }
        let run = index.runs.get(index.runs.partition_point(|r| r.count < limit))?;
        let charge = deals::fee(run.amount);
        let last_reward = run.amount - charge;
        if unit >= last_reward {
            return None;
        }
        let tail = run.count - limit;
        let end = run.end - tail * run.width;
        if end == self.text.len() {
            return None;
        }
        let gross = run.gross - tail as u64 * run.amount;
        let fee = run.fee - tail as u64 * charge;
        let totals = BatchTotals {
            count: limit,
            scanned: run.scanned - tail + 1,
            gross,
            fee,
            earned: gross - fee,
            event_bytes: budget.map(|_| end),
            next_event_bytes: None,
        };
        Some((
            Rc::new(BatchSummary {
                totals,
                revision: revision.to_owned(),
                limit,
                budget,
                policy: None,
                unit,
                minimum,
                last_reward,
            }),
            end,
        ))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct BatchTotals {
    pub(super) count: usize,
    pub(super) scanned: usize,
    pub(super) gross: u64,
    pub(super) fee: u64,
    pub(super) earned: u64,
    pub(super) event_bytes: Option<usize>,
    pub(super) next_event_bytes: Option<usize>,
}

impl BatchTotals {
    pub(super) fn render(
        &self,
        row: bool,
        who: &str,
        revision: &str,
        day: u64,
        unit: u64,
        minimum: u64,
    ) -> (Value, u64, u64, bool) {
        if !row {
            return self.preview(who, revision, day, unit, minimum);
        }
        let (cost, margin, eligible) = self.terms(unit, minimum);
        let amounts = Earnings { gross: self.gross, earned: self.earned, free: self.gross - self.fee - self.earned };
        let mut fields = Vec::with_capacity(Earnings::COLUMNS.len() + 7);
        fields.extend(amounts.amounts(cost as i64));
        (Value::Array(fields), cost, margin, eligible)
    }

    fn terms(&self, unit: u64, minimum: u64) -> (u64, u64, bool) {
        let cost = unit * self.count as u64;
        let margin = self.earned - cost;
        (cost, margin, self.count > 0 && margin >= minimum)
    }

    pub(super) fn preview(
        &self,
        who: &str,
        revision: &str,
        day: u64,
        unit: u64,
        minimum: u64,
    ) -> (Value, u64, u64, bool) {
        let (cost, margin, eligible) = self.terms(unit, minimum);
        let net = self.gross - self.fee;
        let mut result = json!({"status":"preview","revision":revision,"who":who,"day":day,"scanned":self.scanned,
            "gross":self.gross,"fee":self.fee,"net":net,"earned":self.earned,
            "free":net-self.earned,"cost":cost,"margin":margin,"eligible":eligible});
        if let Some(bytes) = self.event_bytes {
            result["event_bytes"] = json!(bytes);
        }
        if let Some(bytes) = self.next_event_bytes {
            result["next_event_bytes"] = json!(bytes);
        }
        (result, cost, margin, eligible)
    }
}

pub(super) struct BatchSummary {
    pub(super) totals: BatchTotals,
    pub(super) revision: String,
    pub(super) limit: usize,
    pub(super) budget: Option<usize>,
    pub(super) policy: Option<(String, usize)>,
    pub(super) unit: u64,
    pub(super) minimum: u64,
    pub(super) last_reward: u64,
}

impl BatchSummary {
    pub(super) fn covers(&self, limit: usize, budget: Option<usize>) -> bool {
        self.budget == budget
            && (limit == self.limit
                || (self.policy.is_none()
                    && self.totals.next_event_bytes.is_none()
                    && self.totals.count < self.limit.min(limit)))
    }

    pub(super) fn reprice(&self, unit: u64, minimum: u64, saved: Option<&SavedPolicy>) -> Option<Terms> {
        let count = self.totals.count as u64;
        let full = self.totals.count == self.limit;
        let Some(policy) = saved else {
            return (self.policy.is_none() && self.unit == unit || full && unit < self.last_reward)
                .then_some((0, unit, minimum));
        };
        if let Some((token, index)) = &self.policy
            && *token == policy.token
        {
            return Some((*index, self.unit, self.minimum));
        }
        if !full {
            return None;
        }
        for &terms @ (_, cost, floor) in &policy.choices {
            if cost >= self.last_reward {
                return None;
            }
            if self.totals.earned - count * cost >= floor {
                return Some(terms);
            }
        }
        Some(policy.choices[0])
    }

    pub(super) fn render(&self, who: &str, day: u64, (index, unit, minimum): Terms, policy: bool) -> Value {
        let mut result = self.totals.preview(who, &self.revision, day, unit, minimum).0;
        result["count"] = json!(self.totals.count);
        if policy {
            result["policy_index"] = json!(index);
            result["unit_cost"] = json!(unit);
            result["min_margin"] = json!(minimum);
        }
        result
    }
}

pub(super) fn reserve_record(text: &mut String, bytes: usize, index: usize, total: usize) {
    if text.capacity() - text.len() < bytes {
        let average = (text.len() + bytes).div_ceil(index + 1);
        let remaining = average * (total - index);
        text.reserve_exact(bytes.max(remaining.min(text.capacity())));
    }
}

#[cfg(test)]
mod tests;
