use super::probe::{Fixture, pair};
use super::*;
use std::sync::Barrier;
use std::thread;

impl Fixture {
    fn apply(&self) -> Decision {
        let (mut jobs, mut bank) = self.open().unwrap();
        self.scheme.settle(&mut jobs, &mut bank, Some(&self.host))
    }

    fn raw(&self) -> String {
        fs::read_to_string(&self.bank).unwrap()
    }

    fn evidence(&self) -> String {
        fs::read_to_string(&self.jobs).unwrap()
    }

    fn amend(&mut self, value: String) {
        self.host.jobs = hash(value.as_bytes());
        fs::write(&self.jobs, value).unwrap();
    }

    fn more(&mut self, n: u8, program: &str, owner: &str, example: &str) {
        self.amend(self.evidence() + &pair(n, program, owner, example));
        self.host.cleared.extend([format!("a{n}"), format!("b{n}")]);
    }

    fn cap(&mut self, cap: u64) {
        self.scheme.limit = cap;
        self.host.scheme = self.scheme.pin().unwrap();
    }

    fn held(&self) {
        let old = self.raw();
        assert_eq!(self.apply(), Decision::Held);
        assert_eq!(self.raw(), old);
    }

    fn prepare(&self) -> Pending {
        let (mut jobs, mut bank) = self.open().unwrap();
        let plan = self.scheme.certify(&mut jobs, Some(&self.host)).unwrap();
        self.scheme.next(&plan, &self.host, &mut bank).unwrap().unwrap()
    }
}

#[test]
fn only_a_replayed_independent_use_spends_existing_earned_credit() {
    let f = Fixture::new().unwrap();
    let start = f.raw();
    assert_eq!(f.apply(), Decision::Recorded);
    let end = f.raw();
    let single = end.strip_prefix(&start).unwrap();
    assert_eq!(single, format!("pay reserve solver 100 e-{}\n", lines::to_hex(&[9; 32])));
    for word in ["asker", "adopter", "worker", "a1 ", "b1 ", "has A", &hash(b"has A")] {
        assert!(!single.contains(word));
    }
    let (_, mut bank) = f.open().unwrap();
    let (ledger, _, _) = bank.snapshot().unwrap();
    let balances = ["treasury", "reserve", "solver", "adopter"].map(|s| ledger.purse(&Place::Person(s.into())).earned);
    assert_eq!(balances, [0, 185, 95, 0]);
    let fees = ledger.purse(&Place::Fees).earned;
    assert_eq!(balances.iter().sum::<u64>() + fees, 300);
    assert_eq!(fees, 20);
    assert_eq!(f.apply(), Decision::Prior);
    assert_eq!(f.raw(), end);
}

#[test]
fn no_authority_in_a_request_or_in_a_paid_row() {
    let mut f = Fixture::new().unwrap();
    let (mut jobs, mut bank) = f.open().unwrap();
    assert_eq!(f.scheme.settle(&mut jobs, &mut bank, None), Decision::Held);
    drop((jobs, bank));
    let raw = f.evidence();
    for marker in ["offer a1", "prove a1", "check ", "offer b1", "prove b1"] {
        f.amend(raw.split_once(marker).unwrap().0.to_string());
        f.held();
    }
    f.amend(raw.clone());
    for id in ["a1", "b1"] {
        f.host.cleared.remove(id);
        f.held();
        f.host.cleared.insert(id.into());
    }
    f.amend(raw.replace("deposit adopter", "grant adopter"));
    f.held();
    f.amend(raw.replace("deposit asker", "grant asker"));
    f.held();
    f.amend(raw.clone());
    fs::write(&f.jobs, raw + "deposit other 10\n").unwrap();
    f.held();
}

#[test]
fn nonfinal_disputed_cancelled_and_unexecuted_uses_never_qualify() {
    let mut f = Fixture::new().unwrap();
    let start = f.evidence().split_once("offer b1").unwrap().0.to_string();
    let pending = format!("{start}deposit worker 100\noffer b1 adopter 20\n");
    for suffix in [
        "cancel b1 adopter\n",
        "claim b1 worker 41\n",
        "claim b1 worker 41\ndispute b1 adopter\n",
        &format!("claim b1 worker 41\n{}", "day\n".repeat(30)),
    ] {
        f.amend(pending.clone() + suffix);
        assert!(f.open().unwrap().0.snapshot().is_some(), "{suffix}");
        f.held();
    }
}

#[test]
fn wallet_aliases_unknown_principals_and_shared_funding_stop() {
    let mut f = Fixture::new().unwrap();
    let owners = f.host.operators.clone();
    for (wallet, operator) in &owners {
        if wallet == "another" {
            continue;
        }
        f.host.operators.remove(wallet);
        f.held();
        for id in 0..=5 {
            if id == *operator {
                continue;
            }
            f.host.operators.insert(wallet.clone(), id);
            f.held();
        }
        f.host.operators = owners.clone();
    }
}

#[test]
fn prior_equivalent_work_has_one_slot_and_an_independent_constraint_has_another() {
    let mut f = Fixture::new().unwrap();
    f.more(2, "starts A", "another", "AB");
    assert_eq!(f.apply(), Decision::Recorded);
    let after = f.raw();
    f.cap(210);
    assert_eq!(f.apply(), Decision::Prior);
    assert_eq!(f.raw(), after);
    f.more(3, "has B", "another", "B");
    assert_eq!(f.apply(), Decision::Recorded);
    assert_eq!(f.apply(), Decision::Prior);
    assert_eq!(f.raw().lines().count(), 4);
    assert_eq!(f.raw().matches("reserve another ").count(), 1);
    let mut old = Fixture::new().unwrap();
    old.amend(format!("check {}\n{}", lines::to_hex(b"starts A"), old.evidence()));
    old.held();
}

#[test]
fn unapproved_or_ambiguous_rules_and_moved_pins_are_held() {
    let mut f = Fixture::new().unwrap();
    let jobs = f.evidence();
    let prefix = jobs.split_once("offer a1").unwrap().0;
    for rule in ["has A;has B", "lacks C"] {
        f.amend(prefix.to_string() + &pair(1, rule, "solver", "AB"));
        f.held();
    }
    f.amend(jobs);
    f.scheme.gross = 110;
    f.held();
    f.scheme.gross = u64::MAX;
    f.cap(u64::MAX);
    f.held();
    f.scheme.gross = 100;
    f.scheme.slots.insert(6, [9; 32]);
    f.cap(200);
    f.held();
    f.scheme.slots.insert(6, [7; 32]);
    f.scheme.probes.swap(0, 1);
    f.cap(200);
    f.held();
}

#[test]
fn budget_balance_and_conflicting_or_foreign_transfers_fail_closed() {
    let mut f = Fixture::new().unwrap();
    f.cap(99);
    f.held();
    f.cap(286);
    f.held();
    f.cap(200);
    let prefix = f.raw();
    let request = f.prepare();
    for extra in [
        "pay reserve another 10\n",
        "deposit reserve 300\n",
        "withdraw reserve 1\n",
        &request.payment.replace("solver", "another"),
        &request.payment.replace(" 100 ", " 101 "),
    ] {
        fs::write(&f.bank, prefix.clone() + extra).unwrap();
        f.held();
    }
    fs::write(&f.bank, prefix.replace("start", "second")).unwrap();
    f.held();
    let small = prefix.replace("300", "50");
    fs::write(&f.bank, &small).unwrap();
    f.host.opening = hash(small.as_bytes());
    f.host.opening_bytes = small.len();
    f.held();
}

#[test]
fn before_commit_after_lost_reply_and_stale_snapshot() {
    let f = Fixture::new().unwrap();
    let original = f.raw();
    drop(f.prepare());
    assert_eq!(f.raw(), original);
    let stale = f.prepare();
    let _ = f.apply();
    let paid = f.raw();
    assert_ne!(original, paid);
    assert_eq!(f.scheme.commit(&mut f.open().unwrap().1, stale), Decision::Reload);
    assert_eq!(f.apply(), Decision::Prior);
    assert_eq!(f.raw(), paid);
}

fn race(f: &Fixture, clients: usize) {
    let barrier = Barrier::new(clients);
    thread::scope(|scope| {
        let tasks = (0..clients)
            .map(|_| {
                scope.spawn(|| {
                    let pending = std::panic::catch_unwind(|| f.prepare());
                    barrier.wait();
                    let (_, mut bank) = f.open().unwrap();
                    f.scheme.commit(&mut bank, pending.unwrap())
                })
            })
            .collect::<Vec<_>>();
        let outcomes = tasks.into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>();
        assert_eq!(outcomes.iter().filter(|r| **r == Decision::Recorded).count(), 1);
        assert_eq!(outcomes.iter().filter(|r| **r == Decision::Reload).count(), clients - 1);
    });
    assert_eq!(f.raw().lines().count(), 3);
}

#[test]
fn thirty_two_claimants_and_a_final_slot_each_settle_once() {
    let mut f = Fixture::new().unwrap();
    race(&f, 32);
    assert_eq!(f.apply(), Decision::Prior);
    f = Fixture::new().unwrap();
    f.cap(100);
    f.more(2, "has B", "another", "B");
    race(&f, 2);
    assert!(f.raw().contains("reserve solver "));
    f.held();
}

#[test]
fn competing_distinct_effects_cannot_both_spend_the_last_unit() {
    let mut f = Fixture::new().unwrap();
    f.cap(100);
    let mut g = Fixture::new().unwrap();
    g.cap(100);
    let prefix = g.evidence().split_once("offer a1").unwrap().0.to_string();
    g.amend(prefix + &pair(1, "has B", "another", "B"));
    let (left, right) = (f.prepare(), g.prepare());
    assert_ne!(left.receipt, right.receipt);
    assert_eq!(left.revision, right.revision);
    let barrier = Barrier::new(2);
    let submit = |proposal| {
        barrier.wait();
        f.scheme.commit(&mut f.open().unwrap().1, proposal)
    };
    thread::scope(|scope| {
        let a = scope.spawn(|| submit(left));
        let b = scope.spawn(|| submit(right));
        let completed = [a.join().unwrap(), b.join().unwrap()];
        assert!(completed.contains(&Decision::Recorded));
        assert!(completed.contains(&Decision::Reload));
    });
    assert_eq!(f.raw().lines().count(), 3);
}

#[test]
fn busy_source_and_incomplete_record_advance_nothing() {
    let f = Fixture::new().unwrap();
    let start = f.raw();
    let lock = fs::File::options().read(true).write(true).open(&f.jobs).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(f.apply(), Decision::Reload);
    assert_eq!(f.raw(), start);
    drop(lock);
    fs::write(&f.bank, start + "pay reserve sol").unwrap();
    f.held();
}

#[test]
fn no_raw_proof_or_identity_crosses_the_result_boundary() {
    assert_eq!(isolated(), Some(json!({"synthetic":true,"active":false,"recorded":1,"replay":0})));
}
