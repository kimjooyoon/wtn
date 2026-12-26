use super::*;

fn call(peer: &mut Peer, tool: &str, args: Value) -> Value {
    let mut meta = peer.root["start"]["params"]["_meta"].clone();
    meta.as_object_mut().unwrap().remove("io.github.kimjooyoon/toolNames");
    peer.visit(&json!({"method":"tools/call","params":{"name":tool,"arguments":args,"_meta":meta}}), Value::Null)
}

fn recovery(quote: &Value) -> Value {
    let mut link = links(quote)["verify_purchase"].clone();
    assert_eq!(link["retry_payment"], false, "{quote}");
    assert_eq!(link["save_before"], "buy");
    let fields = link["fields"].as_array().unwrap().clone();
    for field in fields {
        let value = quote.pointer(field["from_result"].as_str().unwrap()).unwrap().clone();
        assert_eq!(field["path"], "/params/arguments/purchase/offers");
        link["params"]["arguments"]["purchase"]["offers"] = value;
    }
    link
}

#[track_caller]
fn check(peer: &mut Peer, link: &Value, expect: &str) -> Value {
    let got = peer.visit(link, Value::Null);
    let page = &got["structuredContent"];
    let p = &page["purchase"];
    assert_eq!(p["payment"], expect, "{got}");
    assert_eq!(p["content"], "unchecked");
    assert_eq!(p["submission"], "unproven");
    assert_eq!(p["funding"], "unverified");
    assert_eq!(p["retry_payment"], false);
    assert!(links(&got)["review"].is_null());
    page.clone()
}

fn fixture(dir: &Path, n: usize) {
    let mut rows = String::new();
    let mut goods = Vec::new();
    for i in 0..n {
        let id = format!("p{i:02}");
        let proof = format!("sha256-{}", deals::hash(id.as_bytes()));
        rows.push_str(&format!("product {id} by mill gives {proof} cost=5\n"));
        goods.push(proof);
    }
    rows.push_str(&format!("need kit by mina wants {} cost<={}\n", goods.join(" "), n * 5));
    fs::write(dir.join(FILES[0]), rows).unwrap();
    fs::write(dir.join(FILES[1]), "deposit mina 95\n").unwrap();
}

fn recover(n: usize, mode: &str, modern: bool, slot: Option<usize>) {
    let dir = market("check-receipt");
    let path = &dir.0;
    fixture(path, n);
    let host = Host::open(path);
    let mut b = host.client(path, None, &["--ledger-buyer", "mina", "95"], modern, slot);
    let q = call(&mut b, "quote", json!({"need":"kit"}));
    let link = recovery(&q);
    let ids: Vec<_> =
        link["params"]["arguments"]["ids"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(ids.len(), n);
    assert_eq!(links(&q)["delivery"].as_array().unwrap().len(), n.min(16));
    assert_eq!(links(&q)["more_deliveries"].is_object(), n > 16);
    assert_eq!(check(&mut b, &link, "unknown")["purchase"]["reason"], "order_unconfirmed");
    let purchase = &links(&q)["review"];
    assert_eq!(purchase["requires_review"], true);
    b.submit(purchase, Value::Null);
    drop(b);
    let mut seller = host.client(path, None, &["--as", "mill"], modern, slot);
    for id in ids.iter().take(if mode == "paid" { n } else { n - 1 }) {
        let text = id.strip_prefix("kit.").unwrap();
        let receipt = call(&mut seller, "give", json!({"id":id,"text":text}));
        assert!(receipt["structuredContent"]["receipt"].is_string(), "{receipt}");
    }
    if mode == "cancelled" {
        let mut a = host.client(path, None, AUTHOR, modern, slot);
        let r = call(&mut a, "cancel_want", json!({"id":ids[n-1]}));
        assert_eq!(r["structuredContent"]["status"], "cancelled", "{r}");
    }
    let saved = snapshot(path);
    for role in ["--buyer", "--ledger-buyer"] {
        let mut reader = host.client(path, None, &[role, "mina", "0"], !modern, slot);
        assert_eq!(reader.allowance, Some(0));
        let status = if mode == "paid" { "paid" } else { "not_paid" };
        let page = check(&mut reader, &link, status);
        assert_eq!(page["positions"].as_array().unwrap().len(), n);
        if status == "paid" {
            assert_eq!(page["positions"], json!(vec![0; n]));
            assert_eq!(page["rows"].as_array().unwrap().len(), 1);
        }
        let mut reversed = link.clone();
        reversed["params"]["arguments"]["ids"].as_array_mut().unwrap().reverse();
        check(&mut reader, &reversed, status);
        for change in ["prefix", "duplicate", "foreign", "quote", "repeat_offer", "free"] {
            let mut wrong = link.clone();
            let fields = &mut wrong["params"]["arguments"];
            match change {
                "prefix" => {
                    fields["ids"].as_array_mut().unwrap().pop();
                }
                "duplicate" => fields["ids"][n - 1] = ids[0].into(),
                "foreign" => fields["ids"][n - 1] = "elsewhere".into(),
                "quote" => fields["purchase"]["quote_id"] = "0".repeat(64).into(),
                "repeat_offer" => fields["purchase"]["offers"][n - 1] = fields["purchase"]["offers"][0].clone(),
                _ => fields["purchase"]["free"] = (fields["purchase"]["free"].as_u64().unwrap() ^ 1).into(),
            }
            assert_ne!(wrong, link, "{change}");
            check(&mut reader, &wrong, "unknown");
        }
        let mut other = host.client(path, None, &[role, "lee", "0"], modern, slot);
        check(&mut other, &link, "unknown");
    }
    assert_eq!(snapshot(path), saved);
}

#[test]
fn lost_buy_requires_all_reviewed_ids_at_zero_allowance() {
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            for n in [2, 16, 17] {
                for mode in ["paid", "offered", "cancelled"] {
                    recover(n, mode, modern, slot);
                }
            }
        }
    }
}

#[test]
fn skipped_offers_bind_the_review_without_creating_a_claim() {
    let dir = market("skip");
    let path = &dir.0;
    fs::write(
        path.join(FILES[0]),
        "product p by bob gives x cost=5\nproduct q by rex gives x cost=9\nneed m by ann wants x\n",
    )
    .unwrap();
    fs::write(
        path.join(FILES[1]),
        "deposit ann 500\ndeposit bob 500\ndeposit rex 500\noffer old.p ann 5 bob\nday\nday\ncancel old.p ann\n",
    )
    .unwrap();
    let host = Host::open(path);
    let mut b = host.client(path, None, &["--ledger-buyer", "ann", "500"], true, None);
    let q = call(&mut b, "quote", json!({"need":"m"}));
    let mut link = recovery(&q);
    assert_eq!(link["params"]["arguments"]["ids"], json!(["m.q"]));
    let offers = q["structuredContent"]["offers"].as_array().unwrap();
    assert_eq!(offers.len(), 2);
    b.submit(&links(&q)["review"], Value::Null);
    drop(b);
    let mut reader = host.client(path, None, &["--ledger-buyer", "ann", "0"], false, None);
    let saved = snapshot(path);
    let page = check(&mut reader, &link, "not_paid");
    assert_eq!(page["purchase"]["orders"], 1);
    let terms = link["params"]["arguments"]["purchase"]["offers"].as_array_mut().unwrap();
    terms.retain(|v| !v.as_str().unwrap().starts_with('#'));
    assert_eq!(terms.len(), 1);
    assert_eq!(check(&mut reader, &link, "unknown")["purchase"]["reason"], "changed_terms");
    assert_eq!(snapshot(path), saved);
}
