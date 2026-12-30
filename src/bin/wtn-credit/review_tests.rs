use super::*;

#[test]
fn feedback_never_selects_a_review_action() {
    for text in ["accepted", "question?", "quoted objection", "dispute a origin", "acknowledgement"] {
        let (scope, p, mut proof) = sample().unwrap();
        let before = raw(&scope);
        let record = format!("complaint a by origin \"{text}\"\n");
        fs::write(&scope.market, &record).unwrap();
        proof.host.jobs = hash(record.as_bytes());
        assert_eq!(p.assess(FIRST, &scope, None), Outcome::Hold);
        let first = issue(&scope, FIRST, &proof);
        assert_eq!(p.assess([8; 32], &scope, Some(&first)), Outcome::Hold);
        assert_eq!(raw(&scope), before);
        assert_eq!(p.assess(FIRST, &scope, Some(&first)), Outcome::Discover);
        let after = raw(&scope);
        assert_eq!(after, format!("{before}pay reserve origin 100 {}\n", receipt(&FIRST)));
        assert_eq!(p.assess(FIRST, &scope, Some(&first)), Outcome::Prior);
        assert_eq!(raw(&scope), after);
    }
}

#[test]
fn reopening_blocks_an_unchanged_pass_until_a_bound_confirmation() {
    let (scope, p, r) = sample().unwrap();
    let before = raw(&scope);
    let first = issue(&scope, FIRST, &r);
    let source = &scope.reviews;
    let proof = Arc::new(r.clone());
    assert!(source.confirm(FIRST, &first, proof.clone()).is_none());
    assert!(source.reopen([8; 32], &first).is_none());
    let open = source.reopen(FIRST, &first).unwrap();
    assert!(source.admit(FIRST, proof.clone()).is_none());
    assert!(source.reopen(FIRST, &first).is_none());
    assert!(source.reopen(FIRST, &open).is_none());
    assert!(source.confirm(FIRST, &first, proof.clone()).is_none());
    assert!(source.confirm([8; 32], &open, proof.clone()).is_none());
    for i in 0..9 {
        let mut other = r.clone();
        let row = other.findings.get_mut(&FIRST).unwrap();
        match i {
            0 => other.host.jobs.clear(),
            1 => other.host.scheme.clear(),
            2 => other.host.opening.clear(),
            3 => other.host.opening_bytes += 1,
            4 => other.host.operators.clear(),
            5 => row.independent = "origin".into(),
            6 => row.first += 1,
            7 => row.disputed = true,
            _ => other.findings.clear(),
        }
        assert!(source.confirm(FIRST, &open, Arc::new(other)).is_none());
        for h in [&first, &open] {
            assert_eq!(p.assess(FIRST, &scope, Some(h)), Outcome::Hold);
        }
    }
    let current = source.confirm(FIRST, &open, proof.clone()).unwrap();
    assert!(source.confirm(FIRST, &open, proof.clone()).is_none());
    assert_eq!(p.assess(FIRST, &scope, Some(&first)), Outcome::Hold);
    assert_eq!(raw(&scope), before);
    assert_eq!(p.assess(FIRST, &scope, Some(&current)), Outcome::Discover);
    let after = raw(&scope);
    let pending = source.reopen(FIRST, &current).unwrap();
    assert_eq!(p.assess(FIRST, &scope, Some(&current)), Outcome::Hold);
    let final_pass = source.confirm(FIRST, &pending, proof).unwrap();
    assert_eq!(p.assess(FIRST, &scope, Some(&final_pass)), Outcome::Prior);
    assert_eq!(raw(&scope), after);
}

#[test]
fn cross_book_replay_and_conflicting_actions_are_refused_before_commit() {
    let (scope, p, r) = sample().unwrap();
    let (other, _, _) = sample().unwrap();
    let before = raw(&scope);
    let local = issue(&scope, FIRST, &r);
    let foreign = issue(&other, FIRST, &r);
    assert_eq!(p.assess(FIRST, &scope, Some(&foreign)), Outcome::Hold);
    assert!(scope.reviews.reopen(FIRST, &foreign).is_none());
    let guard = scope.reviews.read(FIRST, &local).unwrap();
    thread::scope(|s| {
        s.spawn(|| assert!(scope.reviews.reopen(FIRST, &local).is_none())).join().unwrap();
    });
    assert_eq!(raw(&scope), before);
    drop(guard);
    assert_eq!(p.attempt(FIRST, &scope, &foreign), None);
    assert_eq!(p.attempt(FIRST, &scope, &local), Some(Outcome::Discover));
    let after = raw(&scope);
    let barrier = Barrier::new(16);
    let run = || {
        barrier.wait();
        scope.reviews.reopen(FIRST, &local).is_some()
    };
    thread::scope(|s| {
        let jobs: Vec<_> = (0..16).map(|_| s.spawn(run)).collect();
        assert_eq!(jobs.into_iter().map(|j| j.join().unwrap()).filter(|ok| *ok).count(), 1);
    });
    assert_eq!(p.assess(FIRST, &scope, Some(&local)), Outcome::Hold);
    assert_eq!(raw(&scope), after);
}

#[test]
fn a_revision_never_wraps_or_allows_a_stale_action() {
    use review::rule::{Action::*, step};
    for v in [1, 2, 3, 4, u64::MAX - 1, u64::MAX] {
        for action in [Read, Reopen, Confirm] {
            assert_eq!(step(0, 0, true, action), None);
            assert_eq!(step(v, v, false, action), None);
            assert_eq!(step(v, v - 1, true, action), None);
        }
    }
    assert_eq!(step(u64::MAX, u64::MAX, true, Reopen), None);
    assert_eq!(step(u64::MAX, u64::MAX, true, Read), Some(u64::MAX));
    assert_eq!(step(u64::MAX - 1, u64::MAX - 1, true, Confirm), Some(u64::MAX));
}
