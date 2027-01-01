use super::*;
use aws_lc_rs::signature::{KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair};

pub(super) fn sample(purpose: Purpose) -> Packet {
    let keys: Vec<_> = (1..=4).map(|i| PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, &[i; 32]).unwrap()).collect();
    let trust = Trust {
        version: DOMAIN.into(),
        algorithm: ALGORITHM.into(),
        chain: CHAIN.into(),
        genesis: GENESIS.into(),
        policy: POLICY.into(),
        purpose,
        start: 2,
        end: 17,
        threshold: 3,
        keys: keys.iter().map(|k| STANDARD.encode(k.public_key().as_ref())).collect(),
    };
    let scope = Scope { purpose, height: 17, parent: "e".repeat(64), subject_sha256: digest(b"fixture") };
    let data = message(&trust.version, &digest(&canonical(&trust).unwrap()), &scope).unwrap();
    let signatures = keys
        .iter()
        .enumerate()
        .take(3)
        .map(|(i, key)| {
            let mut buf = vec![0; SIGNATURE];
            assert_eq!(key.sign(&data, &mut buf).unwrap(), SIGNATURE);
            (i, STANDARD.encode(buf))
        })
        .collect();
    Packet { trust, scope, signatures }
}

fn check_sample(p: &Packet) -> Result<Value> {
    let trust = digest(&canonical(&p.trust)?);
    let scope = digest(&canonical(&p.scope)?);
    verify(canonical(p)?.as_slice(), &trust, &scope)
}

#[test]
fn exact_role_and_revision_never_enable_live_authority() {
    for role in
        [Purpose::Prepare, Purpose::Vote, Purpose::Transfer, Purpose::Credit, Purpose::Receipt, Purpose::Checkpoint]
    {
        let mut p = sample(role);
        let v = check_sample(&p).unwrap();
        assert_eq!(v["verified_signatures"], 3);
        assert_eq!(v["activation"], false);
        assert_eq!(v["authority"], json!([]));
        assert!(v["current"].is_null() && v["independent_control"].is_null() && v["settlement"].is_null());
        p.scope.subject_sha256 = digest(b"replacement");
        assert_eq!(check_sample(&p), Err("pq_signature"));
    }
}

#[test]
fn no_signature_can_be_downgraded_repeated_or_rebound() {
    let packet = canonical(&sample(Purpose::Vote)).unwrap();
    let base = || serde_json::from_slice::<Packet>(&packet).unwrap();
    let mut p = base();
    p.trust.algorithm = "Ed25519".into();
    p.signatures[0].1 = STANDARD.encode([0; 64]);
    assert_eq!(check_sample(&p), Err("pq_algorithm"));
    let mut p = base();
    p.trust.threshold = 2;
    assert_eq!(check_sample(&p), Err("pq_quorum"));
    let mut p = base();
    p.signatures.pop();
    assert_eq!(check_sample(&p), Err("pq_quorum"));
    let mut p = base();
    p.trust.keys[1] = p.trust.keys[0].clone();
    assert_eq!(check_sample(&p), Err("pq_key"));
    let mut p = base();
    p.signatures[2] = p.signatures[1].clone();
    assert_eq!(check_sample(&p), Err("pq_duplicate"));
    let mut p = base();
    p.scope.height = 18;
    assert_eq!(check_sample(&p), Err("pq_scope"));
    let mut p = base();
    p.scope.height = 16;
    assert_eq!(check_sample(&p), Err("pq_signature"));
    let mut p = base();
    p.trust.purpose = Purpose::Receipt;
    p.scope.purpose = Purpose::Receipt;
    assert_eq!(check_sample(&p), Err("pq_signature"));
    let mut p = base();
    p.trust.chain.push('x');
    assert_eq!(check_sample(&p), Err("pq_trust"));
    let mut p = base();
    p.trust.keys.swap(0, 3);
    assert_eq!(check_sample(&p), Err("pq_signature"));
    let mut p = base();
    p.signatures[0].0 = 64;
    assert_eq!(check_sample(&p), Err("pq_signer"));
    let mut p = base();
    p.signatures[2].1 = STANDARD.encode([0; 64]);
    assert_eq!(check_sample(&p), Err("pq_size"));
    let mut p = base();
    p.signatures.push((3, STANDARD.encode(vec![0; SIGNATURE])));
    assert_eq!(check_sample(&p), Err("pq_signature"));
}

#[test]
fn independent_pins_bounded_packet_and_strict_decode() {
    let p = sample(Purpose::Checkpoint);
    let t = digest(&canonical(&p.trust).unwrap());
    let s = digest(&canonical(&p.scope).unwrap());
    let data = canonical(&p).unwrap();
    assert_eq!(verify(data.as_slice(), &s, &s), Err("pq_trust"));
    assert_eq!(verify(data.as_slice(), &t, &t), Err("pq_scope"));
    assert_eq!(verify(data.as_slice(), &t, ""), Err("pq_pins"));
    assert_eq!(verify(vec![0; LIMIT as usize + 1].as_slice(), &t, &s), Err("pq_extent"));
    for extra in [br#"{"trust":{},"#.as_slice(), br#"{"active":true,"#] {
        let bad = [extra, &data[1..]].concat();
        assert_eq!(verify(bad.as_slice(), &t, &s), Err("pq_format"));
    }
    assert_eq!(verify([data.as_slice(), b"{}"].concat().as_slice(), &t, &s), Err("pq_format"));
}

#[test]
fn signature_identity_and_transport_are_not_interchangeable() {
    let profile = profile();
    assert_eq!(profile["agility"]["key_establishment"]["library_available"], true);
    assert_eq!(profile["agility"]["key_establishment"]["active"], false);
    let mut p = sample(Purpose::Credit);
    for (version, algorithm) in [
        (DOMAIN, suite::DSA),
        (suite::NEXT, ALGORITHM),
        (suite::KEM, "ML-KEM-1024"),
        (suite::NEXT, "ML-KEM-1024"),
        ("wtn.native.ml-dsa-87.2", suite::DSA),
    ] {
        p.trust.version = version.into();
        p.trust.algorithm = algorithm.into();
        assert_eq!(check_sample(&p), Err("pq_algorithm"));
    }
    p.trust.version = suite::NEXT.into();
    p.trust.algorithm = suite::DSA.into();
    assert_eq!(check_sample(&p), Err("pq_size"));
}
