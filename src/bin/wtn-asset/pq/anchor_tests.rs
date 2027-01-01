use super::*;
use crate::pq::{self, Purpose};

#[test]
fn only_the_exact_three_validator_overlay_passes() {
    let p = pq::tests::sample(Purpose::Checkpoint);
    let text =
        String::from_utf8(pq::message(&p.trust.version, &digest(&canonical(&p.trust).unwrap()), &p.scope).unwrap())
            .unwrap();
    let hex = |s: &str| lines::to_hex(&STANDARD.decode(s).unwrap());
    let rows: Vec<_> = p.trust.keys[..3].iter().map(|k| json!({"ml_dsa_65":hex(k)})).collect();
    let policy = json!({"trust":{"validators":rows}});
    let signatures: Vec<_> = p.signatures.iter().map(|(_, s)| hex(s)).collect();
    let seal = json!({"scheme":ALGORITHM,"message":text,"signatures":signatures});
    let origin = fields(&policy, &seal, &text).unwrap();
    assert_eq!(origin.0, p.trust.keys[..3]);
    assert_eq!(origin.roster().unwrap(), digest(&canonical(&p.trust.keys[..3].to_vec()).unwrap()));
    assert!(fields(&policy, &seal, &message()).is_err());
    let mut changed = seal.clone();
    changed["message"] = json!(message());
    assert!(fields(&policy, &changed, &message()).is_err());
    for (key, value) in [
        ("scheme", json!("Ed25519")),
        ("signatures", json!(signatures[..2])),
        ("signatures", json!([signatures[0], signatures[0], signatures[2]])),
        ("message", Value::Null),
    ] {
        let mut bad = seal.clone();
        bad[key] = value;
        assert!(fields(&policy, &bad, &text).is_err());
    }
    for i in 0..3 {
        let mut bad = policy.clone();
        bad["trust"]["validators"][i] = rows[(i + 1) % 3].clone();
        assert!(fields(&bad, &seal, &text).is_err());
        let mut bad = seal.clone();
        bad["signatures"][i] = json!("00".repeat(SIGNATURE));
        assert!(fields(&policy, &bad, &text).is_err());
    }
}

#[test]
fn synthetic_public_inputs_cannot_replace_the_pinned_origin() {
    assert_eq!(crate::PINNED[1].2, POLICY);
    assert_eq!(check(&[][..]), Err("pq_genesis_extent"));
    let bytes = vec![0; PINNED[1].1 + PINNED[3].1];
    assert_eq!(check(bytes.as_slice()), Err("pq_genesis_digest"));
    assert!(message().ends_with(&format!("\n1\n{GENESIS}\n{HEAD}\n-\n")));
}
