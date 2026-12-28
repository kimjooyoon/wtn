use super::*;
use std::sync::Barrier;
use std::thread;

const FIRST: [u8; 32] = [9; 32];

fn insert(scope: &Books, p: &mut Policy, r: &mut Review, code: u8, key: Origin, owner: &str) {
    let mut input = fs::read_to_string(&scope.market).unwrap();
    let name = format!("k{code}");
    let position = input.len() as u64 + 1;
    input += &format!("complaint {name} by {owner} \"case{code}\"\n");
    fs::write(&scope.market, &input).unwrap();
    r.host.jobs = hash(input.as_bytes());
    r.host.cleared.insert(name.clone());
    r.host.operators.insert(owner.into(), key.author);
    p.registry.insert(
        [code; 32],
        Ticket { origin: key, author: owner.into(), gross: p.pool.gross, statement: name, position },
    );
    r.findings.insert(
        [code; 32],
        ReviewRow {
            first: position,
            independent: "source".into(),
            valid: true,
            gap: true,
            distinct: true,
            before: 4,
            after: 5,
            disputed: false,
        },
    );
    r.host.scheme = p.pin().unwrap();
}

fn raw(scope: &Books) -> String {
    fs::read_to_string(&scope.bank).unwrap()
}

#[test]
fn no_sale_or_adoption_is_needed_and_the_receipt_carries_no_report() {
    let (scope, p, proof) = sample().unwrap();
    let before = raw(&scope);
    assert_eq!(p.assess(FIRST, &scope, None), Outcome::Hold);
    assert_eq!(raw(&scope), before);
    assert_eq!(p.assess(FIRST, &scope, Some(&proof)), Outcome::Discover);
    let after = raw(&scope);
    let row = after.strip_prefix(&before).unwrap();
    assert_eq!(row, format!("pay reserve origin 100 {}\n", receipt(&FIRST)));
    for s in ["source", "complaint", "fixture", &proof.host.jobs, &hash(b"fixture")] {
        assert!(!row.contains(s));
    }
    let mut bank = Book::open(&scope.bank, &scope.temp.0).unwrap();
    let ledger = bank.snapshot().unwrap().0;
    let units = |name: &str| ledger.purse(&Place::Person(name.to_owned().into())).earned;
    assert_eq!([units("origin"), units("reserve"), ledger.purse(&Place::Fees).earned], [95, 185, 20]);
    assert_eq!(p.assess(FIRST, &scope, Some(&proof)), Outcome::Prior);
    assert_eq!(raw(&scope), after);
}

#[test]
fn unrelated_wallets_do_not_establish_independence() {
    let (scope, p, mut proof) = sample().unwrap();
    let before = raw(&scope);
    for (account, principal) in
        [("origin", 0), ("source", 0), ("origin", 1), ("source", 1), ("source", 2), ("reserve", 3)]
    {
        let prior = proof.host.operators.insert(account.into(), principal).unwrap();
        assert_eq!(p.assess(FIRST, &scope, Some(&proof)), Outcome::Hold);
        proof.host.operators.insert(account.into(), prior);
    }
    assert_eq!(raw(&scope), before);
}

#[test]
fn evidence_must_be_final_current_and_change_the_predeclared_decision() {
    for i in 0..11 {
        let (scope, mut p, mut r) = sample().unwrap();
        let before = raw(&scope);
        let x = r.findings.get_mut(&FIRST).unwrap();
        match i {
            0 => x.distinct = false,
            1 => x.gap = false,
            2 => x.before = x.after,
            3 => x.valid = false,
            4 => x.disputed = true,
            5 => x.first = 0,
            6 => x.first = 2,
            7 => r.host.cleared.clear(),
            8 => r.host.jobs = hash(b"stale"),
            9 => p.per_operator += 1,
            _ => r.findings.clear(),
        }
        assert_eq!(p.assess(FIRST, &scope, Some(&r)), Outcome::Hold);
        assert_eq!(raw(&scope), before);
    }
}

#[test]
fn retraction_and_replacement_cannot_change_the_author_or_position() {
    for report in [
        "complaint a by origin \"fixture\"\nretract a by origin\n",
        "complaint a by reserve \"fixture\"\n",
        "complaint b by origin \"fixture\"\ncomplaint a by origin \"fixture\"\n",
    ] {
        let (scope, p, mut r) = sample().unwrap();
        let before = raw(&scope);
        fs::write(&scope.market, report).unwrap();
        r.host.jobs = hash(report.as_bytes());
        assert_eq!(p.assess(FIRST, &scope, Some(&r)), Outcome::Hold);
        assert_eq!(raw(&scope), before)
    }
}

#[test]
fn a_waiting_author_keeps_priority_and_retries_cannot_replace_an_award() {
    let (scope, mut p, mut r) = sample().unwrap();
    insert(&scope, &mut p, &mut r, 10, Origin { need: 1, event: 4, author: 4 }, "other");
    insert(&scope, &mut p, &mut r, 11, Origin { need: 2, event: 2, author: 5 }, "another");
    r.findings.get_mut(&[10; 32]).unwrap().first = 1;
    r.host.cleared.remove("a");
    assert_eq!(p.assess(FIRST, &scope, Some(&r)), Outcome::Hold);
    assert_eq!(p.assess([10; 32], &scope, Some(&r)), Outcome::Hold);
    r.host.cleared.insert("a".into());
    assert_eq!(p.assess(FIRST, &scope, Some(&r)), Outcome::Discover);
    let after = raw(&scope);
    p.pool.gross = 70;
    r.host.scheme = p.pin().unwrap();
    let late = r.findings.get_mut(&[10; 32]).unwrap();
    late.first = p.registry[&[10; 32]].position;
    for key in [FIRST, [10; 32], [11; 32]] {
        assert_eq!(p.assess(key, &scope, Some(&r)), Outcome::Prior);
    }
    assert_eq!(raw(&scope), after);
}

#[test]
fn earlier_credits_and_operator_limits_survive_a_new_alias() {
    let (scope, mut p, mut r) = sample().unwrap();
    let origin = p.registry[&FIRST].origin;
    let key = format!("demand-{}", lines::to_hex(&[55; 32]));
    let opening = format!("deposit treasury 400\npay treasury origin 100 {key}\npay treasury reserve 300 fund\n");
    fs::write(&scope.bank, &opening).unwrap();
    r.host.opening = hash(opening.as_bytes());
    r.host.opening_bytes = opening.len();
    assert_eq!(p.assess(FIRST, &scope, Some(&r)), Outcome::Hold);
    p.legacy.insert(key, origin);
    p.per_operator = 1;
    insert(&scope, &mut p, &mut r, 10, Origin { need: 3, event: 4, author: 2 }, "alias");
    assert_eq!(p.assess(FIRST, &scope, Some(&r)), Outcome::Prior);
    assert_eq!(p.assess([10; 32], &scope, Some(&r)), Outcome::Limit);
    assert_eq!(raw(&scope), opening);
}

#[test]
fn reserve_and_registry_are_exact_and_do_not_backfill_unrecognized_history() {
    for i in 0..5 {
        let (scope, mut p, mut r) = sample().unwrap();
        let mut bytes = raw(&scope);
        match i {
            0 => bytes.push_str("pay reserve origin 100 elsewhere\n"),
            1 => bytes.push_str(&format!("pay reserve alias 100 {}\n", receipt(&FIRST))),
            2 => bytes.push_str(&format!("pay reserve origin 90 {}\n", receipt(&FIRST))),
            3 => p.pool.limit = 300,
            _ => {
                p.registry.get_mut(&FIRST).unwrap().origin.event = 0;
            }
        }
        r.host.scheme = p.pin().unwrap();
        fs::write(&scope.bank, &bytes).unwrap();
        assert_eq!(p.assess(FIRST, &scope, Some(&r)), Outcome::Hold);
        assert_eq!(raw(&scope), bytes)
    }
}

#[test]
fn bounded_history_holds_on_exhaustion_without_evicting_paid_slots() {
    let mut h = History::new();
    let item = |n| Origin { need: n, event: n + 2, author: 2 };
    for n in 1..=MAX_SLOTS {
        h.retain(item(n as u64), 10).unwrap();
    }
    let fact = Finding {
        origin: item(100),
        witness: 3,
        ticket: 4,
        first: 4,
        cleared: true,
        distinct: true,
        valid: true,
        gap: true,
        changed: true,
        disputed: false,
        withdrawn: false,
    };
    let budget = Budget { funder: 1, unit: 10, cap: 1000, reserve: 1000, per_operator: MAX_SLOTS + 1 };
    assert_eq!(h.decide(fact, budget), Outcome::Limit);
    assert_eq!(h.decide(Finding { origin: item(1), ..fact }, budget), Outcome::Prior);
    assert!(h.retain(item(100), 10).is_none());
    assert_eq!(h.spent(), 640);
}

#[test]
fn competing_discoveries_share_the_final_slot_and_reload_does_not_spend_again() {
    let (scope, mut p, mut r) = sample().unwrap();
    p.pool.limit = 100;
    insert(&scope, &mut p, &mut r, 10, Origin { need: 3, event: 4, author: 4 }, "other");
    let barrier = Barrier::new(16);
    let run = |n| {
        barrier.wait();
        p.assess([9 + n % 2; 32], &scope, Some(&r))
    };
    let winners = thread::scope(|s| {
        let tasks: Vec<_> = (0..16u8).map(|i| s.spawn(move || run(i))).collect();
        tasks.into_iter().map(|t| t.join().unwrap()).filter(|v| *v == Outcome::Discover).count()
    });
    assert_eq!(winners, 1);
    let end = raw(&scope);
    let outcomes = [FIRST, [10; 32]].map(|k| p.assess(k, &scope, Some(&r)));
    assert!(outcomes.contains(&Outcome::Prior) && outcomes.contains(&Outcome::Limit));
    assert_eq!(raw(&scope), end);
    assert_eq!(end.lines().count(), 3)
}
