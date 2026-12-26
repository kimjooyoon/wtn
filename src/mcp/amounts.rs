use super::*;

pub(super) enum Jobs<'a> {
    Input(&'a Value),
    Published(&'a str),
}

pub(super) fn published_ids(events: &str) -> impl Iterator<Item = &str> {
    events.split_terminator('\n').map(|line| line["reuse ".len()..].split_once(' ').unwrap().0)
}

fn receipt_columns(summary: bool) -> [&'static str; 2] {
    if summary { ["count", "counts"] } else { ["codes", "legend"] }
}

fn receipt_values(summary: bool, labels: impl Iterator<Item = ClaimLabel>) -> [Value; 2] {
    if summary {
        let mut counts = ClaimCounts::default();
        let mut total = 0;
        for label in labels {
            counts.add(label);
            total += 1;
        }
        [total.into(), counts.value()]
    } else {
        let encoded = phase_codes(labels.map(|label| Some(label.name())));
        [Value::String(encoded.codes), encoded.legend]
    }
}

fn receipt_labels(result: &mut Value, summary: bool, labels: impl Iterator<Item = ClaimLabel>) {
    for (key, value) in receipt_columns(summary).into_iter().zip(receipt_values(summary, labels)) {
        result[key] = value;
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum ClaimLabel {
    Paid,
    Missing,
    Offered,
    OtherMaker,
    Open,
    Disputed,
    Refuted,
    Lapsed,
    Cancelled,
    Ignored,
    Transfer,
    Funding,
    ZeroNet,
}

impl ClaimLabel {
    const NAMES: [&'static str; Self::ZeroNet as usize + 1] = [
        "paid",
        "missing",
        "offered",
        "other_maker",
        "open",
        "disputed",
        "refuted",
        "lapsed",
        "cancelled",
        "ignored",
        "transfer",
        "funding",
        "zero_net",
    ];

    fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
}

#[derive(Default)]
pub(super) struct ClaimCounts(pub(super) [u16; ClaimLabel::NAMES.len()]);

impl ClaimCounts {
    pub(super) fn add(&mut self, label: ClaimLabel) {
        self.0[label as usize] += 1;
    }

    pub(super) fn value(&self) -> Value {
        ClaimLabel::NAMES
            .into_iter()
            .zip(self.0)
            .filter(|&(_, n)| n != 0)
            .map(|(name, n)| (name.to_owned(), Value::from(n)))
            .collect()
    }
}

pub(super) fn claim_label(phase: deals::Phase, by: &str, who: &str) -> ClaimLabel {
    use deals::Phase;
    match phase {
        Phase::Given => ClaimLabel::Transfer,
        _ if !by.is_empty() && by != who => ClaimLabel::OtherMaker,
        Phase::Paid => ClaimLabel::Paid,
        Phase::Offered => ClaimLabel::Offered,
        Phase::Open => ClaimLabel::Open,
        Phase::Disputed => ClaimLabel::Disputed,
        Phase::Refuted => ClaimLabel::Refuted,
        Phase::Lapsed => ClaimLabel::Lapsed,
        Phase::Cancelled => ClaimLabel::Cancelled,
        Phase::Ignored => ClaimLabel::Ignored,
        Phase::Funding => ClaimLabel::Funding,
    }
}

#[derive(Default)]
pub(super) struct Earnings {
    pub(super) gross: u64,
    pub(super) earned: u64,
    pub(super) free: u64,
}

impl Earnings {
    pub(super) fn include(&mut self, other: Self) {
        self.gross += other.gross;
        self.free += other.free;
        self.earned += other.earned;
    }

    pub(super) fn record(&mut self, claim: Option<deals::ClaimView<'_>>, who: &str) -> ClaimLabel {
        let Some(c) = claim else { return ClaimLabel::Missing };
        let label = claim_label(c.phase, c.by, who);
        if label == ClaimLabel::Paid {
            let net = c.payout().unwrap();
            self.gross += c.amount;
            self.earned += net.earned;
            self.free += net.free;
            if net.sum() == 0 {
                return ClaimLabel::ZeroNet;
            }
        }
        label
    }

    pub(super) const COLUMNS: [&'static str; 7] = ["gross", "fee", "net", "free", "earned", "cost", "margin"];

    pub(super) fn amounts(&self, cost: i64) -> [Value; 7] {
        let Self { gross, earned, free } = *self;
        let net = earned + free;
        [
            gross.into(),
            (gross - net).into(),
            net.into(),
            free.into(),
            earned.into(),
            cost.into(),
            (earned as i64 - cost).into(),
        ]
    }

    pub(super) fn row(&self, cost: i64, fields: [Value; 2]) -> Value {
        let mut row = Vec::with_capacity(Self::COLUMNS.len() + fields.len());
        row.extend(self.amounts(cost));
        row.extend(fields);
        Value::Array(row)
    }

    pub(super) fn totals(&self, who: &str, day: u64, cost: i64) -> Value {
        let mut result = json!({"who":who,"day":day});
        for (key, value) in Self::COLUMNS.into_iter().zip(self.amounts(cost)) {
            result[key] = value;
        }
        result
    }
}

pub(super) fn receipt_ranges(ranges: &[Value]) -> bool {
    if disjoint_ranges(ranges.iter()) {
        return true;
    }
    let mut prefixes = Vec::with_capacity(ranges.len());
    for range in ranges {
        let Some((prefix, _, JobNumbers::Range(_))) = job_range(range) else { return false };
        prefixes.push(prefix);
    }
    prefixes.sort_unstable();
    prefixes.windows(2).all(|pair| !pair[1].starts_with(pair[0]))
}

pub(super) fn batch_earnings(
    ledger: &deals::Ledger,
    who: &str,
    ids: &Value,
    mut batches: Vec<Value>,
    summary: bool,
) -> Result<Value, String> {
    let ranges = ids.get("ranges").and_then(Value::as_array);
    let (prefix, mut jobs) = if let Some(ranges) = ranges {
        if ranges.len() != batches.len()
            || ranges.is_empty()
            || ranges.len() > 256
            || !receipt_ranges(ranges)
            || ranges.iter().zip(&batches).any(|(r, b)| r["count"] != b["count"])
            || ranges.iter().map(|r| r["count"].as_u64().unwrap()).sum::<u64>() > 32768
        {
            return Err("Expected disjoint ranges with matching batch counts, up to 32768 IDs".into());
        }
        compact_jobs(&ranges[0]).unwrap()
    } else {
        drop(distinct_job_ids(ids)?);
        compact_jobs(ids).unwrap_or_else(|| {
            let values = ids.as_array().unwrap();
            ("", JobIds::Borrowed(Box::new(values.iter().filter_map(Value::as_str))))
        })
    };
    let mut buffer = prefix.to_owned();
    let mut read = ledger.claim_views();
    for (i, batch) in batches.iter_mut().enumerate() {
        if let Some(ranges) = ranges
            && i > 0
        {
            jobs = compact_jobs(&ranges[i]).unwrap().1;
        }
        let count = batch["count"].as_u64().unwrap() as usize;
        let cost = batch["cost"].as_i64().unwrap();
        *batch = Value::Null;
        let mut amounts = Earnings::default();
        let mut received = 0;
        let labels = std::iter::from_fn(|| {
            let id = jobs.next()?;
            received += 1;
            Some(amounts.record(read(lookup_id(&mut buffer, prefix, id)), who))
        });
        let fields = receipt_values(summary, labels.take(count));
        if received != count {
            return Err("Batch counts exceed the number of IDs".into());
        }
        *batch = amounts.row(cost, fields);
    }
    if jobs.next().is_some() {
        return Err("Batch counts do not cover all IDs".into());
    }
    Ok(earnings_rows(who, ledger.day, batches, summary))
}

pub(super) fn earnings_rows(who: &str, day: u64, batches: Vec<Value>, summary: bool) -> Value {
    let columns: Vec<_> = Earnings::COLUMNS.into_iter().chain(receipt_columns(summary)).collect();
    let mut reply = json!({"who":who,"day":day,"columns":columns});
    reply["rows"] = Value::Array(batches);
    reply
}

pub(super) fn earnings(
    ledger: &deals::Ledger,
    who: &str,
    jobs: Jobs<'_>,
    cost: i64,
    summary: bool,
) -> Result<Value, String> {
    let mut amounts = Earnings::default();
    let mut read = ledger.claim_views();
    let mut status = |id: &str| amounts.record(read(id), who);
    let mut result = json!({});
    match jobs {
        Jobs::Published(events) => {
            receipt_labels(&mut result, summary, published_ids(events).map(status));
        }
        Jobs::Input(value) => {
            let (prefix, mut distinct) = distinct_job_ids(value)?;
            let mut buffer = prefix.to_owned();
            if summary || value.get("first").is_some() {
                receipt_labels(
                    &mut result,
                    summary,
                    std::iter::from_fn(move || distinct.next().map(|id| status(lookup_id(&mut buffer, prefix, id)))),
                );
            } else {
                drop(distinct);
                if let Some((_, text)) = compact_ids(value) {
                    let labels = text.split(' ').map(|id| status(lookup_id(&mut buffer, prefix, id)));
                    receipt_labels(&mut result, false, labels);
                } else {
                    let mut groups = std::collections::BTreeMap::<&str, Vec<&str>>::new();
                    for id in value.as_array().unwrap().iter().filter_map(Value::as_str) {
                        groups.entry(status(id).name()).or_default().push(id);
                    }
                    result["ids_by_status"] = json!(groups);
                }
            }
        }
    }
    let mut totals = amounts.totals(who, ledger.day, cost);
    totals.as_object_mut().unwrap().append(result.as_object_mut().unwrap());
    Ok(totals)
}
