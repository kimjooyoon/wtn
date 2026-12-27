mod access;
mod amounts;
mod arguments;
mod arrivals;
mod batch;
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
mod exact;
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
mod policy;
mod pricing;
mod product_effect;
mod purchase;
mod quotes;
mod receipts;
mod reconciliation;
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
use arrivals::{Arrivals, RetainedId, RetainedIds, keep_arrivals, retained_set};
use batch::{
    BatchEvents, BatchSummary, BatchTotals, PrefixIndex, Prepared, RangeEvents, RetainedBatch, reserve_record,
};
use catalog::{Catalog, Response};
use demand::{Demand, DemandPolicy, plan_work};
use dispatch::dispatch;
use drafts::{
    DraftCache, assigned_draft, draft_plan, draft_rate, draft_text, draft_texts_schema, draft_wrap, draft_wrap_schema,
    valid_texts, valid_wrap, work_texts, wrap_schema,
};
use earnings::{RangeReceipt, earnings_fork, earnings_group};
use exact::{ExactView, exact_plan, reuse_exact};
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
use policy::{PolicyPrefix, SavedPolicy, Terms, policy_orders};
use pricing::{Ceilings, MarketCurves, RewardCurve, compare_costs, reuse_costs};
use quotes::{OrderedQuotes, QuoteRow, Quotes};
use reconciliation::{
    attach_earnings, observe_uncertain, ordered_groups, publish_exact, published_names, uncertain_receipt,
    verification_ids,
};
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
const MOST_JUDGED: u64 = market::INPUT_WORK;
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
