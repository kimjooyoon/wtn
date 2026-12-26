use super::*;

fn seeded(label: &str, n: usize) -> Sandbox {
    let dir = market(label);
    let rows: String = (0..n).map(|i| format!("complaint q{i} by mina \"Feature {i}\"\n")).collect();
    fs::write(dir.0.join("market.needs"), rows).unwrap();
    dir
}

fn sponsor(dir: &Sandbox, modern: bool, slot: Option<usize>) -> Peer {
    Peer::open(
        &dir.0,
        if slot.is_some() { &["--sessions", "3", "--sponsor", "pool"][..] } else { &["--sponsor", "pool"] },
        modern,
        slot,
    )
}

fn page(s: &mut Peer, link: &Value) -> Value {
    assert_eq!(link["params"]["arguments"]["scan"], "bounded");
    let x = s.visit(link, Value::Null);
    assert_eq!(x["structuredContent"]["scan"], "bounded", "{x}");
    assert_ne!(x["isError"], true, "{x}");
    assert_eq!(
        x["structuredContent"]["items"].as_array().unwrap().len(),
        links(&x)["review"].as_array().unwrap().len()
    );
    x
}

fn restart(s: &mut Peer, link: &Value) {
    let x = s.visit(link, Value::Null);
    assert_eq!(x["isError"], true, "{x}");
    assert_eq!(x["structuredContent"]["error"], "restart_required", "{x}");
    assert_eq!(links(&x)["restart"], s.root["bounded_queue"], "{x}");
    assert!(links(&x)["review"].is_null());
}

fn first(peer: &mut Peer) -> Value {
    page(peer, &peer.root["bounded_queue"].clone())
}

#[test]
fn bounded_review_keeps_its_end_while_questions_arrive() {
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            for who in ["pool", "lee"] {
                let dir = seeded("progress", 128);
                let mut s = sponsor(&dir, modern, slot);
                let opts = ["--sessions", "3", "--as", who];
                let mut author = Peer::open(&dir.0, if slot.is_some() { &opts[..] } else { &opts[2..] }, modern, slot);
                assert!(author.root["bounded_queue"].is_null());
                let saved = fs::read(dir.0.join("market.deals")).unwrap();
                let mut link = s.root["bounded_queue"].clone();
                for i in 0..16 {
                    if i > 0 {
                        publish(&mut author, &format!("later{i}"), &format!("Later {i}"));
                    }
                    let x = page(&mut s, &link);
                    let rows = x["structuredContent"]["items"].as_array().unwrap();
                    assert_eq!(rows.len(), 8);
                    for (j, item) in rows.iter().enumerate() {
                        assert_eq!(item["id"], format!("q{}", 8 * i + j));
                        assert_eq!(item["author"], "mina");
                        assert_eq!(links(&x)["review"][j]["params"]["name"], "review_reward");
                    }
                    link = links(&x)["next"].clone();
                    if i == 15 {
                        assert!(link.is_null());
                        assert_eq!(links(&x)["restart"], s.root["bounded_queue"]);
                        let mut next = links(&x)["restart"].clone();
                        for _ in 0..16 {
                            next = links(&page(&mut s, &next))["next"].clone();
                        }
                        let added = page(&mut s, &next);
                        let rows = added["structuredContent"]["items"].as_array().unwrap();
                        if who == "pool" {
                            assert!(rows.is_empty())
                        } else {
                            assert_eq!(rows[0]["id"], "later1");
                        }
                    }
                }
                assert_eq!(fs::read(dir.0.join("market.deals")).unwrap(), saved);
            }
        }
    }
}

#[test]
fn retracted_paid_and_own_questions_are_excluded_live() {
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            let dir = seeded("eligibility", 14);
            let mut s = sponsor(&dir, modern, slot);
            let first = first(&mut s);
            let mut other = sponsor(&dir, modern, slot);
            let mut review = links(&first)["review"][0].clone();
            review["params"]["arguments"]["id"] = "q10".into();
            let reviewed = other.visit(&review, json!({"reward":100}));
            let pay = &links(&reviewed)["review"];
            assert_eq!(other.visit(pay, Value::Null)["structuredContent"]["status"], "paid");
            let before = fs::read(dir.0.join("market.deals")).unwrap();
            let mut ledger = fs::OpenOptions::new().append(true).open(dir.0.join("market.needs")).unwrap();
            writeln!(ledger, "retract q11 by mina").unwrap();
            let x = page(&mut s, &links(&first)["next"]);
            let ids: Vec<_> =
                x["structuredContent"]["items"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
            assert_eq!(ids, ["q8", "q9", "q12", "q13"]);
            assert_eq!(other.visit(pay, Value::Null)["isError"], true);
            assert_eq!(fs::read(dir.0.join("market.deals")).unwrap(), before);
        }
    }
}

#[test]
fn empty_pages_advance_and_cursors_are_session_local() {
    let dir = seeded("empty-scan", 0);
    let mut file = fs::OpenOptions::new().append(true).open(dir.0.join("market.needs")).unwrap();
    for n in 0..129 {
        writeln!(file, "complaint a{n} by pool \"Self {n}\"").unwrap();
    }
    writeln!(file, "complaint end by lee \"Final\"").unwrap();
    let mut s = sponsor(&dir, true, Some(1));
    let x = first(&mut s);
    let link = &links(&x)["next"];
    assert_eq!(x["structuredContent"]["items"], json!([]));
    restart(&mut sponsor(&dir, true, Some(1)), link);
    let mut wrong = link.clone();
    wrong["params"]["arguments"]["cursor"] = "bad.20".into();
    restart(&mut s, &wrong);
    let mut cross = link.clone();
    cross["params"]["_meta"][SLOT] = 0.into();
    let denied = s.visit(&cross, Value::Null);
    assert_eq!(denied["structuredContent"]["error"], "restart_required", "{denied}");
    let y = page(&mut s, link);
    assert_eq!(y["structuredContent"]["items"], json!([]));
    restart(&mut s, link);
    let last = page(&mut s, &links(&y)["next"]);
    assert_eq!(last["structuredContent"]["items"][0]["id"], "end");
    restart(&mut s, &links(&y)["next"]);
}

#[test]
fn pass_rejects_rewrites_incomplete_rows_or_replaced_files() {
    for mode in ["change", "grow_rewrite", "cut", "needs", "deals", "unfinished"] {
        for modern in [false, true] {
            for slot in [None, Some(1)] {
                let dir = seeded("scan-replace", 24);
                let mut s = sponsor(&dir, modern, slot);
                let x = first(&mut s);
                let file = dir.0.join("market.needs");
                let deals = dir.0.join("market.deals");
                let before = fs::read(&deals).unwrap();
                let text = fs::read_to_string(&file).unwrap();
                match mode {
                    "change" => fs::write(&file, text.replace("Feature", "Altered")).unwrap(),
                    "grow_rewrite" => fs::write(
                        &file,
                        format!("{}complaint later by lee \"Later\"\n", text.replace("Feature", "Altered")),
                    )
                    .unwrap(),
                    "cut" => fs::write(&file, "").unwrap(),
                    "unfinished" => fs::write(&file, format!("{text}complaint a by lee \"Incomplete\"")).unwrap(),
                    _ => {
                        let path = if mode == "needs" { &file } else { &deals };
                        let other = dir.0.join("copy");
                        fs::copy(path, &other).unwrap();
                        fs::rename(&other, path).unwrap();
                    }
                }
                restart(&mut s, &links(&x)["next"]);
                if mode == "unfinished" {
                    let root = s.root["bounded_queue"].clone();
                    restart(&mut s, &root);
                }
                assert_eq!(fs::read(&deals).unwrap(), before);
            }
        }
    }
}
