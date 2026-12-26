use super::*;

#[test]
fn a_reused_slot_keeps_only_its_number_and_generation() {
    let mut router = Router::new("reused", 2, &offers(8), false);
    let ids = json!({"prefix":"j","first":"00000","count":8});
    let plan = json!({"candidates":ids,"unit_cost":[1, 2],"min_margin":[1, 1],"prepare":true,"retain":true,
        "winner_only":true,"limit":2});
    assert!(router.data(1, "reuse_exact", plan)["ticket"].is_string());
    let policy = json!({"candidates":ids,"unit_cost":[1, 2],"min_margin":[1, 1],"prepare":true,"save_policy":true});
    router.data(1, "reuse_exact", policy);
    assert!(router.sessions[1].pending.is_some() && router.sessions[1].policy.is_some());
    let epoch = router.sessions[1].epoch;
    let request =
        json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{"_meta":{"io.github.kimjooyoon/session":1}}});
    reply(&mut router.m, Some("m"), false, &mut router.sessions, &mut router.cache, request).unwrap();
    // A new field of a session has to be named here.
    let Session {
        epoch: now,
        ready: true,
        slot: Some(1),
        reset_watches: true,
        pending: None,
        listings: None,
        declined: None,
        retained: None,
        policy: None,
        window_poll: None,
        receipt_ids: None,
        queue_pass: None,
        subscription: None,
        demand_policy: None,
        draft: None,
    } = &router.sessions[1]
    else {
        panic!("the last session left something")
    };
    assert_eq!(*now, epoch + 1);
}

#[test]
fn a_refused_overlapping_group_keeps_the_watches_of_all_slots() {
    let ledger = offers(4);
    let mut router = Router::new("overlap", 3, &ledger, false);
    let ids = json!({"prefix":"j","first":"00000","count":4});
    let watch = router.data(2, "watch_phases", json!({"ids":ids}))["watch"].clone();
    let plan = |first: &str| {
        json!({"candidates":{"prefix":"j","first":first,"count":2},"unit_cost":1,"min_margin":1,
        "prepare":true,"groupable":true})
    };
    let tickets = [("00000", 0), ("00001", 1)]
        .map(|(first, slot)| router.data(slot, "reuse_exact", plan(first))["ticket"].clone());
    let refused = router.ask(0, "commit_group", json!({"tickets":tickets}));
    assert_eq!(refused["content"][0]["text"], "Overlapping jobs in group");
    assert_eq!(router.ledger(), ledger);
    assert!(router.data(2, "phase_changes", json!({"watch":watch}))["watch"].is_string());
}
