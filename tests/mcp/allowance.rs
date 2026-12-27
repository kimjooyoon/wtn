use super::*;

const LEFT: &str = "io.github.kimjooyoon/buyerRemaining";

fn view(peer: &mut Peer, name: &str, args: Value, linked: bool) -> Value {
    let mut params = json!({"name":name,"arguments":args});
    if linked {
        params["_meta"] = json!({LINKS:true});
    }
    let result = peer.visit(&json!({"method":"tools/call","params":params}), Value::Null);
    assert!(result["structuredContent"].is_object() && result["isError"] != true, "{result}");
    result
}

#[test]
fn linked_quotes_observe_the_allowance_without_reserving_it() {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-quote-remaining-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let ledger = dir.0.join("market.deals");
    let needs = dir.0.join("market.needs");
    let initial = "deposit ann 100\ndeposit bob 100\ndeposit cy 100\n";
    let catalog = "product x1 by bob gives x cost=2\nproduct y1 by cy gives y cost=2\nneed nx by ann wants x\nneed ny by ann wants y\n";
    fs::write(&needs, catalog).unwrap();
    for modern in [false, true] {
        fs::write(&ledger, initial).unwrap();
        let mut peer = Peer::open(&dir.0, &["--ledger-buyer", "ann", "8"], modern, None);
        let batch = json!({"needs":["nx","ny"]});
        let one = json!({"need":"nx"});
        let before = view(&mut peer, "quotes", batch.clone(), true);
        assert_eq!(before["_meta"][LEFT], 8);
        assert_eq!(view(&mut peer, "quote", one.clone(), true)["_meta"][LEFT], 8);
        assert_eq!(fs::read(&ledger).unwrap(), initial.as_bytes());
        let persisted = format!("{initial}offer past ann 2\ncancel past ann\n");
        fs::write(&ledger, &persisted).unwrap();
        let after = view(&mut peer, "quotes", batch.clone(), true);
        assert_eq!(after["_meta"][LEFT], 4);
        assert_eq!(before["structuredContent"], after["structuredContent"]);
        for item in after["structuredContent"]["items"].as_array().unwrap() {
            assert!(item["quote_id"].is_string());
        }
        assert_eq!(view(&mut peer, "quote", one.clone(), true)["_meta"][LEFT], 4);
        let compact = view(&mut peer, "quotes", json!({"needs":["nx","ny"],"compact":true}), true);
        assert_eq!(compact["_meta"][LEFT], 4);
        for (name, args) in [("quote", one), ("quotes", batch)] {
            let plain = view(&mut peer, name, args.clone(), false);
            assert!(plain["_meta"].get(LEFT).is_none());
            let mut actor = Peer::open(&dir.0, &["--as", "ann"], modern, None);
            let unrestricted = view(&mut actor, name, args, true);
            assert!(unrestricted["_meta"].get(LEFT).is_none());
        }
        assert_eq!(fs::read(&ledger).unwrap(), persisted.as_bytes());
        assert_eq!(fs::read(&needs).unwrap(), catalog.as_bytes());
    }
}
