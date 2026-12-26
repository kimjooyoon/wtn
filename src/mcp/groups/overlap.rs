use super::*;

#[test]
fn sparse_group_keeps_exact_width_stride_and_visible_maker() {
    let mut ledger = deals::Ledger::default();
    ledger.add(0, "deposit p 10000").unwrap();
    let proof = format!("sha256-{}", "a".repeat(64));
    for (id, by) in [
        ("한01", ""),
        ("한0001", ""),
        ("한0000", ""),
        ("한0005", " m"),
        ("한0011", " mm"),
        ("한0003", ""),
        ("한0009", ""),
        ("한0013", ""),
        ("한00001", ""),
        ("다0001", ""),
    ] {
        ledger.add(0, &format!("offer {id} p 20{by} {proof}")).unwrap();
    }
    ledger.settle();
    let mut plans = vec![json!({"candidates":{"prefix":"한","first":"0001","step":4,"count":1024}}); 4];
    let ids = sparse_group(&ledger, "m", &plans).unwrap();
    assert_eq!(ids, [0, 1, 3, 5, 9, 13]);
    let spec = &plans[0]["candidates"];
    let selected = selected_numbers(job_range(spec).unwrap().2, Some(&ids), spec);
    assert_eq!(selected.collect::<Vec<_>>(), [1, 5, 9, 13]);
    plans[0]["candidates"]["prefix"] = json!("다");
    assert!(sparse_group(&ledger, "m", &plans).is_none());
}

#[test]
fn interleaved_first_slots_still_check_all_later_jobs() {
    let a = "reuse a m src\nreuse c m src\nreuse e m src\n";
    let b = "reuse b m src\nreuse d m src\nreuse f m src\n";
    let c = "reuse x m src\nreuse y m src\nreuse z m src\n";
    assert!(!group_overlaps([a, b, c].into_iter(), 9));
    assert!(group_overlaps([a, b, c, c].into_iter(), 12));
    assert!(group_overlaps([a, b, c, a].into_iter(), 12));
}

#[test]
fn group_bounds_use_interior_extremes_and_resolve_interleaved_jobs() {
    let a = "reuse 한3 m src\nreuse 한1 m src\nreuse 한9 m src\nreuse 한5 m src\n";
    let b = "reuse 한8 m src\nreuse 한2 m src\nreuse 한4 m src\n";
    let c = "reuse 가 m src\nreuse 나 m src\nreuse 다 m src\n";
    let d = "reuse 한99 m src\nreuse 한9 m src\nreuse 한91 m src\n";
    let e = "reuse 한0 m src\nreuse 한1 m src\nreuse 한01 m src\n";
    assert!(!group_overlaps([a, c].into_iter(), 7));
    assert!(!group_overlaps([c, b, a].into_iter(), 10));
    assert!(group_overlaps([d, c, a].into_iter(), 10));
    assert!(group_overlaps([c, a, e].into_iter(), 10));
    assert!(group_overlaps([a, a].into_iter(), 8));
}

#[test]
fn repriced_ranges_keep_one_disjoint_origin_and_recheck_terms() {
    let dir = std::env::temp_dir().join(format!("wtn-reprice-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 50000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..900 {
        text += &format!("offer j{i:04} p 20 {h}\n");
    }
    std::fs::write(&path, &text).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 6] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let plan = |slot, first, unit| json!({"slot":slot,"candidates":{"prefix":"j","first":first,"count":300},"unit_cost":unit,"min_margin":1,"limit":300});
    let group = |a, b| json!({"plans":[a,b],"range_ids":true,"group_ticket":true});
    let first =
        prepare_group(&mut m, "m", &mut sessions, &mut None, &mut group(plan(0, "0000", 1), plan(1, "0300", 2)))
            .unwrap();
    let mut next = group(plan(2, "0000", 3), plan(3, "0300", 4));
    let rev = first["revision"].as_str().unwrap();
    let plans = next["plans"].as_array().unwrap();
    assert!(reviewed_ranges(&sessions, plans, "m", rev).is_some());
    assert!(reviewed_ranges(&sessions, plans, "other", rev).is_none());
    assert!(reviewed_ranges(&sessions, plans, "m", "other").is_none());
    for (field, bad) in [("limit", 299), ("unit_cost", 19)] {
        let mut invalid = next.clone();
        invalid["plans"][1][field] = bad.into();
        assert!(reviewed_ranges(&sessions, invalid["plans"].as_array().unwrap(), "m", rev).is_none());
    }
    let mut rejected = next.clone();
    rejected["plans"][1]["min_margin"] = 100000.into();
    assert!(prepare_group(&mut m, "m", &mut sessions, &mut None, &mut rejected).is_err());
    assert!(sessions[2].pending.is_none());
    let priced = prepare_group(&mut m, "m", &mut sessions, &mut None, &mut next).unwrap();
    assert_eq!(priced["results"][0]["margin"], 4800);
    assert!(Rc::ptr_eq(&sessions[0].pending.as_ref().unwrap().events, &sessions[2].pending.as_ref().unwrap().events));
    prepare_group(&mut m, "m", &mut sessions, &mut None, &mut group(plan(4, "0600", 1), plan(5, "0000", 2))).unwrap();
    let mut mixed = group(plan(2, "0000", 3), plan(3, "0000", 4));
    assert!(prepare_group(&mut m, "m", &mut sessions, &mut None, &mut mixed).unwrap_err().contains("Overlapping"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let args = json!({"tickets":priced["group_ticket"]});
    assert_eq!(commit_group(&mut m, "m", &mut sessions, &args).unwrap()["status"], "paid");
    assert!(commit_group(&mut m, "m", &mut sessions, &json!({"tickets":first["group_ticket"]})).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap().matches("reuse ").count(), 600);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn group_ranges_check_overlaps_before_releasing_events_and_preserve_review_order() {
    let dir = std::env::temp_dir().join(format!("wtn-group-ranges-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let h = format!("sha256-{}", deals::hash(b"x"));
    let mut text = format!("deposit p 50000\noffer src p 10 {h}\nprove src m 78\n");
    for i in 0..600 {
        text += &format!("offer j{i:04} p 20 {h}\n");
    }
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let plan = |slot, first| json!({"slot":slot,"candidates":{"prefix":"j","first":first,"step":2,"count":300},"unit_cost":1,"min_margin":1,"limit":300});
    let plans = json!([plan(1, "0001"), plan(0, "0000")]);
    let ordinary = prepare_group(&mut market, "m", &mut sessions, &mut None, &mut json!({"plans":plans})).unwrap();
    let ranged =
        prepare_group(&mut market, "m", &mut sessions, &mut None, &mut json!({"plans":plans,"range_ids":true}))
            .unwrap();
    for i in 0..2 {
        assert_eq!(ranged["results"][i]["ids"], plans[i]["candidates"]);
        assert_eq!(ranged["results"][i]["ticket"], ordinary["results"][i]["ticket"]);
        let batch = sessions[i].pending.as_ref().unwrap();
        assert_eq!(batch.events.text.capacity(), 0);
        assert!(batch.events.range.is_some());
    }
    let compact = prepare_group(
        &mut market,
        "m",
        &mut sessions,
        &mut None,
        &mut json!({"plans":plans,"range_ids":true,"compact":true,"group_ticket":true}),
    )
    .unwrap();
    for (i, row) in compact["rows"].as_array().unwrap().iter().enumerate() {
        let columns = compact["columns"].as_array().unwrap();
        assert_eq!(columns.len(), row.as_array().unwrap().len());
        for (key, value) in columns.iter().zip(row.as_array().unwrap()) {
            assert_eq!(value, &ranged["results"][i][key.as_str().unwrap()]);
        }
    }
    let mut conflict = json!({"plans":[plan(0,"0000"),plan(1,"0000")],"range_ids":true});
    assert!(
        prepare_group(&mut market, "m", &mut sessions, &mut None, &mut conflict).unwrap_err().contains("Overlapping")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let args = json!({"tickets":compact["group_ticket"]});
    let paid = commit_group(&mut market, "m", &mut sessions, &args).unwrap();
    assert_eq!(paid["status"], "paid");
    for start in [1, 0] {
        for i in (start..600).step_by(2) {
            text += &format!("reuse j{i:04} m src\n");
        }
    }
    assert!(commit_group(&mut market, "m", &mut sessions, &args).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn disjoint_candidates_require_a_common_prefix_and_nonintersecting_bounds() {
    let plan = |prefix: &str, first: &str, count: u32| json!({"candidates":{"prefix":prefix,"first":first,"count":count,"grow":true}});
    let gaps = json!({"candidates":{"prefix":"j","first":"09","gaps":"1 5"}});
    assert!(disjoint_candidates(&[plan("j", "16", 2), gaps.clone(), plan("j", "1", 8)]));
    assert!(!disjoint_candidates(&[plan("j", "015", 2), gaps.clone()]));
    assert!(!disjoint_candidates(&[plan("j", "11", 1), gaps]));
    assert!(!disjoint_candidates(&[plan("j", "9", 2), plan("j1", "0", 1)]));
    assert!(!disjoint_candidates(&[plan("j", "9", 2), plan("j", "10", 1)]));
    assert!(!disjoint_candidates(&[plan("j", "1", 0)]));
    assert!(!disjoint_candidates(&[json!({"candidates":["j1"]})]));
}

#[test]
fn strided_ranges_match_expanded_numbers_and_reject_hidden_collisions() {
    let lane = |start: u32, step: u32, count: u32| json!({"prefix":"j","first":start.to_string(),"count":count,"step":step,"grow":true});
    for step in 2..=12 {
        for offset in 0..=4 * step {
            let a = lane(8, step, 5);
            let b = lane(8 + offset, step, 3);
            let expanded = |r| job_range(r).unwrap().2.collect::<Vec<_>>();
            let left = expanded(&a);
            let right = expanded(&b);
            assert_eq!(disjoint_ranges([&b, &a].into_iter()), left.iter().all(|n| !right.contains(n)));
        }
    }
    let a = lane(9, 3, 4);
    let b = lane(10, 3, 4);
    let c = lane(21, 3, 2);
    assert!(disjoint_ranges([&c, &b, &a].into_iter()));
    assert!(!disjoint_ranges([&a, &b, &lane(18, 3, 2)].into_iter()));
    assert!(!disjoint_ranges([&a, &b, &lane(11, 2, 4)].into_iter()));
    assert!(!disjoint_ranges([&a, &b, &json!({"prefix":"j","first":"11","gaps":"1 4"})].into_iter()));
    let ledger = deals::Ledger::default();
    let costs = || vec![json!({"count":4,"cost":1}), json!({"count":4,"cost":2})];
    for summary in [true, false] {
        let read = |ids: Value| batch_earnings(&ledger, "m", &ids, costs(), summary).unwrap();
        assert_eq!(read(json!({"ranges":[b,a]})), read(json!("j10 j13 j16 j19 j9 j12 j15 j18")));
    }
}
