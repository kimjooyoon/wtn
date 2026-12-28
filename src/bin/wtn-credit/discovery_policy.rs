use super::{MAX_SLOTS, fee};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Outcome {
    Hold,
    Prior,
    Limit,
    Discover,
}

#[derive(Clone, Copy, Default, serde::Serialize)]
pub(super) struct Origin {
    pub need: u64,
    pub event: u64,
    pub author: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Finding {
    pub origin: Origin,
    pub witness: u64,
    pub ticket: u64,
    pub first: u64,
    pub cleared: bool,
    pub distinct: bool,
    pub valid: bool,
    pub gap: bool,
    pub changed: bool,
    pub withdrawn: bool,
    pub disputed: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Budget {
    pub funder: u64,
    pub unit: u64,
    pub cap: u64,
    pub per_operator: usize,
    pub reserve: u64,
}

pub(super) struct History {
    rows: [Origin; MAX_SLOTS],
    len: usize,
    spent: u64,
}

impl History {
    pub fn new() -> Self {
        Self { rows: [Origin::default(); MAX_SLOTS], len: 0, spent: 0 }
    }

    pub fn spent(&self) -> u64 {
        self.spent
    }

    fn prior(&self, key: Origin) -> bool {
        self.rows[..self.len].iter().any(|r| r.need == key.need || r.event == key.event)
    }

    pub fn retain(&mut self, key: Origin, gross: u64) -> Option<()> {
        if self.len == MAX_SLOTS || key.need == 0 || key.event == 0 || key.author == 0 || self.prior(key) {
            return None;
        }
        self.spent = self.spent.checked_add(gross)?;
        self.rows[self.len] = key;
        self.len += 1;
        Some(())
    }

    pub fn decide(&self, fact: Finding, policy: Budget) -> Outcome {
        let key = fact.origin;
        let parties = [policy.funder, key.author, fact.witness];
        if parties.contains(&0)
            || key.author == fact.witness
            || policy.funder == key.author
            || policy.funder == fact.witness
            || key.need == 0
            || key.event == 0
            || fact.ticket == 0
            || fact.first != fact.ticket
            || !fact.cleared
            || !fact.distinct
            || !fact.valid
            || !fact.gap
            || !fact.changed
            || fact.withdrawn
            || fact.disputed
            || policy.unit > 1_000_000_000
            || policy.unit <= fee(policy.unit)
        {
            return Outcome::Hold;
        }
        if self.prior(key) {
            return Outcome::Prior;
        }
        if self.len == MAX_SLOTS
            || self.spent.checked_add(policy.unit).is_none_or(|n| n > policy.cap || n > policy.reserve)
            || self.rows[..self.len].iter().filter(|r| r.author == key.author).count() >= policy.per_operator
        {
            return Outcome::Limit;
        }
        Outcome::Discover
    }
}
