use super::*;

#[test]
fn earnings_fork_cost_strings_are_bounded_canonical_decimal_lists() {
    let accepts = |costs: &str| valid_earnings_target(&json!({"slot":1,"costs":costs}), false);
    for bad in [
        "",
        " 1",
        "1 ",
        "0  2",
        "1\t2",
        "1\n",
        "+1",
        "-0",
        "00",
        "01",
        "1e3",
        "1.0",
        "７",
        "32768000000001",
        "18446744073709551616",
    ] {
        assert!(!accepts(bad), "{bad:?}");
    }
    let full = vec![MAX_BATCH_COST.to_string(); 256].join(" ");
    assert!(accepts(&full));
    assert!(!accepts(&format!("{full} 0")));
}

#[test]
fn earnings_sparse_exceptions_follow_rotations_and_reset_on_repricing() {
    for n in [31, 32, 63, 64, 65, 127, 128, 129, 255, 256] {
        for irregular in [false, true] {
            let base = WatchRows::pack(n, |i| (if irregular && i < 2 { 1 - i } else { i }, 0));
            for count in [1, 2, 8, 9] {
                let price = |i: usize| if i < count { MAX_BATCH_COST as i64 } else { 500 - i as i64 };
                let mut rows = base.clone();
                for shift in [1, n - 1, n / 2] {
                    rows = rows.with_costs(n, price).rotated(shift, n);
                    assert_eq!(matches!(rows, WatchRows::Sparse(..)), n >= 32);
                    for i in 0..n {
                        assert_eq!(rows.at(i, n).1, price((i + shift) % n));
                    }
                }
                let fresh = rows.clone().priced(n, 7, 2);
                for i in 0..n {
                    assert_eq!(fresh.at(i, n), (rows.at(i, n).0, 7 + 2 * i as i64));
                }
            }
        }
    }
}

#[test]
fn earnings_indexed_costs_roundtrip_widths_and_mask_boundaries() {
    for n in [32, 63, 64, 65, 127, 128, 129, 191, 192, 193, 255, 256] {
        for high in [0, 1, 255, 256, 65535, 65536, 1 << 24, 1 << 32, 1 << 40, MAX_BATCH_COST as i64] {
            for stride in [1, 2, 7, 31, 63, 64, 65] {
                let price = |i: usize| if i.is_multiple_of(stride) || i + 1 == n { high } else { i as i64 + 500 };
                let base = WatchRows::pack(n, |i| (if i < 2 { 1 - i } else { i }, 0));
                let rows = base.clone().with_costs(n, price);
                for shift in [0, n - 1, n / 2] {
                    let rotated = rows.rotated(shift, n);
                    for i in 0..n {
                        let j = (i + shift) % n;
                        assert_eq!(rotated.at(i, n), (base.at(j, n).0, price(j)));
                        assert_eq!(rotated.part(i, n), base.at(j, n).0);
                    }
                }
            }
        }
    }
}

#[test]
fn earnings_cost_patches_validate_pairs_and_follow_nested_rotations() {
    let valid = |patch: Value| valid_earnings_target(&json!({"slot":1,"costs":{"patch":patch}}), false);
    for bad in [
        json!([]),
        json!(null),
        json!([[1]]),
        json!([[1, 2, 3]]),
        json!([[1, 0], [1, 2]]),
        json!([[2, 0], [1, 2]]),
        json!([[0, -1]]),
        json!([[-1, 0]]),
        json!([[256, 0]]),
        json!([[0, MAX_BATCH_COST + 1]]),
    ] {
        assert!(!valid(bad));
    }
    let pairs = json!([[0, 0], [64, MAX_BATCH_COST], [255, 9]]);
    assert!(valid(pairs.clone()));
    let base = WatchRows::pack(256, |i| (if i < 2 { 1 - i } else { i }, i as i64 + 10));
    let first = base.rotated(3, 256).patched(256, &pairs).unwrap();
    let second = first.rotated(1, 256).patched(256, &json!([[63, 7]])).unwrap();
    assert_eq!(first.at(64, 256), (67, MAX_BATCH_COST as i64));
    assert_eq!(second.at(63, 256), (67, 7));
    assert_eq!(second.at(255, 256), (3, 0));
    assert_eq!(second.at(254, 256), (2, 9));
    assert_eq!(second.at(0, 256), (4, 14));
    assert_eq!(base.at(67, 256), (67, 77));
}

#[test]
fn earnings_text_scan_matches_canonical_cost_and_patch_encodings() {
    for paired in [false, true] {
        let mut text = String::new();
        let mut expected = Vec::new();
        for i in 0..=256 {
            let v = [0, 1, 9, 10, MAX_BATCH_COST - 1, MAX_BATCH_COST][i % 6];
            if i > 0 {
                text.push(' ');
            }
            if paired {
                text.push_str(&format!("{i}:"));
            }
            text.push_str(&v.to_string());
            expected.push((i, v as i64));
            let mut actual = Vec::new();
            let len = visit_cost_text(&text, paired, |row, cost| actual.push((row, cost)));
            assert_eq!(len, (i < 256).then_some(i + 1));
            if i < 256 {
                assert_eq!(actual, expected);
            }
        }
        for bad in [
            "",
            "00",
            "01",
            "+1",
            "-1",
            "１",
            "1 ",
            "1  ",
            "1:2",
            "1\t2",
            &"9".repeat(300),
            &(MAX_BATCH_COST + 1).to_string(),
        ] {
            let input = if paired { format!("0:{bad}") } else { bad.to_owned() };
            assert!(visit_cost_text(&input, paired, |_, _| {}).is_none());
        }
    }
}

#[test]
fn earnings_patch_text_has_exactly_the_array_semantics() {
    for bad in [
        "",
        "0",
        "0:",
        ":0",
        "+0:1",
        "0:+1",
        "00:1",
        "1:01",
        "0:-1",
        "0:0 ",
        " 1:0",
        "0:0  1:0",
        "0:1 0:2",
        "2:0 1:0",
        "256:0",
        "1:32768000000001",
        "0:1\n",
    ] {
        assert!(visit_cost_patch(&json!(bad), |_, _| {}).is_none(), "{bad:?}");
    }
    let source = WatchRows::pack(256, |i| (255 - i, i as i64));
    let text = (0..256).map(|i| format!("{i}:{}", MAX_BATCH_COST - i)).collect::<Vec<_>>().join(" ");
    assert!(source.clone().patched(255, &json!(text)).is_none());
    let rows = source.patched(256, &json!(text)).unwrap();
    for i in 0..256 {
        assert_eq!(rows.at(i, 256), (255 - i, MAX_BATCH_COST as i64 - i as i64));
    }
}
