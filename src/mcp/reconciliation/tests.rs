use super::*;

#[test]
fn exact_ranges_reproduce_order_padding_and_growth_or_keep_the_text() {
    for (prefix, first, step, count) in [("한-7-", "0098", 7, 32), ("", "999", 1, 512), ("x000", "00000", 2, 32768)] {
        let names = (0..count)
            .map(|i| format!("{prefix}{:0width$}", first.parse::<usize>().unwrap() + i * step, width = first.len()))
            .collect::<Vec<_>>();
        let encoded = ordered_range(names.iter().map(String::as_str)).unwrap();
        let (_, mut ids) = compact_jobs(&encoded).unwrap();
        for name in &names {
            assert_eq!(ids.next(), Some(name.as_str()));
        }
        assert!(ids.next().is_none());
    }
    let base = (0..100).map(|i| format!("job{i:03}")).collect::<Vec<_>>();
    for end in ["099", "098", "102", "0100", "+100", "10", "100a", "1000000000"] {
        let last = format!("job{end}");
        assert!(ordered_range(base.iter().map(String::as_str).chain([last.as_str()])).is_none());
    }
    assert!(ordered_range(["x1", "x2"].into_iter()).is_none());
}

#[test]
fn uncertain_observations_bind_visible_jobs_to_the_read_revision_only() {
    let dir = std::env::temp_dir().join(format!("wtn-observe-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let initial = format!("deposit p 500\noffer a p 20 {hash}\noffer b p 30 {hash}\nprove b m 78\n");
    std::fs::write(&path, &initial).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut result = uncertain_exact(
        "written but revision uncertain: test".into(),
        "old",
        "m",
        "reuse b m src\nreuse a m src\nreuse c m src\n",
        7,
        false,
    )
    .unwrap();
    let first = observe_uncertain(&mut m, &result).unwrap();
    assert_eq!(first["counts"], json!({"paid":1,"offered":1,"missing":1}));
    assert_eq!(first["cost"], 7);
    assert_eq!(first["gross"], 30);
    result["verify_costs"] = json!([{"count":1,"cost":2},{"count":2,"cost":5}]);
    let grouped = observe_uncertain(&mut m, &result).unwrap();
    assert_eq!(grouped["revision"], first["revision"]);
    assert_eq!(grouped["rows"][0][8], json!({"paid":1}));
    assert_eq!(grouped["rows"][1][8], json!({"offered":1,"missing":1}));
    let changed = format!("{initial}reuse a m b\n");
    std::fs::write(&path, &changed).unwrap();
    let later = observe_uncertain(&mut m, &result).unwrap();
    assert_ne!(later["revision"], first["revision"]);
    assert_eq!(later["rows"][1][8], json!({"paid":1,"missing":1}));
    assert_eq!(result["retry"], false);
    assert_eq!(result["status"], "revision_uncertain");
    assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn uncertain_writes_identify_only_attempted_ids_and_never_signal_payment() {
    let events = "reuse x m src\nreuse 누락 m src\nreuse later m src\n";
    for status in ["durability", "revision"] {
        let message = format!("written but {status} uncertain: test");
        let value =
            uncertain_exact(message, "old", "m", &events[..events.find("reuse later").unwrap()], 5, true).unwrap();
        assert_eq!(value["status"], format!("{status}_uncertain"));
        assert_eq!(value["previous_revision"], "old");
        assert_eq!(value["verify_ids"], "x 누락");
        assert_eq!(value["who"], "m");
        assert_eq!(value["cost"], 5);
        assert_eq!(value["retry"], false);
        for key in ["next", "next_revision", "earnings", "reconcile_ids", "ticket"] {
            assert!(value.get(key).is_none());
        }
    }
    for error in ["ledger_changed", "statement 2: written but durability uncertain: test"] {
        assert_eq!(uncertain_exact(error.into(), "old", "m", events, 5, true).unwrap_err(), error);
    }
}

#[test]
fn summary_keeps_paid_state_and_reconciliation_ids_on_receipt_failures() {
    let dir = std::env::temp_dir().join(format!("wtn-reconcile-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("market.deals"), "deposit p 100\noffer x p 10\n").unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let (_, rev) = market.deals.read_versioned().unwrap();
    let events = "reuse x m src\nreuse 누락 m src\n";
    let mut partial = json!({"status":"paid"});
    let receipt = earnings(market.deals.read().unwrap(), "m", Jobs::Published(events), 0, true);
    attach_earnings(&mut partial, &rev, events, true, receipt);
    assert_eq!(partial["earnings"]["counts"], json!({"offered":1,"missing":1}));
    let mut absent = json!({"status":"paid"});
    attach_earnings(&mut absent, &rev, events, true, Err("receipt unavailable".into()));
    assert!(absent["earnings_error"].is_string());
    for r in [partial, absent] {
        assert_eq!(r["status"], "paid");
        assert_eq!(r["reconcile_ids"], "x 누락");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ordered_groups_preserve_rank_and_reject_overlapping_or_irregular_runs() {
    let run = |first: usize| (first..first + 96).step_by(3).map(|n| format!("한{n:03}")).collect::<Vec<_>>().join(" ");
    let (a, b, c) = (run(2), run(1), run(0));
    let grouped = ordered_groups(&format!("{a} {b} {c}")).unwrap();
    let expected = [2, 1, 0].map(|i| json!({"prefix":"한","first":format!("{i:03}"),"count":32,"step":3}));
    assert_eq!(grouped["ranges"], json!(expected));
    for input in [format!("{a} {a}"), format!("{a} {b} x"), format!("{a}  {b}"), a] {
        assert!(ordered_groups(&input).is_none());
    }
}

#[test]
fn reconciliation_ranges_keep_ticket_order_across_interleaved_lanes() {
    let events = |start: usize, step: usize| {
        (0..32).map(|i| format!("reuse 일{:04} m src\n", start + i * step)).collect::<String>()
    };
    let (a, b) = (events(100, 2), events(0, 1));
    let ranges = verification_ids(&[&a, &b], true);
    assert_eq!(ranges["ranges"][0], json!({"prefix":"일","first":"0100","step":2,"count":32}));
    assert_eq!(ranges["ranges"][1], json!({"prefix":"일","first":"0000","count":32}));
    assert_eq!(verification_ids(&[&a, &b], false), joined_ids(published_ids(&a).chain(published_ids(&b))));
    let c = events(101, 2);
    let lanes = verification_ids(&[&c, &a], true);
    assert_eq!(lanes["ranges"][0]["first"], "0101");
    assert_eq!(lanes["ranges"][1]["first"], "0100");
    assert_eq!(verification_ids(&[&a, &events(162, 2)], true), verification_ids(&[&a, &events(162, 2)], false));
    assert!(verification_ids(&[&a, "reuse x m src\n"], true).is_string());
}
