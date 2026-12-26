mod fork;
mod group;
mod ranges;
mod rows;
use super::*;
pub(super) use fork::earnings_fork;
use fork::{prior_table, slot_index, slot_pairs, valid_earnings_target, visit_cost_patch, visit_cost_text};
pub(super) use group::earnings_group;
use ranges::contiguous_batches;

#[cfg(test)]
mod bundles;
#[cfg(test)]
mod costs;
#[cfg(test)]
mod overlap;
#[cfg(test)]
mod permutations;
#[cfg(test)]
mod receipts;
#[cfg(test)]
mod watches;

pub(super) struct RangeReceipt {
    marker: deals::ClaimMarker,
    watches: Vec<EarningsWatch>,
    bundles: Vec<EarningsBundle>,
    lane_start: Option<u32>,
    ids: Value,
    who: String,
    parts: Vec<ReceiptPart>,
}

#[derive(Default)]
struct ReceiptPart {
    last: u32,
    count: u16,
    amounts: Earnings,
    counts: ClaimCounts,
}

impl ReceiptPart {
    fn row(&self, cost: i64) -> Value {
        self.amounts.row(cost, [self.count.into(), self.counts.value()])
    }
}

struct EarningsBundle {
    slots: [u64; 4],
    dirty: [u64; 4],
    token: String,
}

impl EarningsBundle {
    fn select(groups: &[Self], keys: &str, selected: &mut [usize]) -> Option<()> {
        if selected.len() == 1 {
            selected[0] = groups.iter().position(|g| g.token == keys)?;
            return Some(());
        }
        let bucket = |s: &str| usize::from_str_radix(s.get(..2)?, 16).ok();
        let mut links = [u16::MAX; 512];
        for (i, g) in groups.iter().enumerate() {
            links[256 + i] = std::mem::replace(&mut links[bucket(&g.token)?], i as u16);
        }
        for (out, key) in selected.iter_mut().zip(keys.split(' ')) {
            let mut link = bucket(key)?;
            loop {
                let i = usize::from(links[link]);
                if groups.get(i)?.token == key {
                    links[link] = links[256 + i];
                    *out = i;
                    break;
                }
                link = 256 + i;
            }
        }
        Some(())
    }

    fn advance(&mut self, revision: &str) {
        use sha2::{Digest, Sha256};
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let digest = Sha256::new()
            .chain_update(b"bundle:")
            .chain_update(self.token.as_bytes())
            .chain_update(b":")
            .chain_update(revision.as_bytes())
            .finalize();
        self.token.clear();
        for byte in digest {
            self.token.push(HEX[usize::from(byte >> 4)] as char);
            self.token.push(HEX[usize::from(byte & 15)] as char);
        }
        self.dirty = [0; 4];
    }
}

fn bundle_slots(text: &str) -> Option<[u64; 4]> {
    let mut mask = [0u64; 4];
    let mut next = 0;
    for field in text.split(' ') {
        let (a, b) = field.split_once('-').unwrap_or((field, field));
        let first = slot_index(a)?;
        let last = slot_index(b)?;
        if first < next || last < first {
            return None;
        }
        for i in first..=last {
            mask[i / 64] |= 1 << (i % 64);
        }
        next = last + 1;
    }
    (mask != [u64::MAX; 4]).then_some(mask)
}

fn members(mask: [u64; 4]) -> impl Iterator<Item = usize> {
    mask.into_iter().enumerate().flat_map(|(word, mut bits)| {
        std::iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let i = word * 64 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            Some(i)
        })
    })
}

impl RangeReceipt {
    fn invalidate_bundle(&mut self, slot: Option<u8>) {
        if let Some(i) = slot.map(usize::from) {
            self.bundles.retain(|g| g.slots[i / 64] & (1 << (i % 64)) == 0);
        }
    }
}

struct EarningsWatch {
    dirty: [u64; 4],
    slot: Option<u8>,
    token: [u8; 64],
    rows: WatchRows,
}

impl EarningsWatch {
    fn token(&self) -> &str {
        std::str::from_utf8(&self.token).unwrap()
    }

    fn changed(&self, part: usize) -> bool {
        self.dirty[part / 64] & (1 << (part % 64)) != 0
    }

    fn next_token(&mut self, revision: &str, release: bool) -> Value {
        if release {
            return Value::Null;
        }
        self.dirty = [0; 4];
        let token = deals::hash(format!("{}:{revision}", self.token()).as_bytes());
        self.token.copy_from_slice(token.as_bytes());
        token.into()
    }
}

#[derive(Clone)]
enum WatchRows {
    Run { first: u8, step: u8, cost: i64, delta: i64, start: u8 },
    Exact(Rc<[u64]>, u8),
    Priced { rows: Rc<[u64]>, origin: u8, start: u8, cost: i64, delta: i64 },
    Sparse(Rc<SparseCosts>, u8, u8),
}

struct SparseCosts {
    base: WatchRows,
    mask: [u64; 4],
    width: usize,
    values: Box<[u8]>,
}

fn trim_watches(watches: &mut Vec<EarningsWatch>) {
    if watches.len() * 4 <= watches.capacity() {
        watches.shrink_to_fit();
    }
}

impl RouterCache {
    fn finish_earnings_release(&mut self, ledger: &deals::Ledger) {
        let receipt = self.receipt.as_mut().unwrap();
        if receipt.watches.is_empty() && receipt.bundles.is_empty() {
            ledger.release_claims(self.receipt.take().unwrap().marker);
        } else {
            trim_watches(&mut receipt.watches);
        }
    }

    fn start_earnings(&mut self, watch: Option<EarningsWatch>, result: &mut Value) {
        if let Some(mut w) = watch {
            result["watch"] = Value::String(w.token().to_owned());
            let receipt = self.receipt.as_mut().unwrap();
            receipt.invalidate_bundle(w.slot);
            let watches = &mut receipt.watches;
            watches.retain(|old| old.slot != w.slot);
            if let WatchRows::Exact(rows, _) = &mut w.rows {
                for old in watches.iter() {
                    if let WatchRows::Exact(shared, _) = &old.rows
                        && shared == rows
                    {
                        *rows = shared.clone();
                        break;
                    }
                }
            }
            watches.push(w);
        }
    }
}

pub(super) fn changes(
    m: &mut Market,
    args: &Value,
    session: &Session,
    cache: &mut RouterCache,
    first: &str,
) -> Result<Value, String> {
    let expired = "earnings_watch_expired: repeat earnings with the original IDs and costs";
    let receipt = cache.receipt.as_mut().ok_or(expired)?;
    let index = receipt.watches.iter().position(|w| w.slot == session.slot && w.token() == first).ok_or(expired)?;
    let (ledger, current) = m.deals.read_versioned()?;
    if receipt.refresh(ledger).is_none() {
        cache.receipt = None;
        return Err(expired.into());
    }
    let watch = &mut receipt.watches[index];
    let mut changes = Vec::new();
    if watch.dirty != [0; 4] {
        for i in 0..receipt.parts.len() {
            let part = watch.rows.part(i, receipt.parts.len());
            if watch.changed(part) {
                let cost = watch.rows.at(i, receipt.parts.len()).1;
                changes.push(Value::Array(vec![i.into(), receipt.parts[part].row(cost)]));
            }
        }
    }
    let release = args["release"] == true;
    let next = watch.next_token(&current, release);
    if release {
        receipt.watches.swap_remove(index);
        cache.finish_earnings_release(ledger);
    }
    let mut result = json!({"revision":current,"day":ledger.day});
    result["watch"] = next;
    result["changes"] = Value::Array(changes);
    Ok(result)
}

pub(super) fn read(
    m: &mut Market,
    args: &mut Value,
    session: &Session,
    cache: &mut RouterCache,
    revision: &mut Option<String>,
) -> Result<Value, String> {
    let summary = args["summary"] == true;
    let ledger = snapshot(m, args["revision"].as_str().unwrap_or_default(), revision)?;
    let watch_revision =
        (args["watch"] == true && args["revision"] == "latest").then_some(revision.as_deref()).flatten();
    let cost = args["cost"].take();
    let who = args["who"].as_str().unwrap();
    let ids = &args["ids"];
    let mut start_watch = |batches: &[Value], order: &[usize]| {
        let version = watch_revision?;
        cache.watch_generation = cache.watch_generation.checked_add(1)?;
        Some(EarningsWatch {
            slot: session.slot,
            dirty: [0; 4],
            token: deals::hash(
                &serde_json::to_vec(&("earnings", session.slot, cache.watch_generation, version, who, ids, batches))
                    .unwrap(),
            )
            .as_bytes()
            .try_into()
            .unwrap(),
            rows: WatchRows::new(batches, order),
        })
    };
    let min = cost.as_array().map_or(256, |list| 256.max(64 * list.len()));
    if summary
        && who.len() <= lines::events::LONG_NAME
        && ids.get("count").and_then(Value::as_u64).is_some_and(|n| n >= min as u64)
    {
        let watch = cost.as_array().and_then(|b| start_watch(b, &[]));
        let mut result = RangeReceipt::read(&mut cache.receipt, ledger, who, ids, cost, None)?;
        cache.start_earnings(watch, &mut result);
        Ok(result)
    } else if let Value::Array(mut batches) = cost {
        if summary
            && who.len() <= lines::events::LONG_NAME
            && let Some((range, order, lanes)) = contiguous_batches(ids, &batches, min)
        {
            let watch = start_watch(&batches, &order);
            let sorted = Value::Array(order.iter().map(|&i| batches[i].take()).collect());
            let mut result = RangeReceipt::read(&mut cache.receipt, ledger, who, &range, sorted, lanes)?;
            cache.start_earnings(watch, &mut result);
            for (i, row) in order.into_iter().zip(result["rows"].as_array_mut().unwrap()) {
                batches[i] = row.take();
            }
            result["rows"] = Value::Array(batches);
            Ok(result)
        } else {
            batch_earnings(ledger, who, ids, batches, summary)
        }
    } else {
        earnings(ledger, who, Jobs::Input(ids), cost.as_i64().unwrap(), summary)
    }
}

impl RangeReceipt {
    pub(super) fn reset(&mut self, slot: Option<u8>) {
        self.invalidate_bundle(slot);
        self.watches.retain(|w| w.slot != slot);
        trim_watches(&mut self.watches);
    }
}

pub(super) fn alerts(cache: &mut RouterCache, ledger: &deals::Ledger) -> [Option<bool>; 256] {
    let mut alerts = [None; 256];
    if let Some(receipt) = cache.receipt.as_mut().filter(|r| !r.watches.is_empty() || !r.bundles.is_empty()) {
        if receipt.refresh(ledger).is_some() {
            for g in &receipt.bundles {
                for i in members(g.slots) {
                    alerts[i] = Some(g.dirty != [0; 4]);
                }
            }
            for watch in &receipt.watches {
                if let Some(slot) = watch.slot {
                    alerts[usize::from(slot)] = Some(watch.dirty != [0; 4]);
                }
            }
        } else {
            cache.receipt = None;
        }
    }
    alerts
}

pub(super) fn valid(args: &Value, v: &Value, fork: bool) -> bool {
    if let Some(text) = v.as_str() {
        return if fork {
            bundle_slots(text).is_some()
        } else {
            args["keyed"] == true && text.len() < 256 * 65 && text.split(' ').all(watch_token)
        };
    }
    v.as_array().is_some_and(|items| {
        let limit = if fork { 255 } else { 256 };
        let mut seen = [false; 256];
        let mut count = 0;
        let mut take = |i: usize| {
            count += 1;
            i < 256 && count <= limit && !std::mem::replace(&mut seen[i], true)
        };
        let mut tables = [None; 16];
        (1..=limit).contains(&items.len())
            && items.iter().enumerate().all(|(position, item)| {
                if fork && let Some(slots) = item["slots"].as_str() {
                    return item.as_object().is_some_and(|o| o.len() == 2)
                        && slot_pairs(slots).all(|pair| pair.is_some_and(|(i, _)| take(i)))
                        && item["costs"]
                            .as_str()
                            .is_some_and(|text| visit_cost_text(text, false, |_, _| {}).is_some());
                }
                item["slot"].as_u64().is_some_and(|i| i < 256 && take(i as usize))
                    && if fork {
                        valid_earnings_target(item, prior_table(&mut tables, position, item.get("costs")).is_some())
                    } else {
                        item.as_object().is_some_and(|o| o.len() == 2)
                            && item["watch"].as_str().is_some_and(watch_token)
                    }
            })
    })
}
