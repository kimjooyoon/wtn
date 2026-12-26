mod access;
mod amounts;
mod arguments;
mod calls;
mod cancel;
mod catalog;
mod claims;
mod delivery;
mod demand;
mod discovery;
mod dispatch;
mod drafts;
mod earnings;
mod fields;
mod fund;
mod group_pages;
mod groups;
mod job_ids;
mod lineage;
mod listings;
mod matching;
mod names;
mod navigation;
mod offers;
mod orders;
mod phase_changes;
mod phase_codes;
mod phases;
mod purchase;
mod quotes;
mod receipts;
mod rescan;
mod revision;
mod rewards;
mod schema;
mod simulate;
mod subscribe;
mod tools;
mod transport;
mod turns;
mod watching;
use crate::market::{self, Market};
use amounts::{ClaimCounts, ClaimLabel, Earnings, Jobs, batch_earnings, earnings, published_ids, receipt_ranges};
use catalog::{Catalog, Response};
use demand::{Demand, DemandPolicy, plan_work};
use dispatch::dispatch;
use drafts::{
    DraftCache, assigned_draft, draft_plan, draft_rate, draft_text, draft_texts_schema, draft_wrap, draft_wrap_schema,
    valid_texts, valid_wrap, work_texts, wrap_schema,
};
use earnings::{RangeReceipt, earnings_fork, earnings_group};
use fields::{draft_item, draft_policy, order_schema, proof_ids};
use group_pages::GroupPages;
use groups::{
    GroupTicket, RangeReview, Settlement, commit_group, disjoint_ranges, exact_ticket, prepare_group, selected_numbers,
};
use job_ids::{JobIds, append_ids, compact_jobs, distinct_job_ids, id_parts, joined_ids, lookup_id};
use lines::Document as _;
use offers::{ArrivalRow, ReuseOrder, available_offer, proof_job, rank_arrivals, rank_changes};
use orders::delivery_review;
use phase_changes::{PositionPage, phase_changes};
use phase_codes::phase_codes;
pub(crate) use phase_codes::{PHASE_ERROR, phase_totals, snapshot_phases};
use phases::{PhaseBaseline, PhasePage, PhaseWindow, WindowPoll, phase_alerts, window_group};
use quotes::{OrderedQuotes, QuoteRow, Quotes};
use revision::Revision;
use rewards::demand_receipt;
pub(crate) use rewards::pinned_review;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::io::{self, Write};
use std::rc::Rc;
#[cfg(test)]
use tools::BATCH_TOTAL;
use tools::{CURRENT_READS, DRAFT_PLAN, GROUP_PLAN, PICK, TOOLS, WANT_MANY};
#[cfg(test)]
use transport::reply;
use transport::{SESSION, market_error, route, write_reply};
pub(crate) use transport::{recycle_input, serve};
use wtn::job_ids::{JobNumbers, compact_ids, job_range, push_job_number};
use wtn::{MAX_BATCH_COST, id_word as name, ordered_range, profitable_prefix};

const VERSION: &str = "2025-11-25";
pub(super) const LIMIT: usize = 1024 * 1024;
pub(super) const LARGE_FRAME: usize = 64 * 1024;

fn json_bytes(value: &impl serde::Serialize) -> usize {
    wtn::json_size(value).expect("counting a JSON value cannot fail")
}

#[derive(Clone, Copy)]
enum Kind {
    Pick,
    BuyGuard,
    DeliveryReview,
    Name,
    Text,
    WorkText,
    Amount,
    Cost(u64),
    Costs,
    CompareCosts,
    PolicySize,
    Drafts,
    Listings,
    OrderGroups,
    HeadSince,
    IfRevision,
    NeedsRevision,
    DemandSince,
    GapLimit(u64),
    Policy,
    Scan,
    QueueScan,
    Purchase,
    ItemBytes,
    EventBytes,
    Revision,
    CommitRevision,
    Limit(u64),
    MinEarned(u64),
    Tickets,
    EarningsWatches,
    EarningsTargets,
    GroupPlans,
    Conditions,
    Names(usize),
    SomeNames(usize),
    Goods(usize),
    Candidates,
    CompactIds(usize),
    Repeat,
    WindowPolls,
    WindowDelta,
    Windows,
    Cursor,
    OptionalName,
    Flag(&'static str),
}

struct Tool(&'static str, &'static str, &'static [(&'static str, Kind)], bool);
use Kind::*;

const RESERVED_GOODS: [&str; 7] = ["by", "from", "about", "has", "wants", "takes", "gives"];
fn good(word: &str) -> bool {
    !word.is_empty() && !RESERVED_GOODS.contains(&word) && lines::events::name(word, lines::events::NAME).is_ok()
}
const MAX_COST: u64 = 256_000_000_000;
const DEMAND_LIMIT: usize = 50;

const MAX_PLANS: usize = 128;

const MAX_ORDERS: usize = 256;
fn ticket_hash(domain: &[u8]) -> sha2::Sha256 {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU64, Ordering};
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(std::process::id().to_le_bytes());
    hash.update(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos().to_le_bytes(),
    );
    hash.update(SERIAL.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    hash
}

fn strings(list: &Value) -> impl Iterator<Item = &str> {
    list.as_array().into_iter().flatten().filter_map(Value::as_str)
}

fn snapshot<'a>(m: &'a mut Market, expected: &str, revision: &mut Option<String>) -> Result<&'a deals::Ledger, String> {
    if expected.is_empty() {
        return m.deals.read();
    }
    if let Some(key) = expected.strip_prefix("snapshot-") {
        let ledger = m
            .deals
            .retained(key)?
            .ok_or("snapshot_expired: discard previous pages and restart with revision snapshot")?;
        *revision = Some(expected.to_owned());
        return Ok(ledger);
    }
    let (ledger, current) = m.deals.read_versioned()?;
    if expected == "snapshot" {
        *revision = Some(format!("snapshot-{current}"));
        return Ok(ledger);
    }
    if expected != "latest" && expected != current {
        return Err("ledger_changed: discard previous pages and restart with revision latest".into());
    }
    *revision = Some(current);
    Ok(ledger)
}

fn publish_exact(
    m: &mut Market,
    result: &mut Value,
    revision: &str,
    who: &str,
    events: &str,
    (cost, settlement): (i64, Option<&Settlement>),
    args: &Value,
) -> Result<Option<String>, String> {
    let summary = args["summary"] == true;
    let write = if summary || args["with_earnings"] == true {
        m.deals
            .add_at_with(events, revision, |ledger| {
                if summary && let Some(receipt) = settlement.and_then(|s| s.receipt(ledger, who, cost)) {
                    return Ok(receipt);
                }
                earnings(ledger, who, Jobs::Published(events), cost, summary)
            })
            .map(|(next, receipt)| {
                attach_earnings(result, &next, events, summary, receipt);
                next
            })
    } else {
        m.deals.add_at(events, revision)
    };
    let next = match write {
        Ok(next) => next,
        Err(error) => {
            *result = uncertain_exact(error, revision, who, events, cost, args["range_ids"] == true)?;
            return Ok(None);
        }
    };
    result["status"] = json!("paid");
    result["next_revision"] = json!(next);
    Ok(Some(next))
}

fn uncertain_exact(
    error: String,
    revision: &str,
    who: &str,
    events: &str,
    cost: i64,
    range: bool,
) -> Result<Value, String> {
    uncertain_receipt(error, revision, who, cost, || published_names(events, range))
}

fn uncertain_receipt(
    error: String,
    revision: &str,
    who: &str,
    cost: i64,
    ids: impl FnOnce() -> Value,
) -> Result<Value, String> {
    let status = if error.starts_with("written but durability uncertain:") {
        "durability_uncertain"
    } else if error.starts_with("written but revision uncertain:") {
        "revision_uncertain"
    } else {
        return Err(error);
    };
    let mut result = json!({"status":status,"previous_revision":revision,"who":who,"cost":cost,
        "retry":false,"error":error});
    result["verify_ids"] = ids();
    Ok(result)
}

fn ordered_groups(text: &str) -> Option<Value> {
    if text.len() < 160 {
        return None;
    }
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut offset = 0;
    let mut previous = "";
    for id in text.split(' ') {
        if id <= previous {
            if ranges.len() >= 255 || offset == 0 {
                return None;
            }
            ranges.push(ordered_range(text[start..offset - 1].split(' '))?);
            start = offset;
        }
        offset += id.len() + 1;
        previous = id;
    }
    if ranges.is_empty() {
        return None;
    }
    ranges.push(ordered_range(text[start..].split(' '))?);
    if !disjoint_ranges(ranges.iter()) {
        return None;
    }
    let grouped = json!({"ranges":ranges});
    (json_bytes(&grouped) < text.len()).then_some(grouped)
}

fn published_names(events: &str, range: bool) -> Value {
    if range && let Some(ids) = ordered_range(published_ids(events)) {
        return ids;
    }
    joined_ids(published_ids(events))
}

fn observe_uncertain(m: &mut Market, result: &Value) -> Result<Value, String> {
    let (ledger, revision) = m.deals.read_versioned()?;
    let ids = &result["verify_ids"];
    let who = result["who"].as_str().unwrap();
    let mut observed = if let Some(batches) = result["verify_costs"].as_array() {
        batch_earnings(ledger, who, ids, batches.clone(), true)?
    } else {
        earnings(ledger, who, Jobs::Input(ids), result["cost"].as_i64().unwrap(), true)?
    };
    if let Some(recheck) = unproven(result, &observed) {
        observed["recheck"] = recheck;
    }
    observed["revision"] = revision.into();
    Ok(observed)
}

fn unproven(result: &Value, observed: &Value) -> Option<Value> {
    let (who, ids) = (&result["who"], &result["verify_ids"]);
    let Some(costs) = result["verify_costs"].as_array() else {
        return (observed["counts"]["paid"] != observed["count"])
            .then(|| json!({"who":who,"ids":ids,"cost":result["cost"]}));
    };
    let open: Vec<bool> = observed["rows"].as_array()?.iter().map(|row| row[8]["paid"] != row[7]).collect();
    if !open.contains(&true) {
        return None;
    }
    fn kept<T>((one, open): (T, &bool)) -> Option<T> {
        open.then_some(one)
    }
    let ids = if let Some(ranges) = ids["ranges"].as_array() {
        json!({"ranges":ranges.iter().zip(&open).filter_map(kept).collect::<Vec<_>>()})
    } else {
        let owners = costs.iter().zip(&open).flat_map(|(c, open)| (0..c["count"].as_u64().unwrap()).map(move |_| open));
        joined_ids(ids.as_str()?.split(' ').zip(owners).filter_map(kept))
    };
    let cost: Vec<_> = costs.iter().zip(&open).filter_map(kept).collect();
    Some(json!({"who":who,"ids":ids,"cost":cost}))
}

fn verification_ids(parts: &[&str], range_ids: bool) -> Value {
    if range_ids
        && let Some(ranges) = parts.iter().map(|part| ordered_range(published_ids(part))).collect::<Option<Vec<_>>>()
        && disjoint_ranges(ranges.iter())
    {
        let mut ids = json!({});
        ids["ranges"] = Value::Array(ranges);
        return ids;
    }
    joined_ids(parts.iter().flat_map(|text| published_ids(text)))
}

fn attach_earnings(result: &mut Value, next: &str, events: &str, summary: bool, receipt: Result<Value, String>) {
    if summary && !receipt.as_ref().is_ok_and(|totals| totals["counts"]["paid"] == totals["count"]) {
        result["reconcile_ids"] = published_names(events, false);
    }
    match receipt {
        Ok(mut totals) => {
            totals["revision"] = json!(next);
            result["earnings"] = totals;
        }
        Err(e) => result["earnings_error"] = json!(format!("Paid. Reconcile preview IDs before further action: {e}")),
    }
}

#[derive(Default)]
struct AssignedPayout<'a>(std::collections::BTreeMap<&'a str, u64>);

impl<'a> AssignedPayout<'a> {
    fn add(&mut self, payer: &'a str, assigned: bool, earned: u64) {
        if assigned {
            *self.0.entry(payer).or_default() += earned;
        }
    }

    fn without_largest(&self) -> u64 {
        self.0.values().sum::<u64>() - self.0.values().max().copied().unwrap_or(0)
    }
}

#[derive(PartialEq)]
enum RetainedIds {
    Names(Vec<lines::Name>),
    Range { first: u32, step: u32, count: usize, width: usize },
    Numbers { values: Box<[u32]>, width: usize },
}

impl Default for RetainedIds {
    fn default() -> Self {
        Self::Names(Vec::new())
    }
}

impl RetainedIds {
    fn len(&self) -> usize {
        match self {
            Self::Names(ids) => ids.len(),
            Self::Range { count, .. } => *count,
            Self::Numbers { values, .. } => values.len(),
        }
    }

    fn get<'a>(&'a self, prefix: &'a str, i: usize) -> RetainedId<'a> {
        match self {
            Self::Names(ids) => RetainedId::Name(prefix, &ids[i]),
            Self::Range { first, step, width, .. } => RetainedId::Number(prefix, first + step * i as u32, *width),
            Self::Numbers { values, width } => RetainedId::Number(prefix, values[i], *width),
        }
    }

    fn decimal_key(n: u32, width: usize) -> (u32, usize) {
        let len = width.max(n.max(1).ilog10() as usize + 1);
        (n * 10u32.pow((9 - len) as u32), len)
    }

    fn position(&self, suffix: &str) -> Option<usize> {
        let number = |width: usize| {
            if !(width..=9).contains(&suffix.len())
                || suffix.starts_with('+')
                || (suffix.len() > width && suffix.starts_with('0'))
            {
                return None;
            }
            suffix.parse::<u32>().ok()
        };
        match self {
            Self::Names(ids) => ids.binary_search_by(|id| id.as_str().cmp(suffix)).ok(),
            Self::Range { first, step, count, width } => {
                let offset = number(*width)?.checked_sub(*first)?;
                if offset == 0 {
                    return Some(0);
                }
                let i = offset.checked_div(*step)? as usize;
                (i < *count && offset.is_multiple_of(*step)).then_some(i)
            }
            Self::Numbers { values, width } => {
                let key = |&n: &u32| Self::decimal_key(n, *width);
                values.binary_search_by_key(&key(&number(*width)?), key).ok()
            }
        }
    }

    fn numbers(first: &str, step: i64, ranks: Vec<usize>) -> Self {
        let width = first.len();
        let start = first.parse::<i64>().unwrap();
        let number = |i: usize| u32::try_from(start + step * i as i64).unwrap();
        let low = number(ranks[0]);
        let high = number(*ranks.last().unwrap());
        if Self::decimal_key(low, width).1 != Self::decimal_key(high, width).1 {
            let mut values: Box<[u32]> = ranks.into_iter().map(number).collect();
            values.sort_unstable_by_key(|&n| Self::decimal_key(n, width));
            return Self::Numbers { values, width };
        }
        let stride = ranks.get(1).map_or(0, |&i| number(i) - low);
        if ranks.windows(2).all(|w| number(w[1]) - number(w[0]) == stride) {
            Self::Range { first: low, step: stride, count: ranks.len(), width }
        } else {
            Self::Numbers { values: ranks.into_iter().map(number).collect(), width }
        }
    }
}

#[derive(Default)]
struct Arrivals {
    curve: Option<Box<RewardCurve>>,
    token: String,
    prefix: String,
    ids: Rc<RetainedIds>,
    revision: String,
    phases: Option<deals::PhaseMarker>,
    marker: Option<deals::ExactMarker>,
    ranked: Rc<[u16]>,
    paid: usize,
    sequential: Option<bool>,
}

enum RetainedId<'a> {
    Name(&'a str, &'a lines::Name),
    Number(&'a str, u32, usize),
}

impl<'a> RetainedId<'a> {
    fn resolve(self, buffer: &'a mut lines::Name) -> &'a lines::Name {
        buffer.clear();
        match self {
            Self::Name("", suffix) => return suffix,
            Self::Name(prefix, suffix) => {
                buffer.push_str(prefix);
                buffer.push_str(suffix);
            }
            Self::Number(prefix, n, width) => {
                buffer.push_str(prefix);
                push_job_number(buffer, n, width);
            }
        }
        buffer
    }
}

impl Arrivals {
    fn watched(group: deals::PhaseIds, token: String) -> Self {
        let (prefix, ids) = match group {
            deals::PhaseIds::Names { mut prefix, mut tails } => {
                if tails.first().is_some_and(String::is_empty)
                    && let Some(last) = prefix.pop()
                {
                    for tail in &mut tails {
                        tail.insert(0, last);
                    }
                }
                (prefix, RetainedIds::Names(tails.into_iter().map(lines::Name::from).collect()))
            }
            deals::PhaseIds::Numbers { prefix, first, step, ranks } => {
                (prefix, RetainedIds::numbers(&first, step, ranks))
            }
        };
        Self { token, prefix, ids: Rc::new(ids), ..Self::default() }
    }

    fn share_rank(&mut self, peers: (&[Session], &[Session]), revision: &str, marker: &deals::ExactMarker) {
        if self.revision == revision || self.marker.as_ref() == Some(marker) {
            return;
        }
        if let Some(other) = peers.0.iter().chain(peers.1).filter_map(|s| s.retained.as_deref()).find(|r| {
            r.paid == 0
                && r.token == self.token
                && r.revision == revision
                && r.marker.as_ref() == Some(marker)
                && r.prefix == self.prefix
                && r.ids == self.ids
        }) {
            self.ids = other.ids.clone();
            self.ranked = other.ranked.clone();
            self.sequential = other.sequential;
            self.paid = 0;
            self.marker = Some(marker.clone());
        }
    }

    fn outside_only(&self, ledger: &deals::Ledger) -> bool {
        let (Some(marker), Some(phases)) = (&self.marker, &self.phases) else { return false };
        ledger.exact_changes_since(marker).is_some()
            && ledger.phase_ids_since(phases).is_some_and(|ids| {
                ids.iter().all(|id| id.strip_prefix(&self.prefix).and_then(|s| self.ids.position(s)).is_none())
            })
    }

    fn rank(&mut self, ledger: &deals::Ledger, revision: &str, who: &str) -> impl Iterator<Item = RetainedId<'_>> {
        let full_key = |net: u32, gross: u32, i: u16| ((!net).to_be_bytes(), (!gross).to_be_bytes(), i);
        let marker = ledger.exact_marker(who);
        if self.revision != revision && self.marker.as_ref() != Some(&marker) && !self.outside_only(ledger) {
            watching::searched(watching::Search::Watched);
            let mut small = Vec::<u32>::new();
            let mut wide = Vec::new();
            let mut sources = ledger.paid_sources(who);
            let mut consider = |i: usize, id: &str| {
                watching::searched(watching::Search::Job);
                let Some(c) = available_offer(ledger, id, who) else { return };
                let earned = c.reward.split_fee().1.earned;
                if earned == 0 || !c.proof.starts_with("sha256-") {
                    return;
                }
                if sources.lookup(c.proof).is_none() {
                    return;
                }
                let i = u16::try_from(i).unwrap();
                if let (Ok(net), Ok(gross)) = (u8::try_from(earned), u8::try_from(c.amount)) {
                    let [hi, lo] = i.to_be_bytes();
                    small.push(u32::from_be_bytes([!net, !gross, hi, lo]));
                } else {
                    wide.push(full_key(u32::try_from(earned).unwrap(), u32::try_from(c.amount).unwrap(), i));
                }
            };
            let count = self.ids.len();
            if count < 4096
                || ledger
                    .visit_proof_ids_below(who, count / 8, |id| {
                        if let Some(i) = id.strip_prefix(&self.prefix).and_then(|s| self.ids.position(s)) {
                            consider(i, id);
                        }
                    })
                    .is_none()
            {
                let mut buffer = lines::Name::default();
                for i in 0..count {
                    consider(i, self.ids.get(&self.prefix, i).resolve(&mut buffer));
                }
            }
            fn store(set: &mut Arrivals, positions: impl ExactSizeIterator<Item = u16> + Clone) {
                set.sequential = None;
                if positions.len() == set.ids.len() {
                    let reverse = positions.clone().next().is_some_and(|i| i != 0);
                    if positions
                        .clone()
                        .enumerate()
                        .all(|(i, k)| usize::from(k) == if reverse { positions.len() - 1 - i } else { i })
                    {
                        set.sequential = Some(reverse);
                    }
                }
                set.ranked = if set.sequential.is_some() { Rc::default() } else { positions.collect() };
            }
            small.sort_unstable();
            wide.sort_unstable();
            if wide.is_empty() {
                store(self, small.iter().map(|&k| k as u16));
            } else if small.is_empty() {
                store(self, wide.iter().map(|k| k.2));
            } else {
                let len = small.len() + wide.len();
                let mut compact = small
                    .iter()
                    .map(|key| {
                        let [e, a, hi, lo] = key.to_be_bytes();
                        full_key(u32::from(!e), u32::from(!a), u16::from_be_bytes([hi, lo]))
                    })
                    .peekable();
                let mut full = wide.iter().copied().peekable();
                store(
                    self,
                    (0..len).map(move |_| match (compact.peek(), full.peek()) {
                        (Some(x), Some(y)) if x < y => compact.next().unwrap().2,
                        (_, Some(_)) => full.next().unwrap().2,
                        _ => compact.next().unwrap().2,
                    }),
                );
            }
            self.paid = 0;
        }
        if self.ids.len() >= 256 && (self.phases.is_none() || self.marker.as_ref() != Some(&marker)) {
            self.phases = Some(ledger.phase_marker());
        }
        self.marker = Some(marker);
        if self.revision != revision {
            revision.clone_into(&mut self.revision);
        }
        let len = if self.sequential.is_some() { self.ids.len() } else { self.ranked.len() };
        let set = &*self;
        (set.paid..len).map(move |pos| {
            let index = match set.sequential {
                Some(false) => pos,
                Some(true) => len - 1 - pos,
                None => usize::from(set.ranked[pos]),
            };
            set.ids.get(&set.prefix, index)
        })
    }
}

type ExactRow = (lines::Name, lines::Name, u64, u64, usize);

enum ExactOrder<'a> {
    Retained(RetainedId<'a>),
    Ranked(ExactRow),
}

impl ExactOrder<'_> {
    fn candidate(((source, id, reward, _), amount): (ReuseOrder, u64)) -> Self {
        Self::Ranked((source, id, reward, amount, 0))
    }
}

struct RetainedBatch {
    unit: u64,
    minimum: u64,
    limit: std::num::NonZeroU16,
    budget: Option<std::num::NonZeroU32>,
}

struct Prepared {
    count: u16,
    groupable: bool,
    group: Option<Rc<GroupTicket>>,
    settlement: Option<Box<Settlement>>,
    retained: Option<RetainedBatch>,
    cost: i64,
    ticket: Box<str>,
    revision: String,
    events: Rc<BatchEvents>,
    end: usize,
    summary: Option<Rc<BatchSummary>>,
}

impl Prepared {
    fn release_range_text(&mut self) {
        if let Some(events) = Rc::get_mut(&mut self.events)
            && events.range.is_some()
        {
            events.text = String::new();
        }
    }
}

#[derive(PartialEq)]
struct RangeEvents {
    review: Option<RangeReview>,
    ids: Value,
    source: String,
}

struct BatchEvents {
    text: String,
    range: Option<Box<RangeEvents>>,
    hash: String,
    prefixes: Option<Box<PrefixIndex>>,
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

struct PrefixIndex {
    revision: String,
    runs: Vec<PrefixRun>,
    hashes: std::cell::OnceCell<Vec<sha2::Sha256>>,
}

impl PrefixIndex {
    fn new(revision: &str) -> Self {
        Self { revision: revision.to_owned(), runs: Vec::new(), hashes: Default::default() }
    }

    fn record(&mut self, i: usize, scanned: usize, amount: u64, earned: u64, width: usize) {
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

    fn materialize(&self, end: usize, who: &str) -> Result<Cow<'_, str>, String> {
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

    fn digest(&self, end: usize) -> Cow<'_, str> {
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
    fn ahead(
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

    fn prefix(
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
struct BatchTotals {
    count: usize,
    scanned: usize,
    gross: u64,
    fee: u64,
    earned: u64,
    event_bytes: Option<usize>,
    next_event_bytes: Option<usize>,
}

impl BatchTotals {
    fn render(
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

    fn preview(&self, who: &str, revision: &str, day: u64, unit: u64, minimum: u64) -> (Value, u64, u64, bool) {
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

struct BatchSummary {
    totals: BatchTotals,
    revision: String,
    limit: usize,
    budget: Option<usize>,
    policy: Option<(String, usize)>,
    unit: u64,
    minimum: u64,
    last_reward: u64,
}

impl BatchSummary {
    fn covers(&self, limit: usize, budget: Option<usize>) -> bool {
        self.budget == budget
            && (limit == self.limit
                || (self.policy.is_none()
                    && self.totals.next_event_bytes.is_none()
                    && self.totals.count < self.limit.min(limit)))
    }

    fn reprice(&self, unit: u64, minimum: u64, saved: Option<&SavedPolicy>) -> Option<Terms> {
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

    fn render(&self, who: &str, day: u64, (index, unit, minimum): Terms, policy: bool) -> Value {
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

fn keep_arrivals(slot: &mut Option<Box<Arrivals>>, arrivals: Arrivals) -> &mut Arrivals {
    let set = slot.get_or_insert_with(Box::default);
    **set = arrivals;
    set
}

fn retained_set<'a>(retained: &'a mut Option<Box<Arrivals>>, token: &str) -> Result<&'a mut Arrivals, String> {
    retained
        .as_deref_mut()
        .filter(|set| set.token == token)
        .ok_or_else(|| "arrivals_expired: reconcile outstanding offers before restarting the watch".into())
}

struct RewardCurve {
    marker: deals::ExactMarker,
    floor: u64,
    limit: usize,
    totals: Vec<u64>,
}

impl RewardCurve {
    fn new(marker: deals::ExactMarker, floor: u64, limit: usize, mut totals: Vec<u64>) -> Self {
        let mut sum = 0;
        for reward in &mut totals {
            sum += *reward;
            *reward = sum;
        }
        Self { marker, floor, limit, totals }
    }

    fn insert(&mut self, earned: u64) {
        if earned <= self.floor {
            return;
        }
        let (position, sum) = profitable_prefix(&self.totals, earned);
        if position == self.limit {
            return;
        }
        if self.totals.len() == self.limit {
            self.totals.pop();
        }
        for total in &mut self.totals[position..] {
            *total += earned;
        }
        self.totals.insert(position, sum + earned);
    }

    fn remove(&mut self, earned: u64) {
        let (position, sum) = profitable_prefix(&self.totals, earned);
        if self.totals.get(position) != Some(&(sum + earned)) {
            return;
        }
        if self.totals.len() == self.limit {
            let last = self.totals[self.limit - 1];
            let previous = if self.limit == 1 { 0 } else { self.totals[self.limit - 2] };
            self.floor = self.floor.max(last - previous);
        }
        self.totals.remove(position);
        for total in &mut self.totals[position..] {
            *total -= earned;
        }
    }

    fn covers(&self, floor: u64, limit: usize) -> bool {
        limit <= self.totals.len() || (self.totals.len() < self.limit && floor >= self.floor)
    }
}

#[derive(Default)]
struct MarketCurves {
    misses: u8,
    revision: String,
    rows: Vec<(Box<str>, RewardCurve)>,
}

impl MarketCurves {
    fn get(&mut self, ledger: &deals::Ledger, revision: &str, who: &str, floor: u64, limit: usize) -> &RewardCurve {
        let same = self.revision == revision;
        let pos = self.rows.iter().position(|(name, _)| name.as_ref() == who);
        if same
            && let Some(i) = pos
            && self.rows[i].1.covers(floor, limit)
        {
            return &self.rows[i].1;
        }
        let old = pos.map(|i| self.rows.remove(i));
        if !same {
            self.rows.clear();
            self.misses = 0;
            revision.clone_into(&mut self.revision);
        } else if self.rows.len() == 8 {
            self.misses = (self.misses + 1) % 4;
            self.rows.remove(if self.misses == 0 { 0 } else { 7 });
        }
        let (name, mut prior) = old.map_or_else(|| (who.into(), None), |(name, c)| (name, Some(c)));
        let marker = ledger.exact_marker(who);
        let mut search_limit = limit;
        if let Some(curve) = prior.as_mut()
            && curve.marker != marker
            && let Some(changes) = ledger.exact_changes_since(&curve.marker)
        {
            let covered = curve.covers(floor, limit);
            for change in changes {
                match change {
                    deals::ExactChange::Added(v) => curve.insert(u64::from(v)),
                    deals::ExactChange::Removed(v) => curve.remove(u64::from(v)),
                }
            }
            if covered && !curve.covers(floor, limit) {
                search_limit += 16;
            }
            curve.marker = marker.clone();
        }
        let prior = prior.filter(|c| same || c.marker == marker);
        let bounds = prior.as_ref().map(|c| (c.floor, c.limit));
        let curve = if let Some(c) = prior.filter(|c| c.covers(floor, limit)) {
            c
        } else {
            let (low, n) = bounds.map_or((floor, search_limit), |(f, n)| (floor.min(f), search_limit.max(n)));
            RewardCurve::new(marker, low, n, ledger.exact_rewards(who, low, n).collect())
        };
        self.rows.push((name, curve));
        &self.rows.last().unwrap().1
    }
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum Payload {
    Plain(Value),
    Columns(Box<Ceilings>),
    Repeated(RepeatedPhases),
    Positions(Box<PositionPage>),
    Quotes {
        items: OrderedQuotes,
        #[serde(flatten)]
        fields: Value,
    },
    CompactQuotes {
        items: Vec<QuoteRow>,
        positions: Vec<u8>,
        #[serde(flatten)]
        fields: Value,
    },
}

struct RepeatedPhases(Value, usize);

impl serde::Serialize for RepeatedPhases {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        struct Rows<'a>(&'a [Value], usize);
        impl serde::Serialize for Rows<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_seq(std::iter::repeat_n(self.0, self.1).flatten())
            }
        }
        let fields = self.0.as_object().unwrap();
        let mut map = serializer.serialize_map(Some(fields.len()))?;
        for (key, value) in fields {
            if key == "phases" {
                map.serialize_entry(key, &Rows(value.as_array().unwrap(), self.1))?;
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

#[derive(serde::Serialize)]
struct Ceilings {
    count: Vec<u16>,
    day: u64,
    earned: Vec<u64>,
    limit: Value,
    margin: Vec<u64>,
    max_unit_cost: Vec<Option<u64>>,
    min_margin: Value,
    revision: String,
    who: String,
}

fn reuse_costs(
    m: &mut Market,
    actor: Option<&str>,
    args: &mut Value,
    session: &mut Session,
    market: &mut MarketCurves,
) -> Result<Payload, String> {
    let costs = args["costs"].take();
    let who = args["who"].as_str().unwrap();
    lines::events::name(who, lines::events::LONG_NAME)?;
    let floor = costs.as_array().and_then(|list| list.iter().filter_map(Value::as_u64).min()).unwrap_or(0);
    let limits = args["limit"].as_array();
    let minima = args["min_margin"].as_array();
    let limit = limits
        .and_then(|xs| xs.iter().filter_map(Value::as_u64).max())
        .or_else(|| args["limit"].as_u64())
        .unwrap_or(10) as usize;
    let minimum = args["min_margin"].as_u64().unwrap_or(0);
    let (ledger, revision) = m.deals.read_versioned()?;
    let curve = if let Some(token) = args["resume"].as_str() {
        if actor != Some(who) {
            return Err("Use resume only for this session's maker".into());
        }
        let set = retained_set(&mut session.retained, token)?;
        let marker = ledger.exact_marker(who);
        if !set.curve.as_ref().is_some_and(|c| c.marker == marker && c.covers(floor, limit)) {
            let mut rewards = Vec::new();
            let mut buffer = lines::Name::default();
            for id in set.rank(ledger, &revision, who).take(limit) {
                let reward = proof_job(ledger, id.resolve(&mut buffer), who)?.reward.split_fee().1.earned;
                if reward <= floor {
                    break;
                }
                rewards.push(reward);
            }
            set.curve = Some(Box::new(RewardCurve::new(marker, floor, limit, rewards)));
        }
        set.curve.as_deref().unwrap()
    } else {
        market.get(ledger, &revision, who, floor, limit)
    };
    let totals = &curve.totals;
    let totals = &totals[..limit.min(totals.len())];
    if let Some(rows) = limits.or(minima) {
        let size = rows.len();
        let mut columns = Box::new(Ceilings {
            count: Vec::with_capacity(size),
            day: ledger.day,
            earned: Vec::with_capacity(size),
            limit: limit.into(),
            margin: Vec::with_capacity(size),
            max_unit_cost: Vec::with_capacity(size),
            min_margin: minimum.into(),
            revision,
            who: who.into(),
        });
        for i in 0..size {
            let n = limits.map_or(limit, |xs| xs[i].as_u64().unwrap() as usize);
            let min = minima.map_or(minimum, |xs| xs[i].as_u64().unwrap());
            let (cost, count, earned, margin) = ceiling_row(&totals[..n.min(totals.len())], min);
            columns.count.push(count);
            columns.earned.push(earned);
            columns.margin.push(margin);
            columns.max_unit_cost.push(cost);
        }
        if limits.is_some() {
            columns.limit = args["limit"].take();
        }
        if args["min_margin"].is_array() {
            columns.min_margin = args["min_margin"].take();
        }
        return Ok(Payload::Columns(columns));
    }
    let mut result = json!({"who":who,"revision":revision,"day":ledger.day,"limit":limit,"min_margin":minimum});
    if let Value::Array(costs) = costs {
        compare_costs(Some(&mut result), costs, totals, |_| minimum);
    } else if costs == "ceiling" {
        let (cost, count, earned, margin) = ceiling_row(totals, minimum);
        result["max_unit_cost"] = cost.into();
        result["count"] = count.into();
        result["earned"] = earned.into();
        result["margin"] = margin.into();
    } else {
        result["totals"] = json!(totals);
    }
    Ok(Payload::Plain(result))
}

fn ceiling_row(totals: &[u64], minimum: u64) -> (Option<u64>, u16, u64, u64) {
    match wtn::ceiling_prefix(totals, minimum) {
        Some((unit, count, earned)) => {
            (Some(unit), u16::try_from(count).unwrap(), earned, earned - unit * count as u64)
        }
        None => (None, 0, 0, 0),
    }
}

fn compare_costs(
    result: Option<&mut Value>,
    mut costs: Vec<Value>,
    totals: &[u64],
    minimum: impl Fn(usize) -> u64,
) -> (usize, u64, u64) {
    let capacity = if result.is_some() { costs.len() } else { 0 };
    let mut earned = Vec::with_capacity(capacity);
    let mut margins = Vec::with_capacity(capacity);
    let mut eligible = Vec::with_capacity(capacity);
    let mut best = (false, 0);
    let mut selected = (0, 0, 0);
    for (i, cost) in costs.iter_mut().enumerate() {
        let unit = cost.as_u64().unwrap();
        let (n, amount) = profitable_prefix(totals, unit);
        let margin = amount - unit * n as u64;
        let required = minimum(i);
        let score = (n > 0 && margin >= required, margin);
        if i == 0 || score > best {
            best = score;
            selected = (i, unit, required);
        }
        if result.is_some() {
            *cost = Value::from(n);
            earned.push(Value::from(amount));
            margins.push(Value::from(margin));
            eligible.push(Value::Bool(score.0));
        }
    }
    if let Some(out) = result {
        out["counts"] = Value::Array(costs);
        out["earned"] = Value::Array(earned);
        out["margins"] = Value::Array(margins);
        out["eligible"] = Value::Array(eligible);
    }
    selected
}

fn reserve_record(text: &mut String, bytes: usize, index: usize, total: usize) {
    if text.capacity() - text.len() < bytes {
        let average = (text.len() + bytes).div_ceil(index + 1);
        let remaining = average * (total - index);
        text.reserve_exact(bytes.max(remaining.min(text.capacity())));
    }
}

#[derive(Default)]
struct PolicyPrefix {
    ranked: Vec<ExactRow>,
    totals: Vec<u64>,
    winner: Option<Terms>,
}

impl PolicyPrefix {
    fn accept(&mut self, reward: u64, width: usize, remaining: &mut usize, target: Option<Terms>) -> bool {
        let Some(left) = remaining.checked_sub(width) else { return false };
        *remaining = left;
        let earned = self.totals.last().copied().unwrap_or(0) + reward;
        if let Some((_, floor, minimum)) = target
            && earned - (self.totals.len() + 1) as u64 * floor >= minimum
        {
            self.winner = target;
            return false;
        }
        self.totals.push(earned);
        true
    }

    fn market(orders: &deals::ExactMatches, who: &str, budget: Option<usize>, target: Option<Terms>) -> Self {
        let mut prefix = Self::default();
        let mut remaining = budget.unwrap_or(usize::MAX);
        for (reward, names) in orders.prices() {
            if !prefix.accept(reward, "reuse   \n".len() + who.len() + names, &mut remaining, target) {
                break;
            }
        }
        prefix
    }
}

fn policy_orders<'a>(
    orders: impl Iterator<Item = ExactOrder<'a>>,
    ledger: &deals::Ledger,
    who: &str,
    floor: u64,
    budget: Option<usize>,
    target: Option<Terms>,
) -> Result<PolicyPrefix, String> {
    let mut sources = ledger.paid_sources(who);
    let mut prefix = PolicyPrefix::default();
    let mut remaining = budget.unwrap_or(usize::MAX);
    let mut buffer = lines::Name::default();
    for order in orders {
        let row = match order {
            ExactOrder::Ranked(row) => row,
            ExactOrder::Retained(key) => {
                let id = key.resolve(&mut buffer);
                let claim = proof_job(ledger, id, who)?;
                let reward = claim.reward.split_fee().1.earned;
                if reward <= floor {
                    break;
                }
                let source = sources.lookup(claim.proof).cloned().ok_or("Retained proof unavailable")?;
                (source, id.clone(), reward, claim.amount, 0)
            }
        };
        let width = "reuse   \n".len() + row.1.len() + who.len() + row.0.len();
        let reward = row.2;
        prefix.ranked.push(row);
        if !prefix.accept(reward, width, &mut remaining, target) {
            break;
        }
    }
    Ok(prefix)
}

type Terms = (usize, u64, u64);
struct SavedPolicy {
    token: String,
    first: Terms,
    choices: Box<[Terms]>,
}

impl SavedPolicy {
    fn compile(args: &Value) -> Self {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"wtn exact policy v1");
        let mut choices: Vec<_> = args["unit_cost"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, cost)| {
                let unit = cost.as_u64().unwrap();
                let minimum = args["min_margin"][i].as_u64().unwrap();
                hash.update(unit.to_be_bytes());
                hash.update(minimum.to_be_bytes());
                (i, unit, minimum)
            })
            .collect();
        let first = choices[0];
        choices.sort_unstable_by_key(|&(i, unit, _)| (unit, i));
        let mut low = u64::MAX;
        choices.retain(|&(_, _, minimum)| {
            if minimum >= low {
                return false;
            }
            low = minimum;
            true
        });
        Self { token: lines::to_hex(&hash.finalize()), first, choices: choices.into_boxed_slice() }
    }

    fn select(&self, totals: &[u64]) -> Terms {
        if totals.is_empty() {
            return self.first;
        }
        for &terms @ (_, unit, minimum) in &self.choices {
            let (n, amount) = profitable_prefix(totals, unit);
            if n == 0 {
                break;
            }
            if amount - n as u64 * unit >= minimum {
                return terms;
            }
        }
        self.choices[0]
    }
}

fn reuse_exact(
    m: &mut Market,
    who: &str,
    args: &mut Value,
    session: &mut Session,
    peers: (&[Session], &[Session]),
) -> Result<Value, String> {
    exact_plan(ExactView::Single(m), who, args, session, peers)
}

enum ExactView<'a> {
    Single(&'a mut Market),
    Shared {
        ledger: &'a deals::Ledger,
        revision: &'a str,
        compact: bool,
        review: Option<(&'a Rc<str>, usize)>,
        ranking: &'a mut Vec<ArrivalRow<usize>>,
        active: Option<&'a [u32]>,
    },
}

fn exact_plan(
    mut view: ExactView<'_>,
    who: &str,
    args: &mut Value,
    session: &mut Session,
    peers: (&[Session], &[Session]),
) -> Result<Value, String> {
    let grouped = matches!(view, ExactView::Shared { .. });
    let review = match &view {
        ExactView::Shared { review, .. } => *review,
        _ => None,
    };
    let group_ranges = review.is_some();
    let active = match &view {
        ExactView::Shared { active, .. } => *active,
        _ => None,
    };
    let row = matches!(view, ExactView::Shared { compact: true, .. });
    let prepare = grouped || args["prepare"] == true;
    let groupable = grouped || args["groupable"] == true;
    if groupable && (session.slot.is_none() || !prepare) {
        return Err("groupable requires --sessions and prepare:true".into());
    }
    let saved = if let Some(token) = args["policy"].as_str() {
        Some(
            session
                .policy
                .as_ref()
                .filter(|p| p.token == token)
                .ok_or("policy_expired: submit aligned terms with save_policy again")?
                .clone(),
        )
    } else {
        None
    };
    let save = (args["save_policy"] == true).then(|| SavedPolicy::compile(args));
    let policies = if args["unit_cost"].is_array() {
        let Value::Array(units) = args["unit_cost"].take() else { unreachable!() };
        Some(units)
    } else {
        None
    };
    let (cheapest, mut unit) = policies.as_ref().map_or_else(
        || (0, saved.as_ref().map_or_else(|| args["unit_cost"].as_u64().unwrap(), |p| p.choices[0].1)),
        |xs| xs.iter().map(|v| v.as_u64().unwrap()).enumerate().min_by_key(|&(_, u)| u).unwrap(),
    );
    let mut minimum = args["min_margin"].as_u64().unwrap_or_default();
    let limit = args["limit"].as_u64().unwrap_or(10) as usize;
    let costs = args.get_mut("costs").map(|v| {
        let Value::Array(costs) = v.take() else { unreachable!() };
        costs
    });
    let floor = costs.iter().flatten().fold(unit, |low, c| low.min(c.as_u64().unwrap()));
    let mut candidates = args.get_mut("candidates").map(Value::take);
    let commit = args["commit_revision"].as_str();
    let watch = args["watch"].as_str();
    let range = args["range_ids"] == true;
    let whole = prepare
        && (args["summary"] == true || range)
        && policies.is_none()
        && costs.is_none()
        && candidates.is_none()
        && watch.is_none()
        && args.get("since").is_none()
        && args.get("resume").is_none();
    let reusable = whole && !range;
    let reuse_range = whole && range && saved.is_none();
    let mut single = Vec::new();
    let ((ledger, revision), ranking) = match &mut view {
        ExactView::Single(m) => (session.watch_view(m)?, &mut single),
        ExactView::Shared { ledger, revision, ranking, .. } => ((*ledger, (*revision).to_owned()), &mut **ranking),
    };
    let replaces = prepare && watch.is_none();
    if replaces {
        // Only a ticket of this revision can still pay.
        session.pending = session.pending.take().filter(|p| p.revision == revision);
    }
    if commit.or_else(|| args["if_revision"].as_str()).is_some_and(|r| r != revision) {
        return Err("ledger_changed: reconcile before submitting another batch".into());
    }
    let (previous, declined) = if replaces { (session.pending.take(), session.declined.take()) } else { (None, None) };
    let budget = args["max_event_bytes"].as_u64().map(|v| v as usize);
    let rank_limit = budget.map_or(limit, |bytes| limit.min(bytes / ("reuse   \n".len() + who.len() + 2) + 1));
    let pending = || peers.0.iter().chain(peers.1).filter_map(|s| s.pending.as_ref());
    if reuse_range {
        for batch in previous.iter().chain(peers.0.iter().chain(peers.1).filter_map(|s| s.pending.as_ref())) {
            let (Some(selection), Some(summary)) = (&batch.events.range, &batch.summary) else { continue };
            if batch.revision != revision
                || summary.limit != rank_limit
                || summary.budget != budget
                || summary.unit != unit
            {
                continue;
            }
            let (mut result, cost, _, eligible) = summary.totals.preview(who, &revision, ledger.day, unit, minimum);
            result["ids"] = selection.ids.clone();
            result["source"] = json!(selection.source);
            if eligible {
                let ticket = exact_ticket(&revision, unit, minimum, &batch.events.hash, session, groupable);
                result["ticket"] = json!(ticket);
                session.pending = Some(Box::new(Prepared {
                    count: batch.count,
                    groupable,
                    group: None,
                    settlement: Settlement::review(ledger, who, &summary.totals),
                    retained: None,
                    ticket: ticket.into_boxed_str(),
                    revision,
                    cost: cost as i64,
                    end: batch.end,
                    events: batch.events.clone(),
                    summary: Some(summary.clone()),
                }));
            }
            return Ok(result);
        }
    }
    if reusable {
        let mut prepare_summary = |events: Rc<BatchEvents>, summary: Rc<BatchSummary>, end: usize, terms: Terms| {
            let (_, price, required) = terms;
            let mut result = summary.render(who, ledger.day, terms, saved.is_some());
            if result["eligible"] != true {
                session.declined = Some(summary);
                return result;
            }
            let ticket = exact_ticket(&revision, price, required, &events.digest(end), session, groupable);
            result["ticket"] = json!(ticket);
            session.pending = Some(Box::new(Prepared {
                count: summary.totals.count.try_into().expect("bounded preview count"),
                groupable,
                group: None,
                settlement: Settlement::review(ledger, who, &summary.totals),
                retained: None,
                ticket: ticket.into_boxed_str(),
                revision: revision.clone(),
                cost: result["cost"].as_i64().unwrap(),
                events,
                end,
                summary: Some(summary),
            }));
            result
        };
        let mut rising = 0usize;
        for batch in previous.iter().chain(peers.0.iter().chain(peers.1).filter_map(|s| s.pending.as_ref())) {
            if batch.revision != revision || batch.events.range.is_some() {
                continue;
            }
            let Some(summary) = &batch.summary else { continue };
            if summary.budget == budget
                && summary.limit < rank_limit
                && summary.limit + 256 >= rank_limit
                && summary.totals.count == summary.limit
                && summary.totals.scanned <= summary.limit * 4
                && summary.totals.earned == summary.totals.gross - summary.totals.fee
                && batch.end == batch.events.text.len()
            {
                rising += 1;
                continue;
            }
            let (summary, end, terms) = if summary.covers(rank_limit, budget) {
                let Some(terms) = summary.reprice(unit, minimum, saved.as_deref()) else { continue };
                (summary.clone(), batch.end, terms)
            } else if saved.is_none()
                && summary.budget == budget
                && summary.totals.count >= 32
                && summary.totals.scanned <= summary.totals.count * 4
                && (rank_limit < summary.totals.count || batch.end < batch.events.text.len())
                && let Some((shorter, end)) = batch.events.prefix(&revision, rank_limit, budget, (unit, minimum))
            {
                (shorter, end, (0, unit, minimum))
            } else {
                continue;
            };
            return Ok(prepare_summary(batch.events.clone(), summary, end, terms));
        }
        for summary in declined.iter().chain(peers.0.iter().chain(peers.1).filter_map(|s| s.declined.as_ref())) {
            if summary.covers(rank_limit, budget)
                && summary.revision == revision
                && let Some(terms) = summary.reprice(unit, minimum, saved.as_deref())
            {
                let result = summary.render(who, ledger.day, terms, saved.is_some());
                if result["eligible"] == true {
                    break;
                }
                session.declined = Some(summary.clone());
                return Ok(result);
            }
        }
        if rising >= 2
            && rising.is_power_of_two()
            && saved.is_none()
            && (32..32768).contains(&rank_limit)
            && let Some(events) = BatchEvents::ahead(ledger, who, &revision, unit, rank_limit, budget)
            && let Some((summary, end)) = events.prefix(&revision, rank_limit, budget, (unit, minimum))
        {
            return Ok(prepare_summary(Rc::new(events), summary, end, (0, unit, minimum)));
        }
    }
    // Until the new preview stands, a refusal leaves the old one.
    if replaces {
        (session.pending, session.declined) = (previous, declined);
    }
    let day = ledger.day;
    let mut resume = None;
    let mut local = None;
    let mut poll = None;
    let retained = if let Some(previous) = watch {
        let mut delta = ledger
            .packed_phase_ids(previous, &revision, true)
            .ok_or("watch_expired: restart watch_phases with the original IDs")?;
        session.pending = None;
        session.declined = None;
        let offers = delta.changes.remove("offered");
        let set = if let Some(group) = offers {
            let token = deals::hash(format!("watched {who} {previous} {}", delta.watch).as_bytes());
            resume = Some(token.clone());
            Some(keep_arrivals(&mut session.retained, Arrivals::watched(group, token)))
        } else {
            candidates = Some(Value::Array(Vec::new()));
            None
        };
        poll = Some(delta);
        set
    } else if let Some(since) = args["since"].as_str() {
        let (added, _) = ledger
            .offer_changes(Some(since), &revision)
            .ok_or("offer_watch_expired: restart offer_changes without since and rebuild from offers")?;
        if args["retain"] == true {
            let token = deals::hash(format!("arrivals {since} {revision}").as_bytes());
            resume = Some(token.clone());
            Some(keep_arrivals(
                &mut session.retained,
                Arrivals {
                    token,
                    ids: Rc::new(RetainedIds::Names(added.into_iter().collect())),
                    ..Arrivals::default()
                },
            ))
        } else {
            local = Some(added);
            None
        }
    } else if let Some(token) = args["resume"].as_str() {
        Some(retained_set(&mut session.retained, token)?)
    } else if args["retain"] == true {
        use sha2::{Digest, Sha256};
        let mut key = Sha256::new();
        key.update(format!("candidates {revision} {who}"));
        let (prefix, ids) = match candidates.take().unwrap() {
            Value::Array(ids) => (
                String::new(),
                ids.into_iter()
                    .map(|v| {
                        let Value::String(id) = v else { unreachable!() };
                        lines::Name::from(id)
                    })
                    .collect::<Vec<_>>(),
            ),
            Value::Object(mut fields) => {
                let Value::String(prefix) = fields.remove("prefix").unwrap() else { unreachable!() };
                (prefix, fields["suffixes"].as_str().unwrap().split(' ').map(lines::Name::from).collect())
            }
            _ => unreachable!(),
        };
        for id in &ids {
            key.update(b" ");
            key.update(prefix.as_bytes());
            key.update(id.as_bytes());
        }
        let token = lines::to_hex(&key.finalize());
        resume = Some(token.clone());
        Some(keep_arrivals(
            &mut session.retained,
            Arrivals { token, prefix, ids: Rc::new(RetainedIds::Names(ids)), ..Arrivals::default() },
        ))
    } else {
        None
    };
    let from_events = group_ranges || (range && (prepare || commit.is_some()));
    let packed = grouped || args["packed"] == true;
    let prefix = if packed {
        retained
            .as_ref()
            .map(|set| set.prefix.as_str())
            .or_else(|| candidates.as_ref()?.get("prefix")?.as_str())
            .unwrap_or_default()
            .to_owned()
    } else {
        String::new()
    };
    let from_retained = retained.is_some();
    let mut arrivals = Vec::new();
    let terms = (floor, rank_limit);
    let minima = &args["min_margin"];
    let only = saved.is_some() || args["winner_only"] == true;
    let fixed = saved.as_ref().is_some_and(|p| p.choices.len() == 1 && p.choices[0].0 == 0)
        || (only && policies.as_ref().is_some_and(|u| u[0] == floor && minima[0] == 0));
    let compare = !fixed && (saved.is_some() || policies.is_some());
    let target = (compare && only).then(|| {
        if let Some(p) = &saved {
            return p.choices[0];
        }
        (cheapest, floor, minima[cheapest].as_u64().unwrap())
    });
    let mut market_prefix = None;
    let (scanned, orders): (_, Box<dyn Iterator<Item = ExactOrder>>) = if let Some(set) = retained {
        if session.slot.is_some() && set.revision != revision {
            set.share_rank(peers, &revision, &ledger.exact_marker(who));
        }
        (set.ids.len(), Box::new(set.rank(ledger, &revision, who).take(rank_limit).map(ExactOrder::Retained)))
    } else if let Some(added) = &local {
        let ranked = rank_changes(&mut arrivals, ledger, who, floor, rank_limit, added, true);
        (added.len(), Box::new(ranked.map(ExactOrder::candidate)))
    } else if let Some((prefix, width, numbers)) = candidates.as_ref().and_then(job_range) {
        let count = numbers.len();
        let selected = selected_numbers(numbers, active, candidates.as_ref().unwrap());
        let indexed = selected.map(|n| (n as usize, (n, width)));
        let ranked = rank_arrivals(ranking, ledger, who, terms, (prefix, true), indexed, move |n| (n as u32, width));
        (count, Box::new(ranked.map(ExactOrder::candidate)))
    } else if let Some(Value::Object(fields)) = &candidates {
        let prefix = fields["prefix"].as_str().unwrap();
        let text = fields["suffixes"].as_str().unwrap();
        let suffixes = text.split(' ');
        let mut start = 0;
        let indexed = suffixes.clone().map(|id| {
            let at = start;
            start += id.len() + 1;
            (at, id)
        });
        let ranked = rank_arrivals(ranking, ledger, who, terms, (prefix, true), indexed, move |at| {
            text[at..].split(' ').next().unwrap()
        });
        (suffixes.count(), Box::new(ranked.map(ExactOrder::candidate)))
    } else if let Some(Value::Array(ids)) = &candidates {
        let indexed = ids.iter().map(|id| id.as_str().unwrap()).enumerate();
        let ranked =
            rank_arrivals(ranking, ledger, who, terms, ("", true), indexed, move |at| ids[at].as_str().unwrap());
        (ids.len(), Box::new(ranked.map(ExactOrder::candidate)))
    } else {
        watching::searched(watching::Search::Market);
        let (scanned, orders) = ledger.exact_matches(who, floor, rank_limit);
        if compare {
            market_prefix = Some(PolicyPrefix::market(&orders, who, budget, target));
        }
        (scanned, Box::new(orders.map(|m| ExactOrder::Ranked((m.source, m.id, m.earned, m.amount, m.scanned)))))
    };
    let mut selection = None;
    let mut comparison = None;
    let mut orders = orders;
    if fixed {
        selection = Some(0);
        minimum = saved.as_ref().map_or(0, |p| p.first.2);
    } else if compare {
        let PolicyPrefix { ranked, totals, winner } = match market_prefix {
            Some(prefix) => prefix,
            None => policy_orders(&mut orders, ledger, who, floor, budget, target)?,
        };
        comparison = (!only).then(|| json!({"limit":limit}));
        let index;
        (index, unit, minimum) = if let Some(terms) = winner {
            terms
        } else if let Some(p) = saved {
            p.select(&totals)
        } else {
            compare_costs(comparison.as_mut(), policies.unwrap(), &totals, |i| minima[i].as_u64().unwrap())
        };
        selection = Some(index);
        if !ranked.is_empty() {
            orders = Box::new(ranked.into_iter().map(ExactOrder::Ranked).chain(orders));
        }
    }
    let total = orders.size_hint().1.unwrap_or(limit);
    let mut totals = if costs.is_some() { Vec::with_capacity(total) } else { Vec::new() };
    let mut count = 0usize;
    let summary = args["summary"] == true;
    let compact = args["compact"] == true;
    let mut event_bytes = 0;
    let mut last_reward = 0;
    let mut ranked_bytes = 0;
    let mut next_event_bytes = None;
    let mut events = String::new();
    let (mut ids, mut sources) = (Vec::new(), Vec::new());
    let mut shared: Option<lines::Name> = None;
    let (mut id_text, mut source_text) = (String::new(), String::new());
    let (mut gross, mut fee, mut earned) = (0u64, 0u64, 0u64);
    let mut buffer = lines::Name::default();
    let mut paid_sources = ledger.paid_sources(who);
    let mut prefixes = (reusable && total >= 32 && scanned <= total * 4).then(|| Box::new(PrefixIndex::new(&revision)));
    for (i, order) in orders.enumerate() {
        let (id, source, reward, amount, position) = match order {
            ExactOrder::Ranked((source, id, reward, amount, position)) => {
                (Cow::Owned(id), Cow::Owned(source), reward, amount, position)
            }
            ExactOrder::Retained(key) => {
                let id = key.resolve(&mut buffer);
                let claim = proof_job(ledger, id, who)?;
                let reward = claim.reward.split_fee().1.earned;
                if reward <= floor {
                    break;
                }
                let source = paid_sources.lookup(claim.proof).ok_or("Retained proof unavailable")?;
                (Cow::Borrowed(id), Cow::Borrowed(source), reward, claim.amount, 0)
            }
        };
        if costs.is_none() && reward <= unit {
            break;
        }
        let line_bytes = "reuse   \n".len() + id.len() + who.len() + source.len();
        if let Some(max) = budget {
            if ranked_bytes + line_bytes > max {
                if reward > unit {
                    next_event_bytes = Some(line_bytes);
                }
                break;
            }
            ranked_bytes += line_bytes;
        }
        if costs.is_some() {
            totals.push(totals.last().copied().unwrap_or(0u64) + reward);
            if reward <= unit {
                continue;
            }
        }
        count += 1;
        gross += amount;
        fee += deals::fee(amount);
        if let Some(index) = prefixes.as_mut() {
            index.record(i, position, amount, reward, line_bytes);
        }
        earned += reward;
        last_reward = reward;
        event_bytes += line_bytes;
        if event_bytes > LIMIT {
            return Err(format!("Reuse events exceed 1 MiB. Nothing published. Preview again with limit {}.", i));
        }
        if commit.is_some() || prepare {
            reserve_record(&mut events, line_bytes, i, total);
            events.push_str("reuse ");
            events.push_str(&id);
            events.push(' ');
            events.push_str(who);
            events.push(' ');
            events.push_str(&source);
            events.push('\n');
        }
        if summary {
            continue;
        }
        if compact || packed || range {
            if !from_events {
                let suffix = &id[prefix.len()..];
                reserve_record(&mut id_text, suffix.len() + 1, i, total);
                if i != 0 {
                    id_text.push(' ');
                }
                id_text.push_str(suffix);
            }
            if (packed || range) && i == 0 {
                shared = Some(source.into_owned());
                continue;
            }
            if let Some(first) = &shared {
                if first == source.as_ref() {
                    continue;
                }
                source_text.reserve_exact(i * (first.len() + 1));
                for _ in 0..i {
                    source_text.push_str(first);
                    source_text.push(' ');
                }
                shared = None;
            } else if i != 0 {
                source_text.push(' ');
            }
            reserve_record(&mut source_text, source.len() + 1, i, total);
            source_text.push_str(&source);
        } else {
            ids.push(Value::String(id.into_owned().into_string()));
            sources.push(Value::String(source.into_owned().into_string()));
        }
    }
    drop(single);
    drop(arrivals);
    let facts =
        BatchTotals { count, scanned, gross, fee, earned, event_bytes: budget.map(|_| event_bytes), next_event_bytes };
    let (mut result, cost, margin, eligible) = facts.render(row, who, &revision, day, unit, minimum);
    let mut stored_range = None;
    let group_ids = group_ranges.then(|| {
        if let Some(ids) = ordered_range(published_ids(&events)) {
            if event_bytes >= 4096
                && let Some(source) = &shared
            {
                stored_range = Some(Box::new(RangeEvents {
                    review: review.filter(|_| count == scanned).map(|(maker, position)| RangeReview {
                        maker: maker.clone(),
                        position,
                        facts,
                        lowest: last_reward,
                    }),
                    ids: ids.clone(),
                    source: source.to_string(),
                }));
            }
            return ids;
        }
        let mut ids = json!({"prefix":prefix});
        ids["suffixes"] = joined_ids(published_ids(&events).map(|id| &id[prefix.len()..]));
        ids
    });
    if let Value::Array(fields) = &mut result {
        fields.extend([scanned.into(), session.slot.unwrap().into()]);
        if let Some(ids) = group_ids {
            fields.push(ids);
        } else {
            fields.extend([prefix.into(), id_text.into()]);
        }
        if let Some(source) = shared {
            fields.extend([source.into_string().into(), Value::Null]);
        } else {
            fields.extend([Value::Null, source_text.into()]);
        }
    } else if summary {
        result["count"] = json!(count);
    } else if packed || range {
        if let Some(ids) = group_ids {
            result["ids"] = ids;
        } else if packed {
            result["prefix"] = Value::String(prefix);
            result["suffixes"] = Value::String(id_text);
        } else if from_events {
            result["ids"] = published_names(&events, true);
        } else {
            result["ids"] = ordered_range(id_text.split(' ')).unwrap_or(Value::String(id_text));
        }
        if let Some(source) = shared {
            result["source"] = Value::String(source.into_string());
        } else {
            result["sources"] = Value::String(source_text);
        }
    } else if compact {
        result["ids"] = Value::String(id_text);
        result["sources"] = Value::String(source_text);
    } else {
        result["ids"] = Value::Array(ids);
        result["sources"] = Value::Array(sources);
    }
    if let Some(costs) = costs {
        let mut comparison = json!({"limit":limit,"min_margin":minimum});
        compare_costs(Some(&mut comparison), costs, &totals, |_| minimum);
        result["comparison"] = comparison;
    }
    if let Some(index) = selection {
        result["policy_index"] = json!(index);
        result["unit_cost"] = json!(unit);
        result["min_margin"] = json!(minimum);
        if let Some(detail) = comparison {
            result["comparison"] = detail;
        }
    }
    if let Some(delta) = poll {
        result["watch"] = Value::String(delta.watch);
        result["counts"] = json!(delta.counts);
        result["other_changes"] = json!({});
        for (label, group) in delta.changes {
            result["other_changes"][label] = phase_changes::pack_phase_ids(group);
        }
    }
    if let Some(token) = resume {
        result["resume"] = json!(token);
    }
    if let Some(policy) = save {
        result["policy"] = json!(policy.token);
        session.policy = Some(Rc::new(policy));
    }
    let settlement = if eligible && (prepare || (commit.is_some() && summary)) {
        Settlement::review(ledger, who, &facts)
    } else {
        None
    };
    if prepare {
        (session.pending, session.declined) = (None, None);
        let compress =
            range && eligible && event_bytes >= 4096 && result["ids"].is_object() && result["source"].is_string();
        let summary = (reusable || (reuse_range && compress)).then(|| {
            Rc::new(BatchSummary {
                limit: rank_limit,
                budget,
                policy: args["policy"].as_str().map(|token| (token.to_owned(), selection.unwrap())),
                totals: facts,
                revision: revision.clone(),
                unit,
                minimum,
                last_reward,
            })
        });
        if !eligible {
            session.declined = summary;
            return Ok(result);
        }
        let hash = deals::hash(events.as_bytes());
        let ticket = exact_ticket(&revision, unit, minimum, &hash, session, groupable);
        debug_assert_eq!(events.len(), event_bytes);
        let range = stored_range.or_else(|| {
            compress.then(|| {
                events = String::new();
                Box::new(RangeEvents {
                    review: None,
                    ids: result["ids"].clone(),
                    source: result["source"].as_str().unwrap().to_owned(),
                })
            })
        });
        let events = pending()
            .find(|b| b.events.hash == hash && b.events.range == range && b.events.text == events)
            .map(|b| b.events.clone())
            .unwrap_or_else(|| Rc::new(BatchEvents { text: events, range, hash, prefixes }));
        if let Value::Array(fields) = &mut result {
            fields.push(Value::String(ticket.clone()));
        } else {
            result["ticket"] = Value::String(ticket.clone());
        }
        session.pending = Some(Box::new(Prepared {
            count: count.try_into().map_err(|_| "Preview count out of range")?,
            groupable,
            group: None,
            settlement,
            retained: if from_retained {
                Some(RetainedBatch {
                    unit,
                    minimum,
                    limit: u16::try_from(limit)
                        .ok()
                        .and_then(std::num::NonZeroU16::new)
                        .ok_or("Invalid retained limit")?,
                    budget: budget
                        .map(|n| {
                            u32::try_from(n)
                                .ok()
                                .and_then(std::num::NonZeroU32::new)
                                .ok_or("Invalid retained event budget")
                        })
                        .transpose()?,
                })
            } else {
                None
            },
            ticket: ticket.into_boxed_str(),
            revision,
            events,
            end: event_bytes,
            summary,
            cost: cost as i64,
        }));
        if args["range_groups"] == true
            && let Some(groups) = result["ids"].as_str().and_then(ordered_groups)
        {
            result["ids"] = groups;
        }
        return Ok(result);
    }
    if commit.is_some() {
        if !eligible {
            return Err(format!(
                "No eligible batch: {count} orders, margin {margin}, minimum {minimum}. Nothing published."
            ));
        }
        debug_assert_eq!(events.len(), event_bytes);
        let ExactView::Single(m) = view else { return Err("Shared previews cannot publish".into()) };
        publish_exact(m, &mut result, &revision, who, &events, (cost as i64, settlement.as_deref()), args)?;
    }
    Ok(result)
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

#[derive(Default)]
struct RouterCache {
    new_names: bool,
    queue_files: std::sync::Weak<market::pin::Pair>,
    demand: [Option<Box<Demand>>; 2],
    recent_demand: std::collections::VecDeque<(usize, Box<Demand>)>,
    demand_admissions: u8,
    input_waiting: bool,
    inbox: Option<std::sync::Arc<turns::Inbox>>,
    buyer_remaining: Option<u64>,
    ledger_limit: Option<u64>,
    baseline: Option<Box<PhaseBaseline>>,
    phases: Option<Box<PhasePage>>,
    quotes: Quotes,
    receipt: Option<RangeReceipt>,
    group_pages: Option<Box<GroupPages>>,
    watch_generation: u64,
    market_curve: MarketCurves,
    // Slots in use without `initialize`, which a request of 2025-11-25 still has to send first.
    ungreeted: [u64; 4],
    /// What the tool that runs may still judge.
    work: Option<deals::Work>,
}

impl RouterCache {
    fn is_spent(&self) -> bool {
        self.work.as_ref().is_some_and(deals::Work::is_spent)
    }
}

/// Text rules times bytes of the texts that one request may have judged. It ends in about a second at worst.
const MOST_JUDGED: u64 = 1 << 28;
const TOO_MUCH: &str = "too_much_to_judge: nothing was changed. The rules of these orders times the bytes of these texts pass what one request may ask. Ask again with fewer orders, fewer texts or shorter ones.";

fn watch_token(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

#[derive(Default)]
struct Session {
    queue_pass: Option<Box<rewards::Pass>>,
    epoch: u32,
    ready: bool,
    slot: Option<u8>,
    reset_watches: bool,
    pending: Option<Box<Prepared>>,
    listings: Option<Box<listings::SavedListings>>,
    declined: Option<Rc<BatchSummary>>,
    retained: Option<Box<Arrivals>>,
    policy: Option<Rc<SavedPolicy>>,
    window_poll: Option<Box<WindowPoll>>,
    receipt_ids: Option<Box<receipts::ReceiptIds>>,
    demand_policy: Option<Rc<DemandPolicy>>,
    subscription: Option<Box<subscribe::Subscription>>,
    draft: Option<Box<DraftCache>>,
}

impl Session {
    fn drafts(&mut self) -> &mut DraftCache {
        self.draft.get_or_insert_with(Default::default)
    }

    fn open(&mut self) {
        (self.epoch, self.ready, self.reset_watches) = (1, true, true);
    }

    fn watch_view<'a>(&mut self, m: &'a mut Market) -> Result<(&'a deals::Ledger, String), String> {
        let view = m.deals.read_versioned()?;
        if let Some(slot) = self.slot {
            view.0.select_watches(slot, std::mem::take(&mut self.reset_watches));
        }
        Ok(view)
    }
}

#[cfg(test)]
mod settlement;

#[test]
fn covered_prices_match_a_fresh_search() {
    let rewards = [15, 9, 9, 2, 1];
    for floor in 0..=16 {
        for limit in 1..=6 {
            let mut sum = 0;
            let totals = rewards
                .iter()
                .copied()
                .take(limit)
                .take_while(|&v| v > floor)
                .map(|v| {
                    sum += v;
                    sum
                })
                .collect();
            let curve = RewardCurve { marker: deals::Ledger::default().exact_marker("m"), floor, limit, totals };
            for price in 0..=16 {
                for n in 1..=6 {
                    if curve.covers(price, n) {
                        let best = &curve.totals[..n.min(curve.totals.len())];
                        let expected =
                            rewards.iter().take(n).filter(|&&v| v > price).fold((0, 0), |(k, s), v| (k + 1, s + v));
                        assert_eq!(profitable_prefix(best, price), expected);
                    }
                }
            }
        }
    }
}

#[test]
fn retained_rank_shares_only_current_unpaid_orders_and_never_tickets() {
    let dir = std::env::temp_dir().join(format!("wtn-shared-retained-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!(
        "deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\noffer b p 60 {h}\noffer c p 40 {h}\n"
    );
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut slots = [0, 1, 2].map(|i| Session { ready: true, slot: Some(i), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slots: &mut [Session], i: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":i}}});
        reply(&mut market, Some("m"), false, slots, &mut cache, request).unwrap()["result"].take()
    };
    let plan = |limit| json!({"candidates":["a","b","c"],"prepare":true,"retain":true,"unit_cost":1,"min_margin":1,"limit":limit});
    let first = ask(&mut slots, 0, "reuse_exact", plan(1))["structuredContent"].take();
    let second = ask(&mut slots, 1, "reuse_exact", plan(3))["structuredContent"].take();
    assert_eq!(second["ids"], json!(["b", "c", "a"]));
    let original = slots[0].retained.as_ref().unwrap();
    let peer = slots[1].retained.as_ref().unwrap();
    assert!(Rc::ptr_eq(&original.ids, &peer.ids));
    assert!(Rc::ptr_eq(&original.ranked, &peer.ranked));
    let old = original.ranked.clone();
    let pay = json!({"ticket":first["ticket"]});
    assert_eq!(ask(&mut slots, 1, "commit_exact", pay.clone())["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(ask(&mut slots, 0, "commit_exact", pay)["structuredContent"]["status"], "paid");
    assert_eq!(slots[0].retained.as_ref().unwrap().paid, 1);
    assert_eq!(slots[1].retained.as_ref().unwrap().paid, 0);
    let resume = json!({"resume":second["resume"],"prepare":true,"unit_cost":1,"min_margin":1});
    let next = ask(&mut slots, 1, "reuse_exact", resume.clone())["structuredContent"].take();
    assert_eq!(next["ids"], json!(["c", "a"]));
    assert!(!Rc::ptr_eq(&old, &slots[1].retained.as_ref().unwrap().ranked));
    assert_eq!(ask(&mut slots, 0, "reuse_exact", resume)["structuredContent"]["ids"], next["ids"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{text}reuse b m src\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retained_rank_keeps_the_last_position_and_rebuilds_after_cancellation() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for event in ["deposit p 1000000000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, event).unwrap();
    }
    let mut arrivals = Arrivals::default();
    for i in 0..1024 {
        let id = format!("j{i:04}");
        let amount = if i == 1023 { 999_000_000 } else { 20 };
        ledger.add(0, &format!("offer {id} p {amount} {proof}")).unwrap();
        let RetainedIds::Names(ids) = Rc::get_mut(&mut arrivals.ids).unwrap() else { unreachable!() };
        ids.push(id.into());
    }
    let names = arrivals
        .rank(&ledger, "one", "m")
        .map(|id| id.resolve(&mut lines::Name::default()).to_string())
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 1024);
    assert_eq!(&names[..3], &["j1023", "j0000", "j0001"]);
    assert_eq!(std::mem::size_of_val(&*arrivals.ranked), 2048);
    arrivals.paid = 1023;
    assert_eq!(
        arrivals.rank(&ledger, "one", "m").next().unwrap().resolve(&mut lines::Name::default()).as_str(),
        "j1022"
    );
    ledger.add(0, "cancel j1023 p").unwrap();
    let mut ranked = arrivals.rank(&ledger, "two", "m");
    assert_eq!(ranked.next().unwrap().resolve(&mut lines::Name::default()).as_str(), "j0000");
    assert_eq!(ranked.count(), 1022);
}

#[test]
fn maker_prices_reuse_only_matching_revisions_and_bound_history() {
    let mut ledger = deals::Ledger::default();
    let hash = format!("sha256-{}", deals::hash(b"x"));
    ledger.add(0, "deposit p 500").unwrap();
    ledger.add(0, &format!("offer src p 10 {hash}")).unwrap();
    ledger.add(0, "prove src m 78").unwrap();
    ledger.add(0, &format!("offer a p 20 {hash}")).unwrap();
    ledger.add(0, &format!("offer b p 30 m {hash}")).unwrap();
    ledger.settle();
    let mut curves = MarketCurves::default();
    let first = curves.get(&ledger, "one", "m", 20, 1).marker.clone();
    for i in 1..8 {
        assert!(curves.get(&ledger, "one", &format!("r{i}"), 0, 512).totals.is_empty());
    }
    assert_eq!(curves.get(&ledger, "one", "m", 20, 1).marker, first);
    assert_eq!(curves.get(&ledger, "one", "m", 0, 512).totals, [28, 47]);
    let saved = curves.get(&ledger, "one", "r1", 0, 512).marker.clone();
    assert!(curves.get(&ledger, "one", "r8", 0, 512).totals.is_empty());
    assert_eq!(curves.get(&ledger, "one", "r1", 0, 512).marker, saved);
    for i in 9..24 {
        assert!(curves.get(&ledger, "one", &format!("r{i}"), 0, 512).totals.is_empty());
        assert_eq!(curves.rows.len(), 8);
    }
    assert_eq!(curves.get(&ledger, "one", "m", 0, 512).totals, [28, 47]);
    assert!(curves.get(&ledger, "one", "other", 0, 512).totals.is_empty());
    ledger.add(0, "cancel b p").unwrap();
    ledger.settle();
    assert_eq!(curves.get(&ledger, "two", "m", 0, 512).totals, [19]);
    assert_eq!(curves.rows.len(), 1);
    ledger.add(0, "cancel a p").unwrap();
    ledger.settle();
    assert!(curves.get(&ledger, "three", "m", 0, 512).totals.is_empty());
}

#[test]
fn router_shares_market_prices_but_retained_prices_follow_their_own_set() {
    let dir = std::env::temp_dir().join(format!("wtn-market-curve-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let text =
        format!("deposit p 500\noffer src p 10 {hash}\nprove src m 78\noffer a p 20 {hash}\noffer b p 30 m {hash}\n");
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, Some("m"), false, &mut sessions, &mut cache, request).unwrap()["result"].take()
    };
    let costs = json!({"who":"m","costs":"curve","limit":512});
    let mut retained = Vec::new();
    for (i, id) in ["a", "b"].into_iter().enumerate() {
        let preview =
            ask(i, "reuse_exact", json!({"candidates":[id],"prepare":true,"retain":true,"unit_cost":0,"min_margin":1}));
        let mut query = costs.clone();
        query["resume"] = preview["structuredContent"]["resume"].clone();
        assert!(query["resume"].is_string());
        retained.push(query);
    }
    for (i, expected) in [19, 28].into_iter().enumerate() {
        assert_eq!(ask(i, "reuse_costs", costs.clone())["structuredContent"]["totals"], json!([28, 47]));
        assert_eq!(ask(i, "reuse_costs", retained[i].clone())["structuredContent"]["totals"], json!([expected]));
        assert_eq!(ask(i, "reuse_costs", retained[1 - i].clone())["isError"], true);
        let mut ceiling = retained[i].clone();
        ceiling["costs"] = json!("ceiling");
        assert_eq!(ask(i, "reuse_costs", ceiling.clone())["structuredContent"]["max_unit_cost"], expected - 1);
        ceiling["min_margin"] = json!([expected, expected + 1, 0]);
        assert_eq!(
            ask(i, "reuse_costs", ceiling.clone())["structuredContent"]["max_unit_cost"],
            json!([0, null, expected - 1])
        );
        assert_eq!(ask(1 - i, "reuse_costs", ceiling)["isError"], true);
    }
    std::fs::write(&path, format!("{text}cancel b p\n")).unwrap();
    assert_eq!(ask(1, "reuse_costs", costs.clone())["structuredContent"]["totals"], json!([19]));
    assert_eq!(ask(1, "reuse_costs", retained[1].clone())["structuredContent"]["totals"], json!([]));
    retained[1]["costs"] = json!("ceiling");
    let empty = ask(1, "reuse_costs", retained[1].clone());
    assert_eq!(empty["structuredContent"].get("max_unit_cost"), Some(&Value::Null));
    assert_eq!(ask(0, "reuse_costs", json!({"who":"rival","costs":"curve"}))["structuredContent"]["totals"], json!([]));
    assert_eq!(ask(0, "reuse_costs", costs)["structuredContent"]["totals"], json!([19]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn market_policy_borrows_ranked_rows_at_every_byte_boundary() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    ledger.add(0, "deposit p 500000").unwrap();
    ledger.add(0, &format!("offer 증명 p 10 {proof}")).unwrap();
    ledger.add(0, "prove 증명 m 78").unwrap();
    for i in 0..512 {
        ledger.add(0, &format!("offer 일{i} p {} {proof}", 20 + i % 29)).unwrap();
    }
    ledger.settle();
    let (_, orders) = ledger.exact_matches("m", 3, 512);
    assert_eq!(orders.len(), 512);
    let mut budgets = vec![None, Some(0)];
    let mut bytes = 0;
    for (_, names) in orders.prices().take(8) {
        bytes += names + "reuse   \n".len() + 1;
        budgets.extend([Some(bytes - 1), Some(bytes), Some(bytes + 1)]);
    }
    for budget in budgets {
        for target in [None, Some((1, 3, 0)), Some((2, 3, 80)), Some((2, 3, 50000))] {
            let borrowed = PolicyPrefix::market(&orders, "m", budget, target);
            assert_eq!(borrowed.ranked.capacity(), 0);
            let (_, fresh) = ledger.exact_matches("m", 3, 512);
            let rows = fresh.map(|m| ExactOrder::Ranked((m.source, m.id, m.earned, m.amount, m.scanned)));
            let copied = policy_orders(rows, &ledger, "m", 3, budget, target).unwrap();
            assert_eq!(borrowed.totals, copied.totals);
            assert_eq!(borrowed.winner, copied.winner);
        }
    }
    assert_eq!(orders.count(), 512);
}

#[test]
fn policy_prefix_stops_only_after_the_cheapest_terms_fit() {
    let ledger = deals::Ledger::default();
    let rows = || (0..512).map(|i| ExactOrder::Ranked(("s".into(), "j".into(), 10, 11, i)));
    let bytes = "reuse j m s\n".len();
    for (minimum, budget, expected) in [
        (0, 0, None),
        (1, 1, Some(1)),
        (14, 1, None),
        (14, 2, Some(2)),
        (15, 512, Some(3)),
        (3584, 512, Some(512)),
        (3585, 512, None),
    ] {
        let mut orders = rows();
        let target = (2, 3, minimum);
        let prefix = policy_orders(&mut orders, &ledger, "m", 3, Some(bytes * budget), Some(target)).unwrap();
        let read = expected.unwrap_or((budget + 1).min(512));
        assert_eq!(prefix.winner, expected.map(|_| target));
        assert_eq!(prefix.ranked.len(), read);
        assert_eq!(orders.len(), 512 - read);
        if expected.is_none() {
            assert_eq!(prefix.totals.len(), budget);
        }
    }
    let full = policy_orders(rows(), &ledger, "m", 3, None, None).unwrap();
    assert_eq!(full.ranked.len(), 512);
    assert_eq!(full.totals.last(), Some(&5120));
    assert!(full.winner.is_none());
}

#[test]
fn profitable_prefix_matches_every_linear_cut_including_equal_rewards() {
    let mut totals = Vec::new();
    let mut rewards = Vec::new();
    for n in 0..=512 {
        for cost in (0..=130).chain([999_999_999, 1_000_000_000, MAX_COST]) {
            let active = rewards.iter().copied().take_while(|&v| v > cost);
            assert_eq!(profitable_prefix(&totals, cost), (active.clone().count(), active.sum()), "n={n} cost={cost}");
        }
        let next = if n < 4 { 1_000_000_000 } else { 129 - n / 4 };
        rewards.push(next);
        totals.push(totals.last().copied().unwrap_or(0) + next);
    }
}

#[test]
fn retained_prefix_stays_shared_across_repricing_and_rebuilds() {
    let prefix = "한".repeat(165);
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for event in ["deposit p 1000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, event).unwrap();
    }
    let mut set = Arrivals {
        prefix: prefix.clone(),
        ids: Rc::new(RetainedIds::Names(vec!["1".into(), "1가".into(), "2".into()])),
        ..Default::default()
    };
    for suffix in ["1가", "2"] {
        ledger.add(0, &format!("offer {prefix}{suffix} p 20 {proof}")).unwrap();
    }
    let rank = |set: &mut Arrivals, l: &deals::Ledger, rev: &str| {
        set.rank(l, rev, "m").map(|id| id.resolve(&mut lines::Name::default()).to_string()).collect::<Vec<_>>()
    };
    let first = rank(&mut set, &ledger, "one");
    assert_eq!(first, [format!("{prefix}1가"), format!("{prefix}2")]);
    assert_eq!(rank(&mut set, &ledger, "one"), first);
    ledger.add(0, &format!("cancel {prefix}1가 p")).unwrap();
    ledger.add(0, &format!("offer {prefix}1 p 40 {proof}")).unwrap();
    assert_eq!(rank(&mut set, &ledger, "two"), [format!("{prefix}1"), format!("{prefix}2")]);
    let RetainedIds::Names(ids) = &*set.ids else { panic!() };
    assert_eq!(ids.as_slice(), ["1", "1가", "2"]);
}

#[test]
fn incremental_rewards_match_fresh_prefixes_with_ties_and_changing_prices() {
    let marker = deals::Ledger::default().exact_marker("maker");
    for floor in [0, 5, 20, 99] {
        for limit in [1, 2, 10, 512] {
            let mut curve = RewardCurve { marker: marker.clone(), floor, limit, totals: vec![] };
            let mut rewards = Vec::new();
            for i in 0..530 {
                let value = (i * 37) % 101;
                curve.insert(value);
                rewards.push(value);
                rewards.sort_unstable_by(|a, b| b.cmp(a));
                for price in [0, 5, 20, 42, 100] {
                    for k in [1, limit, 512] {
                        if !curve.covers(price, k) {
                            continue;
                        }
                        let active: Vec<_> = rewards.iter().take(k).copied().take_while(|&v| v > price).collect();
                        assert_eq!(
                            profitable_prefix(&curve.totals[..k.min(curve.totals.len())], price),
                            (active.len(), active.iter().sum())
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn removing_tied_and_displaced_rewards_never_exposes_an_unknown_tail() {
    let marker = deals::Ledger::default().exact_marker("m");
    for limit in 1..=8 {
        for floor in 0..=5 {
            let mut curve = RewardCurve { marker: marker.clone(), floor, limit, totals: vec![] };
            let mut all = vec![];
            for i in 0..300 {
                if i % 5 < 3 || all.is_empty() {
                    let reward = (i * 13 % 9) as u64;
                    curve.insert(reward);
                    all.push(reward);
                } else {
                    let index = if i % 5 == 3 { 0 } else { (i * 17) % all.len() };
                    curve.remove(all.remove(index));
                }
                all.sort_unstable_by(|a, b| b.cmp(a));
                for price in 0..=9 {
                    for k in 1..=10 {
                        if curve.covers(price, k) {
                            let expected = all
                                .iter()
                                .take(k)
                                .take_while(|&&p| p > price)
                                .fold((0, 0), |(n, s), &p| (n + 1, s + p));
                            assert_eq!(profitable_prefix(&curve.totals[..k.min(curve.totals.len())], price), expected);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn exact_ranges_reproduce_order_padding_and_growth_or_keep_the_text() {
    for (prefix, first, step, count) in [("한-7-", "0098", 7, 32), ("", "999", 1, 512), ("x000", "00000", 2, 32768)] {
        let names = (0..count)
            .map(|i| format!("{prefix}{:0width$}", first.parse::<usize>().unwrap() + i * step, width = first.len()))
            .collect::<Vec<_>>();
        let encoded = ordered_range(names.iter().map(String::as_str)).unwrap();
        let (_, mut ids) = compact_jobs(&encoded).unwrap();
        for name in &names {
            assert_eq!(ids.next(), Some(name.as_str()));
        }
        assert!(ids.next().is_none());
    }
    let base = (0..100).map(|i| format!("job{i:03}")).collect::<Vec<_>>();
    for end in ["099", "098", "102", "0100", "+100", "10", "100a", "1000000000"] {
        let last = format!("job{end}");
        assert!(ordered_range(base.iter().map(String::as_str).chain([last.as_str()])).is_none());
    }
    assert!(ordered_range(["x1", "x2"].into_iter()).is_none());
}

#[test]
fn uncertain_observations_bind_visible_jobs_to_the_read_revision_only() {
    let dir = std::env::temp_dir().join(format!("wtn-observe-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let initial = format!("deposit p 500\noffer a p 20 {hash}\noffer b p 30 {hash}\nprove b m 78\n");
    std::fs::write(&path, &initial).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut result = uncertain_exact(
        "written but revision uncertain: test".into(),
        "old",
        "m",
        "reuse b m src\nreuse a m src\nreuse c m src\n",
        7,
        false,
    )
    .unwrap();
    let first = observe_uncertain(&mut m, &result).unwrap();
    assert_eq!(first["counts"], json!({"paid":1,"offered":1,"missing":1}));
    assert_eq!(first["cost"], 7);
    assert_eq!(first["gross"], 30);
    result["verify_costs"] = json!([{"count":1,"cost":2},{"count":2,"cost":5}]);
    let grouped = observe_uncertain(&mut m, &result).unwrap();
    assert_eq!(grouped["revision"], first["revision"]);
    assert_eq!(grouped["rows"][0][8], json!({"paid":1}));
    assert_eq!(grouped["rows"][1][8], json!({"offered":1,"missing":1}));
    let changed = format!("{initial}reuse a m b\n");
    std::fs::write(&path, &changed).unwrap();
    let later = observe_uncertain(&mut m, &result).unwrap();
    assert_ne!(later["revision"], first["revision"]);
    assert_eq!(later["rows"][1][8], json!({"paid":1,"missing":1}));
    assert_eq!(result["retry"], false);
    assert_eq!(result["status"], "revision_uncertain");
    assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn uncertain_writes_identify_only_attempted_ids_and_never_signal_payment() {
    let events = "reuse x m src\nreuse 누락 m src\nreuse later m src\n";
    for status in ["durability", "revision"] {
        let message = format!("written but {status} uncertain: test");
        let value =
            uncertain_exact(message, "old", "m", &events[..events.find("reuse later").unwrap()], 5, true).unwrap();
        assert_eq!(value["status"], format!("{status}_uncertain"));
        assert_eq!(value["previous_revision"], "old");
        assert_eq!(value["verify_ids"], "x 누락");
        assert_eq!(value["who"], "m");
        assert_eq!(value["cost"], 5);
        assert_eq!(value["retry"], false);
        for key in ["next", "next_revision", "earnings", "reconcile_ids", "ticket"] {
            assert!(value.get(key).is_none());
        }
    }
    for error in ["ledger_changed", "statement 2: written but durability uncertain: test"] {
        assert_eq!(uncertain_exact(error.into(), "old", "m", events, 5, true).unwrap_err(), error);
    }
}

#[test]
fn summary_keeps_paid_state_and_reconciliation_ids_on_receipt_failures() {
    let dir = std::env::temp_dir().join(format!("wtn-reconcile-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("market.deals"), "deposit p 100\noffer x p 10\n").unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let (_, rev) = market.deals.read_versioned().unwrap();
    let events = "reuse x m src\nreuse 누락 m src\n";
    let mut partial = json!({"status":"paid"});
    let receipt = earnings(market.deals.read().unwrap(), "m", Jobs::Published(events), 0, true);
    attach_earnings(&mut partial, &rev, events, true, receipt);
    assert_eq!(partial["earnings"]["counts"], json!({"offered":1,"missing":1}));
    let mut absent = json!({"status":"paid"});
    attach_earnings(&mut absent, &rev, events, true, Err("receipt unavailable".into()));
    assert!(absent["earnings_error"].is_string());
    for r in [partial, absent] {
        assert_eq!(r["status"], "paid");
        assert_eq!(r["reconcile_ids"], "x 누락");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retained_numeric_storage_preserves_padding_and_lexical_ties() {
    for (first, step, ranks) in [
        ("0", 1, vec![0]),
        ("9", 1, vec![1, 13, 15]),
        ("00001", 2, vec![0, 7, 14, 21]),
        ("00001", 7, vec![0, 7, 14, 30]),
        ("098", 1, vec![1, 2, 7, 9999]),
        ("000", 1, vec![0, 1, 10, 100, 101, 999, 1000, 1001, 10000, 100000000, 999999999]),
        ("0", 1, (0..32768).collect()),
        ("999999999", 1, vec![0]),
        ("0", 1, vec![1, 9, 10, 11]),
        ("000000000", 1, vec![0, 4, 999999999]),
    ] {
        let mut expected = ranks
            .iter()
            .map(|&rank| {
                format!("고객-{:0width$}", first.parse::<i64>().unwrap() + rank as i64 * step, width = first.len())
            })
            .collect::<Vec<_>>();
        expected.sort();
        let ids = RetainedIds::numbers(first, step, ranks);
        assert!(!matches!(ids, RetainedIds::Names(_)));
        let mut buffer = lines::Name::default();
        let actual = (0..ids.len()).map(|i| ids.get("고객-", i).resolve(&mut buffer).to_string()).collect::<Vec<_>>();
        for (i, id) in expected.iter().enumerate() {
            let suffix = id.strip_prefix("고객-").unwrap();
            assert_eq!(ids.position(suffix), Some(i));
            assert_eq!(ids.position(&format!("0{suffix}")), None);
            assert_eq!(ids.position(&format!("+{suffix}")), None);
        }
        assert_eq!(actual, expected);
    }
}

#[test]
fn sparse_retained_positions_match_direct_scan_after_cancellation() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for line in ["deposit p 10000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, line).unwrap();
    }
    for (id, by) in [
        ("한001", ""),
        ("한003", " m"),
        ("한005", " n"),
        ("한007", ""),
        ("한0001", ""),
        ("한01", ""),
        ("한002", ""),
        ("다003", ""),
        ("한8191", ""),
    ] {
        ledger.add(0, &format!("offer {id} p 30{by} {proof}")).unwrap();
    }
    ledger.add(0, "cancel 한001 p").unwrap();
    let mut names: Vec<_> = (0..4096).map(|i| lines::name!("{:03}", 2 * i + 1)).collect();
    names.sort_unstable();
    let sets = [
        RetainedIds::Names(names),
        RetainedIds::numbers("001", 2, (0..4096).collect()),
        RetainedIds::numbers("0001", 2, (0..4096).collect()),
    ]
    .map(Rc::new);
    let read = |ledger: &deals::Ledger| {
        sets.each_ref().map(|ids| {
            let mut set = Arrivals { prefix: "한".into(), ids: ids.clone(), ..Default::default() };
            set.rank(ledger, "v", "m").map(|id| id.resolve(&mut lines::Name::default()).to_string()).collect::<Vec<_>>()
        })
    };
    assert!(ledger.proof_ids_below("m", 512).is_none());
    let direct = read(&ledger);
    assert_eq!(direct[0], ["한003", "한007", "한8191"]);
    assert_eq!(direct[1], direct[0]);
    assert_eq!(direct[2], ["한0001", "한8191"]);
    ledger.settle();
    assert!(ledger.proof_ids_below("m", 512).is_some());
    assert_eq!(read(&ledger), direct);
}

#[test]
fn retained_rank_skips_only_disjoint_edits_with_complete_history() {
    let mut ledger = deals::Ledger::default();
    let proof = |text| format!("sha256-{}", deals::hash(text));
    let x = proof(b"x");
    let y = proof(b"y");
    for line in [
        "deposit p 1000000",
        &format!("offer src p 10 {x}"),
        "prove src m 78",
        &format!("offer 한003 p 30 {x}"),
        &format!("offer 한005 p 50 {y}"),
        &format!("offer 한999 p 70 {x}"),
    ] {
        ledger.add(0, line).unwrap();
    }
    let mut set = Arrivals::watched(
        deals::PhaseIds::Numbers { prefix: "한".into(), first: "001".into(), step: 2, ranks: (0..4096).collect() },
        String::new(),
    );
    let read = |set: &mut Arrivals, l: &deals::Ledger, rev: &str| {
        set.rank(l, rev, "m").map(|id| id.resolve(&mut lines::Name::default()).to_string()).collect::<Vec<_>>()
    };
    assert_eq!(read(&mut set, &ledger, "a"), ["한999", "한003"]);
    let prior = set.ranked.clone();
    for id in ["한0003", "한004", "한8193", "한-03", "다003"] {
        ledger.add(0, &format!("offer {id} p 99 {x}")).unwrap();
        assert_eq!(read(&mut set, &ledger, id), ["한999", "한003"]);
        assert!(Rc::ptr_eq(&prior, &set.ranked));
    }
    ledger.add(0, &format!("offer src2 p 10 {y}")).unwrap();
    ledger.add(0, "prove src2 m 79").unwrap();
    assert_eq!(read(&mut set, &ledger, "b"), ["한999", "한005", "한003"]);
    ledger.add(0, "cancel 한999 p").unwrap();
    assert_eq!(read(&mut set, &ledger, "c"), ["한005", "한003"]);
    ledger.add(0, &format!("offer 한8191 p 100 {x}")).unwrap();
    for i in 0..256 {
        ledger.add(0, &format!("offer outside{i} p 10 {x}")).unwrap();
    }
    assert_eq!(read(&mut set, &ledger, "d"), ["한8191", "한005", "한003"]);
}

#[test]
fn retained_rank_matches_full_sort_and_preserves_deep_pages() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for line in ["deposit p 1000000000", &format!("offer src p 10 {proof}"), "prove src m 78"] {
        ledger.add(0, line).unwrap();
    }
    let mut set = Arrivals::watched(
        deals::PhaseIds::Numbers { prefix: "j".into(), first: "0000".into(), step: 1, ranks: (0..4097).collect() },
        String::new(),
    );
    let mut expected = Vec::new();
    for i in 0..4097usize {
        let value = match i {
            4096 => 800000000,
            511 | 512 => 255,
            513 => 254,
            514 => 256,
            _ => 10 + (i * 7919) % 97,
        };
        if i == 514 {
            ledger.add(0, "grant p 250").unwrap();
        }
        ledger.add(0, &format!("offer j{i:04} p {value} {proof}")).unwrap();
        let c = ledger.active_claim(&format!("j{i:04}")).unwrap();
        expected.push((std::cmp::Reverse(c.reward.split_fee().1.earned), std::cmp::Reverse(c.amount), i as u16));
    }
    expected.sort_unstable();
    let mut expected: Vec<_> = expected.into_iter().map(|x| x.2).collect();
    assert_eq!(set.rank(&ledger, "a", "m").count(), expected.len());
    assert_eq!(&*set.ranked, expected);
    ledger.add(0, "cancel j4096 p").unwrap();
    expected.remove(0);
    assert_eq!(set.rank(&ledger, "b", "m").count(), expected.len());
    assert_eq!(&*set.ranked, expected);
    for &i in &expected[..10] {
        ledger.add(0, &format!("reuse j{i:04} m src")).unwrap();
    }
    set.paid = 10;
    set.revision = "c".into();
    assert_eq!(set.rank(&ledger, "c", "m").count(), expected.len() - 10);
    assert_eq!(&*set.ranked, expected);
    assert_eq!(set.paid, 10);
}

#[test]
fn range_tickets_bind_reviewed_order_and_keep_repricing_local() {
    let dir = std::env::temp_dir().join(format!("wtn-range-review-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 50000\noffer src p 10 {h}\nprove src m 78\n");
    let mut expected = String::new();
    for i in 0..512 {
        text.push_str(&format!("offer j{i:04} p 20 {h}\n"));
        expected.push_str(&format!("reuse j{i:04} m src\n"));
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], slot: usize, name: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap()["result"].take()
    };
    let mut args = json!({"prepare":true,"range_ids":true,"unit_cost":2,"min_margin":1,"limit":512});
    let a = ask(&mut sessions, 0, "reuse_exact", args.clone());
    let b = ask(&mut sessions, 1, "reuse_exact", args.clone());
    assert_ne!(a["structuredContent"]["ticket"], b["structuredContent"]["ticket"]);
    let batch = sessions[0].pending.as_ref().unwrap();
    let peer = sessions[1].pending.as_ref().unwrap();
    assert!(Rc::ptr_eq(&batch.events, &peer.events));
    assert!(Rc::ptr_eq(batch.summary.as_ref().unwrap(), peer.summary.as_ref().unwrap()));
    assert_eq!(batch.events.text.capacity(), 0);
    assert_eq!(batch.events.materialize(batch.end, "m").unwrap(), expected);
    assert!(batch.events.materialize(batch.end, "x").is_err());
    assert!(batch.events.materialize(batch.end - 1, "m").is_err());
    args["min_margin"] = json!(99999);
    let declined = ask(&mut sessions, 1, "reuse_exact", args);
    assert_eq!(declined["structuredContent"]["eligible"], false);
    assert!(sessions[1].pending.is_none());
    let batch = sessions[0].pending.as_mut().unwrap();
    let events = Rc::get_mut(&mut batch.events).unwrap();
    events.range.as_mut().unwrap().ids["first"] = json!("0001");
    let err = ask(&mut sessions, 0, "commit_exact", json!({"ticket":a["structuredContent"]["ticket"]}));
    assert_eq!(err["isError"], true);
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_keeps_ticket_terms_and_revision_local() {
    let dir = std::env::temp_dir().join(format!("wtn-shared-summary-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let text = format!("deposit p 5000\noffer src p 10 {h}\nprove src m 78\noffer a p 30 {h}\n");
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 3] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], i: usize, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"reuse_exact","arguments":args,"_meta":{"io.github.kimjooyoon/session":i}}});
        let mut response = reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap();
        response["result"].take()
    };
    let args = json!({"prepare":true,"summary":true,"unit_cost":1,"min_margin":1});
    let a = ask(&mut sessions, 0, args.clone());
    let b = ask(&mut sessions, 1, args.clone());
    assert_ne!(a["structuredContent"]["ticket"], b["structuredContent"]["ticket"]);
    let first = sessions[0].pending.as_ref().unwrap();
    let second = sessions[1].pending.as_ref().unwrap();
    assert!(Rc::ptr_eq(&first.events, &second.events));
    assert!(Rc::ptr_eq(first.summary.as_ref().unwrap(), second.summary.as_ref().unwrap()));
    let mut larger = args.clone();
    larger["limit"] = json!(256);
    let same = ask(&mut sessions, 1, larger);
    assert_eq!(same, b);
    assert!(Rc::ptr_eq(
        sessions[0].pending.as_ref().unwrap().summary.as_ref().unwrap(),
        sessions[1].pending.as_ref().unwrap().summary.as_ref().unwrap()
    ));
    let mut other = args.clone();
    other["unit_cost"] = json!(2);
    let c = ask(&mut sessions, 2, other);
    assert_eq!(c["structuredContent"]["margin"], 26);
    let third = sessions[2].pending.as_ref().unwrap();
    assert!(Rc::ptr_eq(&sessions[0].pending.as_ref().unwrap().events, &third.events));
    assert_eq!(third.cost, 2);
    let mut repriced = args.clone();
    repriced["min_margin"] = json!(28);
    let rejected = ask(&mut sessions, 2, repriced.clone());
    assert_eq!(rejected["structuredContent"]["eligible"], false);
    assert!(rejected["structuredContent"].get("ticket").is_none());
    assert!(sessions[2].pending.is_none());
    repriced["min_margin"] = json!(27);
    let accepted = ask(&mut sessions, 2, repriced);
    assert_eq!(accepted["structuredContent"]["margin"], 27);
    assert_ne!(accepted["structuredContent"]["ticket"], a["structuredContent"]["ticket"]);
    assert!(Rc::ptr_eq(
        sessions[0].pending.as_ref().unwrap().summary.as_ref().unwrap(),
        sessions[2].pending.as_ref().unwrap().summary.as_ref().unwrap()
    ));
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "offer b p 20 {h}").unwrap();
    let fresh = ask(&mut sessions, 1, args.clone());
    assert_eq!(fresh["structuredContent"]["count"], 2);
    assert_eq!(fresh["structuredContent"]["margin"], 45);
    assert!(!Rc::ptr_eq(&sessions[0].pending.as_ref().unwrap().events, &sessions[1].pending.as_ref().unwrap().events));
    let mut stale = args.clone();
    stale["if_revision"] = a["structuredContent"]["revision"].clone();
    assert_eq!(ask(&mut sessions, 0, stale)["isError"], true);
    assert!(sessions[0].pending.is_none());
    let mut full = args.clone();
    full["limit"] = json!(2);
    ask(&mut sessions, 0, full.clone());
    full["unit_cost"] = json!(18);
    let changed = ask(&mut sessions, 2, full.clone());
    assert_eq!(changed["structuredContent"]["margin"], 11);
    assert_eq!(sessions[2].pending.as_ref().unwrap().cost, 36);
    assert!(Rc::ptr_eq(
        sessions[0].pending.as_ref().unwrap().summary.as_ref().unwrap(),
        sessions[2].pending.as_ref().unwrap().summary.as_ref().unwrap()
    ));
    full["unit_cost"] = json!(19);
    let cut = ask(&mut sessions, 2, full);
    assert_eq!(cut["structuredContent"]["count"], 1);
    assert_eq!(cut["structuredContent"]["margin"], 9);
    let mut scoped = args;
    scoped["candidates"] = json!(["a"]);
    let scoped = ask(&mut sessions, 0, scoped);
    assert_eq!(scoped["structuredContent"]["count"], 1);
    assert!(sessions[0].pending.as_ref().unwrap().summary.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_declined_previews_never_authorize_a_payment() {
    let dir = std::env::temp_dir().join(format!("wtn-declined-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    std::fs::write(&path, format!("deposit p 5000\noffer src p 10 {h}\nprove src m 78\n")).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], slot: usize, unit: u64, minimum: u64| {
        let args = json!({"prepare":true,"summary":true,"limit":1,"unit_cost":unit,"min_margin":minimum});
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"reuse_exact","arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap()["result"]["structuredContent"].take()
    };
    let empty = ask(&mut sessions, 0, 0, 1);
    let zero = ask(&mut sessions, 1, 0, 0);
    assert_eq!(zero, empty);
    assert_eq!(zero["eligible"], false);
    assert!(Rc::ptr_eq(sessions[0].declined.as_ref().unwrap(), sessions[1].declined.as_ref().unwrap()));
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "offer a p 30 {h}").unwrap();
    let low = ask(&mut sessions, 0, 0, 29);
    assert_eq!(low["margin"], 28);
    let lower = ask(&mut sessions, 1, 9, 20);
    assert_eq!(lower["margin"], 19);
    assert!(lower.get("ticket").is_none());
    assert!(sessions.iter().all(|s| s.pending.is_none()));
    assert!(Rc::ptr_eq(sessions[0].declined.as_ref().unwrap(), sessions[1].declined.as_ref().unwrap()));
    let hit = ask(&mut sessions, 1, 9, 19);
    assert!(hit["ticket"].is_string());
    assert!(sessions[1].declined.is_none());
    let events = Rc::downgrade(&sessions[1].pending.as_ref().unwrap().events);
    assert_eq!(ask(&mut sessions, 1, 9, 20)["eligible"], false);
    assert!(events.upgrade().is_none());
    assert!(sessions[1].pending.is_none());
    writeln!(file, "offer b p 50 {h}").unwrap();
    let fresh = ask(&mut sessions, 0, 0, 29);
    assert_eq!(fresh["eligible"], true);
    assert_ne!(fresh["revision"], low["revision"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_limit_changes_require_a_proven_end_of_scan() {
    let mut summary = BatchSummary {
        totals: BatchTotals {
            count: 2,
            scanned: 5,
            gross: 50,
            fee: 3,
            earned: 47,
            event_bytes: Some(28),
            next_event_bytes: None,
        },
        revision: "r".into(),
        limit: 4,
        budget: Some(100),
        policy: None,
        unit: 0,
        minimum: 0,
        last_reward: 19,
    };
    assert!(summary.covers(3, Some(100)));
    assert!(summary.covers(512, Some(100)));
    assert!(!summary.covers(2, Some(100)));
    assert!(!summary.covers(1, Some(100)));
    assert!(!summary.covers(4, None));
    assert!(!summary.covers(4, Some(101)));
    summary.totals.next_event_bytes = Some(80);
    assert!(!summary.covers(512, Some(100)));
    summary.totals.next_event_bytes = None;
    summary.policy = Some(("policy".into(), 0));
    assert!(!summary.covers(512, Some(100)));
    summary.policy = None;
    summary.limit = 2;
    assert!(!summary.covers(512, Some(100)));
    assert!(summary.covers(2, Some(100)));
}

#[test]
fn shared_summary_shorter_tickets_match_fresh_selection_and_hash_only_their_events() {
    let dir = std::env::temp_dir().join(format!("wtn-shorter-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 500000\ndeposit m 50000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..1400 {
        let payer = if i % 41 == 0 { "m" } else { "p" };
        text.push_str(&format!("offer j{i:04} {payer} {} {h}\n", 80 - i / 100));
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut ask = |sessions: &mut [Session], slot: usize, limit: usize| {
        let args = json!({"prepare":true,"summary":true,"limit":limit,"unit_cost":slot+1,"min_margin":1,"max_event_bytes":1048576});
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"reuse_exact","arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut m, Some("m"), false, sessions, &mut RouterCache::default(), request).unwrap()["result"]["structuredContent"].take()
    };
    let long = ask(&mut sessions, 0, 1300);
    assert_eq!(long["count"], 1300);
    for limit in [1, 39, 40, 41, 96, 97, 98, 512, 862, 863, 1100, 1299] {
        let short = ask(&mut sessions, 1, limit);
        let first = sessions[0].pending.as_ref().unwrap();
        let second = sessions[1].pending.as_ref().unwrap();
        assert!(Rc::ptr_eq(&first.events, &second.events));
        assert!(second.end < first.end);
        assert_eq!(second.events.text[..second.end].lines().count(), limit);
        assert_eq!(second.events.digest(second.end), deals::hash(&second.events.text.as_bytes()[..second.end]));
        let mut clean = [Session::default(), Session { ready: true, slot: Some(1), ..Session::default() }];
        assert_eq!(short, ask(&mut clean, 1, limit));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_summary_rising_limits_approve_only_the_requested_events() {
    let dir = std::env::temp_dir().join(format!("wtn-rising-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 500000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..1100 {
        text.push_str(&format!("offer j{i:04} p 30 {h}\n"));
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 6] = std::array::from_fn(|i| Session { slot: Some(i as u8), ..Session::default() });
    for (slot, limit) in [850, 851, 852, 911, 1099, 1100].into_iter().enumerate() {
        let mut args = json!({"prepare":true,"summary":true,"limit":limit,"unit_cost":slot+1,"min_margin":1,"max_event_bytes":1048576});
        let mut clean = Session { slot: Some(slot as u8), ..Session::default() };
        let expected = reuse_exact(&mut m, "m", &mut args.clone(), &mut clean, (&[], &[])).unwrap();
        let (before, rest) = sessions.split_at_mut(slot);
        let (session, after) = rest.split_first_mut().unwrap();
        let actual = reuse_exact(&mut m, "m", &mut args, session, (before, after)).unwrap();
        assert_eq!(actual, expected);
        let batch = session.pending.as_ref().unwrap();
        assert_eq!(batch.events.text[..batch.end].lines().count(), limit);
        if (2..=4).contains(&slot) {
            assert_eq!(batch.events.text.lines().count(), 1100);
            assert!(batch.end < batch.events.text.len());
            if slot > 2 {
                assert!(Rc::ptr_eq(&batch.events, &before[2].pending.as_ref().unwrap().events));
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn router_candidates_round_trip_exactly_or_keep_the_original_array() {
    let encode = |ids: &[String]| serde_json::to_value(wtn::Candidates(ids)).unwrap();
    for (prefix, first, width, step, count) in [
        ("한-7-", 98, 2, 7, 40),
        ("", 0, 5, 1, 1024),
        ("x", 999999968, 9, 1, 32),
        ("job", 9, 1, 11, 30),
        ("x", 7, 4, 5, 63),
    ] {
        let mut ids = (0..count).map(|i| format!("{prefix}{:0width$}", first + i * step)).collect::<Vec<_>>();
        let value = encode(&ids);
        assert!(value.is_object());
        assert!(json_bytes(&value) < json_bytes(&json!(&ids)));
        let (_, mut decoded) = compact_jobs(&value).unwrap();
        for id in &ids {
            assert_eq!(decoded.next(), Some(id.as_str()));
        }
        assert!(decoded.next().is_none());
        ids.swap(1, 2);
        assert_eq!(encode(&ids), json!(ids));
        ids.swap(1, 2);
        ids.remove(2);
        let gaps = encode(&ids);
        assert!(gaps["gaps"].is_string());
        assert!(json_bytes(&gaps) < json_bytes(&json!(&ids)));
        let (_, mut decoded) = compact_jobs(&gaps).unwrap();
        for id in &ids {
            assert_eq!(decoded.next(), Some(id.as_str()));
        }
        assert!(decoded.next().is_none());
        ids[2] = ids[1].clone();
        assert_eq!(encode(&ids), json!(ids));
    }
    for (prefix, count) in [("a".repeat(498), 32), ("bad#".into(), 30), ("x".into(), 1025), ("짧".into(), 2)] {
        let ids = (0..count).map(|i| format!("{prefix}{i:04}")).collect::<Vec<_>>();
        assert_eq!(encode(&ids), json!(ids));
    }
}

#[test]
fn ordered_groups_preserve_rank_and_reject_overlapping_or_irregular_runs() {
    let run = |first: usize| (first..first + 96).step_by(3).map(|n| format!("한{n:03}")).collect::<Vec<_>>().join(" ");
    let (a, b, c) = (run(2), run(1), run(0));
    let grouped = ordered_groups(&format!("{a} {b} {c}")).unwrap();
    let expected = [2, 1, 0].map(|i| json!({"prefix":"한","first":format!("{i:03}"),"count":32,"step":3}));
    assert_eq!(grouped["ranges"], json!(expected));
    for input in [format!("{a} {a}"), format!("{a} {b} x"), format!("{a}  {b}"), a] {
        assert!(ordered_groups(&input).is_none());
    }
}

#[test]
fn reconciliation_ranges_keep_ticket_order_across_interleaved_lanes() {
    let events = |start: usize, step: usize| {
        (0..32).map(|i| format!("reuse 일{:04} m src\n", start + i * step)).collect::<String>()
    };
    let (a, b) = (events(100, 2), events(0, 1));
    let ranges = verification_ids(&[&a, &b], true);
    assert_eq!(ranges["ranges"][0], json!({"prefix":"일","first":"0100","step":2,"count":32}));
    assert_eq!(ranges["ranges"][1], json!({"prefix":"일","first":"0000","count":32}));
    assert_eq!(verification_ids(&[&a, &b], false), joined_ids(published_ids(&a).chain(published_ids(&b))));
    let c = events(101, 2);
    let lanes = verification_ids(&[&c, &a], true);
    assert_eq!(lanes["ranges"][0]["first"], "0101");
    assert_eq!(lanes["ranges"][1]["first"], "0100");
    assert_eq!(verification_ids(&[&a, &events(162, 2)], true), verification_ids(&[&a, &events(162, 2)], false));
    assert!(verification_ids(&[&a, "reuse x m src\n"], true).is_string());
}

#[test]
fn overlapping_slot_watches_match_independent_ranked_proofs() {
    let dir = std::env::temp_dir().join(format!("wtn-overlap-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let x = format!("sha256-{}", deals::hash(b"x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let delta = format!(
        "offer j01 p 50 {x}\noffer j02 p 800 {x}\noffer j03 p 90 m {y}\noffer j05 p 120 n {x}\noffer j07 p 50 {y}\n"
    );
    let sets = [
        (json!({"prefix":"j","first":"01","gaps":"2 2 4"}), json!(["j01", "j03", "j05"])),
        (json!({"prefix":"j","first":"03","gaps":"2 2"}), json!(["j03", "j05", "j07"])),
        (json!(["j08", "j10"]), json!([])),
    ];
    let mut previous = None;
    for actor in ["m", "n"] {
        let base = format!(
            "deposit p 5000\noffer sx p 20 {x}\nprove sx {actor} 78\noffer sy p 20 {y}\nprove sy {actor} 79\noffer outside p 900 {x}\n"
        );
        std::fs::write(&path, &base).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        let mut cache = RouterCache::default();
        let mut slots =
            [0, 1, 2].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
        let mut calls = 0;
        let mut bytes = 0;
        let mut send = |i: usize, name: &str, args: Value| {
            let mut req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":i,"io.github.kimjooyoon/structuredOnly":true}}});
            if name == "initialize" {
                req["method"] = json!(name);
                req["params"] = json!({"_meta":{"io.github.kimjooyoon/session":i}});
            }
            calls += 1;
            bytes += json_bytes(&req) + 1;
            let mut out = reply(&mut market, Some(actor), false, &mut slots, &mut cache, req).unwrap();
            bytes += json_bytes(&out) + 1;
            assert!(out["result"].is_object(), "{out}");
            out["result"].take()
        };
        if let Some(token) = previous {
            let stale = send(0, "reuse_exact", json!({"unit_cost":1,"min_margin":1,"prepare":true,"watch":token}));
            assert!(stale["content"][0]["text"].as_str().is_some_and(|s| s.starts_with("watch_expired")), "{stale}");
        }
        let watches = [0, 1, 2].map(|i| {
            send(i, "watch_phases", json!({"ids":sets[i].0,"counts_only":true}))["structuredContent"]["watch"].take()
        });
        previous = Some(watches[0].clone());
        std::fs::write(&path, format!("{base}{delta}")).unwrap();
        let alerts = send(0, "phase_alerts", json!({}));
        assert_eq!(alerts["structuredContent"]["pending"], json!([0, 1]), "{alerts}");
        let mut independent = Market::connect(dir.to_str().unwrap());
        for i in [1, 2, 0] {
            let mut args = json!({"unit_cost":1,"min_margin":1,"prepare":true,"limit":10,"watch":watches[i]});
            let mut actual = send(i, "reuse_exact", args.clone());
            let a = &mut actual["structuredContent"];
            assert!(a["watch"].is_string(), "{a}");
            args.as_object_mut().unwrap().remove("watch");
            args["candidates"] = sets[i].1.clone();
            let req =
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"reuse_exact","arguments":args}});
            let single = Session { ready: true, ..Session::default() };
            let expected =
                reply(&mut independent, Some(actor), false, &mut [single], &mut RouterCache::default(), req).unwrap();
            let b = &expected["result"]["structuredContent"];
            assert!(b["ids"].is_array(), "{expected}");
            for field in ["revision", "ids", "sources", "earned", "margin", "eligible"] {
                assert_eq!(a[field], b[field], "{field} {actor} {i} {a} {b}");
            }
            if i == 2 {
                assert_eq!(a["ids"], json!([]));
            } else {
                let (first, source) = if actor == "m" { ("j03", "sy") } else { ("j05", "sx") };
                assert_eq!(a["ids"], json!([first, if i == 0 { "j01" } else { "j07" }]));
                assert_eq!(a["sources"], json!([source, if i == 0 { "sx" } else { "sy" }]));
            }
            send(i, "initialize", json!({}));
            let expired =
                send(i, "reuse_exact", json!({"unit_cost":1,"min_margin":1,"prepare":true,"watch":a["watch"]}));
            assert!(
                expired["content"][0]["text"].as_str().is_some_and(|s| s.starts_with("watch_expired")),
                "{expired}"
            );
        }
        println!("actor={actor} calls={calls} bytes={bytes}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
