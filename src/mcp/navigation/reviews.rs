use super::*;
use crate::market::Market;

#[test]
fn order_links_preserve_slot_terms_and_require_fresh_review() {
    let dir = std::env::temp_dir().join(format!("wtn-order-links-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    std::fs::write(&path, "deposit p 1000\n").unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut slots = [0, 1].map(|i| Session { slot: Some(i), ready: true, ..Session::default() });
    let mut cache = Default::default();
    let mut follow = |link: &Value| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
        let mut r = super::super::reply(&mut m, Some("p"), false, &mut slots, &mut cache, req).unwrap();
        assert!(r["result"].is_object(), "{r}");
        r["result"].take()
    };
    let links = |r: &Value| r["_meta"][KEY]["_links"].clone();
    let single =
        read_link(Some(1), "want", json!({"id":"one","maker":"m","reward":20,"rules":"has private-term"}), true);
    let mut batch = links(&follow(&single))["preview_batch"].take();
    assert_eq!(batch["params"]["_meta"][SLOT], 1);
    assert_eq!(batch["params"]["_meta"][STRUCTURED], true);
    assert_eq!(batch["params"]["arguments"], json!({"maker":"m","reward":20}));
    assert!(!batch.to_string().contains("private-term"));
    batch["params"]["arguments"]["ids"] = json!(["two", "three"]);
    batch["params"]["arguments"]["rules"] =
        single.pointer(batch["fields"][1]["from_request"].as_str().unwrap()).unwrap().clone();
    let before = std::fs::read(&path).unwrap();
    let review = |result: Value| {
        assert_eq!(result["structuredContent"]["total"], 40);
        let mut link = links(&result)["review"].take();
        assert_eq!(link["requires_review"], true);
        assert_eq!(link["params"]["arguments"]["commit_revision"], result["structuredContent"]["revision"]);
        for field in link["fields"].as_array().unwrap().clone() {
            let path = field["path"].as_str().unwrap();
            assert_eq!(field["from_request"], path);
            link["params"]["arguments"][path.rsplit('/').next().unwrap()] = batch.pointer(path).unwrap().clone();
        }
        link
    };
    let old = review(follow(&batch));
    assert_eq!(before, std::fs::read(&path).unwrap());
    follow(&read_link(Some(0), "want", json!({"id":"other","reward":10,"rules":"has ok"}), true));
    assert_eq!(follow(&old)["isError"], true);
    let fresh = review(follow(&batch));
    let paid = follow(&fresh);
    assert_eq!(paid["structuredContent"]["status"], "offered");
    assert!(links(&paid).get("review").is_none());
    assert_eq!(follow(&fresh)["isError"], true);
    let text = std::fs::read_to_string(&path).unwrap();
    for id in ["two", "three"] {
        assert_eq!(text.matches(&format!("offer {id} p 20 m ")).count(), 1);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retained_links_preview_a_larger_batch_and_review_each_ticket_once() {
    let dir = std::env::temp_dir().join(format!("wtn-batch-links-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("market.deals");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    let initial = format!(
        "deposit p 1000\noffer src p 10 {hash}\nprove src m 78\noffer a p 80 {hash}\noffer b p 60 {hash}\noffer c p 20 {hash}\noffer outside p 200 {hash}\n"
    );
    std::fs::write(&path, &initial).unwrap();
    let mut m = Market::connect(dir.to_str().unwrap());
    let mut slots = [0, 1].map(|i| Session { slot: Some(i), ready: true, ..Session::default() });
    let mut cache = Default::default();
    let mut follow = |link: &Value| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":link["params"]});
        let mut r = super::super::reply(&mut m, Some("m"), false, &mut slots, &mut cache, req).unwrap();
        assert!(r["result"].is_object(), "{r}");
        r["result"].take()
    };
    let links = |r: &Value| r["_meta"][KEY]["_links"].clone();
    let first = follow(&call(
        Some(1),
        "reuse_exact",
        json!({"prepare":true,"retain":true,"candidates":["c","a","b"],
        "unit_cost":2,"min_margin":3,"limit":1,"max_event_bytes":28}),
    ));
    let batch = &links(&first)["preview_batch"];
    assert_eq!(batch["params"]["_meta"][SLOT], 1);
    assert_eq!(batch["replaces_ticket"], true);
    let args = &batch["params"]["arguments"];
    assert_eq!(args["limit"], 3);
    assert_eq!(args["max_event_bytes"], 28);
    assert_eq!(args["if_revision"], first["structuredContent"]["revision"]);
    let larger = follow(batch);
    assert_eq!(larger["structuredContent"]["ids"], "a b", "{larger}");
    assert_eq!(follow(&links(&first)["review"])["isError"], true);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), initial);
    let pay = &links(&larger)["review_and_prepare_next"];
    assert_eq!(pay["requires_review"], true);
    let paid = follow(pay);
    assert_eq!(paid["structuredContent"]["next"]["ids"], "c", "{paid}");
    assert_eq!(links(&paid)["review"]["requires_review"], true);
    assert!(links(&paid).get("preview_batch").is_none());
    assert!(links(&paid).get("review_and_prepare_next").is_none());
    assert_eq!(follow(pay)["isError"], true);
    let last = follow(&links(&paid)["review"]);
    assert_eq!(last["structuredContent"]["status"], "paid");
    assert!(links(&last).get("review").is_none());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{initial}reuse a m src\nreuse b m src\nreuse c m src\n")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn delivery_links_keep_session_without_copying_content() {
    let page = json!({"encoding":"wtn-z1"});
    let args = json!({"id":"a","text":"private"});
    for name in ["give", "read"] {
        assert_eq!(
            next(Some(3), name, &args, &page, true),
            Some(read_link(Some(3), "read", json!({"id":"a","zlib":true}), true))
        );
        assert!(next(Some(3), name, &args, &json!({"value":"done"}), true).is_none());
    }
}

#[test]
fn navigation_limits_review_to_matching_funded_actor() {
    let review = |actor, sponsor, shortfall, err| {
        let value = json!({"need":"n","payer":"a","quote_id":"q","shortfall":shortfall});
        transitions(&value, err, "quote", &Session::default(), None, actor, sponsor)[KEY]["_links"]["review"].clone()
    };
    let link = review(Some("a"), false, 0, false);
    assert_eq!(link["requires_review"], true);
    assert_eq!(link["params"]["arguments"], json!({"need":"n","quote_id":"q"}));
    for denied in [
        review(None, false, 0, false),
        review(Some("b"), false, 0, false),
        review(Some("a"), true, 0, false),
        review(Some("a"), false, 1, false),
        review(Some("a"), false, 0, true),
    ] {
        assert!(denied.is_null());
    }
}
