use super::*;
use crate::pq::anchor::Origin;
use floor::images;
use std::os::unix::fs::PermissionsExt;

#[path = "finality_tests.rs"]
pub(super) mod finality_tests;

#[path = "proposal_tests.rs"]
mod proposal_tests;

#[path = "adopt_tests.rs"]
mod adopt_tests;

#[path = "rekey_tests.rs"]
mod rekey_tests;

const FILES: [&str; 9] = [
    "wtn",
    "wtn-chain",
    "wtn-credit",
    "wtn-asset",
    "wtn-operator",
    "wtn-reserve-id",
    "wtn-verify-signatures",
    "annual",
    "audit",
];

fn images(dir: &Temp) -> (Vec<u8>, String) {
    for (i, name) in FILES.iter().enumerate() {
        let file = dir.0.join(name);
        fs::write(&file, [i as u8; 21]).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o500)).unwrap();
    }
    let v: Value = serde_json::from_str(&images::inventory(&dir.0).unwrap()).unwrap();
    assert_eq!(v["complete"], true);
    assert_eq!(v["ready"], false);
    assert!(v["runtime"].is_null() && v["legacy_disabled"].is_null());
    let raw = canonical(&v["artifact"]).unwrap();
    let sha = digest(&raw);
    assert_eq!(v["artifact_sha256"], sha);
    (raw, sha)
}

fn first(bytes: &[u8]) -> (Case, [String; 3]) {
    let mut e = fixture(1);
    e.incoming = cohort(2, true);
    e.plan.next.head = finality_tests::head();
    e.plan.artifact_bytes = bytes.len() as u64;
    e.plan.next.artifact_sha256 = digest(bytes);
    for p in e.retiring.iter_mut().chain(e.incoming.iter_mut()) {
        if matches!(p.trust.purpose, Purpose::Prepare | Purpose::Vote | Purpose::Checkpoint) {
            p.trust.keys.truncate(3);
        }
    }
    sign(&mut e, 1, 2);
    let keys = e.retiring[0].trust.keys.clone().try_into().unwrap();
    (Case::with_artifact(e, crate::HEAD, bytes), keys)
}

#[test]
fn every_operator_binary_is_required_on_both_sides_of_the_challenge() {
    let dir = Temp::new("operators");
    let (_, pin) = images(&dir);
    let trust = ["1".repeat(64), "2".repeat(64), "3".repeat(64)];
    let prior = digest(b"prior");
    let plan = digest(b"plan");
    let start = || begin(&trust).0.cutover(&dir.0, &pin, &prior, &plan);
    assert!(start().is_ok());
    assert!(begin(&trust).0.cutover(&dir.0, &pin, &prior, &prior).is_err());
    for (i, name) in FILES.iter().enumerate() {
        let path = dir.0.join(name);
        let bytes = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let r: Value = serde_json::from_str(&images::inventory(&dir.0).unwrap()).unwrap();
        assert_eq!(r["images"][i][2], "absent");
        assert_eq!(r["complete"], false);
        assert!(r["artifact"].is_null() && start().is_err());
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o500)).unwrap();
    }
    assert!(start().is_ok());
    fs::write(dir.0.join("other"), b"unknown").unwrap();
    assert_eq!(images::inventory(&dir.0), Err("pq_extra_image"));
    assert!(start().is_err());
}

#[test]
fn first_transition_binds_retiring_roster_independent_pins_floor_and_operator_bytes() {
    let dir = Temp::new("first-images");
    let floor = Temp::new("first-floor");
    let (raw, pin) = images(&dir);
    let (case, keys) = first(&raw);
    let trust = pins(&case);
    let c = &case.cert.checkpoint;
    let open = || {
        let (request, t) = begin(&trust);
        (request.cutover(&dir.0, &pin, &c.previous_sha256, &c.plan_sha256).unwrap(), t)
    };
    let read = |origin: [String; 3], elapsed| {
        let (request, t) = open();
        let frame = answer(&case, &request, Purpose::Release, t, t + 30);
        request.frames(frame.as_slice(), &floor.0, || Ok((t + elapsed, elapsed)), |_| Ok(Origin(origin)))
    };
    assert_eq!(read(keys.clone(), 1), Err("pq_floor_missing"));
    case.call("init", &floor).unwrap();
    let stored = fs::read(floor.file()).unwrap();
    let v: Value = serde_json::from_str(&read(keys.clone(), 1).unwrap()).unwrap();
    assert_eq!(v["id"], "wtn.native.pq-cutover.2");
    assert_eq!(v["chain_certificate_checked"], true);
    assert_eq!(v["finality"]["prepare"], 3);
    assert_eq!(v["finality"]["vote"], 3);
    assert_eq!(v["finality"]["head"], c.state.head);
    assert_eq!(v["finality"]["events_replayed"], false);
    assert_eq!(v["finality"]["action"], Value::Null);
    assert_eq!(v["finality"]["application_authorized"], false);
    assert_eq!(v["images"].as_array().unwrap().len(), 9);
    assert_eq!(v["cutover"]["retiring_roster_match"], true);
    for k in ["activation", "sign", "install", "ready", "retry", "local_write"] {
        assert_eq!(v[k], false);
    }
    assert_eq!(v["authority"], json!([]));
    assert!(v["issuer_authorized"].is_null() && v["runtime"].is_null());
    let mut wrong = keys.clone();
    wrong.swap(1, 2);
    assert_eq!(read(wrong, 1), Err("pq_genesis_roster"));
    assert_eq!(read(keys.clone(), 30), Err("pq_window"));
    let (req, t) = open();
    let frame = answer(&case, &req, Purpose::Release, t, t + 30);
    assert_eq!(req.finish(frame.as_slice(), &floor.0, || Ok((t, 0))), Err("pq_genesis_digest"));
    assert_eq!(open().0.finish(frame.as_slice(), &floor.0, || Ok((t, 0))), Err("pq_scope"));
    for (prior, plan) in [(&digest(b"other"), &c.plan_sha256), (&c.previous_sha256, &digest(b"other"))] {
        let (req, t) = begin(&trust);
        let req = req.cutover(&dir.0, &pin, prior, plan).unwrap();
        let frame = answer(&case, &req, Purpose::Release, t, t + 30);
        assert_eq!(req.finish(frame.as_slice(), &floor.0, || Ok((t, 0))), Err("pq_cutover_scope"));
    }
    let (req, t) = open();
    let frame = answer(&case, &req, Purpose::Release, t, t + 30);
    fs::remove_file(dir.0.join("wtn-operator")).unwrap();
    assert_eq!(
        req.frames(frame.as_slice(), &floor.0, || Ok((t, 0)), |_| Ok(Origin(keys))),
        Err("pq_images_incomplete")
    );
    assert_eq!(fs::read(floor.file()).unwrap(), stored);
}

#[path = "handover_tests.rs"]
mod handover_tests;
