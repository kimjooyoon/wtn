use super::*;

const CERT: &str = "wtn.native.pq-finality.1";
const ACTION: &str = "wtn.native.pq-action.1";

pub(super) fn head() -> String {
    let state = format!(r#"{{"genesis":"{}","needs":[0,"{}"],"deals":"{}"}}"#, GENESIS, digest(b""), digest(b"ledger"));
    digest(format!(r#"["wtn-chain-v2",[2,"{}",{},"{}"]]"#, crate::HEAD, state, digest(b"events")).as_bytes())
}

fn signatures(case: &Case, purpose: Purpose, subject: &str, domain: &str) -> Value {
    let c = &case.cert.checkpoint;
    let i = ROLES.iter().position(|p| *p == purpose).unwrap();
    let scope = Scope { purpose, height: c.state.height, parent: c.parent.clone(), subject_sha256: subject.into() };
    let msg = canonical(&(domain, CHAIN, GENESIS, POLICY, &c.state.trust[i], &scope)).unwrap();
    let sigs: Vec<_> = keys(2, purpose, true)
        .iter()
        .take(3)
        .enumerate()
        .map(|(i, key)| {
            let mut bytes = vec![0; 4627];
            assert_eq!(key.sign(&msg, &mut bytes).unwrap(), bytes.len());
            json!([i, STANDARD.encode(bytes)])
        })
        .collect();
    json!(sigs)
}

pub(in super::super) fn proof(case: &Case, req: &Request, subject: &str) -> Value {
    let binding = pin(&(case.latest(), head()));
    let action = if let Some(role) = json!(req)["action"].get("purpose") {
        signatures(case, serde_json::from_value(role.clone()).unwrap(), subject, ACTION)
    } else {
        json!([])
    };
    json!({"state":{"genesis":GENESIS,"needs":[0,digest(b"")],"deals":digest(b"ledger")},"events":digest(b"events"),
        "prepare":signatures(case,Purpose::Prepare,&binding,CERT),"vote":signatures(case,Purpose::Vote,&binding,CERT),
        "action":action})
}

fn change(frame: &[u8], modify: impl FnOnce(&mut Value)) -> Vec<u8> {
    let rows: Vec<_> = frame.splitn(4, |&b| b == b'\n').collect();
    let mut p = serde_json::from_slice(rows[2]).unwrap();
    modify(&mut p);
    if p.is_null() {
        return [rows[0], rows[1], rows[3]].join(&b'\n');
    }
    [rows[0], rows[1], canonical(&p).unwrap().as_slice(), rows[3]].join(&b'\n')
}

#[test]
fn validators_must_certify_the_exact_header_and_checkpoint_twice() {
    let dir = Temp::new("finality-bin");
    let floor = Temp::new("finality-floor");
    let (raw, images) = images(&dir);
    let (case, roster) = first(&raw);
    case.call("init", &floor).unwrap();
    let trust = pins(&case);
    let c = &case.cert.checkpoint;
    let before = fs::read(floor.file()).unwrap();
    for n in 0..15 {
        let (req, t) = begin(&trust);
        let req = req.cutover(&dir.0, &images, &c.previous_sha256, &c.plan_sha256).unwrap();
        let frame = answer(&case, &req, Purpose::Release, t, t + 20);
        let bad = change(&frame, |p| match n {
            0 => p["state"]["genesis"] = json!(digest(b"other")),
            1 => p["state"]["needs"][0] = json!(1),
            2 => p["state"]["deals"] = json!(digest(b"other")),
            3 => p["events"] = json!(digest(b"other")),
            4 => p["prepare"] = p["vote"].clone(),
            5 => p["vote"] = p["prepare"].clone(),
            6 => p["vote"][2] = p["vote"][0].clone(),
            7 => {
                p["prepare"].as_array_mut().unwrap().pop();
            }
            8 => p["vote"] = json!([]),
            9 => p["prepare"][1][1] = json!(STANDARD.encode([1; 3309])),
            10 => p["action"] = p["vote"].clone(),
            11 => p["vote"] = signatures(&case, Purpose::Vote, &head(), CERT),
            12 => p["prepare"] = signatures(&case, Purpose::Prepare, &pin(&(case.latest(), head())), ACTION),
            13 => p["permit"] = json!(true),
            _ => *p = Value::Null,
        });
        assert!(req.frames(bad.as_slice(), &floor.0, || Ok((t, 0)), |_| Ok(Origin(roster.clone()))).is_err(), "{n}");
    }
    assert_eq!(fs::read(floor.file()).unwrap(), before);
}

#[test]
fn each_operation_needs_its_own_fresh_signature_and_exact_subject() {
    let dir = Temp::new("action-bin");
    let floor = Temp::new("action-floor");
    let (raw, images) = images(&dir);
    let (case, roster) = first(&raw);
    case.call("init", &floor).unwrap();
    let trust = pins(&case);
    let c = &case.cert.checkpoint;
    let open = || {
        let (req, t) = begin(&trust);
        (req.cutover(&dir.0, &images, &c.previous_sha256, &c.plan_sha256).unwrap(), t)
    };
    let subject = digest(b"bounded synthetic bytes");
    for role in ["transfer", "credit", "receipt", "recovery", "release", "update"] {
        let (req, t) = open();
        let req = req.action(role, &subject).unwrap();
        let frame = answer(&case, &req, Purpose::Release, t, t + 20);
        let v: Value = serde_json::from_str(
            &req.frames(frame.as_slice(), &floor.0, || Ok((t, 0)), |_| Ok(Origin(roster.clone()))).unwrap(),
        )
        .unwrap();
        assert_eq!(v["finality"]["action"]["purpose"], role);
        assert_eq!(v["finality"]["action"]["signatures"], if role == "recovery" { 3 } else { 1 });
        assert_eq!(v["authority"], json!([]));
        assert_eq!(v["sign"], false);
        assert!(!v.to_string().contains(&subject));
        let (other, t) = open();
        let other = other.action(role, &subject).unwrap();
        let fresh = answer(&case, &other, Purpose::Release, t, t + 20);
        let bad = change(&fresh, |p| {
            let old: Value = serde_json::from_slice(frame.splitn(4, |&b| b == b'\n').nth(2).unwrap()).unwrap();
            p["action"] = old["action"].clone();
        });
        assert_eq!(
            other.frames(bad.as_slice(), &floor.0, || Ok((t, 0)), |_| Ok(Origin(roster.clone()))),
            Err("pq_signature")
        );
    }
    for role in ["", "prepare", "vote", "checkpoint", "wallet", "admin"] {
        assert!(open().0.action(role, &subject).is_err());
    }
    for n in 0..6 {
        let (req, t) = open();
        let req = req.action("credit", &subject).unwrap();
        let fresh = answer(&case, &req, Purpose::Release, t, t + 20);
        let bad = change(&fresh, |p| {
            let reply: Value = serde_json::from_slice(fresh.split(|&b| b == b'\n').next().unwrap()).unwrap();
            let target = reply["proof"]["scope"]["subject_sha256"].as_str().unwrap();
            p["action"] = match n {
                0 => signatures(&case, Purpose::Transfer, target, ACTION),
                1 => signatures(&case, Purpose::Credit, &digest(b"another payload"), ACTION),
                2 => signatures(&case, Purpose::Credit, target, CERT),
                3 => reply["proof"]["signatures"].clone(),
                4 => json!([[0, STANDARD.encode([42; 64])]]),
                _ => json!([]),
            };
        });
        assert!(req.frames(bad.as_slice(), &floor.0, || Ok((t, 0)), |_| Ok(Origin(roster.clone()))).is_err(), "{n}");
    }
    assert!(open().0.action("credit", &"0".repeat(64)).is_err());
    assert!(begin(&trust).0.action("release", &subject).is_err());
}
