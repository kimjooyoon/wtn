use super::*;

const SLOT: Slot = [9; 32];

fn posted() -> (Books, Policy, Record, review::Handle, Arc<Review>) {
    let (scope, p, review) = sample().unwrap();
    let proof = Arc::new(review);
    let first = scope.reviews.admit(SLOT, proof.clone()).unwrap();
    let snapshot = Frozen::capture(&scope, &p, SLOT, &first).unwrap();
    assert_eq!(p.assess(SLOT, &scope, Some(&first)), Outcome::Discover);
    let record = snapshot.finish(&scope, &p).unwrap();
    (scope, p, record, first, proof)
}

#[test]
fn historical_rule_survives_new_review_without_repricing() {
    let (scope, mut p, record, first, proof) = posted();
    let original = &record.original;
    let at = &scope.reviews;
    let bytes = fs::read(&scope.bank).unwrap();
    assert_eq!(original.view.observe(at), Some((1, 1, "same")));
    let pending = at.reopen(SLOT, &first).unwrap();
    assert_eq!(original.view.observe(at), Some((1, 2, "pending")));
    assert_eq!(p.assess(SLOT, &scope, Some(&first)), Outcome::Hold);
    assert_eq!(original.recheck(&p), Some([100, 5, 95]));
    let mut change = (*proof).clone();
    change.findings.get_mut(&SLOT).unwrap().after = 8;
    let confirmed = at.confirm(SLOT, &pending, Arc::new(change)).unwrap();
    assert_eq!(original.view.observe(at), Some((1, 3, "superseded")));
    assert_eq!(original.view.proof.findings[&SLOT].after, 2);
    assert_eq!(at.read(SLOT, &confirmed).unwrap().evidence().findings[&SLOT].after, 8);
    assert_eq!(p.assess(SLOT, &scope, Some(&confirmed)), Outcome::Prior);
    fs::write(&scope.market, b"").unwrap();
    assert_eq!(p.assess(SLOT, &scope, Some(&confirmed)), Outcome::Hold);
    p.pool.gross = 106;
    assert_eq!(original.recheck(&p), None);
    p.pool.gross = 100;
    assert_eq!(original.recheck(&p), Some([100, 5, 95]));
    assert_eq!(fs::read(&scope.bank).unwrap(), bytes);
}

#[test]
fn annotations_require_bound_ancestors_and_never_settle() {
    let (scope, p, mut record, first, proof) = posted();
    let bytes = fs::read(&scope.bank).unwrap();
    let other = review::Current::default();
    other.admit(SLOT, proof).unwrap();
    let at = &scope.reviews;
    assert_eq!(record.note(&other, SLOT, 1, 0, Note::Fix), None);
    assert_eq!(record.note(at, [8; 32], 1, 0, Note::Fix), None);
    assert_eq!(record.note(at, SLOT, 0, 0, Note::Fix), None);
    assert_eq!(record.note(at, SLOT, 1, 1, Note::Fix), None);
    assert_eq!(record.note(at, SLOT, 2, 1, Note::Retest), None);
    assert_eq!(record.note(at, SLOT, 1, 0, Note::Fix), Some(true));
    assert_eq!(record.note(at, SLOT, 2, 1, Note::Retest), Some(true));
    assert_eq!(record.note(at, SLOT, 3, 0, Note::Dispute), Some(true));
    assert_eq!(record.note(at, SLOT, 2, 0, Note::Retest), None);
    assert_eq!(record.note(at, SLOT, 1, 0, Note::Dispute), None);
    for id in 4..=MAX_SLOTS as u64 {
        assert_eq!(record.note(at, SLOT, id, id - 1, Note::Retest), Some(true));
    }
    assert_eq!(record.note(at, SLOT, 99, 1, Note::Fix), None);
    assert_eq!(record.note(at, SLOT, 1, 0, Note::Fix), Some(false));
    assert_eq!(record.original.view.observe(at), Some((1, 1, "same")));
    assert_eq!(p.assess(SLOT, &scope, Some(&first)), Outcome::Prior);
    assert_eq!(fs::read(&scope.bank).unwrap(), bytes);
}

#[test]
fn fix_and_objections_require_the_same_complete_view() {
    let (scope, p, mut record, first, proof) = posted();
    let at = &scope.reviews;
    let bytes = fs::read(&scope.bank).unwrap();
    assert_eq!(record.projection(at, None), None);
    assert!(record.checkpoint(at, 1).is_none());
    assert_eq!(record.note(at, SLOT, 1, 0, Note::Fix), Some(true));
    let mark = record.checkpoint(at, 1).unwrap();
    let saved = record.links.clone();
    assert_eq!(record.projection(at, Some(&mark)), Some((1, 1, 1, "none")));
    assert_eq!(record.note(at, SLOT, 2, 1, Note::Dispute), Some(true));
    assert_eq!(record.projection(at, Some(&mark)), None);
    assert!(!saved.contains_key(&2));
    assert!(record.checkpoint(at, 2).is_none());
    assert_eq!(record.note(at, SLOT, 3, 1, Note::Fix), Some(true));
    let show = |r: &Record, fix| r.projection(at, r.checkpoint(at, fix).as_ref());
    assert_eq!(show(&record, 1), Some((1, 1, 3, "open")));
    assert_eq!(show(&record, 3), Some((3, 1, 3, "none")));
    let mark = record.checkpoint(at, 1).unwrap();
    assert_eq!(record.note(at, SLOT, 2, 1, Note::Dispute), Some(false));
    assert_eq!(record.note(at, SLOT, 4, 2, Note::Resolution), None);
    assert_eq!(record.resolve(at, &first, 4, 1, 2), None);
    assert_eq!(record.projection(at, Some(&mark)), Some((1, 1, 3, "open")));
    let pending = at.reopen(SLOT, &first).unwrap();
    assert_eq!(record.projection(at, Some(&mark)), None);
    assert_eq!(record.resolve(at, &pending, 4, 1, 2), None);
    assert_eq!(show(&record, 1), Some((1, 2, 3, "open")));
    let last = at.confirm(SLOT, &pending, proof).unwrap();
    assert_eq!(show(&record, 1), Some((1, 3, 3, "open")));
    assert_eq!(record.resolve(at, &last, 4, 3, 2), None);
    assert_eq!(record.resolve(at, &last, 4, 1, 2), Some(true));
    assert_eq!(record.resolve(at, &last, 4, 1, 2), Some(false));
    assert_eq!(record.resolve(at, &last, 5, 1, 2), None);
    assert_eq!(show(&record, 1), Some((1, 3, 4, "resolved")));
    assert_eq!(show(&record, 3), Some((3, 3, 4, "none")));
    assert_eq!(record.original.recheck(&p), Some([100, 5, 95]));
    assert_eq!(fs::read(&scope.bank).unwrap(), bytes);
}

#[test]
fn one_closed_objection_cannot_hide_the_next() {
    let (scope, _, mut record, first, proof) = posted();
    let (other, _, foreign, alias, witness) = posted();
    let at = &scope.reviews;
    let away = &other.reviews;
    let bytes = fs::read(&scope.bank).unwrap();
    for (id, parent, kind) in [(1, 0, Note::Fix), (2, 1, Note::Dispute), (3, 1, Note::Dispute), (4, 1, Note::Retest)] {
        assert_eq!(record.note(at, SLOT, id, parent, kind), Some(true));
    }
    let mark = record.checkpoint(at, 1).unwrap();
    assert_eq!(record.projection(away, Some(&mark)), None);
    assert_eq!(foreign.projection(away, Some(&mark)), None);
    let open = away.reopen(SLOT, &alias).unwrap();
    let unrelated = away.confirm(SLOT, &open, witness).unwrap();
    assert_eq!(record.resolve(away, &unrelated, 5, 1, 2), None);
    let open = at.reopen(SLOT, &first).unwrap();
    let confirm = at.confirm(SLOT, &open, proof).unwrap();
    assert_eq!(record.resolve(at, &confirm, 5, 1, 4), None);
    assert_eq!(record.resolve(at, &confirm, 5, 1, 2), Some(true));
    assert_eq!(record.projection(at, record.checkpoint(at, 1).as_ref()), Some((1, 3, 5, "open")));
    assert_eq!(record.resolve(at, &confirm, 6, 1, 3), Some(true));
    assert_eq!(record.projection(at, record.checkpoint(at, 1).as_ref()), Some((1, 3, 6, "resolved")));
    assert_eq!(record.note(at, SLOT, 7, 1, Note::Dispute), Some(true));
    assert_eq!(record.resolve(at, &confirm, 8, 1, 7), None);
    assert_eq!(record.projection(at, record.checkpoint(at, 1).as_ref()), Some((1, 3, 7, "open")));
    assert_eq!(fs::read(&scope.bank).unwrap(), bytes);
}

#[test]
fn repeated_capture_cannot_fork_the_annotation_log() {
    let (scope, p, review) = sample().unwrap();
    let at = &scope.reviews;
    let first = at.admit(SLOT, Arc::new(review)).unwrap();
    let capture = || Frozen::capture(&scope, &p, SLOT, &first).unwrap();
    let a = capture();
    let b = capture();
    let c = capture();
    assert_eq!(p.assess(SLOT, &scope, Some(&first)), Outcome::Discover);
    let bytes = fs::read(&scope.bank).unwrap();
    let mut one = a.finish(&scope, &p).unwrap();
    assert_eq!(one.note(at, SLOT, 1, 0, Note::Fix), Some(true));
    assert_eq!(one.note(at, SLOT, 2, 1, Note::Dispute), Some(true));
    assert!(b.finish(&scope, &p).is_none());
    assert_eq!(one.projection(at, one.checkpoint(at, 1).as_ref()), Some((1, 1, 2, "open")));
    drop(one);
    assert!(c.finish(&scope, &p).is_none());
    assert_eq!(fs::read(&scope.bank).unwrap(), bytes);
}

#[test]
fn reject_unwritten_stale_and_foreign_records() {
    let (scope, p, review) = sample().unwrap();
    let proof = Arc::new(review);
    let first = scope.reviews.admit(SLOT, proof.clone()).unwrap();
    let other = review::Current::default();
    let foreign = other.admit(SLOT, proof).unwrap();
    assert!(Frozen::capture(&scope, &p, SLOT, &foreign).is_none());
    assert!(Frozen::capture(&scope, &p, SLOT, &first).unwrap().finish(&scope, &p).is_none());
    let draft = Frozen::capture(&scope, &p, SLOT, &first).unwrap();
    assert_eq!(p.assess(SLOT, &scope, Some(&first)), Outcome::Discover);
    assert!(Frozen::capture(&scope, &p, SLOT, &first).is_none());
    scope.reviews.reopen(SLOT, &first).unwrap();
    assert!(draft.finish(&scope, &p).is_none());
}

#[test]
fn no_substitution_of_rule_bytes_outcome_or_evidence() {
    let (scope, p, mut record, _, proof) = posted();
    let old = &mut record.original;
    let bytes = fs::read(&scope.bank).unwrap();
    let saved = std::mem::take(&mut old.rule);
    assert_eq!(old.recheck(&p), None);
    old.rule = saved;
    old.market[0] ^= 1;
    assert_eq!(old.recheck(&p), None);
    old.market[0] ^= 1;
    old.before.push(' ');
    assert_eq!(old.recheck(&p), None);
    old.before.pop();
    old.payment.push('\n');
    assert_eq!(old.recheck(&p), None);
    old.payment.pop();
    old.amounts = [106, 6, 100];
    assert_eq!(old.recheck(&p), None);
    old.amounts = [100, 5, 95];
    Arc::make_mut(&mut old.view.proof).findings.get_mut(&SLOT).unwrap().after = 3;
    assert_eq!(old.recheck(&p), None);
    old.view.proof = proof;
    assert_eq!(old.recheck(&p), Some([100, 5, 95]));
    assert_eq!(fs::read(&scope.bank).unwrap(), bytes);
}

#[test]
fn public_projection_only_reports_fixture_status() {
    let report = isolated().unwrap();
    assert_eq!(report, isolated().unwrap());
    assert_eq!(report["recorded"], json!([100, 5, 95]));
    assert_eq!(report["fix_views"], json!([[1, 1, 3, "open"], [1, 3, 3, "open"], [1, 3, 4, "resolved"]]));
    assert_eq!(report.get("offline_current"), Some(&Value::Null));
    assert_eq!(report.get("stale_fix"), Some(&Value::Null));
    assert_eq!(report["views"], json!([[1, 1, "same"], [1, 2, "pending"], [1, 3, "superseded"]]));
    assert_eq!(report["authority"], json!([]));
    assert_eq!(report["active"], false);
    assert_eq!(report["spend_required"], false);
    assert_eq!(report["synthetic"], true);
    assert!(report["holder_control"].is_null() && report["native_credit"].is_null());
    let (_, _, proof) = sample().unwrap();
    for private in
        ["complaint", "\"fixture\"", "\"origin\"", "treasury", &proof.host.jobs, &proof.host.opening, &receipt(&SLOT)]
    {
        assert!(!report.to_string().contains(private));
    }
}
