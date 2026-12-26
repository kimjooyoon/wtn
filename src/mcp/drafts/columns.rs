use super::*;

#[test]
fn shared_texts_bound_work_and_reject_ambiguous_proofs() {
    let tool = TOOLS.iter().find(|t| t.0 == "draft_plans").unwrap();
    let request = |n: usize, m: usize| json!({"who":"m","best_only":true,"plans":{"proofs":(0..n).map(|i|format!("check-{i:064x}")).collect::<Vec<_>>(),"cost":0,"texts":vec!["x";m]}});
    for (n, m, ok) in
        [(1, 128, true), (2, 64, true), (2, 65, false), (50, 2, true), (51, 1, false), (1, 0, false), (0, 1, false)]
    {
        assert_eq!(tool.accepts(&mut request(n, m)), ok);
    }
    for (path, bad) in [
        ("/plans/proofs/0", json!("check-xyz")),
        ("/plans/proofs/1", json!(format!("check-{:064x}", 0))),
        ("/plans/cost", json!(64_000_000_000u64)),
        ("/best_only", json!(false)),
        ("/plans/texts/0", json!("")),
    ] {
        let mut args = request(2, 2);
        *args.pointer_mut(path).unwrap() = bad;
        assert!(!tool.accepts(&mut args));
    }
}

#[test]
fn shared_proof_columns_enforce_shape_and_budget() {
    let tool = TOOLS.iter().find(|t| t.0 == "draft_plans").unwrap();
    let policy = json!({"ids":{"scope":"assigned","proof":format!("check-{}", "0".repeat(64))}});
    let args = json!({"who":"m","best_only":true,"plans":{"policy":policy,"texts":["a","b"],"costs":[0,MAX_COST]}});
    assert!(tool.accepts(&mut args.clone()));
    let schema = tool.schema(None);
    let columns = &schema["inputSchema"]["properties"]["plans"]["oneOf"][1]["properties"];
    assert_eq!(columns["policy"]["required"], json!(["ids"]));
    assert_eq!(columns["texts"]["maxItems"], MAX_PLANS);
    assert_eq!(columns["wrap"]["maxItems"], 2);
    assert_eq!(columns["costs"]["oneOf"][2]["properties"]["step"]["maximum"], MAX_COST);
    for costs in [json!(0), json!(MAX_COST), json!({"first":0,"step":MAX_COST}), json!({"first":MAX_COST,"step":0})] {
        let mut input = args.clone();
        input["plans"]["costs"] = costs;
        assert!(tool.accepts(&mut input));
    }
    assert_eq!(draft_rate(&json!({"first":0,"step":u64::MAX}), 1), None);
    for wrap in [json!(null), json!(["a"]), json!(["a", "b", "c"]), json!([0, ""])] {
        let mut bad = args.clone();
        bad["plans"]["wrap"] = wrap;
        assert!(!tool.accepts(&mut bad));
    }
    for (field, value) in [
        ("/best_only", json!(false)),
        ("/plans/costs", json!([1])),
        ("/plans/costs", json!(-1)),
        ("/plans/costs", json!(MAX_COST + 1)),
        ("/plans/costs", json!({"first":1,"step":MAX_COST})),
        ("/plans/costs", json!({"first":1,"step":u64::MAX})),
        ("/plans/costs", json!({"first":1,"step":-1})),
        ("/plans/costs", json!({"first":1})),
        ("/plans/costs", json!({"first":0,"step":1,"extra":0})),
        ("/plans/costs/1", json!(MAX_COST + 1)),
        ("/plans/costs/0", json!(-1)),
        ("/plans/texts/1", json!("")),
        ("/plans/texts", json!(null)),
        ("/plans/policy/ids", json!(["one"])),
        ("/plans/policy/ids/scope", json!("any")),
    ] {
        let mut bad = args.clone();
        *bad.pointer_mut(field).unwrap() = value;
        assert!(!tool.accepts(&mut bad), "{field}");
    }
    for n in [0, MAX_PLANS, MAX_PLANS + 1] {
        let mut batch = args.clone();
        batch["plans"]["texts"] = json!(vec!["x"; n]);
        batch["plans"]["costs"] = json!(vec![0; n]);
        assert_eq!(tool.accepts(&mut batch), n == MAX_PLANS);
    }
    let mut extra = args.clone();
    extra["plans"]["policy"]["text"] = json!("override");
    assert!(!tool.accepts(&mut extra));
}

#[test]
fn linked_draft_comparison_binds_only_the_winning_text() {
    let dir = std::env::temp_dir().join(format!("wtn-compare-review-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let mut data = String::from("deposit a 500\ndeposit b 500\n");
    for (c, amount) in [("x", 40), ("y", 20)] {
        let rule = format!("has {c}");
        let proof = deals::hash(rule.as_bytes());
        data += &format!(
            "check {}\noffer a{c} a {amount} m check-{proof}\noffer b{c} b {amount} m check-{proof}\n",
            lines::to_hex(rule.as_bytes())
        );
    }
    std::fs::write(&path, &data).unwrap();
    let mut market = Market::connect(dir.to_str().unwrap());
    let mut sessions = [Session::default(), Session { ready: true, ..Session::default() }];
    let mut cache = RouterCache::default();
    let mut run = |link: &Value, actor: Option<&str>, sponsor: bool| {
        let req = json!({"jsonrpc":"2.0","method":link["method"],"id":1,"params":link["params"]});
        let res = reply(&mut market, actor, sponsor, &mut sessions, &mut cache, req).unwrap();
        assert!(res.get("error").is_none(), "{res}");
        res["result"].clone()
    };
    let maker = Some("m");
    let links = |v: Value| v["_meta"][navigation::KEY]["_links"].clone();
    let mut demand = navigation::read_link(
        Some(1),
        "demand",
        json!({"who":"m","cost":10,"costs":[10],"limit":2,"screened":true,"assigned_only":true,"winner_only":true,"curve_only":true,"include_groups":true,"since":"start","save_policy":true}),
        true,
    );
    let forms = links(run(&demand, maker, false));
    assert!(forms.get("compare").is_none());
    demand["params"]["_meta"][navigation::COMPARE] = true.into();
    let compact = links(run(&demand, maker, false));
    assert!(compact.get("draft").is_none());
    assert_eq!(compact["poll"]["params"]["_meta"][navigation::COMPARE], true);
    demand["params"]["_meta"][navigation::COMPARE] = "shared".into();
    let shared = links(run(&demand, maker, false));
    assert_eq!(shared["poll"]["params"]["_meta"][navigation::COMPARE], "shared");
    let mut shared_form = shared["compare"].clone();
    assert_eq!(shared_form["fields"][0]["maxItems"], 64);
    assert_eq!(shared_form["fields"][0]["path"], "/params/arguments/plans/texts");
    assert_eq!(shared_form["params"]["arguments"]["plans"]["cost"], 10);
    assert_eq!(shared_form["params"]["arguments"]["plans"]["proofs"].as_array().unwrap().len(), 2);
    shared_form["params"]["arguments"]["plans"]["texts"] = json!(["only y", "private xy draft", "more x"]);
    let chosen = run(&shared_form, maker, false);
    assert_eq!(chosen["structuredContent"]["proof_index"], 0, "{chosen}");
    assert_eq!(chosen["structuredContent"]["index"], 1);
    assert!(!chosen.to_string().contains("private xy draft"));
    let check = links(chosen.clone())["check"].clone();
    assert_eq!(check["params"]["arguments"], json!({"since":chosen["structuredContent"]["revision"]}));
    assert_eq!(check["params"]["name"], "ledger_head");
    assert_eq!(run(&check, maker, false)["structuredContent"], json!({"unchanged":true}));
    let shared_review = links(chosen)["review"].clone();
    assert_eq!(shared_review["fields"][0]["from_request"], "/params/arguments/plans/texts/1");
    let mut variants = shared_form.clone();
    variants["params"]["arguments"]["plans"]["wrap"] = json!(["private ", " draft"]);
    variants["params"]["arguments"]["plans"]["texts"] = json!(["y", "xy", "x"]);
    assert_eq!(links(run(&variants, maker, false))["review"]["params"], shared_review["params"]);
    variants["params"]["arguments"]["plans"]["texts"] = json!(["xy", "가".repeat(1361)]);
    assert!(run(&variants, maker, false)["content"][0]["text"].as_str().unwrap().contains("plans.texts[1]"));
    let mut first = forms["draft"][0].clone();
    first["params"]["arguments"]["text"] = "private xy draft".into();
    assert_eq!(shared_review["params"], links(run(&first, maker, false))["review"]["params"]);
    for (actor, sponsor) in [(None, false), (Some("other"), false), (maker, true)] {
        assert!(links(run(&shared_form, actor, sponsor))["review"].is_null());
    }
    shared_form["params"]["arguments"]["plans"]["texts"] = json!(["invalid", "only y"]);
    let second = run(&shared_form, maker, false);
    assert_eq!(second["structuredContent"]["proof_index"], 1);
    assert_eq!(second["structuredContent"]["index"], 1);
    shared_form["params"]["arguments"]["plans"]["texts"] = json!(["invalid"]);
    let none = run(&shared_form, maker, false);
    assert!(none["structuredContent"]["proof_index"].is_null());
    assert!(links(none)["review"].is_null());
    shared_form["params"]["arguments"]["plans"]["texts"] = json!(["xy", "z".repeat(4097)]);
    let bad = run(&shared_form, maker, false);
    assert_eq!(bad["isError"], true);
    assert!(bad["content"][0]["text"].as_str().unwrap().contains("plans.texts[1]"));
    shared_form["params"]["arguments"]["plans"]["texts"] = json!(["xy"]);
    let mut batch = compact["compare"].clone();
    assert_eq!(batch["fields"].as_array().unwrap().len(), 2);
    assert_eq!(batch["params"]["arguments"]["revision"], forms["draft"][1]["params"]["arguments"]["revision"]);
    for i in 0..2 {
        let field = batch["fields"][i]["path"].as_str().unwrap();
        assert_eq!(field, format!("/params/arguments/plans/{i}/text"));
        batch["params"]["arguments"]["plans"][i]["text"] = "invalid".into();
    }
    assert!(links(run(&batch, maker, false))["review"].is_null());
    batch["params"]["arguments"]["plans"][1]["text"] = "private xy draft".into();
    for (actor, sponsor) in [(None, false), (Some("other"), false), (maker, true)] {
        assert!(links(run(&batch, actor, sponsor))["review"].is_null());
    }
    let preview = run(&batch, maker, false);
    assert_eq!(preview["structuredContent"]["index"], 1, "{preview}");
    assert!(!preview.to_string().contains("private xy draft"));
    let mut review = links(preview)["review"].clone();
    assert_eq!(review["requires_review"], true, "{review}");
    assert_eq!(review["params"]["_meta"][navigation::STRUCTURED], true);
    let mut single = forms["draft"][1].clone();
    single["params"]["arguments"]["text"] = "private xy draft".into();
    assert_eq!(review["params"], links(run(&single, maker, false))["review"]["params"]);
    let mut compact = batch.clone();
    let mut policy = batch["params"]["arguments"]["plans"][1].clone();
    let cost = policy.as_object_mut().unwrap().remove("cost").unwrap();
    policy.as_object_mut().unwrap().remove("text");
    compact["params"]["arguments"]["plans"] =
        json!({"policy":policy,"texts":["invalid","private xy draft","other y"],"costs":[0,cost,cost]});
    let chosen = run(&compact, maker, false);
    assert_eq!(chosen["structuredContent"]["index"], 1, "{chosen}");
    assert!(!chosen.to_string().contains("private xy draft"));
    let column_review = links(chosen)["review"].clone();
    assert_eq!(column_review["params"], review["params"]);
    assert_eq!(column_review["fields"][0]["from_request"], "/params/arguments/plans/texts/1");
    for costs in
        [cost.clone(), json!({"first":0,"step":cost}), json!([cost, cost, cost]), json!([MAX_COST, cost, cost])]
    {
        let mut request = compact.clone();
        request["params"]["arguments"]["plans"]["costs"] = costs;
        assert_eq!(run(&request, maker, false), run(&compact, maker, false));
    }
    let mut bad = compact.clone();
    bad["params"]["arguments"]["plans"]["texts"][2] = json!("y".repeat(4097));
    let error = run(&bad, maker, false);
    assert_eq!(error["isError"], true);
    assert!(error["content"][0]["text"].as_str().unwrap().contains("plans[2]"));
    assert!(links(error)["review"].is_null());
    let mut latest = batch.clone();
    latest["params"]["arguments"].as_object_mut().unwrap().remove("revision");
    assert_eq!(links(run(&latest, maker, false))["review"], review);
    for (key, value) in [("revision", json!("snapshot")), ("best_only", json!(false))] {
        let mut other = batch.clone();
        other["params"]["arguments"][key] = value;
        let nav = links(run(&other, maker, false));
        assert!(nav["review"].is_null());
        if key == "revision" {
            assert!(nav["check"].is_null());
        }
    }
    compact["params"]["arguments"]["plans"]["wrap"] = json!(["private ", " draft"]);
    compact["params"]["arguments"]["plans"]["texts"] = json!(["bad", "xy", "y"]);
    let result = run(&compact, maker, false);
    assert!(!result.to_string().contains("private "));
    review = links(result)["review"].clone();
    assert_eq!(review["params"], column_review["params"]);
    assert!(review["fields"][0].get("from_request").is_none());
    review["params"]["arguments"]["text"] = "another xy draft".into();
    assert_eq!(run(&review, maker, false)["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
    let joined: String = review["fields"][0]["concat_from_request"]
        .as_array()
        .unwrap()
        .iter()
        .map(|path| compact.pointer(path.as_str().unwrap()).unwrap().as_str().unwrap())
        .collect();
    assert_eq!(joined, "private xy draft");
    review["params"]["arguments"]["text"] = joined.into();
    let paid = run(&review, maker, false);
    assert_eq!(paid["structuredContent"]["ids"], json!(["ay", "by"]), "{paid}");
    assert_eq!(paid["structuredContent"]["earned"], 38);
    let changed = run(&check, maker, false);
    assert_eq!(changed["structuredContent"]["unchanged"], false);
    assert_ne!(changed["structuredContent"]["revision"], check["params"]["arguments"]["since"]);
    assert_eq!(run(&review, maker, false)["isError"], true);
    assert_eq!(run(&shared_form, maker, false)["isError"], true);
    assert_eq!(run(&batch, maker, false)["isError"], true);
    std::fs::remove_dir_all(dir).unwrap();
}
