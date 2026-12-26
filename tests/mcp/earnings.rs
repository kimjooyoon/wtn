use super::*;

#[test]
fn earnings_replay_only_the_selected_makers_settled_rewards() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-earned-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let hash = deals::hash(b"x");
    let mut data = format!(
        "grant p 8\ndeposit p 1000\ndeposit maker 1000 start\noffer a p 21 sha256-{hash}\nprove a maker 78\noffer b p 11\nclaim b maker\naccept b p\npay p maker 20 gift\noffer theirs p 21 sha256-{hash}\nprove theirs rival 78\ngrant q 10\noffer gone q 10\nclaim gone maker\nseason\naccept gone q\nwithdraw maker 20 out\noffer c p 20 maker\noffer pending p 5\nclaim pending maker\noffer dispute p 5\nclaim dispute maker\ndispute dispute p\noffer cancelled p 5\ncancel cancelled p\n"
    );
    data.push_str(&"deposit spare 1\n".repeat(1024));
    fs::write(&path, &data).unwrap();
    let report = (
        "earnings",
        json!({"who":"maker","ids":["a","pending","missing","start","gift","b","theirs","gone","c","cancelled","out","dispute"],"cost":24}),
    );
    let query = || {
        session(
            &dir.0,
            &[],
            vec![
                report.clone(),
                ("claims", json!({"ids":["a","b","gone","gift","pending"]})),
                ("earnings", json!({"who":"maker","ids":["a","a"],"cost":0})),
                ("earnings", json!({"who":"maker","ids":[],"cost":0})),
                ("earnings", json!({"who":"maker","ids":vec!["x";257],"cost":0})),
            ],
        )
    };
    let r = query();
    assert_eq!(r, query(), "snapshot replay");
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    assert_eq!(
        r[0]["result"]["structuredContent"],
        json!({"who":"maker","day":0,"gross":32,"fee":3,"net":29,"earned":23,"free":6,"cost":24,"margin":-1,
        "ids_by_status":{"paid":["a","b"],"open":["pending"],"missing":["missing"],"transfer":["start","gift","out"],"other_maker":["theirs"],"zero_net":["gone"],"offered":["c"],"cancelled":["cancelled"],"disputed":["dispute"]}})
    );
    let ids: Vec<_> = report.1["ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap()).collect();
    let compact = session(&dir.0, &[], vec![("earnings", json!({"who":"maker","ids":ids.join(" "),"cost":24}))]);
    let mut decoded = compact[0]["result"]["structuredContent"].clone();
    let codes = decoded.as_object_mut().unwrap().remove("codes").unwrap();
    let legend = decoded.as_object_mut().unwrap().remove("legend").unwrap();
    assert_eq!(codes.as_str().unwrap().len(), ids.len());
    let mut groups = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    for (id, code) in ids.into_iter().zip(codes.as_str().unwrap().chars()) {
        groups.entry(legend[code.to_string()].as_str().unwrap()).or_default().push(id);
    }
    decoded["ids_by_status"] = json!(groups);
    assert_eq!(decoded, r[0]["result"]["structuredContent"]);
    let rows = &r[1]["result"]["structuredContent"]["items"];
    assert_eq!(rows[0]["paid"], json!({"gross":21,"fee":2,"net":19,"earned":13,"free":6,"day":0}));
    assert_eq!(rows[1]["paid"]["earned"], 10);
    assert_eq!(rows[2]["paid"]["net"], 0);
    assert!(rows[3].get("paid").is_none() && rows[4].get("paid").is_none());
    assert_eq!(r[2]["result"]["isError"], true);
    for reply in &r[3..] {
        assert_eq!(reply["error"]["code"], -32602);
    }
    fs::write(&path, data + "day\naccept pending p\n").unwrap();
    let updated = query();
    let receipt = &updated[0]["result"]["structuredContent"];
    assert_eq!(receipt["margin"], 3);
    assert_eq!(receipt["ids_by_status"]["paid"], json!(["a", "pending", "b"]));
    assert_eq!(updated[1]["result"]["structuredContent"]["items"][4]["paid"]["day"], 1);
}

#[test]
fn compact_earnings_boundaries_and_ledger_versions() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-compact-earned-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let data = "deposit p 100\ndeposit m 100\noffer a p 20\nclaim a m\n";
    fs::write(&path, data).unwrap();
    let call = |ids: &str, rev: &str| ("earnings", json!({"who":"m","cost":3,"ids":ids,"revision":rev}));
    let head = session(&dir.0, &[], vec![call("a", "latest")]);
    let revision = head[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let ids = (0..32767).map(|i| format!("x{i}")).collect::<Vec<_>>().join(" ");
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            call("a", "snapshot"),
            call("a", &format!("snapshot-{revision}")),
            call("a", revision),
            call(&format!("a {ids}"), "latest"),
            call(&format!("a {ids} extra"), "latest"),
            call("a missing a", "latest"),
            call("a  b", "latest"),
            call("a ", "latest"),
            call(" a", "latest"),
            call("a\tb", "latest"),
            call("", "latest"),
        ],
        |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "accept a p").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0), page(1));
    assert_eq!(page(1)["legend"]["A"], "open");
    assert_eq!(page(1)["margin"], -3);
    assert!(replies[2]["result"]["content"][0]["text"].as_str().unwrap().contains("ledger_changed"));
    assert_eq!(page(3)["codes"], format!("A{}", "B".repeat(32767)));
    assert_eq!(page(3)["legend"], json!({"A":"paid","B":"missing"}));
    assert_eq!(page(3)["margin"], 16);
    assert_ne!(page(3)["revision"], revision);
    assert_eq!(replies[4]["error"]["code"], -32602);
    assert!(replies[5]["result"]["content"][0]["text"].as_str().unwrap().contains("Duplicate job ID"));
    for r in &replies[6..] {
        assert_eq!(r["error"]["code"], -32602);
    }
}

#[test]
fn earnings_range_rechecks_the_view_and_only_reuses_matching_totals() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-range-receipt-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    fs::write(&path, "deposit p 100\ndeposit m 100\noffer a001 p 20\nclaim a001 m\n").unwrap();
    let call = |who: &str, cost: i64, first: &str, rev: &str| {
        let mut args = json!({"who":who,"ids":{"prefix":"a","first":first,"count":256},"cost":cost,"summary":true});
        if !rev.is_empty() {
            args["revision"] = json!(rev);
        }
        ("earnings", args)
    };
    let initial = session(&dir.0, &[], vec![call("m", 0, "001", "latest")]);
    let rev = initial[0]["result"]["structuredContent"]["revision"].as_str().unwrap();
    let token = format!("snapshot-{rev}");
    let replies = session_after(
        &dir.0,
        &[],
        vec![
            call("m", 0, "001", "snapshot"),
            call("m", 9, "001", &token),
            call("m", 0, "001", rev),
            call("m", 0, "001", "latest"),
            call("m", 3, "001", ""),
            call("m", 0, "001", "latest"),
            call("p", 0, "001", "latest"),
            call("m", 0, "002", "latest"),
            call("m", 0, "001", "latest"),
            ("earnings", json!({"who":"m","ids":{"prefix":"a","first":"001","count":256},"cost":0})),
            call("m", 0, "001", &token),
        ],
        |i| {
            if i == 0 {
                writeln!(fs::OpenOptions::new().append(true).open(&path).unwrap(), "accept a001 p").unwrap();
            }
        },
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["counts"], json!({"open":1,"missing":255}));
    assert_eq!(page(1)["counts"], page(0)["counts"]);
    assert_eq!(page(1)["margin"], -9);
    assert!(replies[2]["result"]["content"][0]["text"].as_str().unwrap().contains("ledger_changed"));
    assert_eq!(page(3)["counts"], json!({"paid":1,"missing":255}));
    assert_eq!(page(4)["margin"], 16);
    assert_eq!(page(4)["cost"], 3);
    assert!(page(4).get("revision").is_none());
    assert_eq!(page(5), page(3));
    assert_eq!(page(6)["counts"]["other_maker"], 1);
    assert_eq!(page(7)["counts"]["missing"], 256);
    assert_eq!(page(8), page(3));
    assert_eq!(page(9)["codes"], format!("A{}", "B".repeat(255)));
    assert!(replies[10]["result"]["content"][0]["text"].as_str().unwrap().contains("snapshot_expired"));
}

#[test]
fn earnings_ranges_match_full_scans_through_edits_overflow_and_replacement() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-edited-receipt-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("market.deals");
    let base = "deposit p 10000\ndeposit m 1000\n";
    fs::write(&path, base).unwrap();
    let range = json!({"prefix":"주","first":"99","count":256,"step":2,"grow":true});
    let ids = (99..611).step_by(2).map(|n| format!("주{n}")).collect::<Vec<_>>().join(" ");
    let mut calls = vec![("watch_phases", json!({"ids":range,"counts_only":true}))];
    for cost in 0..7 {
        for input in [range.clone(), json!(ids)] {
            calls.push(("earnings", json!({"who":"m","ids":input,"cost":cost,"revision":"latest","summary":true})));
        }
    }
    let replies = session_after(&dir.0, &[], calls, |i| {
        if i == 12 {
            fs::write(&path, format!("{base}offer 주99 p 99\n")).unwrap();
            return;
        }
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        match i {
            2 => writeln!(f, "offer 주99 p 20\nclaim 주99 m\noffer 주101 p 10 other\noffer 주100 p 10").unwrap(),
            4 => writeln!(f, "accept 주99 p\noffer 주103 p 20\nclaim 주103 m\naccept 주103 p").unwrap(),
            6 => writeln!(f, "day").unwrap(),
            8 => {
                for n in (105..235).step_by(2) {
                    writeln!(f, "offer 주{n} p 10").unwrap();
                }
            }
            10 => writeln!(f, "claim 주105 m\naccept 주105 p").unwrap(),
            _ => {}
        }
    });
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    for i in (1..15).step_by(2) {
        assert!(page(i).is_object(), "{:?}", replies[i]);
        assert_eq!(page(i), page(i + 1));
    }
    assert_eq!(page(5)["counts"]["paid"], 2);
    assert_eq!(page(7)["day"], 1);
    assert_eq!(page(11)["counts"]["paid"], 3);
    assert_eq!(page(13)["counts"], json!({"offered":1,"missing":255}));
}
