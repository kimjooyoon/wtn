use super::*;

#[test]
fn receipts_match_paid_fields_and_preserve_every_position() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-receipts-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let proof = deals::hash(b"0");
    let text = format!(
        "deposit p 500\ndeposit m 500\noffer a p 10 sha256-{proof}\nprove a m 30\noffer b p 10 sha256-{proof}\nreuse b m a\nday\noffer 다 p 10 sha256-{proof}\nreuse 다 m a\npay p m 10 gift\noffer open p 10\nclaim open m\noffer left p 20\n"
    );
    fs::write(dir.0.join("market.deals"), text).unwrap();
    let ids = json!(["a", "b", "unknown", "gift", "open", "다", "left", "a"]);
    let call = |ids| ("receipts", json!({"ids":ids,"revision":"latest"}));
    let replies = session(
        &dir.0,
        &[],
        vec![
            call(ids.clone()),
            ("claims", json!({"ids":ids,"revision":"snapshot"})),
            call(json!(vec!["a"; 32768])),
            call(json!("a b unknown gift open 다 left a")),
            call(json!({"prefix":"o","suffixes":"pen ther"})),
            call(json!({"prefix":"x","first":"00001","count":32768})),
            call(json!({"prefix":"x","first":"01","gaps":"2 1"})),
            call(json!({"prefix":"x","first":"01","count":32769})),
            call(json!(vec!["a"; 32769])),
            call(json!([])),
            call(json!(["bad id"])),
            ("receipts", json!({"ids":["a"],"revision":"invalid"})),
        ],
    );
    let page = |i: usize| &replies[i]["result"]["structuredContent"];
    assert_eq!(page(0)["positions"], json!([0, 0, null, "given", "open", 1, "offered", 0]));
    assert_eq!(page(0)["day"], 1);
    assert_eq!(page(0)["revision"].as_str().unwrap().len(), 64);
    assert_eq!(format!("snapshot-{}", page(0)["revision"].as_str().unwrap()), page(1)["revision"]);
    assert_eq!(page(0)["rows"].as_array().unwrap().len(), 2);
    for (pos, item) in page(1)["items"].as_array().unwrap().iter().enumerate() {
        let index = &page(0)["positions"][pos];
        if let Some(i) = index.as_u64() {
            let mut paid = json!({});
            for (j, key) in page(0)["columns"].as_array().unwrap().iter().enumerate() {
                paid[key.as_str().unwrap()] = page(0)["rows"][i as usize][j].clone();
            }
            assert_eq!(paid, item["paid"]);
        } else {
            assert_eq!(*index, item["phase"]);
        }
    }
    assert_eq!(page(2)["positions"], json!(vec![0; 32768]));
    assert_eq!(page(2)["rows"].as_array().unwrap().len(), 1);
    assert_eq!(page(3), page(0));
    assert_eq!(page(4)["positions"], json!(["open", null]));
    assert_eq!(page(5)["positions"], json!(vec![Value::Null; 32768]));
    assert_eq!(page(6)["positions"], json!([null, null, null]));
    for error in &replies[7..] {
        assert_eq!(error["error"]["code"], -32602);
    }
}
