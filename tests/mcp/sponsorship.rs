use super::*;

#[test]
fn sponsor_recovers_transfer_terms_without_repeating_approval() {
    const NAMES: &str = "io.github.kimjooyoon/toolNames";
    const ONLY: &str = "io.github.kimjooyoon/structuredOnly";
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            for structured in [false, true] {
                for swapped in [false, true] {
                    let dir = market("recover");
                    let opts = ["--sessions", "3", "--sponsor", "pool"];
                    let sponsor = || Peer::open(&dir.0, if slot.is_some() { &opts } else { &opts[2..] }, modern, slot);
                    let mut author = Peer::open(&dir.0, &["--as", "mina"], modern, None);
                    assert!(author.root.get("recover_reward").is_none());
                    publish(&mut author, "q0", "Receipt tax");
                    publish(&mut author, "q1", "Receipt date");
                    let mut payer = sponsor();
                    let files = || ["market.deals", "market.needs"].map(|p| fs::read(dir.0.join(p)).unwrap());
                    let mut lookup = payer.root["catalog"].clone();
                    lookup["params"]["_meta"][NAMES] = json!(["review_reward", "reward_demand"]);
                    let tools = payer.visit(&lookup, Value::Null);
                    let tools = tools["tools"].as_array().unwrap();
                    assert_eq!(tools.len(), 2);
                    for t in tools {
                        assert_eq!(links(t)["reconcile"], payer.root["recover_reward"]);
                    }
                    let inspect = |peer: &mut Peer, id: &str, amount: u64| {
                        let mut form =
                            links(tools.iter().find(|t| t["name"] == "review_reward").unwrap())["form"].clone();
                        if structured {
                            form["params"]["_meta"][ONLY] = true.into();
                        }
                        peer.visit(&form, json!({"id":id,"reward":amount}))
                    };
                    let saved = inspect(&mut payer, "q0", 100);
                    let link = &links(&saved)["transfer"];
                    let receipt = &saved["structuredContent"]["receipt"];
                    assert_eq!(link["params"]["name"], "claim", "{saved}");
                    assert_eq!(link["params"]["arguments"], json!({"id":receipt}));
                    assert_eq!(link["params"]["_meta"][ONLY], true);
                    assert_eq!(link["params"]["_meta"][SLOT], json!(slot));
                    assert_eq!(
                        link["match"],
                        json!({"claim":receipt,"phase":"given","payer":"pool","by":"mina","amount":100})
                    );
                    assert_eq!(link["scope"], "transfer");
                    assert_eq!(link["requires_same_market"], true);
                    assert_eq!(link["retry_payment"], false);
                    assert!(!link.to_string().contains("Receipt tax"));
                    let original = files();
                    let missing = payer.visit(link, Value::Null);
                    assert_eq!(missing["isError"], true, "{missing}");
                    assert!(links(&missing).get("review").is_none());
                    assert_eq!(files(), original);
                    let amounts = if swapped { [200, 100] } else { [100, 200] };
                    let mut ids = vec![];
                    for (id, amount) in ["q0", "q1"].into_iter().zip(amounts) {
                        let before = inspect(&mut payer, id, amount);
                        let mut pay = links(&before)["review"].clone();
                        assert_eq!(pay["requires_review"], true);
                        if structured {
                            pay["params"]["_meta"][ONLY] = true.into();
                        }
                        let done = payer.visit(&pay, Value::Null);
                        assert_eq!(done["structuredContent"]["status"], "paid", "{done}");
                        assert_eq!(links(&done)["transfer"], links(&before)["transfer"]);
                        assert!(links(&done).get("review").is_none());
                        ids.push(before["structuredContent"]["receipt"].clone());
                    }
                    drop(payer);
                    let after = files();
                    let mut resumed = sponsor();
                    let item = resumed.visit(link, Value::Null);
                    let row = &item["structuredContent"];
                    assert_eq!(row["amount"], amounts[0], "{item}");
                    assert_eq!(link["match"].as_object().unwrap().iter().all(|(k, v)| row.get(k) == Some(v)), !swapped);
                    assert!(row.get("text").is_none());
                    let catalog = resumed.visit(&resumed.root["recover_reward"].clone(), Value::Null);
                    let tools = catalog["tools"].as_array().unwrap();
                    assert_eq!(tools.len(), 2);
                    let form = |name: &str| &links(tools.iter().find(|t| t["name"] == name).unwrap())["form"];
                    assert_eq!(form("claim")["params"]["_meta"][SLOT], json!(slot));
                    let many = resumed.visit(form("claims"), json!({"ids":ids,"revision":"latest"}));
                    let rows = &many["structuredContent"]["items"];
                    assert_eq!(rows[0], *row, "{many}");
                    assert_eq!(rows[1]["claim"], ids[1]);
                    assert_eq!(rows[1]["amount"], amounts[1]);
                    assert_eq!(after, files());
                }
            }
        }
    }
}

#[test]
fn publication_requires_exact_consent_on_each_call() {
    for modern in [false, true] {
        for linked in [false, true] {
            let dir = market("consent");
            let need = dir.0.join("market.needs");
            let deals = dir.0.join("market.deals");
            let initial = fs::read(&need).unwrap();
            let ledger = fs::read(&deals).unwrap();
            let mut author = Peer::open(&dir.0, &["--as", "mina"], modern, None);
            let mut call = json!({"method":"tools/call","params":{"name":"complain","arguments":{}}});
            if linked {
                call["params"]["_meta"] = json!({LINKS:true});
            }
            let mut expected = initial;
            for id in ["before", "after"] {
                for value in [None, Some(json!(false)), Some(Value::Null), Some(json!(1)), Some(json!("true"))] {
                    let mut fields = json!({"id":id,"text":"unpublished sample"});
                    if let Some(v) = &value {
                        fields["public"] = v.clone();
                    }
                    let reply = author.visit(&call, fields);
                    if value.is_none() || value == Some(json!(false)) {
                        assert_eq!(reply["structuredContent"], json!({"id":id,"status":"private"}), "{reply}");
                        assert!(links(&reply)["status"].is_null());
                    } else if modern {
                        assert_eq!(reply["isError"], true, "{reply}");
                    } else {
                        assert_eq!(reply["error"]["code"], -32602, "{reply}");
                    }
                    assert!(!reply.to_string().contains("unpublished sample"));
                    assert_eq!(fs::read(&need).unwrap(), expected);
                    assert_eq!(fs::read(&deals).unwrap(), ledger);
                }
                if id == "before" {
                    let ok = author.visit(&call, json!({"id":id,"text":"public sample","public":true}));
                    assert_eq!(ok["structuredContent"]["status"], "published");
                    expected.extend_from_slice(b"complaint before by mina \"public sample\"\n");
                    assert_eq!(fs::read(&need).unwrap(), expected);
                    assert_eq!(fs::read(&deals).unwrap(), ledger);
                }
            }
        }
    }
}

#[test]
fn linked_publication_needs_consent_and_roles_stay_separate() {
    for modern in [false, true] {
        let dir = market("roles");
        let needs = dir.0.join("market.needs");
        let original = fs::read(&needs).unwrap();
        let mut author = Peer::open(&dir.0, &["--as", "mina"], modern, None);
        let ask = author.form(&author.root["ask"].clone());
        for fields in [json!({"id":"a","text":TEXT}), json!({"id":"a","text":TEXT,"public":false})] {
            let reply = author.visit(&ask, fields);
            assert_eq!(reply["structuredContent"]["status"], "private");
            assert!(links(&reply)["status"].is_null());
        }
        assert_eq!(fs::read(needs).unwrap(), original);
        assert!(author.root["queue"].is_null());
        let pool = Peer::open(&dir.0, &["--sponsor", "pool"], modern, None);
        assert!(pool.root["ask"].is_null());
        for options in [&[][..], &["--buyer", "mina", "100"], &["--ledger-buyer", "mina", "100"]] {
            let mut peer = Peer::open(&dir.0, options, modern, None);
            for key in ["ask", "queue", "status"] {
                assert!(peer.root[key].is_null());
            }
            for link in [&ask, &pool.root["queue"], &author.root["status"]] {
                assert_eq!(peer.visit(link, json!({"id":"a","text":TEXT,"public":true}))["error"]["code"], -32602);
            }
        }
        let mut sponsor = Peer::open(&dir.0, &["--sessions", "2", "--sponsor", "pool"], modern, Some(1));
        let published = author.visit(&ask, json!({"id":"a","text":TEXT,"public":true}));
        let pending = author.visit(&links(&published)["status"], Value::Null);
        assert_eq!(pending["structuredContent"]["status"], "pending");
        let queue = sponsor.visit(&sponsor.root["queue"].clone(), Value::Null);
        let preview = sponsor.visit(&links(&queue)["review"][0], json!({"reward":100}));
        let link = &links(&preview)["review"];
        assert_eq!(link["params"]["_meta"][SLOT], 1);
        let mut wrong = link.clone();
        wrong["params"]["_meta"][SLOT] = 0.into();
        let mut zero = Peer::open(&dir.0, &["--sessions", "2", "--sponsor", "pool"], modern, Some(0));
        assert_eq!(zero.visit(&wrong, Value::Null)["isError"], true);
        assert_eq!(sponsor.visit(link, Value::Null)["structuredContent"]["status"], "paid");
    }
}

#[test]
fn one_receipt_survives_races_but_never_credits_a_different_author() {
    let dir = market("race");
    let mut mina = Peer::open(&dir.0, &["--as", "mina"], true, None);
    let mut other = Peer::open(&dir.0, &["--as", "lee"], true, None);
    let mut pool = Peer::open(&dir.0, &["--sponsor", "pool"], true, None);
    let first = publish(&mut mina, "first", "Read Tax");
    let same = publish(&mut mina, "repeat", "read    TAX");
    let other_question = publish(&mut other, "similar", "read  tax");
    let alt = publish(&mut other, "alt", "Extract tax");
    assert!(other.visit(&first, Value::Null)["isError"] == true);
    let stale = review(&mut pool, "first");
    let ledger = dir.0.join("market.deals");
    writeln!(fs::OpenOptions::new().append(true).open(&ledger).unwrap(), "deposit pool 1").unwrap();
    assert_eq!(pool.visit(&stale, Value::Null)["isError"], true);
    let approval = review(&mut pool, "first");
    let mut second = Peer::open(&dir.0, &["--sponsor", "pool"], true, None);
    let concurrent = review(&mut second, "first");
    let answers = std::thread::scope(|s| {
        let a = s.spawn(|| pool.visit(&approval, Value::Null));
        let b = second.visit(&concurrent, Value::Null);
        [a.join().unwrap(), b]
    });
    assert_eq!(answers.iter().filter(|r| r["structuredContent"]["status"] == "paid").count(), 1, "{answers:?}");
    assert_eq!(answers.iter().filter(|r| r["isError"] == true).count(), 1);
    let first = mina.visit(&first, Value::Null);
    let same = mina.visit(&same, Value::Null);
    assert_eq!(first["structuredContent"]["status"], "received");
    assert_eq!(same["structuredContent"]["receipt"], first["structuredContent"]["receipt"]);
    assert_eq!(same["structuredContent"]["scope"], "text");
    let duplicate = other.visit(&other_question, Value::Null);
    assert_eq!(duplicate["structuredContent"]["status"], "duplicate");
    assert!(links(&duplicate)["order"].is_null());
    assert_eq!(other.visit(&alt, Value::Null)["structuredContent"]["status"], "pending");
    let approve = review(&mut pool, "alt");
    writeln!(fs::OpenOptions::new().append(true).open(dir.0.join("market.needs")).unwrap(), "retract alt by lee")
        .unwrap();
    assert_eq!(pool.visit(&approve, Value::Null)["isError"], true);
    assert_eq!(other.visit(&alt, Value::Null)["structuredContent"]["status"], "retracted");
    assert_eq!(pool.visit(&approval, Value::Null)["isError"], true);
    assert_eq!(fs::read_to_string(ledger).unwrap().lines().filter(|s| s.starts_with("pay ")).count(), 1);
}

#[test]
fn sponsor_pages_skip_self_and_restart_after_new_publications() {
    let dir = market("pages");
    let mut author = Peer::open(&dir.0, &["--as", "mina"], true, None);
    let mut pool = Peer::open(&dir.0, &["--sponsor", "pool"], true, None);
    let mut sponsor = Peer::open(&dir.0, &["--as", "pool"], true, None);
    publish(&mut sponsor, "myself", "not a candidate");
    for i in 0..9 {
        publish(&mut author, &format!("q{i}"), &format!("question {i}"));
    }
    let batch = pool.visit(&pool.root["queue"].clone(), Value::Null);
    assert_eq!(batch["structuredContent"]["items"].as_array().unwrap().len(), 8);
    assert_eq!(batch["structuredContent"]["items"][0]["id"], "q0");
    let next = &links(&batch)["next"];
    assert_eq!(pool.visit(next, Value::Null)["structuredContent"]["items"][0]["id"], "q8");
    publish(&mut author, "q10", "one more");
    assert_eq!(pool.visit(next, Value::Null)["isError"], true);
}

#[test]
fn a_reviewed_demand_is_paid_once_and_buys_a_report() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-demands-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit pool 100\n").unwrap();
    let call = |opts: &[&str], tool, args| session(&dir.0, opts, vec![(tool, args)]).remove(0);
    let mina = &["--as", "mina"][..];
    let seller = &["--as", "seller"][..];
    let sponsor = &["--sponsor", "pool"][..];
    let ask = json!({"id":"c","text":"PDF 보고서가 필요해요","public":true});
    let review = json!({"id":"c","reward":100});
    assert_eq!(call(&[], "complain", ask.clone())["error"]["code"], -32602);
    assert_eq!(call(sponsor, "complain", ask.clone())["error"]["code"], -32602);
    assert_eq!(call(sponsor, "give", json!({"id":"x","text":"x"}))["error"]["code"], -32602);
    for text in ["  ", "bad\ncomplaint c by seller", "~private", "injected\""] {
        assert_eq!(call(mina, "complain", json!({"id":"bad","text":text,"public":true}))["result"]["isError"], true);
    }
    assert_eq!(call(mina, "complain", ask)["result"]["structuredContent"]["status"], "published");
    assert_eq!(call(mina, "review_reward", review.clone())["error"]["code"], -32602);
    assert_eq!(call(&["--sponsor", "mina"], "review_reward", review.clone())["result"]["isError"], true);
    let preview = call(sponsor, "review_reward", review.clone());
    let q = &preview["result"]["structuredContent"];
    assert_eq!(q["net"], 95, "{preview:?}");
    assert_eq!(q["author"], "mina");
    let pay = |reward| json!({"id":"c","reward":reward,"review_id":q["review_id"]});
    assert_eq!(call(mina, "reward_demand", pay(100))["error"]["code"], -32602);
    assert_eq!(call(sponsor, "reward_demand", pay(90))["result"]["isError"], true);
    assert_eq!(call(sponsor, "reward_demand", pay(100))["result"]["structuredContent"]["status"], "paid");
    let file = dir.0.join("market.deals");
    let paid = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("{paid}deposit pool 100\n")).unwrap();
    assert_eq!(call(sponsor, "reward_demand", pay(100))["result"]["isError"], true);
    let duplicate = call(seller, "complain", json!({"id":"d","text":"pdf   보고서가 필요해요","public":true}));
    assert_eq!(duplicate["result"]["structuredContent"]["author"], "seller");
    assert_eq!(call(sponsor, "review_reward", json!({"id":"d","reward":90}))["result"]["isError"], true);
    assert!(call(mina,"want",json!({"id":"report","reward":60,"rules":"starts PDF"}))["result"]["structuredContent"]["receipt"].is_string());
    assert_eq!(call(seller, "give", json!({"id":"report","text":"wrong"}))["result"]["isError"], true);
    assert!(
        call(seller, "give", json!({"id":"report","text":"PDF report"}))["result"]["structuredContent"]["receipt"]
            .is_string()
    );
    let r = call(&[], "balances", json!({"people":["pool","mina","seller"]}));
    let accounts = &r["result"]["structuredContent"]["accounts"];
    assert_eq!(accounts["mina"]["earned"], 35);
    assert_eq!(accounts["seller"]["earned"], 57);
    assert_eq!(accounts["pool"]["earned"], 100);
}
