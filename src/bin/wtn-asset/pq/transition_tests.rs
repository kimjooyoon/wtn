use super::super::{DOMAIN as SUITE, Engine, SIGNATURE, STANDARD, Trust};
use super::*;
use aws_lc_rs::signature::{KeyPair, ML_DSA_65_SIGNING, ML_DSA_87_SIGNING, PqdsaKeyPair};

#[path = "floor_tests.rs"]
mod floor_tests;

fn pin(x: &impl Serialize) -> String {
    digest(&canonical(x).unwrap())
}

fn group(role: Purpose) -> usize {
    match role {
        Purpose::Vote | Purpose::Checkpoint => 0,
        other => ROLES.iter().position(|role| *role == other).unwrap(),
    }
}

fn keys(epoch: u8, role: Purpose, strong: bool) -> Vec<PqdsaKeyPair> {
    let n = if group(role) == 0 || role == Purpose::Recovery { 4 } else { 1 };
    (0..n)
        .map(|i| {
            let seed = epoch * 40 + group(role) as u8 * 4 + i;
            PqdsaKeyPair::from_seed(if strong { &ML_DSA_87_SIGNING } else { &ML_DSA_65_SIGNING }, &[seed; 32]).unwrap()
        })
        .collect()
}

fn batch(epoch: u8) -> [Packet; N] {
    cohort(epoch, false)
}

fn cohort(epoch: u8, strong: bool) -> [Packet; N] {
    ROLES.map(|purpose| {
        let signers = keys(epoch, purpose, strong);
        Packet {
            trust: Trust {
                version: if strong { suite::NEXT } else { SUITE }.into(),
                algorithm: if strong { suite::DSA } else { ALGORITHM }.into(),
                chain: CHAIN.into(),
                genesis: GENESIS.into(),
                policy: POLICY.into(),
                purpose,
                start: 2,
                end: 20,
                threshold: signers.len().min(3),
                keys: signers.iter().map(|k| STANDARD.encode(k.public_key().as_ref())).collect(),
            },
            scope: Scope { purpose, height: 0, parent: String::new(), subject_sha256: String::new() },
            signatures: Vec::new(),
        }
    })
}

fn binary(epoch: u8) -> Vec<u8> {
    let mut bytes = vec![epoch; 16387];
    bytes[0] = 0;
    bytes[1] = b'\n';
    bytes
}

fn state(epoch: u8, batch: &[Packet; N]) -> State {
    State {
        version: DOMAIN.into(),
        chain: CHAIN.into(),
        genesis: GENESIS.into(),
        policy: POLICY.into(),
        height: epoch.into(),
        head: if epoch == 1 { crate::HEAD.into() } else { digest(&[epoch]) },
        release: epoch.into(),
        artifact_sha256: digest(&binary(epoch)),
        trust: batch.each_ref().map(|p| pin(&p.trust)),
    }
}

fn sign(e: &mut Evidence, before: u8, after: u8) {
    e.prior.trust = e.retiring.each_ref().map(|p| pin(&p.trust));
    e.plan.next.trust = e.incoming.each_ref().map(|p| pin(&p.trust));
    e.plan.previous_sha256 = pin(&e.prior);
    let plan = pin(&e.plan);
    for (phase, epoch, packets) in [("retiring", before, &mut e.retiring), ("incoming", after, &mut e.incoming)] {
        for p in packets {
            p.scope.height = e.plan.next.height;
            p.scope.parent.clone_from(&e.prior.head);
            p.scope.subject_sha256.clone_from(&plan);
            let msg = message(phase, &pin(&p.trust), &p.scope).unwrap();
            let strong = p.trust.algorithm == suite::DSA;
            let size = if strong { 4627 } else { SIGNATURE };
            p.signatures = keys(epoch, p.scope.purpose, strong)
                .iter()
                .take(p.trust.threshold)
                .enumerate()
                .map(|(i, key)| {
                    let mut buf = vec![0; size];
                    assert_eq!(key.sign(&msg, &mut buf).unwrap(), size);
                    (i, STANDARD.encode(buf))
                })
                .collect();
        }
    }
}

fn fixture(epoch: u8) -> Evidence {
    let retiring = batch(epoch);
    let incoming = batch(epoch + 1);
    let prior = state(epoch, &retiring);
    let plan = Plan {
        previous_sha256: pin(&prior),
        next: state(epoch + 1, &incoming),
        artifact_bytes: binary(epoch + 1).len() as u64,
    };
    let mut e = Evidence { prior, plan, retiring, incoming };
    sign(&mut e, epoch, epoch + 1);
    e
}

fn wire(e: &Evidence, artifact: &[u8]) -> Vec<u8> {
    let mut bytes = canonical(e).unwrap();
    bytes.push(b'\n');
    bytes.extend_from_slice(artifact);
    bytes
}

fn run(e: &Evidence, bytes: &[u8]) -> Result<String> {
    check(wire(e, bytes).as_slice(), &pin(&e.prior), &pin(&e.plan))
}

#[test]
fn category_five_rotation_never_downgrades_or_splits_roles() {
    for before in [false, true] {
        let mut e = fixture(1);
        e.retiring = cohort(1, before);
        e.incoming = cohort(2, true);
        sign(&mut e, 1, 2);
        let result: Value = serde_json::from_str(&run(&e, &binary(2)).unwrap()).unwrap();
        assert_eq!(result["algorithm"], suite::DSA);
        assert_eq!(result["authority"], json!([]));
        assert_eq!(result["activation"], false);
        for i in 0..N {
            let old = std::mem::replace(&mut e.incoming[i], batch(2).into_iter().nth(i).unwrap());
            assert_eq!(run(&e, &binary(2)), Err(if i == 0 && before { "pq_downgrade" } else { "pq_mixed_suite" }));
            e.incoming[i] = old;
        }
        if before {
            e.incoming = batch(2);
            sign(&mut e, 1, 2);
            assert_eq!(run(&e, &binary(2)), Err("pq_downgrade"));
        }
    }
}

#[test]
fn restart_requires_the_independently_retained_floor() {
    let first = fixture(1);
    let raw = wire(&first, &binary(2));
    let prev = pin(&first.prior);
    let plan = pin(&first.plan);
    let reply = check(raw.as_slice(), &prev, &plan).unwrap();
    let result: Value = serde_json::from_str(&reply).unwrap();
    let persisted: State = serde_json::from_value(result["next"].clone()).unwrap();
    let floor = pin(&persisted);
    assert_eq!(floor, result["next_sha256"]);
    assert_eq!(result["retiring"], json!([3, 3, 1, 1, 1, 3, 3, 1, 1]));
    assert_eq!(result["retiring"], result["incoming"]);
    assert_eq!(result["authority"], json!([]));
    for key in ["install", "sign", "retry", "activation"] {
        assert_eq!(result[key], false);
    }
    assert!(result["current"].is_null() && result["settlement"].is_null());
    assert_eq!(check(raw.as_slice(), &floor, &plan), Err("pq_anchor"));
    assert_eq!(check(raw.as_slice(), &prev, &plan).unwrap(), reply);
    let second = fixture(2);
    let next = wire(&second, &binary(3));
    assert!(check(next.as_slice(), &floor, &pin(&second.plan)).is_ok());
    assert_eq!(check(next.as_slice(), &prev, &pin(&second.plan)), Err("pq_anchor"));
    assert_eq!(check(next.as_slice(), &floor, &plan), Err("pq_anchor"));
    assert_eq!(raw, wire(&first, &binary(2)));
}

#[test]
fn independent_approvals_bind_the_exact_stream_and_each_role() {
    let e = fixture(1);
    let mut artifact = binary(2);
    artifact[16384] ^= 1;
    assert_eq!(run(&e, &artifact), Err("pq_artifact_digest"));
    assert_eq!(run(&e, &artifact[1..]), Err("pq_artifact_extent"));
    artifact.push(0);
    assert_eq!(run(&e, &artifact), Err("pq_artifact_extent"));
    let data = canonical(&e).unwrap();
    let fresh = || serde_json::from_slice::<Evidence>(&data).unwrap();
    for i in 0..N {
        let mut e = fresh();
        e.retiring[i].signatures.pop();
        assert_eq!(run(&e, &[]), Err("pq_quorum"));
        let mut e = fresh();
        e.incoming[i].signatures[0].1 = e.retiring[i].signatures[0].1.clone();
        assert_eq!(run(&e, &[]), Err("pq_signature"));
    }
    let mut e = fresh();
    e.incoming.swap(7, 8);
    assert_eq!(run(&e, &[]), Err("pq_trust"));
    let mut e = fresh();
    e.plan.next.artifact_sha256 = digest(&artifact);
    assert_eq!(run(&e, &artifact), Err("pq_scope"));
    let mut e = fresh();
    e.retiring[1].signatures[1] = e.retiring[1].signatures[0].clone();
    assert_eq!(run(&e, &[]), Err("pq_duplicate"));
    let mut e = fresh();
    e.incoming[4].trust.algorithm = "Ed25519".into();
    assert_eq!(run(&e, &[]), Err("pq_algorithm"));
    let mut e = fresh();
    e.incoming[0].scope.parent = digest(b"fork");
    assert_eq!(run(&e, &[]), Err("pq_scope"));
    let single = &e.retiring[0];
    assert_eq!(
        super::super::check(canonical(single).unwrap().as_slice(), &pin(&single.trust), &pin(&single.scope)),
        Err("pq_signature")
    );
}

#[test]
fn even_resigned_downgrades_and_key_overlap_cannot_roll() {
    let mut e = fixture(1);
    e.plan.next.release = 1;
    sign(&mut e, 1, 2);
    assert_eq!(run(&e, &[]), Err("pq_sequence"));
    e.plan.next.release = 2;
    e.plan.next.height = 3;
    sign(&mut e, 1, 2);
    assert_eq!(run(&e, &[]), Err("pq_sequence"));
    e.plan.next.height = 2;
    e.plan.next.policy = digest(b"wrong");
    sign(&mut e, 1, 2);
    assert_eq!(run(&e, &[]), Err("pq_identity"));
    e.plan.next.policy = POLICY.into();
    e.incoming[6].trust.threshold = 2;
    sign(&mut e, 1, 2);
    assert_eq!(run(&e, &[]), Err("pq_quorum"));
    e.incoming[6].trust.threshold = 3;
    e.retiring[6].trust.threshold = 4;
    sign(&mut e, 1, 2);
    assert_eq!(run(&e, &[]), Err("pq_quorum_change"));
    e.retiring[6].trust.threshold = 3;
    e.incoming[5].trust.keys[3] = batch(4)[5].trust.keys[3].clone();
    sign(&mut e, 1, 2);
    assert_eq!(run(&e, &[]), Err("pq_roster"));
    e.incoming = batch(2);
    e.incoming[7].trust.end = 2;
    sign(&mut e, 1, 2);
    assert_eq!(run(&e, &[]), Err("pq_expiring"));
    e.incoming = batch(1);
    sign(&mut e, 1, 1);
    assert_eq!(run(&e, &[]), Err("pq_key_overlap"));
}

#[test]
fn untrusted_framing_cannot_opt_in_to_activation() {
    let pin = digest(b"pin");
    assert_eq!(check(b"{}".as_slice(), &pin, &pin), Err("pq_extent"));
    assert_eq!(check(b"{\"activation\":true}\n".as_slice(), &pin, &pin), Err("pq_format"));
    assert_eq!(check(std::io::BufReader::new(std::io::repeat(b'x')), &pin, &pin), Err("pq_extent"));
    assert_eq!(check(std::io::empty(), &pin, ""), Err("pq_pins"));
}
