use super::cache::prefix_covers_removal;
use super::*;

#[test]
fn prefix_coverage_agrees_with_checking_every_payer_cap() {
    use std::cmp::Reverse;
    let entry = |payer: &str| (Reverse((1, Reverse("id".into()), 1, 0)), payer.into(), false);
    for size in [63, 64, 65, 96, 127, 128] {
        for a in 0..=size {
            for b in 0..=size - a {
                let c = size - a - b;
                let mut prefix = vec![entry("a"); a];
                prefix.resize(a + b, entry("b"));
                prefix.resize(size, entry("c"));
                let safe = (1..=64).all(|cap| a >= cap || a + b.min(cap) + c.min(cap) >= 64);
                assert_eq!(prefix_covers_removal(&prefix, "a"), safe, "{a}, {b}, {c}");
            }
        }
    }
}

#[test]
fn alternating_drafts_refresh_before_reusing_candidates() {
    let dir = std::env::temp_dir().join(format!("wtn-draft-groups-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let x = format!("check-{}", deals::hash(b"has x"));
    let y = format!("check-{}", deals::hash(b"has y"));
    let mut data = format!("check 6861732078\ncheck 6861732079\ndeposit p 100000\noffer steady p 15 {y}\n");
    for i in 0..160 {
        data += &format!("offer j{i} p 10 m {x}\n");
    }
    std::fs::write(&path, data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut session = Session::default();
    let mut check = |who: &str, proof: &str, text: &str, cap: usize| {
        let ledger = market.deals.read().unwrap();
        let args = json!({"ids":{"scope":"both","proof":proof},"text":text,"cost":1,"limit":64,"max_per_payer":cap});
        let result = draft_plan(ledger, who, &args, &mut session, &RouterCache::default()).unwrap();
        assert_eq!(result, draft_plan(ledger, who, &args, &mut Session::default(), &RouterCache::default()).unwrap());
        result
    };
    check("m", &x, "x", 64);
    check("m", &y, "y", 64);
    assert_eq!(check("m", &x, "bad", 64)["eligible"], 0);
    check("m", &y, "y", 64);
    let mut out = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(out, "cancel j0 p\noffer better p 30 m {x}").unwrap();
    assert_eq!(check("m", &x, "x", 64)["ids"][0], "better");
    check("m", &y, "y", 64);
    assert_eq!(check("m", &x, "x", 1)["ids"], json!(["better"]));
    check("m", &y, "y", 64);
    assert_eq!(check("other", &x, "x", 64)["eligible"], 0);
    assert_eq!(session.draft.as_deref().unwrap().recent.len(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rotating_one_group_beyond_capacity_still_reuses_rankings() {
    let mut cache = DraftCache::default();
    let marker = deals::Ledger::default().demand_marker("m");
    let mut hits = 0;
    let count = DRAFT_GROUPS + 1;
    for i in (0..count).cycle().take(2 * count) {
        let proof = format!("check-{i}");
        if cache.select(&proof, "open").is_some() {
            hits += 1;
        } else {
            let order = (std::cmp::Reverse((1, std::cmp::Reverse("id".into()), 1, 0)), "p".into(), false);
            cache.active = Some(Box::new(DraftGroup {
                marker: marker.clone(),
                maker_bytes: 1,
                proof: proof.into(),
                scope: "open".into(),
                scanned: 1,
                positive: 1,
                max_per_payer: 64,
                orders: vec![order.clone()],
                prefix: vec![order],
                payer_bound: 1,
                alternatives: Default::default(),
            }));
        }
        assert_eq!(cache.active.as_ref().unwrap().winners().len(), 1);
        assert!(cache.recent.len() < DRAFT_GROUPS && cache.recent.iter().map(|x| x.0).sum::<usize>() <= LIMIT);
    }
    assert!(hits >= DRAFT_GROUPS - 1);
    cache.active.as_mut().unwrap().maker_bytes = LIMIT;
    assert!(cache.select("new", "open").is_none());
    assert!(cache.select(&format!("check-{DRAFT_GROUPS}"), "open").is_none());
}

#[test]
fn swept_groups_match_fresh_drafts_and_never_keep_partial_long_ids() {
    let dir = std::env::temp_dir().join(format!("wtn-sweep-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let mut data = String::from("deposit p 1000000\ndeposit q 1000000\n");
    let mut proofs = vec![];
    for i in 0..6 {
        let rule = format!("has text{i}");
        data += &format!("check {}\n", lines::to_hex(rule.as_bytes()));
        proofs.push(format!("check-{}", deals::hash(rule.as_bytes())));
    }
    for i in 0..1200 {
        let payer = if i % 5 == 0 { "p" } else { "q" };
        data += &format!("offer j{i} {payer} {} m {}\n", 10 + i % 31, proofs[i % 6]);
    }
    let long = "복".repeat(30);
    data += &format!("offer {long} p 500 m {}\n", proofs[4]);
    std::fs::write(&path, data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut session = Session::default();
    let check = |m: &mut Market, s: &mut Session, i: usize, cap: usize| {
        let ledger = m.deals.read().unwrap();
        let args = json!({"ids":{"scope":"assigned","proof":proofs[i]},"text":format!("text{i}"),"cost":1,"limit":64,"max_per_payer":cap,"compare_payers":true});
        let got = draft_plan(ledger, "m", &args, s, &RouterCache::default()).unwrap();
        assert_eq!(got, draft_plan(ledger, "m", &args, &mut Session::default(), &RouterCache::default()).unwrap());
        got
    };
    for i in 0..3 {
        check(&mut market, &mut session, i, 64);
    }
    let kept = |i: usize| session.draft.as_deref().unwrap().recent.iter().any(|(_, g)| g.proof == proofs[i]);
    assert!(kept(3) && !kept(4) && kept(5));
    let mut out = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(out, "cancel j3 q\noffer best p 200 m {}", proofs[3]).unwrap();
    assert_eq!(check(&mut market, &mut session, 3, 64)["ids"][0], "best");
    assert_eq!(check(&mut market, &mut session, 4, 64)["ids"][0], long);
    check(&mut market, &mut session, 5, 1);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn short_draft_pages_survive_edits_and_expand_without_missing_winners() {
    let dir = std::env::temp_dir().join(format!("wtn-draft-pages-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let mut data = String::from("deposit p 1000000\ndeposit q 1000000\n");
    let proofs: Vec<_> = (0..8)
        .map(|i| {
            let rule = format!("has text{i}");
            data += &format!("check {}\n", lines::to_hex(rule.as_bytes()));
            format!("check-{}", deals::hash(rule.as_bytes()))
        })
        .collect();
    for i in 0..4096 {
        data += &format!("offer j{i} p 10 m {}\n", proofs[i % 8]);
    }
    std::fs::write(&path, data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut session = Session::default();
    let mut check = |s: &mut Session, i: usize, limit: usize, cap: usize| {
        let ledger = market.deals.read().unwrap();
        let args = json!({"ids":{"scope":"assigned","proof":proofs[i]},"text":format!("text{i}"),"cost":1,"limit":limit,"max_per_payer":cap});
        let result = draft_plan(ledger, "m", &args, s, &RouterCache::default()).unwrap();
        assert_eq!(result, draft_plan(ledger, "m", &args, &mut Session::default(), &RouterCache::default()).unwrap());
        result
    };
    for i in 0..3 {
        check(&mut session, i, 1, 64);
    }
    assert_eq!(
        session
            .draft
            .as_deref()
            .unwrap()
            .recent
            .iter()
            .filter(|(_, g)| g.prefix.len() == 1 && g.orders.is_empty())
            .count(),
        5
    );
    check(&mut session, 3, 1, 64);
    assert!(session.draft.as_deref().unwrap().active.as_ref().unwrap().orders.is_empty());
    let mut out = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(out, "offer best q 50 m {}", proofs[3]).unwrap();
    assert_eq!(check(&mut session, 3, 1, 64)["ids"], json!(["best"]));
    check(&mut session, 4, 1, 64);
    assert_eq!(session.draft.as_deref().unwrap().active.as_ref().unwrap().prefix.len(), 1);
    writeln!(out, "cancel best q").unwrap();
    check(&mut session, 3, 1, 64);
    assert_eq!(check(&mut session, 4, 64, 64)["ids"].as_array().unwrap().len(), 64);
    check(&mut session, 5, 3, 1);
    check(&mut session, 6, 8, 64);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn full_sweep_covers_page_boundaries_and_respects_the_cache_budget() {
    let dir = std::env::temp_dir().join(format!("wtn-full-sweep-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut data = String::from("deposit p 1000000\n");
    let proofs: Vec<_> = (0..DRAFT_GROUPS)
        .map(|i| {
            let rule = format!("has text{i}");
            data += &format!("check {}\n", lines::to_hex(rule.as_bytes()));
            let proof = format!("check-{}", deals::hash(rule.as_bytes()));
            for j in 0..66 {
                data += &format!("offer j{i}-{j:02} p 20 m {proof}\n");
            }
            proof
        })
        .collect();
    std::fs::write(dir.join("market.deals"), data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let ledger = market.deals.read().unwrap();
    for limit in [1, 32, 33, 64] {
        let mut session = Session::default();
        for (i, proof) in proofs.iter().enumerate() {
            let args =
                json!({"ids":{"scope":"assigned","proof":proof},"text":format!("text{i}"),"cost":1,"limit":limit});
            let got = draft_plan(ledger, "m", &args, &mut session, &RouterCache::default()).unwrap();
            let expected: Vec<_> = (0..limit).map(|j| format!("j{i}-{j:02}")).collect();
            assert_eq!(got["ids"], json!(expected));
            if i == 2 {
                let cached = &session.draft.as_deref().unwrap().recent;
                assert_eq!(cached.len(), DRAFT_GROUPS - 1);
                assert!(cached.iter().map(|x| x.0).sum::<usize>() <= LIMIT);
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn full_inline_sweep_moves_its_heap_to_the_cache() {
    let proof = "check-a";
    let mut group = SweepGroup::new(64);
    for i in (0..128).rev() {
        group.rank.add(&format!("j{i:03}"), 1, deals::Purse { free: 0, earned: 19 }, "payer", true);
    }
    group.scanned = 128;
    group.positive = 128;
    group.payers.insert("payer");
    let ptr = group.rank.best.as_slice().as_ptr();
    let mut sweep = DraftSweep::default();
    sweep.0.insert(proof, Some(group));
    let mut cache = DraftCache::default();
    sweep.save(&mut cache, &deals::Ledger::default().demand_marker("m"), "m", "assigned", Some(proof));
    let prefix = &cache.active.unwrap().prefix;
    assert_eq!(prefix.as_ptr(), ptr);
    assert_eq!(prefix.len(), 64);
    for (i, (std::cmp::Reverse((_, std::cmp::Reverse(id), ..)), payer, assigned)) in prefix.iter().enumerate() {
        assert_eq!(id.as_str(), format!("j{i:03}"));
        assert_eq!(payer.as_str(), "payer");
        assert!(*assigned);
    }
}

#[test]
fn draft_refill_restores_the_next_page_across_successive_departures() {
    let dir = std::env::temp_dir().join(format!("wtn-refill-pages-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let proof = format!("check-{}", deals::hash(b"has x"));
    let mut data = String::from("check 6861732078\ndeposit a 100000\ndeposit b 100000\ndeposit c 1000\n");
    for i in 0..500 {
        let payer = if i % 2 == 0 { "a" } else { "b" };
        data += &format!("offer j{i:03} {payer} 100 m {proof}\n");
    }
    data += &format!("offer low c 60 {proof}\n");
    std::fs::write(&path, data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut session = Session::default();
    let args = json!({"text":"x","ids":{"scope":"both","proof":proof},"limit":64,"cost":2,"compare_payers":true});
    for i in 0..=132 {
        let ledger = market.deals.read().unwrap();
        let page = draft_plan(ledger, "m", &args, &mut session, &RouterCache::default()).unwrap();
        assert_eq!(page["ids"][0], format!("j{i:03}"));
        assert_eq!(page["payer_comparison"]["earned"][0], 247);
        let prefix = &session.draft.as_deref().unwrap().active.as_ref().unwrap().prefix;
        assert!(prefix.len() >= 64, "step {i}");
        if i % 65 <= 1 || i % 65 == 64 {
            assert_eq!(page, draft_plan(ledger, "m", &args, &mut Session::default(), &RouterCache::default()).unwrap());
        }
        let payer = if i % 2 == 0 { "a" } else { "b" };
        market.deals.add(&format!("cancel j{i:03} {payer}")).unwrap();
    }
    std::fs::remove_dir_all(dir).unwrap();
}
