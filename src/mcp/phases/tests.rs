use super::*;

#[test]
fn incremental_phase_pages_match_reloads_across_storage_modes() {
    let ids = json!({"prefix":"한","first":"990","step":3,"grow":true,"count":512});
    let mut ledger = deals::Ledger::default();
    ledger.add(0, "deposit p 100000").unwrap();
    let mut cache = None;
    let mut check = |l: &deals::Ledger, version: &str| {
        PhasePage::refresh_range(&mut cache, l, version, &ids).unwrap();
        let mut clean = None;
        PhasePage::refresh_range(&mut clean, l, version, &ids).unwrap();
        let page = cache.as_ref().unwrap();
        let full = clean.unwrap();
        assert_eq!(page.counts, full.counts);
        assert_eq!(page.render(0, 2, false, None), full.render(0, 2, false, None));
        let windows = [[0, 0, 512, 1], [1, 1, 256, 2], [2, 511, 1, 1]];
        assert_eq!(page.rows(0, 2, &windows), full.rows(0, 2, &windows));
        assert_eq!(page.version, version);
        match page.data {
            PhaseData::Runs(_) => 0,
            PhaseData::Bits(ref bits) => {
                if bits.high.is_empty() {
                    1
                } else {
                    2
                }
            }
            PhaseData::Text(_) => 3,
        }
    };
    assert_eq!(check(&ledger, "initial"), 0);
    for id in ["한0990", "한991", "한2526", "한990", "한2523"] {
        ledger.add(0, &format!("offer {id} p 10")).unwrap();
    }
    assert_eq!(check(&ledger, "ends"), 0);
    for i in (2..510).step_by(2) {
        ledger.add(0, &format!("offer 한{} p 10", 990 + i * 3)).unwrap();
    }
    assert_eq!(check(&ledger, "dense"), 1);
    ledger.add(0, "cancel 한990 p").unwrap();
    assert_eq!(check(&ledger, "third"), 2);
    ledger.add(0, "offer 한993 p 10").unwrap();
    check(&ledger, "text");
    for i in 0..257 {
        ledger.add(0, &format!("offer other{i} p 10")).unwrap();
    }
    check(&ledger, "expired");
    ledger.add(0, "offer other258 p 10").unwrap();
    check(&ledger, "outside");
    assert_eq!(check(&deals::Ledger::default(), "different"), 0);
}

#[test]
fn phase_page_rechecks_revision_and_preserves_repeat_counts_and_order() {
    let dir = std::env::temp_dir().join(format!("wtn-phase-page-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let mut text = String::from("deposit p 1000000\ndeposit m 1000000\noffer j0990 p 10 m\noffer j1002 p 10 m\n");
    std::fs::write(&path, &text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let tool = TOOLS.iter().find(|t| t.0 == "phases").unwrap();
    let mut cache = RouterCache::default();
    let mut session = Session::default();
    let mut query = |mut args: Value| tool.run(&mut market, None, &mut args, &mut session, (&[], &[]), &mut cache);
    let ids = json!({"prefix":"j","first":"0990","step":3,"count":256});
    let packed = (0..256).map(|i| format!("j{:04}", 990 + i * 3)).collect::<Vec<_>>().join(" ");
    let mut check = |repeat, counts| {
        let call = |ids: Value| json!({"ids":ids,"repeat":repeat,"counts_only":counts,"revision":"latest"});
        let first = query(call(ids.clone())).unwrap();
        assert_eq!(first, query(call(json!(packed))).unwrap());
        first
    };
    let old = check(1, false);
    check(128, true);
    check(2, false);
    text.push_str("claim j0990 m\n");
    std::fs::write(&path, &text).unwrap();
    let fresh = check(1, false);
    assert_ne!(fresh["revision"], old["revision"]);
    assert_ne!(fresh["codes"], old["codes"]);
    assert!(query(json!({"ids":ids,"revision":old["revision"]})).unwrap_err().starts_with("ledger_changed"));
    assert_eq!(query(json!({"ids":ids})).unwrap()["codes"], fresh["codes"]);
    let other = json!({"prefix":"missing","first":"0000","count":256});
    assert_eq!(
        query(json!({"ids":other,"counts_only":true,"repeat":128})).unwrap()["counts"],
        json!({"missing":32768})
    );
    assert_eq!(query(json!({"ids":other})).unwrap()["codes"], "A".repeat(256));
    assert!(matches!(cache.phases.unwrap().data, PhaseData::Runs(_)));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn watch_baseline_retries_revalidate_slots_replacements_and_ledger_reloads() {
    let dir = std::env::temp_dir().join(format!("wtn-retry-slots-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let text = "deposit p 200\n";
    std::fs::write(&path, text).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions =
        [0, 1].map(|i| Session { slot: Some(i), ready: true, reset_watches: true, ..Session::default() });
    let mut cache = RouterCache::default();
    let mut ask = |slot: usize, name: &str, args: Value| {
        let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        reply(&mut market, None, false, &mut sessions, &mut cache, req).unwrap()["result"]["structuredContent"].take()
    };
    let range = json!({"ids":{"prefix":"j","first":"000","count":256},"counts_only":true});
    let first = ask(0, "watch_phases", range.clone());
    assert_eq!(first["counts"], json!({"missing":256}));
    assert_eq!(ask(0, "watch_phases", range.clone()), first);
    assert_eq!(ask(1, "watch_phases", range.clone()), first);
    let poll = json!({"watch":first["watch"]});
    assert_eq!(ask(1, "phase_changes", poll.clone())["changes"], json!({}));
    let other = ask(1, "watch_phases", json!({"ids":["j007"]}));
    assert_ne!(other["watch"], first["watch"]);
    assert_eq!(ask(1, "watch_phases", range.clone()), first);
    assert_eq!(ask(1, "phase_changes", poll.clone())["changes"], json!({}));
    std::fs::write(&path, format!("{text}offer j007 p 10\n")).unwrap();
    let fresh = ask(1, "watch_phases", range.clone());
    assert_ne!(fresh["watch"], first["watch"]);
    assert_eq!(fresh["counts"], json!({"missing":255,"offered":1}));
    assert_eq!(ask(0, "phase_changes", poll.clone())["changes"], json!({"offered":[7]}));
    std::fs::write(&path, text).unwrap();
    assert_eq!(ask(1, "watch_phases", range), first);
    assert_eq!(ask(1, "phase_changes", poll)["changes"], json!({}));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn phase_windows_match_direct_reads_and_reject_unaligned_ids() {
    let base = json!({"prefix":"한","first":"00000","count":32768,"step":3});
    for period in [1, 15, 16, 17, 511, 32768] {
        let label = |i: usize| [None, Some("offered"), Some("cancelled")][i / period % 3];
        let page = PhasePage::new("v".into(), base.clone(), (0..32768).map(label));
        let storage = match &page.data {
            PhaseData::Runs(runs) => std::mem::size_of_val(&runs[..]),
            PhaseData::Bits(bits) => (bits.low.len() + bits.high.len()) * 8,
            PhaseData::Text(text) => text.len(),
        };
        assert!(storage <= 32768);
        if period == 17 {
            assert!(matches!(page.data, PhaseData::Runs(_)));
        }
        if period == 511 {
            assert!(matches!(&page.data,PhaseData::Runs(runs) if runs.len()==65));
            assert!(storage * 100 < 32768);
        }
        for (start, stride, count) in [
            (0, 1, 32768),
            (1, 1, 32767),
            (15, 16, 256),
            (17, 2, 8192),
            (511, 3, 1024),
            (127, 128, 256),
            (32512, 1, 256),
        ] {
            let ids = json!({"prefix":"한","first":format!("{:05}",start*3),"count":count,"step":stride*3});
            let repeat = 32768 / count;
            let direct = phase_codes((0..count).map(|i| label(start + i * stride)));
            let mut totals = json!({});
            for i in 0..count {
                let name = label(start + i * stride).unwrap_or("missing");
                totals[name] = json!(totals[name].as_u64().unwrap_or(0) + repeat as u64);
            }
            assert_eq!(
                page.render(7, repeat, false, page.window(&ids).unwrap()),
                json!({"day":7,"codes":direct.codes.repeat(repeat),"legend":direct.legend})
            );
            assert_eq!(page.render(7, repeat, true, page.window(&ids).unwrap()), json!({"day":7,"counts":totals}));
        }
        for (prefix, first, step) in
            [("한", "00001", 3), ("한", "00000", 4), ("한", "0000", 3), ("한", "97539", 3), ("다", "00000", 3)]
        {
            assert!(page.window(&json!({"prefix":prefix,"first":first,"count":256,"step":step})).is_none());
        }
    }
}

#[test]
fn dense_patches_preserve_column_order_and_word_boundaries() {
    let labels = [None, Some("given"), Some("paid"), Some("open"), Some("offered")];
    for kinds in 2..=labels.len() {
        for size in [257usize, 32768] {
            let ids = json!({"count":size});
            let mut expected: Vec<_> = (0..size).map(|i| labels[i % kinds]).collect();
            let mut page = PhasePage::new("v".into(), ids.clone(), expected.iter().copied());
            assert_eq!(page.stable_from, kinds);
            let storage = |p: &PhasePage| match &p.data {
                PhaseData::Bits(b) => (b.low.as_ptr().cast::<u8>(), (b.low.len() + b.high.len()) * 8),
                PhaseData::Text(t) => (t.as_ptr(), t.len()),
                _ => panic!(),
            };
            let before = storage(&page);
            assert_eq!(
                before.1,
                match kinds {
                    2 => size.div_ceil(64) * 8,
                    3 | 4 => size.div_ceil(64) * 16,
                    _ => size,
                }
            );
            let original = page.render(0, 1, false, None);
            assert!(!page.patch_dense(&[0], |_| labels[1]));
            let remove: Vec<_> = (kinds - 1..size).step_by(kinds).collect();
            assert!(!page.patch_dense(&remove, |_| None));
            assert!(page.patch_dense(&[kinds - 1], |_| None));
            assert_eq!(page.stable_from, 2 * kinds);
            assert!(page.patch_dense(&[kinds - 1], |_| labels[kinds - 1]));
            assert_eq!(page.stable_from, kinds);
            assert!(!page.patch_dense(&[63, 64], |i| if i == 63 { labels[(i + 1) % kinds] } else { Some("new") }));
            assert_eq!(page.render(0, 1, false, None), original);
            let changes = [kinds, 63, 64, 65, 127, 128, size - 1];
            for shift in 0..kinds {
                for &i in &changes {
                    expected[i] = labels[(i + shift) % kinds];
                }
                assert!(page.patch_dense(&changes, |i| expected[i]));
                assert_eq!(storage(&page), before);
                let full = PhasePage::new("v".into(), ids.clone(), expected.iter().copied());
                assert_eq!(page.counts, full.counts);
                assert_eq!(page.render(0, 1, false, None), full.render(0, 1, false, None));
                for stride in [1, 2, 3, 64] {
                    for offset in [0, 1, 62, 63, 64, 65, 127, size - 1] {
                        let count = (size - offset).div_ceil(stride);
                        let w = PhaseWindow { offset, stride, count };
                        let labels = expected.iter().copied().skip(offset).step_by(stride);
                        let direct = phase_codes(labels.clone());
                        assert_eq!(
                            page.render(0, 1, false, Some(w)),
                            json!({"day":0,"codes":direct.codes,"legend":direct.legend})
                        );
                        let mut values = vec![0; kinds];
                        page.tally(w, &mut values);
                        for (i, (label, _)) in page.counts.iter().enumerate() {
                            assert_eq!(values[i], labels.clone().filter(|l| l == label).count());
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn phase_bits_match_word_edges_partial_tails_and_late_third_labels() {
    for size in [256usize, 257, 319, 320, 321, 32767, 32768] {
        let ids = json!({"prefix":"j","first":"00000","count":size});
        for third in [size, size - 1] {
            let label = |i: usize| {
                if i == third {
                    Some("paid")
                } else if (i * 17 % 97) < 41 {
                    Some("given")
                } else {
                    None
                }
            };
            let page = PhasePage::new("v".into(), ids.clone(), (0..size).map(label));
            if third == size {
                let PhaseData::Bits(bits) = &page.data else { panic!() };
                assert_eq!(bits.low.len(), size.div_ceil(64));
                assert!(bits.high.is_empty());
            } else {
                let PhaseData::Bits(bits) = &page.data else { panic!() };
                assert_eq!(bits.high.len(), size.div_ceil(64));
            }
            let direct = phase_codes((0..size).map(label));
            assert_eq!(page.render(1, 1, false, None), json!({"day":1,"codes":direct.codes,"legend":direct.legend}));
            for offset in [0, 1, 2, 62, 63, 64, 65, 127, 128, 129] {
                for stride in [1, 2, 3, 7, 64] {
                    let len = (size - offset).div_ceil(stride);
                    for count in [1, 2, len] {
                        let window = || Some(PhaseWindow { offset, stride, count });
                        let labels = (0..count).map(|i| label(offset + i * stride));
                        let mut counts = std::collections::BTreeMap::new();
                        let repeat = (32768 / count).min(2);
                        for l in labels.clone() {
                            *counts.entry(l.unwrap_or("missing")).or_insert(0usize) += repeat;
                        }
                        assert_eq!(page.render(1, repeat, true, window())["counts"], json!(counts));
                        let direct = phase_codes(labels);
                        assert_eq!(
                            page.render(1, repeat, false, window()),
                            json!({"day":1,"codes":direct.codes.repeat(repeat),"legend":direct.legend})
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn sliding_phase_rows_match_independent_counts_for_shuffled_ranges() {
    for (period, kinds) in [(1, 2), (1, 3), (65, 3), (32768, 2)] {
        let label = |i: usize| [None, Some("given"), Some("cancelled")][(i / period + i / 173) % kinds];
        let page = PhasePage::new("v".into(), json!({"count":32768}), (0..32768).map(label));
        let mut windows = vec![json!([32767, 1]), json!([0, 1]), json!([0, 32768]), json!([0, 32768])];
        for i in (0..252).rev() {
            windows.push(json!([(i * 47) % 3000, if i % 7 == 0 { 30 } else { 4000 }, 1 + i % 7]));
        }
        let result = page.rows(0, 1, &window_order(&windows, 32768, true));
        for (i, item) in windows.iter().enumerate() {
            let w = PhaseWindow::parse(item, 32768).unwrap();
            let mut counts = std::collections::BTreeMap::new();
            for pos in 0..w.count {
                *counts.entry(label(w.offset + pos * w.stride)).or_insert(0usize) += 1;
            }
            for (j, (l, _)) in page.counts.iter().enumerate() {
                assert_eq!(result["rows"][i][j], counts.get(l).copied().unwrap_or_default());
            }
        }
    }
}
