use super::{review, *};
use std::io::Read;

#[cfg(test)]
#[path = "readback_tests.rs"]
mod tests;

type Slot = [u8; 32];

#[derive(Clone, Copy, Eq, PartialEq)]
enum Note {
    Fix,
    Retest,
    Dispute,
    Resolution,
}

struct Frozen {
    slot: Slot,
    view: review::View,
    rule: String,
    market: Box<[u8]>,
    before: String,
    payment: String,
    after_pin: String,
    evidence: String,
    amounts: [u64; 3],
}

struct Record {
    original: Frozen,
    links: Arc<Links>,
}

type Links = BTreeMap<u64, (u64, Note, u64)>;

struct Checkpoint {
    fix: u64,
    review: u64,
    covered: std::sync::Weak<Links>,
}

fn rule() -> &'static str {
    static RULE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    RULE.get_or_init(|| {
        let parts: [&[u8]; 7] = [
            include_bytes!("../../../Cargo.lock"),
            include_bytes!("effects.rs"),
            include_bytes!("discovery.rs"),
            include_bytes!("discovery_policy.rs"),
            include_bytes!("review.rs"),
            include_bytes!("review_rule.rs"),
            include_bytes!("readback.rs"),
        ];
        hash(parts.map(hash).concat().as_bytes())
    })
}

fn commitment(view: &review::View, slot: Slot) -> Option<String> {
    let (bound, revision) = view.binding();
    if bound != slot {
        return None;
    }
    let host = &view.proof.host;
    let row = view.proof.findings.get(&slot)?;
    let context = (&host.jobs, &host.opening, host.opening_bytes, &host.scheme, &host.operators, &host.cleared);
    let finding = (row.first, &row.independent, row.distinct, row.valid, row.gap, row.before, row.after, row.disputed);
    let bytes = serde_json::to_vec(&("wtn.readback.1", rule(), slot, revision, context, finding)).ok()?;
    Some(hash(&bytes))
}

fn balance(bank: &mut Book<'_>, revision: &str, owner: &str, reserve: &str) -> Option<[u64; 3]> {
    let (ledger, _, _) = bank.snapshot_at(Some(revision))?;
    let earned = |name: &str| ledger.purse(&Place::Person(name.to_owned().into())).earned;
    Some([earned(owner), ledger.purse(&Place::Fees).earned, earned(reserve)])
}

impl Frozen {
    fn capture(scope: &Books, p: &Policy, slot: Slot, handle: &review::Handle) -> Option<Self> {
        let approved = scope.reviews.read(slot, handle)?;
        let mut check = p.inspect(slot, scope, approved.evidence())?;
        let row = p.registry.get(&slot)?;
        if check.outcome != Outcome::Discover || row.gross != p.pool.gross {
            return None;
        }
        let mut raw = Vec::new();
        fs::File::open(&scope.market).ok()?.take(MAX_BYTES + 1).read_to_end(&mut raw).ok()?;
        if raw.len() as u64 > MAX_BYTES || hash(&raw) != approved.evidence().host.jobs {
            return None;
        }
        let (_, _, before) = check.bank.snapshot_at(Some(&check.revision))?;
        let award = Award { owner: row.author.clone(), receipt: receipt(&slot) };
        let payment = p.pool.payment(&award);
        if (before.len() + payment.len()) as u64 > MAX_BYTES {
            return None;
        }
        let cost = fee(row.gross);
        let view = approved.view();
        let evidence = commitment(&view, slot)?;
        let after_pin = hash(&[before.as_bytes(), payment.as_bytes()].concat());
        Some(Self {
            slot,
            view,
            rule: rule().to_owned(),
            market: raw.into_boxed_slice(),
            before,
            payment,
            after_pin,
            evidence,
            amounts: [row.gross, cost, row.gross.checked_sub(cost)?],
        })
    }

    fn finish(self, scope: &Books, p: &Policy) -> Option<Record> {
        if self.view.observe(&scope.reviews)?.2 != "same" {
            return None;
        }
        let mut bank = Book::open(&scope.bank, &scope.temp.0)?;
        bank.snapshot_at(Some(&self.after_pin))?;
        self.recheck(p)?;
        self.view.bind_history(&scope.reviews)?;
        Some(Record { original: self, links: Arc::default() })
    }

    fn recheck(&self, p: &Policy) -> Option<[u64; 3]> {
        if self.rule != rule()
            || self.view.proof.host.scheme != p.pin()?
            || commitment(&self.view, self.slot)? != self.evidence
            || hash(&self.market) != self.view.proof.host.jobs
            || hash(&[self.before.as_bytes(), self.payment.as_bytes()].concat()) != self.after_pin
        {
            return None;
        }
        let temp = Scratch::new().ok()?;
        let bank = temp.0.join("award.deals");
        let market = temp.0.join("report.needs");
        fs::write(&market, &self.market).ok()?;
        fs::write(&bank, &self.before).ok()?;
        let copy = Books { market, bank, temp, reviews: review::Current::default() };
        let row = p.registry.get(&self.slot)?;
        let owner = &row.author;
        let pool = &p.pool.reserve;
        let before = {
            let mut check = p.inspect(self.slot, &copy, &self.view.proof)?;
            if check.outcome != Outcome::Discover || row.gross != p.pool.gross {
                return None;
            }
            balance(&mut check.bank, &check.revision, owner, pool)?
        };
        let ledger = copy.temp.0.join("recorded.deals");
        fs::write(&ledger, [self.before.as_bytes(), self.payment.as_bytes()].concat()).ok()?;
        let mut after = Book::open(&ledger, &copy.temp.0)?;
        let (_, revision, _) = p.history(&mut after, &self.view.proof.host)?;
        if revision != self.after_pin {
            return None;
        }
        let (verified, _, _) = after.snapshot_at(Some(&revision))?;
        if !given(verified, &receipt(&self.slot), pool, owner, row.gross) {
            return None;
        }
        let after = balance(&mut after, &revision, owner, pool)?;
        let delta =
            [before[2].checked_sub(after[2])?, after[1].checked_sub(before[1])?, after[0].checked_sub(before[0])?];
        (delta == self.amounts
            && delta[0] == row.gross
            && delta[1] == fee(row.gross)
            && delta[1].checked_add(delta[2])? == delta[0])
            .then_some(delta)
    }
}

impl Record {
    fn note(&mut self, source: &review::Current, slot: Slot, id: u64, parent: u64, kind: Note) -> Option<bool> {
        let (_, seen, _) = self.original.view.observe(source)?;
        if kind == Note::Resolution
            || slot != self.original.slot
            || id == 0
            || (parent != 0 && !self.links.contains_key(&parent))
        {
            return None;
        }
        if let Some(&(prior, old, _)) = self.links.get(&id) {
            return ((prior, old) == (parent, kind)).then_some(false);
        }
        if self.links.len() >= MAX_SLOTS
            || (kind == Note::Dispute && parent != 0 && self.links.get(&parent)?.1 != Note::Fix)
        {
            return None;
        }
        Arc::make_mut(&mut self.links).insert(id, (parent, kind, seen));
        Some(true)
    }

    fn resolved(&self, objection: u64) -> bool {
        self.links.values().any(|&(parent, kind, _)| parent == objection && kind == Note::Resolution)
    }

    fn resolve(
        &mut self,
        source: &review::Current,
        authority: &review::Handle,
        id: u64,
        fix: u64,
        objection: u64,
    ) -> Option<bool> {
        let approval = source.read(self.original.slot, authority)?;
        let now = approval.view();
        let (_, seen) = now.binding();
        let &(parent, kind, opened) = self.links.get(&objection)?;
        if !self.original.view.same_book(&now)
            || id == 0
            || parent != fix
            || kind != Note::Dispute
            || self.links.get(&fix)?.1 != Note::Fix
            || seen <= opened
        {
            return None;
        }
        let event = (objection, Note::Resolution, seen);
        if let Some(old) = self.links.get(&id) {
            return (*old == event).then_some(false);
        }
        if self.links.len() >= MAX_SLOTS || self.resolved(objection) {
            return None;
        }
        Arc::make_mut(&mut self.links).insert(id, event);
        Some(true)
    }

    fn checkpoint(&self, source: &review::Current, fix: u64) -> Option<Checkpoint> {
        let (_, review, _) = self.original.view.observe(source)?;
        (self.links.get(&fix)?.1 == Note::Fix).then(|| Checkpoint { fix, review, covered: Arc::downgrade(&self.links) })
    }

    fn projection(
        &self,
        source: &review::Current,
        checkpoint: Option<&Checkpoint>,
    ) -> Option<(u64, u64, usize, &'static str)> {
        let mark = checkpoint?;
        let history = mark.covered.upgrade()?;
        let (_, seen, _) = self.original.view.observe(source)?;
        if seen != mark.review || !Arc::ptr_eq(&self.links, &history) || history.get(&mark.fix)?.1 != Note::Fix {
            return None;
        }
        let mut state = "none";
        for (&id, &(fix, kind, _)) in history.iter() {
            if fix == mark.fix && kind == Note::Dispute {
                if !self.resolved(id) {
                    state = "open";
                    break;
                }
                state = "resolved";
            }
        }
        Some((mark.fix, seen, history.len(), state))
    }
}

pub(crate) fn isolated() -> Option<Value> {
    let (scope, p, review) = sample()?;
    let at = &scope.reviews;
    let slot = [9; 32];
    let proof = Arc::new(review);
    let first = at.admit(slot, proof.clone())?;
    let draft = Frozen::capture(&scope, &p, slot, &first)?;
    if p.assess(slot, &scope, Some(&first)) != Outcome::Discover {
        return None;
    }
    let mut record = draft.finish(&scope, &p)?;
    let written = record.original.after_pin.clone();
    let start = record.original.view.observe(at)?;
    for (id, parent, note) in [(1, 0, Note::Fix), (2, 1, Note::Dispute), (3, 1, Note::Retest)] {
        if !record.note(at, slot, id, parent, note)? || record.note(at, slot, id, parent, note)? {
            return None;
        }
    }
    if record.original.view.observe(at)? != start {
        return None;
    }
    let initial = record.checkpoint(at, 1)?;
    let open = record.projection(at, Some(&initial))?;
    let pending = at.reopen(slot, &first)?;
    let middle = record.original.view.observe(at)?;
    let historical = record.original.recheck(&p)?;
    let last = at.confirm(slot, &pending, proof)?;
    let current = record.original.view.observe(at)?;
    let stale = record.projection(at, Some(&initial));
    let still_open = record.projection(at, record.checkpoint(at, 1).as_ref())?;
    if stale.is_some()
        || still_open.3 != "open"
        || !record.resolve(at, &last, 4, 1, 2)?
        || record.resolve(at, &last, 4, 1, 2)?
    {
        return None;
    }
    let closed = record.projection(at, record.checkpoint(at, 1).as_ref())?;
    if p.assess(slot, &scope, Some(&first)) != Outcome::Hold
        || p.assess(slot, &scope, Some(&last)) != Outcome::Prior
        || record.original.recheck(&p)? != historical
        || hash(&fs::read(&scope.bank).ok()?) != written
    {
        return None;
    }
    Some(json!({"synthetic":true,"active":false,"basis":"private_process_fixture","rule_sha256":rule(),
      "fields":["original","highest_seen","status"],"views":[start,middle,current],
      "fix_fields":["revision","review","links","dispute"],"fix_views":[open,still_open,closed],
      "stale_fix":stale,"offline_current":null,
      "amounts":["gross","fee","net"],"recorded":historical,"links":record.links.len(),
      "annotation_delta":0,"repeat_delta":0,"holder_control":null,"native_credit":null,
      "spend_required":false,"authority":[],"retry":false}))
}
