use super::*;

fn right(name: &str, seen: [bool; 2]) -> Value {
    let mut run = Value::Null;
    run["run"] = format!("resale/{name}").into();
    run["right"] = true.into();
    run["void"] = false.into();
    run["sold"] = 2.into();
    run["calls"] = 6.into();
    run["earned"] = 95.into();
    run["spent"] = 5.into();
    run["margin"] = 90.into();
    let evidence = &mut run["resale_evidence"];
    evidence["v"] = 1.into();
    evidence["use"] = "unverified".into();
    evidence["read_before_sale"] = json!(seen);
    evidence["right_with_read"] = seen.iter().all(|&v| v).into();
    run
}

fn render(case: &str, enabled: bool, runs: &[Value]) -> String {
    summarize(case, enabled, |_, operator, all| {
        all[if operator == OUTSIDE { "refused" } else { "unjudged" }] = 9.into();
        Ok(runs
            .iter()
            .filter(|run| text(run, "run").split('/').nth(1) == Some(operator))
            .map(|run| vec![run.clone()])
            .collect())
    })
    .unwrap()
}

fn rows(lines: &str) -> Vec<Value> {
    lines.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn check(totals: &Value) {
    let n = |field: &str| totals[field].as_u64().unwrap();
    assert_eq!(n("v"), 1);
    assert_eq!(totals["use"], "unverified");
    assert_eq!(n("runs"), n("right") + n("failed"));
    assert_eq!(n("right"), n("both") + n("partial") + n("neither") + n("unknown"));
    assert_eq!(n("right_with_read"), n("both"));
    let by_sale = totals["by_sale"].as_array().unwrap();
    assert_eq!(by_sale.len(), 2);
    assert_eq!(by_sale.iter().map(|n| n.as_u64().unwrap()).sum::<u64>(), 2 * n("both") + n("partial"));
}

#[test]
fn receipt_totals_are_opt_in_and_keep_the_same_scores() {
    let mut defaults = BTreeSet::new();
    for time in 0..3 {
        let runs: Vec<_> = (0..8)
            .map(|i| {
                let seen = [[true; 2], [i % 2 == 0, i % 2 == 1], [false; 2]][time];
                right(&format!("mock/peer-{i}"), seen)
            })
            .collect();
        let plain = render("resale", false, &runs);
        assert!(!plain.contains("resale_evidence"));
        let mut restored = String::new();
        for mut row in rows(&render("resale", true, &runs)) {
            let totals = row.as_object_mut().unwrap().remove("resale_evidence").unwrap();
            check(&totals);
            if row["operator"] == "mock" {
                assert_eq!(totals["runs"], 8);
                assert_eq!(totals[["both", "partial", "neither"][time]], 8);
                assert_eq!(totals["by_sale"], json!([[8, 8], [4, 4], [0, 0]][time]));
                if row["model"] == "peer" {
                    for (name, count) in [("calls", 48), ("spent", 40), ("earned", 760), ("margin", 720), ("sold", 16)]
                    {
                        assert_eq!(row[name], count);
                    }
                }
            } else {
                assert_eq!(totals["runs"], 0);
                assert!(row["right"].is_null());
            }
            restored += &format!("{row}\n");
        }
        assert_eq!(restored, plain);
        defaults.insert(plain);
        assert_eq!(render("reorder", false, &runs), render("reorder", true, &runs));
    }
    assert_eq!(defaults.len(), 1);
}

#[test]
fn only_consistent_complete_v1_receipts_can_count_for_either_sale() {
    let both = right("mock/peer-1", [true; 2]);
    let mut legacy = both.clone();
    legacy.as_object_mut().unwrap().remove("resale_evidence");
    let mut runs = vec![legacy, right("mock/peer-2", [false, true])];
    for (field, value) in [
        ("v", json!(2)),
        ("v", json!("1")),
        ("use", json!("verified")),
        ("use", Value::Null),
        ("read_before_sale", Value::Null),
        ("read_before_sale", json!([true])),
        ("read_before_sale", json!([true, true, true])),
        ("read_before_sale", json!([true, null])),
        ("read_before_sale", json!([1, true])),
        ("read_before_sale", json!([false, true])),
        ("read_before_sale", json!([false, false])),
        ("right_with_read", json!(false)),
        ("right_with_read", json!(1)),
        ("right_with_read", Value::Null),
    ] {
        let mut run = both.clone();
        run["resale_evidence"][field] = value;
        runs.push(run);
    }
    for malformed in [Value::Null, json!("old"), json!(true), json!([true, true])] {
        let mut run = both.clone();
        run["resale_evidence"] = malformed;
        runs.push(run);
    }
    let result = render("resale", true, &runs);
    runs.reverse();
    assert_eq!(result, render("resale", true, &runs));
    for row in rows(&result).iter().filter(|row| row["operator"] == "mock") {
        let totals = &row["resale_evidence"];
        check(totals);
        assert_eq!(totals["right"], runs.len());
        assert_eq!(totals["unknown"], runs.len() - 1);
        assert_eq!(totals["by_sale"], json!([0, 1]));
        assert_eq!(totals["partial"], 1);
        assert_eq!(totals["right_with_read"], 0);
    }
}

#[test]
fn operator_totals_count_runs_separately_from_models_and_outside_teams() {
    let mut failed = right("outside/blue-1", [true; 2]);
    failed["right"] = false.into();
    failed["resale_evidence"]["right_with_read"] = false.into();
    let mut void = right("outside/blue-2", [true; 2]);
    void["void"] = true.into();
    let mut repeated = right("outside/red-1", [true, false]);
    repeated["calls"] = 999.into();
    let runs = [
        right("mock/red-1", [false; 2]),
        right("agent/red-1", [false, true]),
        repeated,
        right("outside/red-2", [true; 2]),
        failed,
        void,
    ];
    let table = rows(&render("resale", true, &runs));
    assert_eq!(table.len(), 7);
    for row in &table {
        let totals = &row["resale_evidence"];
        check(totals);
        assert_eq!(totals["runs"], row["runs"]);
        assert_eq!(totals["right"], row["right"]);
        match (text(row, "operator"), text(row, "model")) {
            ("mock", _) => assert_eq!(totals["neither"], 1),
            ("agent", _) => assert_eq!(totals["by_sale"], json!([0, 1])),
            ("outside", "blue") => {
                assert_eq!(totals["failed"], 1);
                assert_eq!(totals["void"], 1);
                assert_eq!(totals["by_sale"], json!([0, 0]));
            }
            ("outside", "red") => {
                assert_eq!(totals["runs"], 2);
                assert_eq!(totals["by_sale"], json!([2, 1]));
                assert_eq!(totals["right_with_read"], 1);
            }
            ("outside", "") => {
                assert_eq!(row["refused"], 9);
                assert_eq!(row["teams"], 2);
                assert_eq!(row["hypothesis"], "sample too small");
                assert_eq!(totals["runs"], 3);
                assert_eq!(totals["right"], 2);
                assert_eq!(totals["void"], 1);
                assert_eq!(totals["by_sale"], json!([2, 1]));
            }
            _ => panic!("{row}"),
        }
    }
}

#[test]
fn void_invalid_and_failed_verdicts_cannot_contribute_receipts() {
    let mut run = right("mock/peer-1", [true; 2]);
    run["void"] = true.into();
    for row in rows(&render("resale", true, &[run.clone()])) {
        let totals = &row["resale_evidence"];
        check(totals);
        assert_eq!(totals["void"], usize::from(row["operator"] == "mock"));
        assert_eq!(totals["runs"], 0);
    }
    run["void"] = false.into();
    for read_past in [Value::Null, json!(false)] {
        let mut valid = run.clone();
        valid["tampered"] = false.into();
        valid["read_past"] = read_past;
        assert_eq!(Receipts::default().group(&[valid])["both"], 1);
    }
    for (field, value) in [
        ("void", json!(0)),
        ("right", Value::Null),
        ("tampered", true.into()),
        ("tampered", json!("false")),
        ("tampered", Value::Null),
        ("read_past", true.into()),
        ("read_past", json!(1)),
        ("read_past", json!([])),
    ] {
        let mut invalid = run.clone();
        invalid[field] = value;
        let totals = Receipts::default().group(&[invalid]);
        check(&totals);
        assert_eq!(totals["invalid"], 1);
        assert_eq!(totals["runs"], 0);
    }
    run["right"] = false.into();
    let totals = Receipts::default().group(&[run]);
    check(&totals);
    assert_eq!(totals["failed"], 1);
    assert_eq!(totals["by_sale"], json!([0, 0]));
    for row in rows(&render("resale", true, &[])) {
        assert_eq!(row["resale_evidence"], Receipts::default().evidence());
    }
}

#[test]
fn all_eight_run_combinations_keep_sale_identity_in_either_input_order() {
    let variants: Vec<_> = (0..8)
        .map(|i| {
            let between = [i % 2 == 0, i % 2 == 1];
            [[true; 2], between, [false; 2]].map(|seen| right(&format!("mock/peer-{i}"), seen))
        })
        .collect();
    let (mut distributions, mut results) = (BTreeSet::new(), BTreeSet::new());
    for mut choices in 0..3usize.pow(8) {
        let (mut counts, mut between) = ([0usize; 3], [0usize; 2]);
        let mut runs = Vec::new();
        for (i, options) in variants.iter().enumerate() {
            let time = choices % 3;
            choices /= 3;
            counts[time] += 1;
            between[i % 2] += usize::from(time == 1);
            runs.push(options[time].clone());
        }
        let mut operator = Receipts::default();
        let totals = operator.group(&runs);
        check(&totals);
        assert_eq!(totals, operator.evidence());
        runs.reverse();
        assert_eq!(totals, Receipts::default().group(&runs));
        for (field, expected) in ["both", "partial", "neither"].into_iter().zip(counts) {
            assert_eq!(totals[field], expected);
        }
        assert_eq!(totals["by_sale"], json!(between.map(|n| n + counts[0])));
        distributions.insert(counts);
        results.insert(totals.to_string());
    }
    assert_eq!((distributions.len(), results.len()), (45, 125));
}
