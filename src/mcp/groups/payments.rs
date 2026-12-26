use super::*;

#[test]
fn reviewed_payments_match_individual_receipts_and_reject_balance_drift() {
    let dir = std::env::temp_dir().join(format!("wtn-balance-receipt-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 50000\noffer src p 10 {h}\nprove src m 78\ngrant m 17\ngrant p 6\n");
    let mut events = String::new();
    for i in 0..256 {
        text.push_str(&format!("offer j{i} p 20 {h}\n"));
        events.push_str(&format!("reuse j{i} m src\n"));
    }
    std::fs::write(dir.join("market.deals"), text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let (before, revision) = market.deals.read_versioned().unwrap();
    let mut totals = BatchTotals {
        count: 255,
        scanned: 256,
        gross: 5120,
        fee: 256,
        earned: 256 * 19 - 5,
        event_bytes: None,
        next_event_bytes: None,
    };
    assert!(Settlement::review(before, "m", &totals).is_none());
    totals.count = 256;
    let mut review = Settlement::review(before, "m", &totals).unwrap();
    assert!(review.receipt(before, "m", 512).is_none());
    let (next, expected) = market
        .deals
        .add_at_with(&events, &revision, |ledger| earnings(ledger, "m", Jobs::Published(&events), 512, true).unwrap())
        .unwrap();
    let (after, actual) = market.deals.read_versioned().unwrap();
    assert_eq!(actual, next);
    assert_eq!(expected["free"], 5);
    assert_eq!(review.receipt(after, "m", 512).unwrap(), expected);
    assert!(review.receipt(after, "other", 512).is_none());
    review.earned -= 1;
    assert!(review.receipt(after, "m", 512).is_none());
    review.earned += 1;
    review.before.free += 1;
    assert!(review.receipt(after, "m", 512).is_none());
    review.before.free -= 1;
    review.fees += 1;
    assert!(review.receipt(after, "m", 512).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn settlement_checks_each_ticket_even_when_group_totals_match() {
    let balance = |earned, free, fee| (deals::Purse { earned, free }, fee);
    let a = balance(50, 10, 5);
    let b = balance(350, 12, 8);
    let c = balance(650, 14, 11);
    let review = Settlement { before: a.0, fees: a.1, count: 256, gross: 305, earned: 300, fee: 3 };
    assert_eq!(review.delta(a, b).unwrap().free, 2);
    assert_eq!(review.delta(b, c).unwrap().earned, 300);
    for wrong in [balance(349, 13, 8), balance(350, 11, 9), balance(351, 12, 8), balance(49, 12, 8)] {
        assert!(review.delta(a, wrong).is_none());
        assert!(review.delta(wrong, c).is_none());
    }
}
