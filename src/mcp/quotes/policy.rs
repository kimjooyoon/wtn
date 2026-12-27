use super::*;

fn materialize_defaults(schema: &Value, args: &mut Value) {
    let (Some(fields), Some(object)) = (schema["properties"].as_object(), args.as_object_mut()) else { return };
    for (key, field) in fields {
        if let Some(default) = field.get("default") {
            object.entry(key.clone()).or_insert_with(|| default.clone());
        }
        if let Some(value) = object.get_mut(key) {
            materialize_defaults(field, value);
        }
    }
}

#[test]
fn quote_defaults_preserve_selection_and_check_shapes() {
    let tool = TOOLS.iter().find(|t| t.0 == "quotes").unwrap();
    let schema = &tool.schema(None)["inputSchema"];
    let fields = &schema["properties"];
    for flag in
        [&fields["compact"], &fields["factor"], &fields["shared"], &fields["pick"]["properties"]["search_approved"]]
    {
        assert_eq!(flag["type"], "boolean");
        assert!(flag["description"].as_str().is_some_and(|text| !text.is_empty()));
    }
    let policy = json!({"payer":"ann","max_cost":5,"max_stake":3,"reserve":1,"sellers":["bob"]});
    let mut cases = vec![json!({"needs":{"check":"a".repeat(64)}}), json!({"needs":["x","y"]})];
    for (key, values) in [
        ("pick", vec![policy]),
        ("since", vec![json!("start")]),
        ("compact", vec![json!(false), json!(true)]),
        ("factor", vec![json!(false), json!(true)]),
        ("shared", vec![json!(false), json!(true)]),
    ] {
        for i in 0..cases.len() {
            for value in &values {
                let mut args = cases[i].clone();
                args[key] = value.clone();
                cases.push(args);
            }
        }
    }
    assert_eq!(cases.len(), 216);
    let mut accepted = 0;
    for args in cases {
        let expected = if args["needs"].is_object() {
            args.as_object().unwrap().len() == 1
        } else if args.get("pick").is_some() {
            args.get("compact").is_none() && args.get("factor").is_none()
        } else {
            args["factor"] != true || args["compact"] == true
        };
        assert_eq!(tool.accepts(&mut args.clone()), expected, "{args}");
        let mut expanded = args.clone();
        materialize_defaults(schema, &mut expanded);
        assert_eq!(tool.accepts(&mut expanded.clone()), expected, "{args} -> {expanded}");
        assert_eq!(expanded, args);
        accepted += usize::from(expected);
    }
    assert_eq!(accepted, 49);
}

#[test]
fn quote_defaults_preserve_nested_approval_and_other_tools() {
    let control = TOOLS.iter().find(|t| t.0 == "complain").unwrap();
    let mut complaint = json!({"id":"x","text":"example"});
    materialize_defaults(&control.schema(None)["inputSchema"], &mut complaint);
    assert_eq!(complaint["public"], false);

    let tool = TOOLS.iter().find(|t| t.0 == "quotes").unwrap();
    let schema = &tool.schema(None)["inputSchema"];
    let args = json!({"needs":["x"],"pick":{"payer":"ann","max_cost":5,"max_stake":3,"reserve":1,"sellers":["bob"]}});
    for value in [None, Some(json!(false)), Some(json!(true)), Some(json!(null)), Some(json!(0)), Some(json!("false"))]
    {
        let mut original = args.clone();
        if let Some(flag) = &value {
            original["pick"]["search_approved"] = flag.clone();
        }
        let mut expanded = original.clone();
        materialize_defaults(schema, &mut expanded);
        assert_eq!(expanded, original);
        assert_eq!(tool.accepts(&mut expanded), value.as_ref().is_none_or(Value::is_boolean));
    }
}

#[test]
fn quote_pick_preserves_policy_and_rechecks_the_selected_order() {
    let dir = std::env::temp_dir().join(format!("wtn-pick-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("market.needs"), "product p by bob gives x cost=4\nproduct q by cy gives y cost=3\nproduct r by dan gives z cost=2\nneed costly by ann wants x\nneed low by ann wants y\nneed tie by ann wants y\nneed other by eve wants z\nneed both by ann wants x y\nneed cheap by ann wants z\n").unwrap();
    let ledger = dir.join("market.deals");
    let initial = "deposit ann 100\ndeposit bob 100\ndeposit cy 100\ndeposit dan 100\ndeposit eve 100\n";
    std::fs::write(&ledger, initial).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut sessions: [Session; 2] =
        std::array::from_fn(|slot| Session { slot: Some(slot as u8), ready: true, ..Default::default() });
    let mut cache = RouterCache::default();
    let mut run = |params: &Value, actor: Option<&str>, left: Option<u64>| {
        cache.buyer_remaining = left;
        reply(
            &mut m,
            actor,
            false,
            &mut sessions,
            &mut cache,
            json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":params}),
        )
        .unwrap()
    };
    let request = json!({"name":"quotes","arguments":{"needs":["other","costly","costly","missing","cheap","tie","low","both"],"pick":{"payer":"ann","max_cost":7,"max_stake":7,"reserve":86,"sellers":["bob","cy"]},"since":"start","shared":true},"_meta":{(navigation::KEY):true,(navigation::STRUCTURED):true,"io.github.kimjooyoon/session":1}});
    let first = run(&request, Some("ann"), Some(14));
    let fields = &first["result"]["structuredContent"];
    assert_eq!(fields["winner"]["need"], "tie", "{first}");
    assert_eq!(fields["index"], 5);
    assert_eq!(fields["eligible"], 4);
    assert_eq!(fields["errors"], 2);
    assert_eq!(fields["guard"], json!({"cost":3,"stake":3,"reserve":86,"sellers":["cy"]}));
    assert!(fields.get("items").is_none());
    let links = &first["result"]["_meta"][navigation::KEY]["_links"];
    let buy = &links["review"]["params"];
    assert_eq!(buy["arguments"]["guard"], fields["guard"]);
    assert_eq!(buy["_meta"]["io.github.kimjooyoon/session"], 1);
    let poll = &links["poll"]["params"];
    assert_eq!(poll["arguments"]["pick"], request["arguments"]["pick"]);
    let same = run(poll, Some("ann"), Some(14));
    assert_eq!(same["result"]["structuredContent"]["unchanged"], true);
    assert!(same["result"]["_meta"][navigation::KEY]["_links"].get("review").is_none());
    for (field, value) in [
        ("max_cost", json!(2)),
        ("max_stake", json!(2)),
        ("reserve", json!(95)),
        ("reserve", json!(u64::MAX)),
        ("sellers", json!(["nobody"])),
    ] {
        let mut changed = poll.clone();
        changed["arguments"]["pick"][field] = value;
        let rejected = run(&changed, Some("ann"), Some(14));
        assert_eq!(rejected["result"]["structuredContent"]["eligible"], 0, "{rejected}");
        assert!(rejected["result"]["_meta"][navigation::KEY]["_links"].get("review").is_none());
    }
    let blocked = run(poll, Some("ann"), Some(5));
    assert_eq!(blocked["result"]["structuredContent"]["eligible"], 0);
    for who in [None, Some("bob")] {
        let read = run(&request, who, None);
        assert_eq!(read["result"]["structuredContent"]["winner"]["need"], "tie");
        assert!(read["result"]["_meta"][navigation::KEY]["_links"].get("review").is_none());
    }
    let mut multi = request.clone();
    multi["arguments"]["needs"] = json!(["both"]);
    assert_eq!(
        run(&multi, Some("ann"), Some(14))["result"]["structuredContent"]["guard"]["sellers"],
        json!(["bob", "cy"])
    );
    multi["arguments"]["pick"]["sellers"] = json!(["bob"]);
    assert_eq!(run(&multi, Some("ann"), Some(14))["result"]["structuredContent"]["eligible"], 0);
    assert_eq!(std::fs::read_to_string(&ledger).unwrap(), initial);
    std::fs::write(&ledger, format!("{initial}withdraw ann 9\n")).unwrap();
    assert_eq!(run(buy, Some("ann"), Some(14))["result"]["isError"], true);
    assert_eq!(std::fs::read_to_string(&ledger).unwrap(), format!("{initial}withdraw ann 9\n"));
    let picked = run(&request, Some("ann"), Some(6));
    let fresh = &picked["result"]["_meta"][navigation::KEY]["_links"]["review"]["params"];
    assert!(fresh.is_null());
    std::fs::write(&ledger, format!("{initial}withdraw ann 9\ndeposit ann 1\n")).unwrap();
    let paid = run(buy, Some("ann"), Some(6));
    assert_eq!(paid["result"]["structuredContent"]["buyer_remaining"], 0, "{paid}");
    assert!(std::fs::read_to_string(&ledger).unwrap().contains("offer tie.q ann 3 cy"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pick_requires_a_complete_policy_and_skips_flagged_or_self_offers() {
    let tool = TOOLS.iter().find(|t| t.0 == "quotes").unwrap();
    let policy = json!({"payer":"ann","max_cost":5,"max_stake":5,"reserve":90,"sellers":["bob","ann"]});
    let args = json!({"needs":["x"],"pick":policy});
    assert!(tool.accepts(&mut args.clone()));
    for key in policy.as_object().unwrap().keys() {
        let mut incomplete = args.clone();
        incomplete["pick"].as_object_mut().unwrap().remove(key);
        assert!(!tool.accepts(&mut incomplete));
    }
    for (key, value) in [
        ("sellers", json!([])),
        ("sellers", json!(["a b"])),
        ("reserve", json!(-1)),
        ("max_stake", json!(1.5)),
        ("extra", json!(true)),
    ] {
        let mut bad = args.clone();
        bad["pick"][key] = value;
        assert!(!tool.accepts(&mut bad));
    }
    for key in ["compact", "factor"] {
        let mut bad = args.clone();
        bad[key] = true.into();
        assert!(!tool.accepts(&mut bad));
    }
    let row = |stake: u64, by: &str, warning: bool| {
        QuoteRow(
            json!({"payer":"ann","cost":5,"balance":100,"stake":stake,"quote_id":"ok","need":"x","offers":[format!("offer x.p ann 5 {by}")],"warnings":if warning{vec!["lost"]}else{vec![]}}),
            None,
        )
    };
    let items = [row(0, "ann", false), row(0, "bob", true), row(5, "bob", false), row(1, "bob", false)];
    let Payload::Plain(page) = pick_quote(&items, &[0, 1, 2, 3], Value::Null, &policy).unwrap() else { panic!() };
    assert_eq!(page["eligible"], 2);
    assert_eq!(page["index"], 3);
    assert_eq!(page["guard"]["stake"], 1);
}

#[test]
fn crowded_pick_binds_both_revisions_buyer_policy_and_order() {
    let dir = std::env::temp_dir().join(format!("wtn-crowded-pick-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let needs = dir.join("market.needs");
    let deals = dir.join("market.deals");
    let mut catalog = String::new();
    let mut ids = Vec::new();
    for i in 0..64 {
        ids.push(format!("task{i}"));
        catalog += &format!(
            "product alternative-product-number-{i} by b0b gives x{i} cost=5\nneed task{i} by ann wants x{i}\n"
        );
    }
    let funds = "deposit ann 100\ndeposit b0b 100\n";
    std::fs::write(&needs, &catalog).unwrap();
    std::fs::write(&deals, funds).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut cache = Quotes::default();
    let args = json!({"needs":ids,"pick":{"payer":"ann","max_cost":5,"max_stake":5,"reserve":90,"sellers":["b0b"]},"shared":true,"since":"start"});
    let run = |cache: &mut Quotes, m: &mut Market, args: &Value, who: &str, mut left: u64| {
        let page = cache.payload(m, args, 1, Some((who, &mut left, None))).unwrap();
        let size = cache.picked.as_ref().map_or(0, |(key, value)| key.len() + value.len());
        assert!(cache.bytes + cache.aliases.len() + size <= 8192);
        serde_json::to_value(page).unwrap()
    };
    let first = run(&mut cache, &mut market, &args, "ann", 10);
    assert_eq!(first["winner"]["need"], "task0");
    assert!(cache.picked.is_some());
    assert_eq!(run(&mut cache, &mut market, &args, "ann", 10), first);
    let mut changed = args.clone();
    changed["since"] = first["revision"].clone();
    assert_eq!(run(&mut cache, &mut market, &changed, "ann", 10)["unchanged"], true);
    assert_eq!(run(&mut cache, &mut market, &args, "ann", 9)["eligible"], 0);
    assert_eq!(run(&mut cache, &mut market, &args, "eve", 10)["errors"], 64);
    changed["pick"]["reserve"] = 91.into();
    assert_eq!(run(&mut cache, &mut market, &changed, "ann", 10)["eligible"], 0);
    changed["pick"] = args["pick"].clone();
    changed["needs"].as_array_mut().unwrap().reverse();
    assert_eq!(run(&mut cache, &mut market, &changed, "ann", 10)["winner"]["need"], "task63");
    std::fs::write(&needs, format!("{catalog}product less by b0b gives x1 cost=4\n")).unwrap();
    let cheaper = run(&mut cache, &mut market, &changed, "ann", 10);
    assert_eq!(cheaper["winner"]["need"], "task1");
    assert!(cache.picked.is_some());
    std::fs::write(&deals, format!("{funds}deposit bob 100\n")).unwrap();
    let guard = serde_json::from_value(cheaper["guard"].clone()).unwrap();
    let error =
        market.buy("task1", cheaper["winner"]["quote_id"].as_str(), Some("ann"), Some(guard), None).unwrap_err();
    assert!(error.contains("newly flagged"), "{error}");
    assert_eq!(run(&mut cache, &mut market, &changed, "ann", 10)["eligible"], 0);
    assert_eq!(std::fs::read_to_string(&deals).unwrap(), format!("{funds}deposit bob 100\n"));
    assert_eq!(
        cache.answer(&mut market, &json!({"need":"task1"}), 1).unwrap()["warnings"],
        json!([" # b0b isn't bob"])
    );
    assert!(cache.picked.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn distinct_sellers_fit_one_slot_with_a_guarded_pick() {
    let dir = std::env::temp_dir().join(format!("wtn-distinct-page-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut catalog = String::new();
    let mut funds = String::from("deposit buyer 90000\n");
    let mut names = Vec::new();
    let mut sellers = Vec::new();
    for i in 0..64 {
        let seller = format!("vendor{i:03}");
        catalog += &format!("product p{i} by {seller} gives g{i} cost={}\nneed task{i} by buyer wants g{i}\n", 66 - i);
        funds += &format!("deposit {seller} 90000\n");
        names.push(format!("task{i}"));
        sellers.push(seller);
    }
    std::fs::write(dir.join("market.needs"), catalog).unwrap();
    std::fs::write(dir.join("market.deals"), funds).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut cache = Quotes::default();
    let page = json!({"needs":names,"compact":true,"factor":true});
    let expected = cache.answer(&mut market, &page, 1).unwrap();
    assert_eq!(cache.entries.len(), 64);
    let pick =
        json!({"needs":names,"pick":{"payer":"buyer","max_cost":100,"max_stake":100,"reserve":1000,"sellers":sellers}});
    let selected = cache.answer(&mut market, &pick, 1).unwrap();
    assert_eq!(selected["winner"], expected["items"][63]);
    assert_eq!(selected["eligible"], 64);
    let (key, answer) = cache.picked.as_ref().unwrap();
    assert!(cache.bytes + cache.aliases.len() + key.len() + answer.len() <= 8192);
    assert_eq!(cache.entries.len(), 64);
    assert_eq!(cache.answer(&mut market, &pick, 1).unwrap(), selected);
    assert_eq!(cache.answer(&mut market, &page, 1).unwrap(), expected);
    std::fs::remove_dir_all(dir).unwrap();
}
