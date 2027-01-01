use super::*;
use floor::observe::Request;

#[path = "images_tests.rs"]
mod images_tests;

#[path = "cutover_tests.rs"]
mod cutover_tests;

const DOMAIN: &str = "wtn.native.pq-observe.1";

#[test]
fn counter_and_time_limits_do_not_wrap_or_extend() {
    use crate::pq::transition::gates::{WINDOW, successor, window};
    const M: u64 = u64::MAX;
    assert_eq!(WINDOW, 300);
    for i in [0, 1, 2, M - 1, M] {
        for j in [0, 1, M - 1, M] {
            let proposed = [i, j, i.wrapping_add(1), j.wrapping_add(1)];
            assert_eq!(successor(proposed), i != 0 && i != M && j != M);
            assert!(!successor([i, j, i, proposed[3]]));
            assert!(!successor([i, j, proposed[2], j]));
        }
    }
    assert_eq!(window([M - 299, M - 2, M, M - 1, 1]), Err("pq_clock"));
    assert_eq!(window([M - 300, M - 2, M, M - 1, 299]), Ok(()));
    assert_eq!(window([M - 300, M - 2, M, M - 1, 300]), Err("pq_window"));
    assert_eq!(window([0, 0, 1, 0, 0]), Ok(()));
    assert_eq!(window([0, 0, 1, 1, 0]), Err("pq_window"));
}

fn pins(case: &Case) -> [String; 3] {
    [case.trust(), case.cert.checkpoint.state.trust[7].clone(), case.latest()]
}

fn begin(pins: &[String; 3]) -> (Request<'_>, u64) {
    let [validator, release, latest] = pins;
    let request = Request::new(validator, release, latest).unwrap();
    let opened = json!(&request)["opened_at"].as_u64().unwrap();
    (request, opened)
}

fn answer(case: &Case, req: &Request, role: Purpose, issued: u64, expires: u64) -> Vec<u8> {
    let c = &case.cert.checkpoint;
    let epoch = c.state.height as u8;
    let strong = case.cert.proof.trust.algorithm == suite::DSA;
    let size = if strong { 4627 } else { SIGNATURE };
    let mut proof = cohort(epoch, strong).into_iter().find(|p| p.trust.purpose == role).unwrap();
    let request = String::from_utf8(canonical(req).unwrap()).unwrap();
    let subject = digest(format!("[{request},{issued},{expires}]").as_bytes());
    proof.scope =
        Scope { purpose: role, height: c.state.height, parent: c.parent.clone(), subject_sha256: subject.clone() };
    let domain = match json!(req)["id"].as_str() {
        Some("wtn.native.pq-adopt.1") => "wtn.native.pq-adopt.1",
        Some("wtn.native.pq-cutover.2") => "wtn.native.pq-cutover.2",
        _ => DOMAIN,
    };
    let msg = canonical(&(domain, CHAIN, GENESIS, POLICY, pin(&proof.trust), &proof.scope)).unwrap();
    let mut sig = vec![0; size];
    assert_eq!(keys(epoch, role, strong)[0].sign(&msg, &mut sig).unwrap(), size);
    proof.signatures.push((0, STANDARD.encode(sig)));
    let mut bytes = canonical(&json!({"proof":proof,"issued_at":issued,"expires_at":expires})).unwrap();
    bytes.push(b'\n');
    bytes.extend_from_slice(&case.frame("read"));
    if json!(req).get("first").is_some() {
        let proof = cutover_tests::finality_tests::proof(case, req, &subject);
        bytes.extend_from_slice(&canonical(&proof).unwrap());
        bytes.push(b'\n');
    }
    bytes.extend_from_slice(&case.bytes);
    bytes
}

#[test]
fn even_a_valid_archived_key_cannot_answer_a_fresh_challenge() {
    let dir = Temp::new("archived-reply");
    let old = Case::new(fixture(1), crate::HEAD);
    let trust = pins(&old);
    let (request, t) = begin(&trust);
    let frame = answer(&old, &request, Purpose::Release, t, t + 30);
    assert_eq!(request.finish(frame.as_slice(), &dir.0, || Ok((t, 0))), Err("pq_reply_suite"));
    assert!(!dir.file().exists());
}

#[test]
fn fresh_release_reply_expires_and_cannot_cross_process_challenges() {
    let tmp = Temp::new("nonce");
    let a = Case::new(current(1), crate::HEAD);
    let trust = pins(&a);
    a.call("init", &tmp).unwrap();
    let initial = fs::read(tmp.file()).unwrap();
    let (request, t) = begin(&trust);
    let raw = answer(&a, &request, Purpose::Release, t, t + 300);
    let accepted = request.finish(raw.as_slice(), &tmp.0, || Ok((t + 299, 299))).unwrap();
    let view: Value = serde_json::from_str(&accepted).unwrap();
    assert_eq!(view["checkpoint_sha256"], a.latest());
    assert_eq!(view["artifact_sha256"], digest(&binary(2)));
    assert_eq!(view["authority"], json!([]));
    for key in ["issuer_authorized", "current", "independent_control", "settlement", "external_pin_authenticated"] {
        assert_eq!(view.get(key), Some(&Value::Null));
    }
    for key in ["activation", "install", "sign", "local_write", "retry"] {
        assert_eq!(view[key], false);
    }
    let (restart, t) = begin(&trust);
    assert_eq!(restart.finish(raw.as_slice(), &tmp.0, || Ok((t, 0))), Err("pq_scope"));
    for (start, end, now, age) in
        [(0, 0, 0, 0), (0, 1, 1, 1), (1, 2, 0, 0), (0, 301, 1, 1), (0, 10, 5, 10), (2, 1, 2, 2)]
    {
        let (req, t) = begin(&trust);
        let frame = answer(&a, &req, Purpose::Release, t + start, t + end);
        assert_eq!(req.finish(frame.as_slice(), &tmp.0, || Ok((t + now, age))), Err("pq_window"));
    }
    let (req, t) = begin(&trust);
    let frame = answer(&a, &req, Purpose::Release, t - 1, t + 1);
    assert_eq!(req.finish(frame.as_slice(), &tmp.0, || Ok((t, 0))), Err("pq_window"));
    assert_eq!(fs::read(tmp.file()).unwrap(), initial);
}

#[test]
fn exact_release_artifact_and_distinct_pinned_roles_are_required() {
    let tmp = Temp::new("observed-release");
    let a = Case::new(current(1), crate::HEAD);
    let trust = pins(&a);
    a.call("init", &tmp).unwrap();
    let initial = fs::read(tmp.file()).unwrap();
    let mut bad = trust.clone();
    bad[1] = digest(b"unapproved");
    for (pins, role, error) in [
        (&bad, Purpose::Release, "pq_trust"),
        (&trust, Purpose::Update, "pq_trust"),
        (&trust, Purpose::Release, "pq_artifact_digest"),
    ] {
        let (request, t) = begin(pins);
        let mut raw = answer(&a, &request, role, t, t + 30);
        if error == "pq_artifact_digest" {
            *raw.last_mut().unwrap() ^= 1;
        }
        assert_eq!(request.finish(raw.as_slice(), &tmp.0, || Ok((t, 0))), Err(error));
    }
    let (req, t) = begin(&trust);
    let raw = answer(&a, &req, Purpose::Release, t, t + 10);
    let i = raw.iter().position(|&v| v == b'\n').unwrap();
    let mut reply: Value = serde_json::from_slice(&raw[..i]).unwrap();
    reply["expires_at"] = json!(t + 20);
    let modified = [canonical(&reply).unwrap(), raw[i..].to_vec()].concat();
    assert_eq!(req.finish(modified.as_slice(), &tmp.0, || Ok((t, 0))), Err("pq_scope"));
    assert_eq!(fs::read(tmp.file()).unwrap(), initial);
}

#[test]
fn observation_never_recovers_a_missing_or_restored_floor_by_itself() {
    let tmp = Temp::new("observation");
    let a = Case::new(current(1), crate::HEAD);
    let b = Case::new(current(2), &a.latest());
    let trust = pins(&b);
    let read = || {
        let (req, t) = begin(&trust);
        let frame = answer(&b, &req, Purpose::Release, t, t + 60);
        req.finish(frame.as_slice(), &tmp.0, || Ok((t, 0)))
    };
    assert_eq!(read(), Err("pq_floor_missing"));
    a.call("init", &tmp).unwrap();
    let old = fs::read(tmp.file()).unwrap();
    b.call("advance", &tmp).unwrap();
    assert!(read().is_ok());
    fs::write(tmp.file(), &old).unwrap();
    assert_eq!(read(), Err("pq_floor_mismatch"));
    assert_eq!(fs::read(tmp.file()).unwrap(), old);
    b.call("advance", &tmp).unwrap();
    assert!(read().is_ok());
}
