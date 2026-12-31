mod batch;
mod cache;
mod payers;
mod rank;
mod select;
pub(super) use self::batch::{draft_plans, draft_rate};
use super::*;
use select::draft_above;

#[cfg(test)]
mod columns;
#[cfg(test)]
mod pools;
#[cfg(test)]
mod refresh;
#[cfg(test)]
mod sharing;

type DraftOrder = std::cmp::Reverse<(u64, std::cmp::Reverse<lines::Name>, u64, u64)>;

type DraftEntry = (DraftOrder, lines::Name, bool);

struct DraftRank<P> {
    best: std::collections::BinaryHeap<(DraftOrder, P, bool)>,
    capacity: usize,
    max_per_payer: usize,
}

#[derive(Default)]
struct DraftSweep<'a>(std::collections::HashMap<&'a str, Option<SweepGroup<'a>>>);

struct SweepGroup<'a> {
    scanned: usize,
    positive: usize,
    rank: DraftRank<lines::Name>,
    payers: std::collections::HashSet<&'a str>,
}

const DRAFT_GROUPS: usize = 128;
const SWEEP_SLOTS: usize = DRAFT_GROUPS * 64;

#[derive(Default)]
pub(super) struct DraftCache {
    preferred: u8,
    evict_oldest: bool,
    pub(super) active: Option<Box<DraftGroup>>,
    pub(super) recent: std::collections::VecDeque<(usize, Box<DraftGroup>)>,
}

pub(super) struct DraftGroup {
    maker_bytes: usize,
    marker: deals::DemandMarker,
    proof: lines::Name,
    scope: lines::Name,
    scanned: usize,
    positive: usize,
    max_per_payer: usize,
    orders: Vec<DraftEntry>,
    prefix: Vec<DraftEntry>,
    payer_bound: usize,
    alternatives: std::cell::OnceCell<DraftChoices>,
}

fn capped(rows: &[DraftEntry], cap: usize) -> impl Iterator<Item = &DraftEntry> {
    let mut counts = std::collections::HashMap::<&str, usize>::new();
    rows.iter().filter(move |(_, payer, _)| {
        let count = counts.entry(payer).or_default();
        *count += 1;
        *count <= cap
    })
}

fn pick_cap(rows: &[DraftEntry], cap: usize, limit: usize) -> Vec<DraftEntry> {
    capped(rows, cap).take(limit).cloned().collect()
}

#[derive(serde::Serialize)]
struct PayerComparison<'a> {
    #[serde(skip)]
    rows: Cow<'a, [DraftEntry]>,
    counts: Vec<usize>,
    earned: Vec<u64>,
    assigned_without_largest: Vec<u64>,
}

#[derive(Default)]
struct DraftChoices(Vec<DraftEntry>);

type PayerSamples<'a> = std::collections::HashMap<
    &'a str,
    std::collections::BinaryHeap<std::cmp::Reverse<(u64, std::cmp::Reverse<&'a str>)>>,
>;

#[derive(Default)]
struct DraftCutoff {
    end: usize,
    prior: usize,
    seen: std::collections::HashMap<lines::Name, usize>,
}

enum DraftPool<'a> {
    Fixed(DraftRank<&'a str>),
    Varying(DraftChoices, DraftCutoff),
}

const SHARED_RULES: usize = 64;

struct DraftSet<'a> {
    ordinals: Vec<u8>,
    complete: bool,
    scanned: usize,
    groups: Vec<(&'a str, usize, Vec<DraftEntry>)>,
}

pub(super) fn assigned_draft(proof: &Value, cost: u64) -> Value {
    json!({"ids":{"proof":proof,"scope":"assigned"},"limit":64,"cost":cost,"min_assigned_without_largest":cost+1})
}

pub(super) fn draft_texts_schema() -> Value {
    json!({"type":"array","minItems":1,"maxItems":MAX_PLANS,"items":{"type":"string","minLength":1}})
}

pub(super) fn valid_texts(texts: &[Value]) -> bool {
    (1..=MAX_PLANS).contains(&texts.len()) && texts.iter().all(|t| t.as_str().is_some_and(|s| !s.is_empty()))
}

pub(super) fn valid_wrap(v: &Value) -> bool {
    v.as_array().is_some_and(|parts| parts.len() == 2 && parts.iter().all(Value::is_string))
}

pub(super) fn wrap_schema(note: &str) -> Value {
    json!({"type":"array","minItems":2,"maxItems":2,"items":{"type":"string"},
        "description":format!("[prefix,suffix]. Join prefix + texts[i] + suffix verbatim, max 4096 UTF-8 bytes.{note}")})
}

pub(super) fn draft_wrap_schema() -> Value {
    wrap_schema(" Follow concat_from_request in order.")
}

pub(super) fn work_texts(v: &Value) -> Option<&[Value]> {
    v.as_array().or_else(|| v.get("texts")?.as_array()).map(Vec::as_slice)
}

pub(super) fn draft_wrap(plans: &Value) -> (&str, &str) {
    match plans["wrap"].as_array().map(Vec::as_slice) {
        Some([prefix, suffix]) => (prefix.as_str().unwrap(), suffix.as_str().unwrap()),
        _ => ("", ""),
    }
}

pub(super) fn draft_text<'a>(plans: &Value, part: &'a str) -> Cow<'a, str> {
    let (prefix, suffix) = draft_wrap(plans);
    if prefix.is_empty() && suffix.is_empty() {
        Cow::Borrowed(part)
    } else {
        Cow::Owned([prefix, part, suffix].concat())
    }
}

pub(super) fn draft_plan(
    ledger: &deals::Ledger,
    who: &str,
    args: &Value,
    session: &mut Session,
    cache: &RouterCache,
) -> Result<Value, String> {
    Ok(draft_above(ledger, who, Draft::read(args), (session, cache), i64::MIN, &mut None, None)?.unwrap())
}

struct Draft<'a> {
    policy: &'a Value,
    text: &'a str,
    cost: i64,
}

impl<'a> Draft<'a> {
    fn read(policy: &'a Value) -> Self {
        Self { policy, text: policy["text"].as_str().unwrap(), cost: policy["cost"].as_i64().unwrap() }
    }
}
