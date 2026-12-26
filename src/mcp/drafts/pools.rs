use super::batch::shared_drafts;
use super::*;

#[test]
fn payer_curves_match_independent_caps_with_open_and_assigned_orders() {
    use std::cmp::Reverse;
    for width in [1usize, 2, 3, 7, 31, 64, 97] {
        let rows: Vec<DraftEntry> = (0usize..257)
            .map(|i| {
                let payer = if i < 70 && width == 7 { 0 } else { (i * 31 + i / 3) % width };
                (
                    Reverse((1_000_000_000 - (i / 4) as u64, Reverse(format!("id{i:03}").into()), 0, 0)),
                    format!("p{payer}").into(),
                    i % 5 != 1,
                )
            })
            .collect();
        for limit in 1usize..=64 {
            for len in [0, limit - 1, limit, limit + 1, rows.len()] {
                let input = &rows[..len];
                let curve = DraftChoices::compare(Cow::Borrowed(input), limit);
                for cap in 1..=limit {
                    let mut by_payer = std::collections::BTreeMap::new();
                    let (mut count, mut earned) = (0usize, 0u64);
                    for (Reverse((amount, ..)), payer, assigned) in input {
                        let (used, total) = by_payer.entry(payer).or_insert((0usize, 0u64));
                        if *used == cap {
                            continue;
                        }
                        *used += 1;
                        earned += amount;
                        if *assigned {
                            *total += amount;
                        }
                        count += 1;
                        if count == limit {
                            break;
                        }
                    }
                    let sum = by_payer.values().map(|(_, n)| n).sum::<u64>();
                    let largest = by_payer.values().map(|(_, n)| *n).max().unwrap_or(0);
                    assert_eq!(
                        (curve.counts[cap - 1], curve.earned[cap - 1], curve.assigned_without_largest[cap - 1]),
                        (count, earned, sum - largest),
                        "width={width} limit={limit} len={len} cap={cap}"
                    );
                }
            }
        }
    }
}

#[test]
fn shared_drafts_keep_only_matches_and_expand_for_unseen_payers() {
    let dir = std::env::temp_dir().join(format!("wtn-shared-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut data = String::from("deposit a 1000000\ndeposit b 1000000\ndeposit c 1000000\n");
    let mut proofs = Vec::new();
    for i in 0..8 {
        let rule = format!("has z{i}");
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        data += &format!("check {}\n", lines::to_hex(rule.as_bytes()));
        for j in 0..256 {
            let payer = if j % 2 == 0 { "a" } else { "b" };
            data += &format!("offer j{i}-{j:03} {payer} 20 m {proof}\n");
        }
        if i == 5 {
            data += &format!("offer last c 10 m {proof}\n");
        }
        proofs.push(proof);
    }
    std::fs::write(dir.join("market.deals"), data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let ledger = market.deals.read().unwrap();
    let mut s = Session::default();
    let cache = RouterCache::default();
    let plans = json!({"proofs":proofs,"texts":["z3 z5","z1"],"cost":2});
    let result = shared_drafts(ledger, "m", &plans, &mut s, &cache).unwrap();
    assert_eq!(result["proof_index"], 1);
    assert_eq!(result["index"], 1);
    assert_eq!(result["item"]["earned"], 1216);
    assert_eq!(s.draft.as_deref().unwrap().recent.len(), 2);
    for group in
        s.draft.as_deref().unwrap().recent.iter().map(|(_, g)| g).chain(s.draft.as_deref().unwrap().active.iter())
    {
        assert!([1, 3, 5].iter().any(|&i| proofs[i] == group.proof));
        assert!(group.alternatives.get().is_none());
    }
    for (i, count) in [(1, 2), (3, 2), (5, 3)] {
        let plan = json!({"ids":{"proof":proofs[i],"scope":"assigned"},"text":format!("z{i}"),"cost":2,"limit":64,"compare_payers":true,"max_per_payer":1});
        let got = draft_plan(ledger, "m", &plan, &mut s, &cache).unwrap();
        assert_eq!(got["ids"].as_array().unwrap().len(), count);
        assert_eq!(got["payer_comparison"]["counts"][0], count);
        assert_eq!(got, draft_plan(ledger, "m", &plan, &mut Session::default(), &cache).unwrap());
    }
    assert!(s.draft.as_deref().unwrap().active.as_ref().unwrap().alternatives.get().is_some());
    for (edit, expected) in [(format!("offer higher c 100 m {}", proofs[5]), 5), ("cancel higher c".into(), 1)] {
        market.deals.add(&edit).unwrap();
        let ledger = market.deals.read().unwrap();
        let warm = shared_drafts(ledger, "m", &plans, &mut s, &cache).unwrap();
        assert_eq!(warm["proof_index"], expected);
        assert_eq!(warm, shared_drafts(ledger, "m", &plans, &mut Session::default(), &cache).unwrap());
    }
    for preferred in [0, 1, 3, 5, 7, 49] {
        s.drafts().preferred = preferred;
        assert_eq!(shared_drafts(market.deals.read().unwrap(), "m", &plans, &mut s, &cache).unwrap(), result);
        assert_eq!(s.draft.as_deref().unwrap().preferred, 1);
    }
    let group = s.drafts().active.as_deref_mut().unwrap();
    assert_eq!(group.earnings_ceiling(64), Some(1216));
    group.prefix.truncate(63);
    assert_eq!(group.earnings_ceiling(64), None);
    assert_eq!(group.earnings_ceiling(63), Some(1197));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cold_batch_only_seeds_requested_proofs_at_their_largest_page() {
    let dir = std::env::temp_dir().join(format!("wtn-cold-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut data = String::from("deposit p 1000000\n");
    let mut plans = Vec::new();
    for i in 0..160 {
        let rule = format!("has term{i}");
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        data += &format!("check {}\n", lines::to_hex(rule.as_bytes()));
        if i != 159 {
            for j in 0..32 {
                data += &format!("offer j{i}-{j:02} p 20 m {proof}\n");
            }
        }
        if i % 2 == 1 {
            plans.push(json!({"text":format!("term{i}"),"ids":{"scope":"assigned","proof":proof},"limit":1,"cost":5}));
        }
    }
    let mut larger = plans[0].clone();
    larger["limit"] = json!(17);
    plans.push(larger);
    std::fs::write(dir.join("market.deals"), data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let ledger = market.deals.read().unwrap();
    let mut s = Session::default();
    assert!(s.drafts().prepare(ledger, "m", &plans, plans[0]["ids"]["proof"].as_str().unwrap()));
    assert_eq!(s.draft.as_deref().unwrap().active.as_ref().unwrap().prefix.len(), 17);
    assert_eq!(s.draft.as_deref().unwrap().recent.len(), 79);
    assert_eq!(s.draft.as_deref().unwrap().recent.iter().map(|(_, g)| g.prefix.len()).sum::<usize>(), 78);
    for plan in &plans {
        let got = draft_plan(ledger, "m", plan, &mut s, &RouterCache::default()).unwrap();
        assert_eq!(got, draft_plan(ledger, "m", plan, &mut Session::default(), &RouterCache::default()).unwrap());
    }
    for field in ["scope", "cap", "compare"] {
        let mut mixed = plans.clone();
        match field {
            "scope" => mixed[1]["ids"]["scope"] = json!("open"),
            "cap" => mixed[1]["max_per_payer"] = json!(2),
            _ => {
                for plan in &mut mixed {
                    plan["compare_payers"] = json!(true);
                }
            }
        }
        let mut cache = DraftCache::default();
        assert!(!cache.prepare(ledger, "m", &mixed, mixed[0]["ids"]["proof"].as_str().unwrap()));
        assert!(cache.active.is_none() && cache.recent.is_empty());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn warm_batches_reuse_disjoint_pages_and_rebuild_after_cancellations() {
    let dir = std::env::temp_dir().join(format!("wtn-warm-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let mut data = String::from("deposit p 1000000\n");
    let mut plans = Vec::new();
    for i in 0..128 {
        let rule = format!("has term{i}");
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        data += &format!("check {}\n", lines::to_hex(rule.as_bytes()));
        for j in 0..32 {
            data += &format!("offer j{i}-{j:02} p 20 m {proof}\n");
        }
        plans.push(json!({"text":format!("term{i}"),"ids":{"scope":"assigned","proof":proof},"limit":1,"cost":5}));
    }
    std::fs::write(&path, data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let tool = TOOLS.iter().find(|t| t.0 == "draft_plans").unwrap();
    let mut session = Session::default();
    let mut read = |start: usize, changed: bool, best: bool| {
        let mut args = json!({"who":"m","plans":&plans[start..start+64],"best_only":best});
        let r = tool.run(&mut market, None, &mut args, &mut session, (&[], &[]), &mut RouterCache::default()).unwrap();
        if best {
            assert_eq!(r["index"], 0);
            assert_eq!(r["item"]["ids"], json!([format!("j{start}-00")]));
        } else {
            for i in start..start + 64 {
                let j = usize::from(changed && (1..64).contains(&i));
                assert_eq!(r["items"][i - start]["ids"], json!([format!("j{i}-{j:02}")]));
            }
        }
        let cache = session.draft.as_deref().unwrap();
        let mut seen = std::collections::HashSet::new();
        for g in cache.recent.iter().map(|(_, g)| g).chain(cache.active.iter()) {
            assert!(seen.insert(&g.proof));
            assert_eq!(g.prefix.len(), 1);
        }
        assert!(cache.recent.iter().map(|x| x.0).sum::<usize>() <= LIMIT);
        seen.len()
    };
    assert_eq!(read(0, false, false), 64);
    assert_eq!(read(64, false, true), 128);
    assert_eq!(read(0, false, true), 128);
    let mut out = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    for i in 1..64 {
        writeln!(out, "cancel j{i}-00 p").unwrap();
    }
    assert_eq!(read(0, true, false), 128);
    assert_eq!(read(64, true, false), 128);
    assert_eq!(read(0, true, false), 128);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_draft_sets_keep_exactly_the_union_of_winners_across_caps() {
    use std::cmp::Reverse;
    for limit in [1, 2, 3, 7, 10, 31, 63, 64] {
        for payers in [1, 3, 9, 64, 512] {
            let mut all = Vec::new();
            let mut kept = Vec::new();
            let mut cutoff = DraftCutoff::default();
            for i in 0..1800 {
                let id = format!("j{:04}", (i * 719) % 1801);
                let payer = format!("long-계정-with-an-external-name-{}", if i < 200 { 0 } else { i % payers });
                let earned = 1 + ((i * 11 + i / 99) % 17) as u64;
                let row: DraftEntry =
                    (Reverse((earned, Reverse(id.as_str().into()), 1, 0)), payer.as_str().into(), i % 3 == 0);
                all.push(row.clone());
                if !cutoff.excludes(&kept, &payer, earned, &id) {
                    kept.push(row);
                    if kept.len() == cutoff.end + limit {
                        cutoff.reduce(&mut kept, limit);
                    }
                }
            }
            cutoff.reduce(&mut kept, limit);
            all.sort_unstable();
            let mut union = std::collections::BTreeSet::new();
            for cap in 1..=limit {
                let winners = pick_cap(&all, cap, limit);
                assert_eq!(pick_cap(&kept, cap, limit), winners);
                union.extend(winners);
            }
            assert_eq!(kept, union.into_iter().collect::<Vec<_>>());
            assert!(cutoff.seen.len() <= limit);
        }
    }
}

#[test]
fn shared_draft_sets_do_not_reuse_verdicts_across_rules_or_texts() {
    use crate::tests::{CHECK, CHECK_HASH};
    let dir = std::env::temp_dir().join(format!("wtn-verdicts-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let x = format!("check-{}", deals::hash(b"has x"));
    let y = format!("sha256-{}", deals::hash(b"y"));
    let program = format!("check-{CHECK_HASH}");
    let mut data = format!("deposit p 10000\ncheck {CHECK}\ncheck 6861732078\n");
    for (i, proof) in [&x, &x, &program, &program, &y, &y, &x, &program].into_iter().enumerate() {
        data += &format!("offer j{i} p 100 m {proof}\n");
    }
    std::fs::write(dir.join("market.deals"), data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let ledger = market.deals.read().unwrap();
    let mut session = Session::default();
    for (text, ids) in [("x", json!(["j0", "j1", "j6"])), ("y", json!(["j4", "j5"])), ("z", json!([]))] {
        for compare in [false, true] {
            let args = json!({"ids":"j0 j1 j2 j3 j4 j5 j6 j7","text":text,"cost":1,"compare_payers":compare});
            let result = draft_plan(ledger, "m", &args, &mut session, &RouterCache::default()).unwrap();
            assert_eq!(result["ids"], ids);
            assert_eq!(result["skipped_programs"], 3);
            assert_eq!(result["scanned"], 8);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
