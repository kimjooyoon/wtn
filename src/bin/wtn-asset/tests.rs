use super::*;
use std::collections::BTreeSet;
use std::io::{BufReader, Cursor};

fn request(op: &str, data: &[u8]) -> Result<Value> {
    let text = read(op, data)?;
    serde_json::from_str(&text).map_err(|_| "wire")
}

#[test]
fn metadata_preserves_issued_units_and_all_triggers() {
    let v = request("", &[]).unwrap();
    assert_eq!(v["identity"], json!(["wtn-mainnet", GENESIS, "native", "WTN", 0]));
    assert_eq!(v["name"], "Witenu");
    assert_eq!(v["ticker"], "WITENU");
    assert_eq!(v["units_per_signed_unit"], 1);
    assert_eq!(v["changes"], json!({"mint":0,"burn":0,"balance_delta":0,"policy":false,"network":false}));
    assert!(v["activation"].as_object().unwrap().values().all(|x| x == false));
    let g = &v["genesis_units"];
    assert_eq!(g["issued"], 10_000_000_000_000u64);
    assert_eq!(g["issued"], g["founder"].as_u64().unwrap() + g["agent_reward_pool"].as_u64().unwrap());
    assert_eq!(g["agent_reward_pool"], 5_000_000_000_000u64);
    assert_eq!(v["anniversary"]["founder"], 0);
    assert_eq!(v["anniversary"]["ecosystem"], g["issued"]);
    assert_eq!(v["anniversary"]["period"], "P1Y");
    assert_eq!(v["anniversary"]["trigger"], "first_verified_agent_mainnet_announcement");
    assert_eq!(v["proof"]["parts"][1][2], POLICY);
    assert_eq!(v["verified_circulation"], Value::Null);
}

#[test]
fn a_second_display_cannot_create_a_second_allocation() {
    let mut seen = BTreeSet::new();
    let mut allocated = 0u64;
    for who in ["issuance", "founder", "agent_reward_pool"] {
        let mut first = None;
        for ticker in [SIGNED, TICKER, SIGNED] {
            let mut t = catalog()["receipt"].clone();
            t["ticker"] = ticker.into();
            t["event"] = who.into();
            t["amount"] = if who == "issuance" { TOTAL } else { SHARE }.into();
            let v = request("receipt", &serde_json::to_vec(&t).unwrap()).unwrap();
            let r = &v["receipt"];
            assert_eq!(first.get_or_insert_with(|| v.clone()), &v);
            assert_eq!(r["additional_issuance"], 0);
            assert_eq!(r["transfer"], false);
            assert_eq!(r["claim"], false);
            if seen.insert(r["dedup"].to_string()) && r["class"] == "allocation" {
                allocated += r["amount"].as_u64().unwrap();
            }
        }
    }
    assert_eq!(seen.len(), 3);
    assert_eq!(allocated, TOTAL);
}

#[test]
fn missing_identity_or_mismatched_policy_never_resolves() {
    let base = catalog()["receipt"].clone();
    for (ptr, wrong) in [
        ("/identity/0", json!("testnet")),
        ("/identity/1", json!("1".repeat(64))),
        ("/identity/2", json!("wrapped")),
        ("/identity/3", json!(TICKER)),
        ("/identity/4", json!(1)),
        ("/head", json!(GENESIS)),
        ("/height", json!(2)),
        ("/amount", json!(TOTAL + 1)),
        ("/policy_sha256", json!(HEAD)),
        ("/ticker", json!("witenu")),
        ("/event", json!("reward")),
        ("/amount", json!("10000000000000")),
        ("/amount", json!(1e13)),
    ] {
        let mut t = base.clone();
        *t.pointer_mut(ptr).unwrap() = wrong;
        assert!(request("receipt", &serde_json::to_vec(&t).unwrap()).is_err());
    }
    for key in base.as_object().unwrap().keys() {
        let mut t = base.clone();
        t.as_object_mut().unwrap().remove(key);
        assert!(request("receipt", &serde_json::to_vec(&t).unwrap()).is_err());
    }
    let raw = base.to_string();
    for data in [
        json!(TICKER).to_string(),
        json!({"ticker":TICKER}).to_string(),
        format!("{raw} {raw}"),
        format!("{raw}{}", " ".repeat(2048)),
        raw.replacen('{', "{\"ticker\":\"WTN\",", 1),
        raw.replacen('{', "{\"verified\":true,", 1),
    ] {
        assert!(request("receipt", data.as_bytes()).is_err());
    }
    assert!(request("WITENU", &[]).is_err());
}

#[test]
fn proof_is_exact_across_part_and_buffer_boundaries() {
    let a = vec![b'a'; 4097];
    let b = vec![b'b'; 19];
    let x = deals::hash(&a);
    let y = deals::hash(&b);
    let parts = [("a", a.len(), x.as_str()), ("b", b.len(), y.as_str())];
    let bytes = [a, b].concat();
    for cap in [1, 16, 4096, 8192] {
        verify(BufReader::with_capacity(cap, Cursor::new(&bytes)), &parts).unwrap();
    }
    for n in [0, 4095, 4096, 4097, bytes.len() - 1] {
        assert!(verify(&bytes[..n], &parts).is_err());
    }
    for pos in [0, 4095, 4096, 4097, bytes.len() - 1] {
        let mut t = bytes.clone();
        t[pos] ^= 1;
        assert!(verify(t.as_slice(), &parts).is_err());
    }
    assert!(verify([bytes, vec![0]].concat().as_slice(), &parts).is_err());
    assert!(request("proof", b"").is_err());
}

#[test]
fn reserve_at_genesis_cannot_establish_eligibility_or_a_spend() {
    let v = request("rewards", &[]).unwrap();
    let r = &v["rewards"];
    assert_eq!(r["allocation"], SHARE);
    for k in ["available", "eligible", "claimed", "receipt_verified", "spendable", "respent"] {
        assert_eq!(r.get(k), Some(&Value::Null));
    }
    assert_eq!(r["genesis_is_claim"], false);
    assert_eq!(r["implies_fulfillment"], false);
    assert_eq!(r["private_evidence"], json!(["unmet_demand", "independent_fulfillment"]));
    assert_eq!(r["authority"], json!([]));
    assert_eq!(r["retry"], false);
}
