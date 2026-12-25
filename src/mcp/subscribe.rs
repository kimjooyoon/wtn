use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

pub(super) const LONGEST: u64 = 60_000;
pub(super) const TARGETS: usize = 64;
const GROUPS: usize = 4096;
const REPEATS: u8 = 3;
const PAUSE: Duration = Duration::from_millis(1000);

type Totals = BTreeMap<lines::Name, (usize, i64)>;

#[derive(Default)]
pub(super) struct Subscription {
    pub(super) demand: Option<(String, u64, deals::DemandMarker)>,
    kept: Option<Kept>,
    request: String,
    repeats: u8,
}

struct Kept {
    token: String,
    terms: String,
    revision: String,
    marker: deals::DemandMarker,
    totals: Totals,
    met: BTreeSet<lines::Name>,
}

struct Terms<'a> {
    who: &'a str,
    least: i64,
    cost: i64,
    proofs: Option<BTreeSet<&'a str>>,
}

impl Terms<'_> {
    fn wants(&self, proof: &str) -> bool {
        self.proofs.as_ref().is_none_or(|p| p.contains(proof))
    }

    fn scan(&self, ledger: &deals::Ledger) -> Result<Totals, String> {
        let mut totals = Totals::new();
        for c in ledger.demand_views(self.who).1 {
            rescan::visited();
            if c.payer == self.who || !self.wants(c.proof) {
                continue;
            }
            if !totals.contains_key(c.proof) {
                if !ledger.has_text_rules(c.proof) {
                    continue;
                }
                if totals.len() == GROUPS {
                    return Err("Too many groups. Pass proofs.".into());
                }
                totals.insert(c.proof.into(), (0, 0));
            }
            let group = totals.get_mut(c.proof).unwrap();
            group.0 += 1;
            group.1 += c.reward.split_fee().1.earned as i64;
        }
        Ok(totals)
    }

    fn update(&self, ledger: &deals::Ledger, old: &Kept, marker: &deals::DemandMarker) -> Option<Totals> {
        let (_, changes) = ledger.demand_totals_since(&old.marker, marker)?;
        let mut totals = old.totals.clone();
        for (c, n) in changes.filter(|(c, _)| self.wants(&c.proof) && ledger.has_text_rules(&c.proof)) {
            let group = totals.entry(c.proof.clone()).or_default();
            let sign = if c.added { 1 } else { -1 };
            group.0 = group.0.checked_add_signed(sign * n as isize)?;
            group.1 += sign as i64 * i64::from(n) * c.reward.split_fee().1.earned as i64;
        }
        totals.retain(|_, group| group.0 != 0);
        (totals.len() <= GROUPS).then_some(totals)
    }
}

/// The news since the last answer, or None. Nothing is kept on an error.
fn news(
    m: &mut Market,
    terms: &Terms<'_>,
    key: &str,
    since: Option<&str>,
    slot: Option<u8>,
    kept: &mut Option<Kept>,
) -> Result<Option<Value>, String> {
    let (ledger, revision) = m.deals.read_versioned()?;
    let old = match since {
        None => None,
        Some(token) => Some(
            kept.as_mut()
                .filter(|s| s.token == token && s.terms == key)
                .ok_or("subscription_expired: repeat with since=start")?,
        ),
    };
    if old.as_ref().is_some_and(|s| s.revision == revision) {
        return Ok(None);
    }
    let marker = ledger.demand_marker(terms.who);
    let totals = match old.as_ref().and_then(|s| terms.update(ledger, s, &marker)) {
        Some(totals) => totals,
        None => terms.scan(ledger)?,
    };
    let margin = |proof: &lines::Name| totals.get(proof).map(|g| g.1 - terms.cost);
    let met: BTreeSet<_> = totals.keys().filter(|p| margin(p) >= Some(terms.least)).cloned().collect();
    let none = BTreeSet::new();
    let before = old.as_ref().map_or(&none, |s| &s.met);
    let changes: Vec<_> = met
        .symmetric_difference(before)
        .map(|proof| match margin(proof) {
            None => json!({"proof":proof.as_str(),"reason":"gone"}),
            Some(margin) if met.contains(proof) => {
                json!({"proof":proof.as_str(),"reason":"enter","margin":margin,"rules":ledger.rules(proof)})
            }
            Some(margin) => json!({"proof":proof.as_str(),"reason":"leave","margin":margin}),
        })
        .collect();
    if let Some(old) = old
        && changes.is_empty()
    {
        (old.revision, old.marker, old.totals) = (revision, marker, totals);
        return Ok(None);
    }
    let token = deals::hash(&serde_json::to_vec(&("subscribe-v1", slot, key, &revision)).unwrap());
    let page = json!({"revision":revision,"poll":token,"changes":changes});
    if json_bytes(&page) > LIMIT / 2 {
        return Err("Too many changes. Pass proofs or raise min_margin.".into());
    }
    *kept = Some(Kept { token, terms: key.to_owned(), revision, marker, totals, met });
    Ok(Some(page))
}

pub(super) fn subscribe(
    m: &mut Market,
    args: &Value,
    session: &mut Session,
    typed: bool,
    inbox: Option<&turns::Inbox>,
) -> Result<Value, String> {
    let interrupted = |pause| inbox.map_or_else(|| interrupted(pause), |inbox| inbox.comes(pause));
    let least = args["min_margin"].as_i64().unwrap_or(0);
    let proofs = args["proofs"].as_array().map(|p| p.iter().filter_map(Value::as_str).collect());
    let terms = Terms { who: args["who"].as_str().unwrap(), least, cost: args["cost"].as_i64().unwrap(), proofs };
    let key = json!([terms.who, terms.cost, least, terms.proofs]).to_string();
    let since = args["since"].as_str().filter(|s| *s != "start");
    let request = format!("{key} {since:?} {}", m.deals.read_versioned()?.1);
    let state = session.subscription.get_or_insert_default();
    if state.request != request {
        (state.request, state.repeats) = (request, 0);
    }
    state.repeats = state.repeats.saturating_add(1);
    let mut stuck = state.repeats >= REPEATS;
    let start = Instant::now();
    let asked = Duration::from_millis(args["wait_ms"].as_u64().unwrap_or(0));
    let rest = if stuck { asked.max(PAUSE) } else { asked };
    loop {
        let stamp = m.deals.stamp()?;
        let answer = news(m, &terms, &key, since, session.slot, &mut state.kept);
        if !std::mem::take(&mut stuck) && !matches!(answer, Ok(None)) {
            return answer.map(Option::unwrap);
        }
        while m.deals.stamp()? == stamp {
            let left = rest.saturating_sub(start.elapsed());
            if typed || left.is_zero() || interrupted(left.min(Duration::from_millis(10))) {
                return answer.map(|page| page.unwrap_or_else(|| json!({"unchanged":true})));
            }
        }
    }
}

/// Waits for the next request, so that it never has to wait for this one.
fn interrupted(pause: Duration) -> bool {
    has_input(pause.as_millis().max(1) as i32)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn has_input(wait_ms: i32) -> bool {
    let mut input = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
    unsafe { libc::poll(&mut input, 1, wait_ms) != 0 }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn has_input(wait_ms: i32) -> bool {
    std::thread::sleep(Duration::from_millis(wait_ms as u64));
    false
}
