use super::{BTreeMap, MAX_SLOTS, Review};
use std::sync::{Arc, RwLock, RwLockReadGuard};

#[path = "review_rule.rs"]
pub(super) mod rule;
use rule::{Action, step};

type Slot = [u8; 32];

#[derive(Default)]
pub(super) struct Current(RwLock<BTreeMap<Slot, Entry>>);

struct Entry {
    revision: u64,
    identity: Arc<()>,
    proof: Arc<Review>,
    history_bound: bool,
}

pub(super) struct Handle {
    slot: Slot,
    revision: u64,
    identity: Arc<()>,
}

pub(super) struct Approved<'a> {
    slot: Slot,
    guard: RwLockReadGuard<'a, BTreeMap<Slot, Entry>>,
}

pub(super) struct View {
    slot: Slot,
    revision: u64,
    identity: Arc<()>,
    pub(super) proof: Arc<Review>,
}

impl View {
    pub(super) fn bind_history(&self, source: &Current) -> Option<()> {
        let mut guard = source.0.try_write().ok()?;
        let entry = guard.get_mut(&self.slot)?;
        if entry.history_bound
            || entry.revision != self.revision
            || !Arc::ptr_eq(&entry.identity, &self.identity)
            || !Arc::ptr_eq(&entry.proof, &self.proof)
        {
            return None;
        }
        entry.history_bound = true;
        Some(())
    }

    pub(super) fn same_book(&self, other: &Self) -> bool {
        self.slot == other.slot && Arc::ptr_eq(&self.identity, &other.identity)
    }

    pub(super) fn binding(&self) -> (Slot, u64) {
        (self.slot, self.revision)
    }

    pub(super) fn observe(&self, source: &Current) -> Option<(u64, u64, &'static str)> {
        let guard = source.0.try_read().ok()?;
        let entry = guard.get(&self.slot)?;
        if !Arc::ptr_eq(&entry.identity, &self.identity) || entry.revision < self.revision {
            return None;
        }
        let state = if entry.revision == self.revision {
            "same"
        } else if entry.revision & 1 == 0 {
            "pending"
        } else {
            "superseded"
        };
        Some((self.revision, entry.revision, state))
    }
}

impl Approved<'_> {
    pub(super) fn view(&self) -> View {
        let entry = &self.guard[&self.slot];
        View { slot: self.slot, revision: entry.revision, identity: entry.identity.clone(), proof: entry.proof.clone() }
    }

    pub(super) fn evidence(&self) -> &Review {
        &self.guard[&self.slot].proof
    }
}

impl Entry {
    fn handle(&self, slot: Slot) -> Handle {
        Handle { slot, revision: self.revision, identity: self.identity.clone() }
    }

    fn next(&self, slot: Slot, expected: &Handle, action: Action) -> Option<u64> {
        let bound = expected.slot == slot && Arc::ptr_eq(&self.identity, &expected.identity);
        step(self.revision, expected.revision, bound, action)
    }
}

impl Current {
    pub(super) fn admit(&self, slot: Slot, proof: Arc<Review>) -> Option<Handle> {
        let mut entries = self.0.try_write().ok()?;
        if slot == [0; 32] || entries.len() >= MAX_SLOTS || entries.contains_key(&slot) {
            return None;
        }
        proof.findings.get(&slot)?;
        let entry = Entry { revision: 1, identity: Arc::new(()), proof, history_bound: false };
        let handle = entry.handle(slot);
        entries.insert(slot, entry);
        Some(handle)
    }

    pub(super) fn reopen(&self, slot: Slot, expected: &Handle) -> Option<Handle> {
        let mut entries = self.0.try_write().ok()?;
        let entry = entries.get_mut(&slot)?;
        entry.revision = entry.next(slot, expected, Action::Reopen)?;
        Some(entry.handle(slot))
    }

    pub(super) fn confirm(&self, slot: Slot, expected: &Handle, proof: Arc<Review>) -> Option<Handle> {
        let mut entries = self.0.try_write().ok()?;
        let entry = entries.get_mut(&slot)?;
        let revision = entry.next(slot, expected, Action::Confirm)?;
        let original = &entry.proof.host;
        let host = &proof.host;
        let row = proof.findings.get(&slot)?;
        let prior = entry.proof.findings.get(&slot)?;
        if host.jobs != original.jobs
            || host.scheme != original.scheme
            || host.opening != original.opening
            || host.opening_bytes != original.opening_bytes
            || host.operators != original.operators
            || row.first != prior.first
            || row.independent != prior.independent
            || row.disputed
        {
            return None;
        }
        entry.proof = proof;
        entry.revision = revision;
        Some(entry.handle(slot))
    }

    pub(super) fn read(&self, slot: Slot, expected: &Handle) -> Option<Approved<'_>> {
        let guard = self.0.try_read().ok()?;
        guard.get(&slot)?.next(slot, expected, Action::Read)?;
        Some(Approved { guard, slot })
    }
}
