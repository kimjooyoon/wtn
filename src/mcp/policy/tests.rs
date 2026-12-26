use super::*;

#[test]
fn market_policy_borrows_ranked_rows_at_every_byte_boundary() {
    let mut ledger = deals::Ledger::default();
    let proof = format!("sha256-{}", deals::hash(b"x"));
    ledger.add(0, "deposit p 500000").unwrap();
    ledger.add(0, &format!("offer 증명 p 10 {proof}")).unwrap();
    ledger.add(0, "prove 증명 m 78").unwrap();
    for i in 0..512 {
        ledger.add(0, &format!("offer 일{i} p {} {proof}", 20 + i % 29)).unwrap();
    }
    ledger.settle();
    let (_, orders) = ledger.exact_matches("m", 3, 512);
    assert_eq!(orders.len(), 512);
    let mut budgets = vec![None, Some(0)];
    let mut bytes = 0;
    for (_, names) in orders.prices().take(8) {
        bytes += names + "reuse   \n".len() + 1;
        budgets.extend([Some(bytes - 1), Some(bytes), Some(bytes + 1)]);
    }
    for budget in budgets {
        for target in [None, Some((1, 3, 0)), Some((2, 3, 80)), Some((2, 3, 50000))] {
            let borrowed = PolicyPrefix::market(&orders, "m", budget, target);
            assert_eq!(borrowed.ranked.capacity(), 0);
            let (_, fresh) = ledger.exact_matches("m", 3, 512);
            let rows = fresh.map(|m| ExactOrder::Ranked((m.source, m.id, m.earned, m.amount, m.scanned)));
            let copied = policy_orders(rows, &ledger, "m", 3, budget, target).unwrap();
            assert_eq!(borrowed.totals, copied.totals);
            assert_eq!(borrowed.winner, copied.winner);
        }
    }
    assert_eq!(orders.count(), 512);
}

#[test]
fn policy_prefix_stops_only_after_the_cheapest_terms_fit() {
    let ledger = deals::Ledger::default();
    let rows = || (0..512).map(|i| ExactOrder::Ranked(("s".into(), "j".into(), 10, 11, i)));
    let bytes = "reuse j m s\n".len();
    for (minimum, budget, expected) in [
        (0, 0, None),
        (1, 1, Some(1)),
        (14, 1, None),
        (14, 2, Some(2)),
        (15, 512, Some(3)),
        (3584, 512, Some(512)),
        (3585, 512, None),
    ] {
        let mut orders = rows();
        let target = (2, 3, minimum);
        let prefix = policy_orders(&mut orders, &ledger, "m", 3, Some(bytes * budget), Some(target)).unwrap();
        let read = expected.unwrap_or((budget + 1).min(512));
        assert_eq!(prefix.winner, expected.map(|_| target));
        assert_eq!(prefix.ranked.len(), read);
        assert_eq!(orders.len(), 512 - read);
        if expected.is_none() {
            assert_eq!(prefix.totals.len(), budget);
        }
    }
    let full = policy_orders(rows(), &ledger, "m", 3, None, None).unwrap();
    assert_eq!(full.ranked.len(), 512);
    assert_eq!(full.totals.last(), Some(&5120));
    assert!(full.winner.is_none());
}

#[test]
fn profitable_prefix_matches_every_linear_cut_including_equal_rewards() {
    let mut totals = Vec::new();
    let mut rewards = Vec::new();
    for n in 0..=512 {
        for cost in (0..=130).chain([999_999_999, 1_000_000_000, MAX_COST]) {
            let active = rewards.iter().copied().take_while(|&v| v > cost);
            assert_eq!(profitable_prefix(&totals, cost), (active.clone().count(), active.sum()), "n={n} cost={cost}");
        }
        let next = if n < 4 { 1_000_000_000 } else { 129 - n / 4 };
        rewards.push(next);
        totals.push(totals.last().copied().unwrap_or(0) + next);
    }
}
