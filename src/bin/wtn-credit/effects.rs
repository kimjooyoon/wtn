use super::{Ledger, Place, Scratch, Store, store};
use deals::{Phase, fee, hash};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;

#[path = "discovery.rs"]
pub(super) mod discovery;
#[path = "probe.rs"]
mod probe;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
#[path = "witness.rs"]
mod witness;

const MAX_BYTES: u64 = 2 << 20;
const MAX_SLOTS: usize = 64;

struct Scheme {
    funder: String,
    reserve: String,
    gross: u64,
    limit: u64,
    probes: Vec<String>,
    slots: BTreeMap<u16, [u8; 32]>,
}

#[cfg_attr(test, derive(Clone))]
struct Attestation {
    jobs: String,
    opening: String,
    opening_bytes: usize,
    scheme: String,
    operators: BTreeMap<String, u64>,
    cleared: BTreeSet<String>,
}

struct Award {
    owner: String,
    receipt: String,
}

struct Plan {
    payments: Vec<Award>,
}

struct Pending {
    payment: String,
    revision: String,
    receipt: String,
    owner: String,
}

#[derive(PartialEq, Debug)]
enum Decision {
    Held,
    Prior,
    Recorded,
    Reload,
}

impl Scheme {
    fn pin(&self) -> Option<String> {
        let encoded = serde_json::to_vec(&(
            "wtn.effects.1",
            &self.funder,
            &self.reserve,
            self.gross,
            self.limit,
            &self.probes,
            &self.slots,
        ))
        .ok()?;
        Some(hash(&encoded))
    }

    fn valid(&self, host: &Attestation) -> Option<()> {
        let size = self.probes.len();
        let names = [&self.funder, &self.reserve];
        let handles: BTreeSet<_> = self.slots.values().collect();
        if !(2..=16).contains(&size)
            || self.probes.iter().any(|s| s.len() > 512)
            || !self.probes.windows(2).all(|w| w[0] < w[1])
            || !(1..=MAX_SLOTS).contains(&self.slots.len())
            || self.slots.len() != handles.len()
            || self.slots.values().any(|h| *h == [0; 32])
            || self.slots.keys().any(|&m| m == 0 || u32::from(m) >= (1u32 << size) - 1)
            || self.gross > 1_000_000_000
            || self.gross <= fee(self.gross)
            || self.limit < self.gross
            || self.reserve == self.funder
            || names.iter().any(|n| !lines::events::new_name(n, lines::events::NAME))
            || host.operator(&self.funder)? != host.operator(&self.reserve)?
            || self.pin()? != host.scheme
        {
            return None;
        }
        Some(())
    }
}

impl Attestation {
    fn operator(&self, name: &str) -> Option<u64> {
        self.operators.get(name).copied().filter(|&i| i != 0)
    }
}

struct Book<'a> {
    path: &'a Path,
    log: Store<Ledger>,
}

impl<'a> Book<'a> {
    fn open(path: &'a Path, private: &Path) -> Option<Self> {
        let log = store(path, &private.join("unused")).ok()?.with_cache(private.join("cache")).with_sync();
        Some(Self { path, log })
    }

    fn snapshot_at(&mut self, required: Option<&str>) -> Option<(&Ledger, String, String)> {
        let mut bytes = String::new();
        fs::File::open(self.path).ok()?.take(MAX_BYTES + 1).read_to_string(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_BYTES || !bytes.ends_with('\n') {
            return None;
        }
        let digest = hash(bytes.as_bytes());
        if required.is_some_and(|r| r != digest) {
            return None;
        }
        let (ledger, revision) = self.log.read_versioned().ok()?;
        (digest == revision).then_some((ledger, revision, bytes))
    }

    fn snapshot(&mut self) -> Option<(&Ledger, String, String)> {
        self.snapshot_at(None)
    }
}

fn given(ledger: &Ledger, id: &str, from: &str, to: &str, amount: u64) -> bool {
    ledger
        .find(id)
        .is_some_and(|row| row.phase == Phase::Given && &*row.payer == from && &*row.by == to && row.amount == amount)
}

impl Scheme {
    fn certify(&self, jobs: &mut Book<'_>, authority: Option<&Attestation>) -> Option<Plan> {
        let host = authority?;
        self.valid(host)?;
        let (ledger, _, bytes) = jobs.snapshot_at(Some(&host.jobs))?;
        witness::derive(self, host, ledger, &bytes)
    }

    fn funded<'a>(&self, ledger: &Ledger, bytes: &'a str, host: &Attestation) -> Option<(&'a str, u64)> {
        let (prefix, tail) = bytes.split_at_checked(host.opening_bytes)?;
        if !prefix.ends_with('\n') || host.opening != hash(prefix.as_bytes()) {
            return None;
        }
        let release = prefix.lines().next_back()?;
        let mut fields = [""; 8];
        let funding = lines::events::words_in(&deals::EVENTS, release, &mut fields).ok()?;
        let ["pay", from, to, amount, id] = &*funding else { return None };
        let amount = amount.parse::<u64>().ok()?;
        let net = amount.checked_sub(fee(amount))?;
        if *from != self.funder || *to != self.reserve || !given(ledger, id, from, to, amount) || self.limit > net {
            return None;
        }
        Some((tail, net))
    }

    fn next(&self, plan: &Plan, host: &Attestation, bank: &mut Book<'_>) -> Option<Result<Pending, Decision>> {
        let (ledger, revision, bytes) = bank.snapshot()?;
        let (tail, net) = self.funded(ledger, &bytes, host)?;
        let to = self.reserve.as_str();
        let mut paid = 0u64;
        let mut awards = plan.payments.iter();
        for line in tail.split_inclusive('\n') {
            let award = awards.next()?;
            if line != self.payment(award) || !given(ledger, &award.receipt, to, &award.owner, self.gross) {
                return None;
            }
            paid = paid.checked_add(self.gross)?;
        }
        let balance = ledger.purse(&Place::Person(to.to_string().into()));
        if balance.free != 0 || balance.earned != net.checked_sub(paid)? || paid > self.limit {
            return None;
        }
        let Some(award) = awards.next() else {
            return Some(Err(if paid == 0 { Decision::Held } else { Decision::Prior }));
        };
        if paid.checked_add(self.gross)? > self.limit
            || self.gross > balance.earned
            || ledger.find(&award.receipt).is_some()
        {
            return None;
        }
        Some(Ok(Pending {
            payment: self.payment(award),
            revision,
            receipt: award.receipt.clone(),
            owner: award.owner.clone(),
        }))
    }

    fn payment(&self, award: &Award) -> String {
        format!("pay {} {} {} {}\n", self.reserve, award.owner, self.gross, award.receipt)
    }

    fn commit(&self, bank: &mut Book<'_>, pending: Pending) -> Decision {
        let added = bank.log.add_at_with(&pending.payment, &pending.revision, |ledger| {
            given(ledger, &pending.receipt, &self.reserve, &pending.owner, self.gross)
        });
        match added {
            Ok((_, true)) => Decision::Recorded,
            _ => Decision::Reload,
        }
    }

    fn settle(&self, jobs: &mut Book<'_>, bank: &mut Book<'_>, authority: Option<&Attestation>) -> Decision {
        let Ok(usage) = fs::File::open(jobs.path) else { return Decision::Held };
        if usage.try_lock_shared().is_err() {
            return Decision::Reload;
        }
        let Some(plan) = self.certify(jobs, authority) else { return Decision::Held };
        let Some(host) = authority else { return Decision::Held };
        match self.next(&plan, host, bank) {
            Some(Ok(pending)) => self.commit(bank, pending),
            Some(Err(result)) => result,
            None => Decision::Held,
        }
    }
}

pub(super) fn isolated() -> Option<Value> {
    let fixture = probe::Fixture::new()?;
    let (mut jobs, mut bank) = fixture.open()?;
    let scheme = &fixture.scheme;
    if scheme.settle(&mut jobs, &mut bank, Some(&fixture.host)) != Decision::Recorded {
        return None;
    }
    drop((jobs, bank));
    let (mut jobs, mut bank) = fixture.open()?;
    let before = bank.snapshot()?.1;
    if scheme.settle(&mut jobs, &mut bank, Some(&fixture.host)) != Decision::Prior || bank.snapshot()?.1 != before {
        return None;
    }
    Some(json!({"synthetic":true, "active":false, "recorded":1, "replay":0}))
}
