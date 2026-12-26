use super::*;

#[test]
fn router_quotes_share_items_and_expire_on_either_revision() {
    let dir = std::env::temp_dir().join(format!("wtn-quote-router-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let catalog = dir.join("market.needs");
    let ledger = dir.join("market.deals");
    let products = "product p by bob gives x cost=3\nneed n by ann wants x\n";
    let money = "deposit bob 200\ndeposit ann 100\n";
    std::fs::write(&catalog, products).unwrap();
    std::fs::write(&ledger, money).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|i| Session { ready: true, slot: Some(i as u8), ..Session::default() });
    let mut cache = RouterCache::default();
    let mut call = |slot: usize, tool: &str, args: Value| {
        let request = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":tool,"arguments":args,"_meta":{"io.github.kimjooyoon/session":slot}}});
        let mut result = reply(&mut market, None, false, &mut sessions, &mut cache, request).unwrap();
        (result["result"]["structuredContent"].take(), cache.quotes.entries.len())
    };
    let (first, count) = call(0, "quotes", json!({"needs":["n","missing","n"]}));
    assert_eq!(count, 2);
    assert_eq!(first["items"][0], first["items"][2]);
    assert_eq!(call(1, "quote", json!({"need":"n"})), (first["items"][0].clone(), 2));
    std::fs::write(&ledger, format!("{money}deposit ann 1\n")).unwrap();
    let (changed, count) = call(1, "quote", json!({"need":"n"}));
    assert_eq!(count, 1);
    assert_eq!(changed["balance"], 101);
    std::fs::write(&catalog, format!("{products}product q by bob gives x cost=2\n")).unwrap();
    assert_eq!(call(0, "quote", json!({"need":"n"})).0["cost"], 2);
    for i in 0..300 {
        call(1, "quote", json!({"need":format!("unknown{i}")}));
    }
    let cache = cache.quotes;
    assert!(cache.entries.len() <= 256 && cache.bytes <= 16384);
    assert_eq!(
        cache.bytes,
        cache
            .entries
            .iter()
            .map(|(key, value, _)| key.len() + value.as_deref().unwrap_or_else(|e| e).len())
            .sum::<usize>()
    );
    assert!(cache.entries.iter().all(|row| row.0.as_ref() != "n"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn one_router_slot_keeps_a_full_page_of_small_quotes() {
    let dir = std::env::temp_dir().join(format!("wtn-compact-page-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let names: Vec<_> = (0..64).map(|i| format!("n{i}")).collect();
    let mut data = String::from("product pair by cy gives x y cost=3\n");
    for name in &names {
        data.push_str(&format!("need {name} by ann wants x y cost<=3\n"));
    }
    std::fs::write(dir.join("market.needs"), data).unwrap();
    std::fs::write(dir.join("market.deals"), "deposit ann 5000\ndeposit cy 5000\n").unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut cache = Quotes::default();
    let args = json!({"needs":names});
    let first = cache.answer(&mut m, &args, 1).unwrap();
    assert_eq!(cache.entries.len(), 1);
    assert!(cache.bytes + cache.aliases.len() <= 512);
    assert!(cache.alias("n63").is_some());
    assert_eq!(cache.answer(&mut m, &args, 1).unwrap(), first);
    assert!(first["items"].as_array().unwrap().iter().all(|q| q["cost"] == 3 && q["quote_id"].is_string()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_fresh_matching_needs_can_share_a_plan() {
    let dir = std::env::temp_dir().join(format!("wtn-rebind-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let data = "product p by bob gives x cost=3\nproduct q by cy takes x gives y cost=2\nneed n by ann wants y\nneed nn by ann wants y\nneed used by ann wants y\nneed other by cy wants y\nneed limited by ann wants y cost<=4\nneed rated by ann wants y liked=2\nneed owned by ann has x wants y\nneed daily by ann wants y every=1\nneed gone by ann wants y\nretract gone by ann\n";
    std::fs::write(dir.join("market.needs"), data).unwrap();
    std::fs::write(
        dir.join("market.deals"),
        "deposit ann 100\ndeposit bob 100\ndeposit cy 100\noffer used.p ann 3 bob\n",
    )
    .unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let doc = m.needs.read().unwrap();
    let ledger = m.deals.read().unwrap();
    let pack = |name| serde_json::to_string(&market::Quote::plan(doc, ledger, name).unwrap()).unwrap();
    let first = pack("n");
    let rebind = |name| doc.get(name, |n, _| market::Quote::rebind(doc, ledger, "n", n, &first)).flatten();
    let next = rebind("nn").unwrap().response("nn");
    assert_eq!(next, market::Quote::plan(doc, ledger, "nn").unwrap().response("nn"));
    assert_ne!(next["quote_id"], market::Quote::plan(doc, ledger, "n").unwrap().response("n")["quote_id"]);
    for id in ["used", "other", "limited", "rated", "owned", "daily", "gone", "unknown", "p"] {
        assert!(rebind(id).is_none(), "{id}");
    }
    assert!(doc.get("nn", |n, _| market::Quote::rebind(doc, ledger, "used", n, &pack("used"))).unwrap().is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn interleaved_quotes_drop_aliases_on_eviction_or_revision() {
    let dir = std::env::temp_dir().join(format!("wtn-share-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("market.needs");
    let data = "product p by bob gives x cost=4\nproduct q by cy gives y cost=2\nneed n by ann wants x\nneed m by ann wants y\nneed longer by ann wants x\nneed z by ann wants y\n";
    let ledger = dir.join("market.deals");
    let money = "deposit ann 100\ndeposit bob 100\ndeposit cy 100\n";
    std::fs::write(&file, data).unwrap();
    std::fs::write(&ledger, money).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut cache = Quotes::default();
    let args = json!({"needs":["n","m","longer","z"]});
    let mut check = |args: &Value| {
        let page = cache.payload(&mut m, args, 1, None).unwrap();
        let Payload::Quotes { items: OrderedQuotes(rows, _), .. } = &page else { panic!() };
        let offers = |i: usize| rows[i].1.as_ref().unwrap();
        assert!(Rc::ptr_eq(offers(0), offers(2)));
        assert!(Rc::ptr_eq(offers(1), offers(3)));
        assert!(!Rc::ptr_eq(offers(0), offers(1)));
        assert_ne!(rows[0].0["quote_id"], rows[2].0["quote_id"]);
        serde_json::to_value(page).unwrap()
    };
    let page = check(&args);
    assert_eq!(check(&args), page);
    let reverse = check(&json!({"needs":["z","longer","m","n"]}));
    for i in 0..4 {
        assert_eq!(reverse["items"][i], page["items"][3 - i]);
    }
    assert_eq!(cache.entries.len(), 2);
    assert_eq!(cache.answer(&mut m, &json!({"need":"longer"}), 1).unwrap()["offers"][0], "offer longer.p ann 4 bob");
    assert_eq!(cache.answer(&mut m, &json!({"need":"z"}), 1).unwrap()["cost"], 2);
    for i in 0..256 {
        let _ = cache.answer(&mut m, &json!({"need":format!("absent{i}")}), 1);
    }
    assert!(cache.aliases.is_empty());
    assert_eq!(cache.answer(&mut m, &args, 1).unwrap(), page);
    std::fs::write(&ledger, format!("{money}grant ann 1\n")).unwrap();
    let changed = cache.answer(&mut m, &args, 1).unwrap();
    assert_eq!(changed["items"][2]["spend"]["free"], 1);
    assert_ne!(changed["items"][2]["quote_id"], page["items"][2]["quote_id"]);
    std::fs::write(&file, format!("{data}product cheaper by bob gives x cost=2\n")).unwrap();
    let fresh = cache.answer(&mut m, &args, 1).unwrap();
    assert_eq!(fresh["items"][2]["offers"][0], "offer longer.cheaper ann 2 bob");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn oversized_quotes_share_bounded_storage_until_either_input_changes() {
    let dir = std::env::temp_dir().join(format!("wtn-big-quote-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let goals: Vec<_> = (0..256).map(|i| format!("goal{i}")).collect();
    let mut text = String::new();
    for goal in &goals {
        text += &format!("product unit{goal} by provider gives {goal} cost=2\n");
    }
    let wants = goals.join(" ");
    for id in ["job", "next"] {
        text += &format!("need {id} by pool wants {wants} cost<=512\n");
    }
    let catalog = dir.join("market.needs");
    let ledger = dir.join("market.deals");
    let funds = "deposit pool 5000\ndeposit provider 950\n";
    std::fs::write(&catalog, &text).unwrap();
    std::fs::write(&ledger, funds).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut cache = Quotes::default();
    let args = json!({"needs":["job","next","job"],"compact":true});
    let shared = |page: Payload| {
        let Payload::CompactQuotes { items, .. } = &page else { panic!() };
        assert!(Rc::ptr_eq(items[0].1.as_ref().unwrap(), items[1].1.as_ref().unwrap()));
        assert_ne!(items[0].0["quote_id"], items[1].0["quote_id"]);
        serde_json::to_value(page).unwrap()
    };
    let first = shared(cache.payload(&mut market, &args, 1, None).unwrap());
    assert_eq!(cache.alias("next").unwrap().1, first["items"][1]["quote_id"].as_str());
    let reverse = shared(cache.payload(&mut market, &json!({"needs":["next","job"],"compact":true}), 1, None).unwrap());
    assert_eq!(reverse["items"][0], first["items"][1]);
    assert_eq!(reverse["items"][1], first["items"][0]);
    let mut left = 0;
    let denied = cache.payload(&mut market, &args, 1, Some(("pool", &mut left, None))).unwrap();
    let denied = serde_json::to_value(denied).unwrap();
    assert_eq!(denied["items"][1]["refused"], "buyer budget exceeded");
    assert!(denied["items"][1]["quote_id"].is_null());
    assert!(
        cache.payload(&mut market, &args, 1, Some(("other", &mut left, None))).is_ok_and(|page| serde_json::to_value(
            page
        )
        .unwrap()["items"][1]["error"]
            == "different buyer")
    );
    assert_eq!(cache.entries.len(), 1);
    assert!(Quotes::unpack(&cache.entries[0].1).unwrap().len() > 8192);
    assert!(cache.bytes + cache.aliases.len() <= 8192);
    assert_eq!(first["positions"], json!([0, 1, 0]));
    assert_eq!(cache.answer(&mut market, &args, 1).unwrap(), first);
    for (index, id) in ["job", "next"].into_iter().enumerate() {
        assert_eq!(
            first["items"][index],
            market::Quote::plan(market.needs.read().unwrap(), market.deals.read().unwrap(), id).unwrap().response(id)
        );
    }
    std::fs::write(&ledger, format!("{funds}grant pool 1\n")).unwrap();
    let changed = cache.answer(&mut market, &args, 1).unwrap();
    assert_ne!(changed["items"][1]["quote_id"], first["items"][1]["quote_id"]);
    std::fs::write(&catalog, format!("{text}product cheap by provider gives {wants} cost=25\n")).unwrap();
    let cheaper = cache.answer(&mut market, &args, 1).unwrap();
    assert_eq!(cheaper["items"][1]["cost"], 25);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn budget_aliases_match_independent_plans_across_fallbacks() {
    let path = std::env::temp_dir().join(format!("wtn-budget-share-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let mut data = String::from(
        "product one by bob gives a cost=4\nproduct two by eve gives b cost=4\nproduct prepare by dan gives core cost=3\nproduct x by cy takes core gives a cost=2\nproduct y by jay takes core gives b cost=2\n",
    );
    for (name, budget) in
        [("tight", " cost<=7"), ("normal", " cost<=8"), ("high", " cost<=9"), ("open", ""), ("low", " cost<=5")]
    {
        data += &format!("need {name} by ann wants a b{budget}\n");
    }
    std::fs::write(path.join("market.needs"), data).unwrap();
    std::fs::write(
        path.join("market.deals"),
        "deposit ann 100\ndeposit bob 100\ndeposit eve 100\ndeposit jay 100\ndeposit cy 100\ndeposit dan 100\n",
    )
    .unwrap();
    let mut m = Market::connect(path.to_str().unwrap());
    for ids in [["tight", "normal", "high", "open", "low"], ["high", "tight", "open", "normal", "low"]] {
        let mut cache = Quotes::default();
        let page = cache.answer(&mut m, &json!({"needs":ids}), 1).unwrap();
        for (i, id) in ids.iter().enumerate() {
            let planned = market::Quote::plan(m.needs.read().unwrap(), m.deals.read().unwrap(), id);
            match *id {
                "low" => {
                    assert!(planned.is_err());
                    assert!(page["items"][i]["error"].is_string());
                }
                _ => {
                    assert_eq!(page["items"][i], planned.unwrap().response(id));
                    assert_eq!(page["items"][i]["cost"], if *id == "tight" { 7 } else { 8 });
                }
            }
        }
        assert!(cache.alias("normal").is_some() || cache.alias("high").is_some());
    }
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn warm_alias_templates_follow_each_source_and_recompute_quote_ids() {
    let dir = std::env::temp_dir().join(format!("wtn-template-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut data =
        "product x by bob gives a cost=2\nproduct y by cy gives b cost=3\nproduct z by cy gives c cost=4\n".to_owned();
    let names = ["source", "n", "longer", "second", "nn", "longest", "last"];
    for (i, name) in names.iter().enumerate() {
        let wants = if (3..6).contains(&i) { "a c" } else { "a b" };
        data += &format!("need {name} by ann wants {wants} cost<={}\n", 10 + i);
    }
    std::fs::write(dir.join("market.needs"), data).unwrap();
    std::fs::write(dir.join("market.deals"), "deposit ann 100\ndeposit bob 100\ndeposit cy 100\n").unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut cache = Quotes::default();
    let args = json!({"needs":names});
    let cold = cache.answer(&mut m, &args, 1).unwrap();
    assert_eq!(cache.entries.len(), 2);
    assert_eq!(cache.alias("n"), Some((0, None)));
    assert_eq!(cache.alias("nn"), Some((1, None)));
    assert_eq!(cache.answer(&mut m, &args, 1).unwrap(), cold);
    let order = [1, 2, 4, 5, 6, 1, 4];
    let compact = cache.answer(&mut m, &json!({"needs":order.map(|i| names[i]),"compact":true}), 1).unwrap();
    for (j, i) in order.into_iter().enumerate() {
        let name = names[i];
        let planned =
            market::Quote::plan(m.needs.read().unwrap(), m.deals.read().unwrap(), name).unwrap().response(name);
        assert_eq!(cold["items"][i], planned);
        assert_eq!(compact["items"][compact["positions"][j].as_u64().unwrap() as usize], planned);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_single_slot_keeps_two_interleaved_multi_offer_plans() {
    let dir = std::env::temp_dir().join(format!("wtn-two-plans-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut catalog = String::new();
    for i in 0..256 {
        catalog += &format!("product p{i} by seller gives g{i} cost=3\n");
    }
    for i in 0..6 {
        let start = i % 2 * 128;
        let goals = (start..start + 128).map(|j| format!("g{j}")).collect::<Vec<_>>().join(" ");
        catalog += &format!("need task{i} by buyer wants {goals}\n");
    }
    std::fs::write(dir.join("market.needs"), catalog).unwrap();
    std::fs::write(dir.join("market.deals"), "deposit buyer 90000\ndeposit seller 90000\n").unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut cache = Quotes::default();
    let args = json!({"needs":["task0","task1","task2","task3","task4","task5"],"compact":true});
    let page = cache.answer(&mut m, &args, 1).unwrap();
    assert_eq!(cache.entries.len(), 2);
    assert!(cache.entries.iter().any(|(_, v, _)| v.as_ref().unwrap().starts_with(delivery::PREFIX)));
    assert!(cache.bytes + cache.aliases.len() <= 8192);
    assert_eq!(cache.answer(&mut m, &args, 1).unwrap(), page);
    for i in 0..6 {
        let id = format!("task{i}");
        let independent =
            market::Quote::plan(m.needs.read().unwrap(), m.deals.read().unwrap(), &id).unwrap().response(&id);
        assert_eq!(page["items"][i], independent);
    }
    std::fs::remove_dir_all(dir).unwrap();
}
