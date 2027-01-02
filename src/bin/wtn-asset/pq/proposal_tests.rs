use super::*;
use crate::pq::transition::proposal;

fn input(case: &Case) -> Value {
    let e: Evidence = frame(&mut case.bytes.as_slice(), ENVELOPE).unwrap();
    json!({"prior_release":e.prior.release,"prior_artifact_sha256":e.prior.artifact_sha256,
        "state":{"genesis":GENESIS,"needs":[0,digest(b"")],"deals":digest(b"ledger")},
        "events_sha256":digest(b"events"),
        "retiring":e.retiring.map(|p|p.trust),"incoming":e.incoming.map(|p|p.trust)})
}

fn run_plan(dir: &Temp, keys: &[String; 3], input: &Value, pins: Option<[&str; 6]>) -> Result<Value> {
    let frame = format!("{input}\n");
    let output = proposal::after_origin(Origin(keys.clone()), frame.as_bytes(), &dir.0, pins)?;
    Ok(serde_json::from_str(&output).unwrap())
}

#[test]
fn unsigned_proposal_matches_all_eighteen_authenticated_role_messages() {
    let dir = Temp::new("plan");
    let (bytes, sha) = images(&dir);
    let (case, keys) = first(&bytes);
    let input = input(&case);
    let checkpoint = &case.cert.checkpoint;
    let digest = case.latest();
    let pins = [
        checkpoint.state.trust[5].as_str(),
        &checkpoint.state.trust[7],
        &digest,
        &sha,
        &checkpoint.previous_sha256,
        &checkpoint.plan_sha256,
    ];
    let draft = run_plan(&dir, &keys, &input, None).unwrap();
    assert_eq!(draft["candidate"], json!(pins));
    assert_eq!(draft["pins_matched"], false);
    assert!(!draft.to_string().contains("message_base64"));
    assert!(!draft.to_string().contains(&keys[0]));
    let reviewed = run_plan(&dir, &keys, &input, Some(pins)).unwrap();
    assert_eq!(reviewed["candidate"], draft["candidate"]);
    assert_eq!(reviewed["authority"], json!([]));
    for field in ["approved", "activation", "sign", "install", "ready", "retry", "events_replayed"] {
        assert_eq!(reviewed[field], false);
    }
    let e: Evidence = frame(&mut case.bytes.as_slice(), ENVELOPE).unwrap();
    let rows = reviewed["requests"].as_array().unwrap();
    assert_eq!(rows.len(), 2 * N);
    assert_eq!(reviewed["requests"], draft["requests"]);
    assert!(!reviewed.to_string().contains("message_base64"));
    let mut exact = Vec::new();
    visit(&e, &checkpoint.plan_sha256, Event::Release, |_, _, _, _, _, data| {
        exact.push(data.to_vec());
        Ok(())
    })
    .unwrap();
    for (i, p) in e.retiring.iter().chain(e.incoming.iter()).enumerate() {
        let msg = exact[i].clone();
        assert_eq!(rows[i]["message_sha256"], draft["requests"][i]["message_sha256"]);
        assert_eq!(rows[i]["message_sha256"], crate::pq::digest(&msg));
        assert_eq!(rows[i]["purpose"], json!(ROLES[i % N]));
        let count = authenticate(p, &pin(&p.trust), &pin(&p.scope), &msg).unwrap();
        assert_eq!(count as usize, p.trust.threshold);
        let other = exact[(i + N) % (2 * N)].clone();
        assert!(authenticate(p, &pin(&p.trust), &pin(&p.scope), &other).is_err());
    }
}

#[test]
fn proposal_refuses_each_pin_mismatch_wrong_origin_roles_images_and_trailing_bytes() {
    let dir = Temp::new("plan-refuse");
    let (bytes, _) = images(&dir);
    let (case, keys) = first(&bytes);
    let value = input(&case);
    let draft = run_plan(&dir, &keys, &value, None).unwrap();
    let expected: [&str; 6] = std::array::from_fn(|i| draft["candidate"][i].as_str().unwrap());
    let replacement = digest(b"replacement");
    for i in 0..6 {
        let mut altered = expected;
        altered[i] = &replacement;
        assert_eq!(run_plan(&dir, &keys, &value, Some(altered)), Err("pq_proposal_pins"));
    }
    let mut other = keys.clone();
    other.swap(0, 2);
    assert_eq!(run_plan(&dir, &other, &value, None), Err("pq_genesis_roster"));
    for (path, replacement) in [
        ("/incoming/2/algorithm", json!("ML-DSA-65")),
        ("/incoming/2/purpose", json!("credit")),
        ("/incoming/2/keys", value["incoming"][3]["keys"].clone()),
        ("/incoming/1/keys/0", value["incoming"][0]["keys"][1].clone()),
        ("/incoming/2/end", json!(2)),
        ("/incoming/6/threshold", json!(2)),
        ("/prior_release", json!(u64::MAX)),
        ("/state/genesis", json!(digest(b"other"))),
    ] {
        let mut bad = value.clone();
        *bad.pointer_mut(path).unwrap() = replacement;
        assert!(run_plan(&dir, &keys, &bad, None).is_err(), "{path}");
    }
    let mut changed = value.clone();
    changed["events_sha256"] = json!(replacement);
    assert_eq!(run_plan(&dir, &keys, &changed, Some(expected)), Err("pq_proposal_pins"));
    for raw in [format!("{value}"), format!("{value}\n "), format!("{value}\n{{}}\n")] {
        assert_eq!(proposal::after_origin(Origin(keys.clone()), raw.as_bytes(), &dir.0, None), Err("pq_extent"));
    }
    fs::remove_file(dir.0.join("wtn-operator")).unwrap();
    assert_eq!(run_plan(&dir, &keys, &value, None), Err("pq_images_incomplete"));
}
