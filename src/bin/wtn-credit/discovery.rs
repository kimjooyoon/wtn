use super::{
    Attestation, Award, BTreeMap, BTreeSet, Book, Decision, MAX_BYTES, MAX_SLOTS, Pending, Place, Scheme, Scratch,
    Store, Value, fee, fs, given, hash, json,
};
use std::path::PathBuf;
use std::sync::Arc;

#[path = "review.rs"]
mod review;

#[path = "readback.rs"]
pub(crate) mod readback;

#[path = "discovery_policy.rs"]
mod policy;
use policy::{Budget, Finding, History, Origin, Outcome};

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;

#[derive(Clone, serde::Serialize)]
struct Ticket {
    origin: Origin,
    author: String,
    gross: u64,
    statement: String,
    position: u64,
}

struct Policy {
    pool: Scheme,
    per_operator: usize,
    registry: BTreeMap<[u8; 32], Ticket>,
    legacy: BTreeMap<String, Origin>,
}

struct Inspection<'a> {
    _market: fs::File,
    bank: Book<'a>,
    revision: String,
    outcome: Outcome,
}

#[cfg_attr(test, derive(Clone))]
struct Review {
    host: Attestation,
    findings: BTreeMap<[u8; 32], ReviewRow>,
}

#[cfg_attr(test, derive(Clone))]
struct ReviewRow {
    first: u64,
    independent: String,
    distinct: bool,
    valid: bool,
    gap: bool,
    before: u64,
    after: u64,
    disputed: bool,
}

fn receipt(slot: &[u8; 32]) -> String {
    format!("n-{}", lines::to_hex(slot))
}

impl Policy {
    fn pin(&self) -> Option<String> {
        let rows = self.registry.iter().collect::<Vec<_>>();
        let terms = ("wtn.discovery.1", self.pool.pin()?, self.per_operator, rows, &self.legacy);
        Some(hash(&serde_json::to_vec(&terms).ok()?))
    }

    fn validate(&self, host: &Attestation) -> Option<u64> {
        let pool = &self.pool;
        let funder = host.operator(&pool.funder)?;
        if pool.funder == pool.reserve
            || host.operator(&pool.reserve)? != funder
            || !pool.probes.is_empty()
            || !pool.slots.is_empty()
            || !(1..=MAX_SLOTS).contains(&self.per_operator)
            || !(1..=MAX_SLOTS).contains(&self.registry.len())
            || self.legacy.len() > MAX_SLOTS
            || self.pin()? != host.scheme
        {
            return None;
        }
        let mut positions = BTreeSet::new();
        let mut names = BTreeSet::new();
        for (slot, row) in &self.registry {
            if *slot == [0; 32]
                || row.origin.author != host.operator(&row.author)?
                || row.origin.author == funder
                || row.position == 0
                || !positions.insert(row.position)
                || !names.insert(&row.statement)
                || !lines::events::new_name(&row.author, lines::events::NAME)
                || row.gross > 1_000_000_000
                || row.gross <= fee(row.gross)
            {
                return None;
            }
        }
        Some(funder)
    }

    fn history(&self, bank: &mut Book<'_>, host: &Attestation) -> Option<(History, String, u64)> {
        let (ledger, revision, bytes) = bank.snapshot()?;
        let (tail, net) = self.pool.funded(ledger, &bytes, host)?;
        let mut prior = History::new();
        let mut prefix = bytes[..host.opening_bytes].split_terminator('\n');
        let funding = prefix.next_back()?;
        let label = funding.rsplit_once(' ')?.1;
        if label.starts_with("n-") || label.starts_with("demand-") {
            return None;
        }
        let mut imported = 0;
        let mut fields = [""; 8];
        for line in prefix {
            let args = lines::events::words_in(&deals::EVENTS, line, &mut fields).ok()?;
            match &*args {
                ["deposit", _, _] => {}
                ["pay", sponsor, owner, n, key] => {
                    let tag = key.strip_prefix("demand-")?;
                    if !super::super::is_hex(tag, 32) {
                        return None;
                    }
                    let origin = *self.legacy.get(*key)?;
                    let gross = n.parse().ok()?;
                    if host.operator(owner)? != origin.author
                        || host.operator(sponsor)? == origin.author
                        || gross <= fee(gross)
                        || !given(ledger, key, sponsor, owner, gross)
                    {
                        return None;
                    }
                    prior.retain(origin, 0)?;
                    imported += 1;
                }
                _ => return None,
            }
        }
        if imported != self.legacy.len() {
            return None;
        }
        for line in tail.split_terminator('\n') {
            let key = line.rsplit_once(' ')?.1;
            let tag = key.strip_prefix("n-")?;
            if tag.len() != 64 || !tag.is_ascii() {
                return None;
            }
            let mut slot = [0; 32];
            for (i, byte) in slot.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&tag[i * 2..i * 2 + 2], 16).ok()?;
            }
            let grant = self.registry.get(&slot)?;
            if key != receipt(&slot)
                || line != format!("pay {} {} {} {key}", self.pool.reserve, grant.author, grant.gross)
                || !given(ledger, key, &self.pool.reserve, &grant.author, grant.gross)
            {
                return None;
            }
            prior.retain(grant.origin, grant.gross)?;
        }
        let balance = ledger.purse(&Place::Person(self.pool.reserve.clone().into()));
        (balance.free == 0 && balance.earned == net.checked_sub(prior.spent())?).then_some((prior, revision, net))
    }

    fn inspect<'a>(&self, slot: [u8; 32], scope: &'a Books, review: &Review) -> Option<Inspection<'a>> {
        let host = &review.host;
        let funder = self.validate(host)?;
        let row = self.registry.get(&slot)?;
        let proof = review.findings.get(&slot)?;
        let witness = host.operator(&proof.independent)?;
        let guard = fs::File::open(&scope.market).ok()?;
        guard.try_lock_shared().ok()?;
        if guard.metadata().ok()?.len() > MAX_BYTES {
            return None;
        }
        let dir = &scope.temp.0;
        let mut reports = Store::<needs::Document>::with_keys(scope.market.to_str()?, dir.join("unused"))
            .with_cache(dir.join("reports"));
        let (doc, revision) = reports.read_versioned().ok()?;
        if revision != host.jobs {
            return None;
        }
        let withdrawn = doc.get(&row.statement, |s, at| {
            (matches!(s.kind, "complaint" | "need")
                && s.by == row.author
                && !s.text.trim().is_empty()
                && at.checked_add(1) == Some(row.position))
            .then_some(s.retracted)
        })??;
        let finding = Finding {
            origin: row.origin,
            witness,
            first: proof.first,
            ticket: row.position,
            cleared: host.cleared.contains(&row.statement),
            distinct: proof.distinct,
            valid: proof.valid,
            gap: proof.gap,
            changed: proof.before != proof.after,
            withdrawn,
            disputed: proof.disputed,
        };
        let mut bank = Book::open(&scope.bank, dir)?;
        let (prior, revision, reserve) = self.history(&mut bank, host)?;
        let policy =
            Budget { funder, unit: self.pool.gross, cap: self.pool.limit, per_operator: self.per_operator, reserve };
        let outcome = prior.decide(finding, policy);
        Some(Inspection { _market: guard, bank, revision, outcome })
    }

    fn attempt(&self, slot: [u8; 32], scope: &Books, handle: &review::Handle) -> Option<Outcome> {
        let approved = scope.reviews.read(slot, handle)?;
        let Inspection { _market, mut bank, revision, outcome } = self.inspect(slot, scope, approved.evidence())?;
        if outcome != Outcome::Discover {
            return Some(outcome);
        }
        let row = self.registry.get(&slot)?;
        if row.gross != self.pool.gross {
            return None;
        }
        let award = Award { owner: row.author.clone(), receipt: receipt(&slot) };
        let pending =
            Pending { payment: self.pool.payment(&award), revision, receipt: award.receipt, owner: award.owner };
        match self.pool.commit(&mut bank, pending) {
            Decision::Recorded => Some(Outcome::Discover),
            _ => None,
        }
    }

    fn assess(&self, slot: [u8; 32], scope: &Books, authority: Option<&review::Handle>) -> Outcome {
        authority.and_then(|handle| self.attempt(slot, scope, handle)).unwrap_or(Outcome::Hold)
    }
}

struct Books {
    reviews: review::Current,
    temp: Scratch,
    market: PathBuf,
    bank: PathBuf,
}

fn sample() -> Option<(Books, Policy, Review)> {
    let temp = Scratch::new().ok()?;
    let market = temp.0.join("private.needs");
    let bank = temp.0.join("reserve.deals");
    let opening = "deposit treasury 300\npay treasury reserve 300 fund\n";
    let record = "complaint a by origin \"fixture\"\n";
    fs::write(&market, record).ok()?;
    fs::write(&bank, opening).ok()?;
    let ticket = Ticket {
        origin: Origin { need: 1, event: 2, author: 2 },
        author: "origin".into(),
        gross: 100,
        statement: "a".into(),
        position: 1,
    };
    let policy = Policy {
        pool: Scheme {
            funder: "treasury".into(),
            reserve: "reserve".into(),
            gross: 100,
            limit: 200,
            probes: vec![],
            slots: BTreeMap::new(),
        },
        per_operator: 2,
        registry: BTreeMap::from([([9; 32], ticket)]),
        legacy: BTreeMap::new(),
    };
    let row = ReviewRow {
        first: 1,
        independent: "source".into(),
        distinct: true,
        valid: true,
        gap: true,
        before: 1,
        after: 2,
        disputed: false,
    };
    let host = Attestation {
        jobs: hash(record.as_bytes()),
        opening: hash(opening.as_bytes()),
        opening_bytes: opening.len(),
        scheme: policy.pin()?,
        operators: [("treasury", 1), ("reserve", 1), ("origin", 2), ("source", 3)]
            .into_iter()
            .map(|(name, id)| (name.into(), id))
            .collect(),
        cleared: ["a".into()].into(),
    };
    let books = Books { temp, market, bank, reviews: review::Current::default() };
    Some((books, policy, Review { host, findings: BTreeMap::from([([9; 32], row)]) }))
}

pub(crate) fn isolated() -> Option<Value> {
    let (scope, policy, proof) = sample()?;
    let slot = [9; 32];
    let proof = Arc::new(proof);
    let first = scope.reviews.admit(slot, proof.clone())?;
    let opened = scope.reviews.reopen(slot, &first)?;
    if [&first, &opened].into_iter().any(|h| policy.assess(slot, &scope, Some(h)) != Outcome::Hold) {
        return None;
    }
    let current = scope.reviews.confirm(slot, &opened, proof)?;
    if policy.assess(slot, &scope, Some(&first)) != Outcome::Hold {
        return None;
    }
    let step = || policy.assess(slot, &scope, Some(&current));
    if step() != Outcome::Discover {
        return None;
    }
    let prior = fs::read(&scope.bank).ok()?;
    if step() != Outcome::Prior || fs::read(&scope.bank).ok()? != prior {
        return None;
    }
    Some(json!({"synthetic":true,"active":false,"discovery":1,"execution":0,"replay":0}))
}
