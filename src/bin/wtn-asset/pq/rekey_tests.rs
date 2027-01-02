use super::*;
use crate::pq::transition::floor::observe::rekey;
use std::{
    cell::RefCell,
    ffi::OsString,
    io::{self, BufReader, Cursor, Read, Write},
    rc::Rc,
};

fn push(stream: &mut Vec<u8>, item: &impl Serialize) {
    stream.extend(canonical(item).unwrap());
    stream.push(b'\n');
}

fn roster(epoch: u8) -> [Packet; N] {
    let mut rows = cohort(epoch, true);
    for t in &mut rows {
        t.trust.start = epoch.into();
        if group(t.trust.purpose) == 0 {
            t.trust.keys.truncate(3);
        }
    }
    rows
}

fn signatures(epoch: u8, purpose: Purpose, data: &[u8], n: usize) -> Value {
    let sigs: Vec<_> = keys(epoch, purpose, true)
        .iter()
        .take(n)
        .enumerate()
        .map(|(i, key)| {
            let mut bytes = vec![0; 4627];
            assert_eq!(key.sign(data, &mut bytes).unwrap(), bytes.len());
            json!([i, STANDARD.encode(bytes)])
        })
        .collect();
    json!(sigs)
}

struct Exchange {
    proposal: Value,
    prior: Case,
    bin: Temp,
    dir: Temp,
}

impl Exchange {
    fn new(label: &str) -> Self {
        let bin = Temp::new(label);
        let dir = Temp::new(&format!("{label}-floor"));
        let (bytes, _) = images(&bin);
        let (prior, _) = first(&bytes);
        prior.call("init", &dir).unwrap();
        let e: Evidence = frame(&mut prior.bytes.as_slice(), ENVELOPE).unwrap();
        let proposal = json!({"state":{"genesis":GENESIS,"needs":[0,digest(b"")],"deals":digest(b"ledger")},
            "events_sha256":digest(b"new-events"),"retiring":e.incoming.map(|p|p.trust),
            "incoming":roster(3).map(|p|p.trust)});
        Self { proposal, prior, bin, dir }
    }

    fn args(&self, mode: &str, pins: &[String]) -> Vec<OsString> {
        let mut args = vec![mode.into(), self.bin.0.clone().into_os_string()];
        if mode != "plan" {
            args.push(self.dir.0.clone().into_os_string());
        }
        args.extend([OsString::from(self.prior.trust()), OsString::from(self.prior.latest())]);
        args.extend(pins.iter().map(OsString::from));
        args
    }

    fn start(&self) -> Vec<u8> {
        let mut raw = self.prior.frame("read");
        push(&mut raw, &self.proposal);
        raw
    }

    fn plan(&self, pins: &[String]) -> Result<Value> {
        let result = rekey::run(self.start().as_slice(), io::sink(), &self.args("plan", pins))?;
        Ok(serde_json::from_str(&result).unwrap())
    }

    fn approvals(&self) -> (Case, Vec<String>, Vec<Value>) {
        let draft = self.plan(&[]).unwrap();
        assert_eq!(draft["pins_matched"], false);
        assert!(!draft.to_string().contains("message_base64"));
        let pins: Vec<String> = serde_json::from_value(draft["candidate"].clone()).unwrap();
        let proposal = self.plan(&pins).unwrap();
        assert_eq!(proposal["pins_matched"], true);
        let c: Checkpoint = serde_json::from_value(proposal["checkpoint"].clone()).unwrap();
        let mut proof = roster(3).into_iter().nth(5).unwrap();
        proof.scope.height = c.state.height;
        proof.scope.parent.clone_from(&c.parent);
        let mut next = Case { cert: Certificate { checkpoint: c, proof }, bytes: vec![] };
        next.sign(3);
        let mut rows = vec![];
        for (idx, row) in proposal["requests"].as_array().unwrap().iter().enumerate() {
            let i = idx % N;
            let role = ROLES[i];
            let retiring = idx < N;
            let state = if retiring { &self.prior.cert.checkpoint.state } else { &next.cert.checkpoint.state };
            let phase = if retiring { "rekey_retiring" } else { "rekey_incoming" };
            let scope = Scope {
                purpose: role,
                height: 3,
                parent: next.cert.checkpoint.parent.clone(),
                subject_sha256: pins[5].clone(),
            };
            let data =
                canonical(&("wtn.native.pq-transition.1", phase, CHAIN, GENESIS, POLICY, &state.trust[i], &scope))
                    .unwrap();
            assert_eq!(STANDARD.encode(&data), row["message_base64"]);
            assert_eq!(row["message_sha256"], digest(&data));
            let key = if retiring { "threshold" } else { "keys" };
            rows.push(signatures(if retiring { 2 } else { 3 }, role, &data, row[key].as_u64().unwrap() as usize));
        }
        assert_eq!(rows.len(), 18);
        (next, pins, rows)
    }

    fn bundle(&self, next: &Case, rows: &[Value]) -> Vec<u8> {
        let mut raw = self.start();
        for row in rows {
            push(&mut raw, row);
        }
        push(&mut raw, &next.cert);
        raw
    }
}

fn response(next: &Case, request: &[u8], proposal: &Value) -> Vec<u8> {
    let req: Value = serde_json::from_slice(request).unwrap();
    let c = &next.cert.checkpoint;
    let time = req["opened_at"].as_u64().unwrap();
    let subject =
        digest(format!("[{},{time},{}]", std::str::from_utf8(request).unwrap().trim_end(), time + 60).as_bytes());
    let scope =
        |purpose, hash: &String| Scope { purpose, height: 3, parent: c.parent.clone(), subject_sha256: hash.clone() };
    let signed = |i: usize, hash: &String, domain: &str| {
        let data = canonical(&(domain, CHAIN, GENESIS, POLICY, &c.state.trust[i], scope(ROLES[i], hash))).unwrap();
        signatures(3, ROLES[i], &data, 3)
    };
    let binding = pin(&(next.latest(), &c.state.head));
    let mut proof = roster(3).into_iter().nth(7).unwrap();
    proof.scope = scope(Purpose::Release, &subject);
    proof.signatures = serde_json::from_value(signed(7, &subject, req["id"].as_str().unwrap())).unwrap();
    let mut raw = vec![];
    push(&mut raw, &json!({"issued_at":time,"expires_at":time+60,"proof":proof}));
    push(
        &mut raw,
        &json!({"state":proposal["state"],"events":proposal["events_sha256"],
        "prepare":signed(0,&binding,"wtn.native.pq-finality.1"),"vote":signed(1,&binding,"wtn.native.pq-finality.1"),
        "action":signed(6,&subject,"wtn.native.pq-action.1")}),
    );
    raw
}

#[derive(Clone, Default)]
struct Buffer(Rc<RefCell<Vec<u8>>>);
impl Write for Buffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Reply<F> {
    build: Option<F>,
    data: Cursor<Vec<u8>>,
}

impl<F: FnOnce() -> Vec<u8>> Read for Reply<F> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if let Some(f) = self.build.take() {
            self.data = Cursor::new(f());
        }
        self.data.read(dst)
    }
}

fn exchange(raw: &[u8], args: &[OsString], build: impl FnOnce(&[u8]) -> Vec<u8>) -> Result<Value> {
    let out = Buffer::default();
    let reply = || {
        let request = out.0.borrow();
        if request.is_empty() { Vec::new() } else { build(&request) }
    };
    let tail = Reply { build: Some(reply), data: Cursor::default() };
    let result = rekey::run(BufReader::new(raw.chain(tail)), out.clone(), args)?;
    Ok(serde_json::from_str(&result).unwrap())
}

#[test]
fn rekey_binds_one_unchanged_manifest_both_cohorts_and_fresh_restart() {
    let x = Exchange::new("rekey-restart");
    let (next, pins, rows) = x.approvals();
    let raw = x.bundle(&next, &rows);
    let args = x.args("advance", &pins);
    let read = x.args("read", &pins);
    assert_eq!(next.cert.checkpoint.state.artifact_sha256, x.prior.cert.checkpoint.state.artifact_sha256);
    let before = fs::read(x.dir.file()).unwrap();
    let held = |_: &[u8]| panic!("premature challenge");
    assert_eq!(exchange(&raw, &read, held), Err("pq_floor_mismatch"));
    let mut cached = vec![];
    let result = exchange(&raw, &args, |req| {
        let v: Value = serde_json::from_slice(req).unwrap();
        assert_eq!(v["id"], "wtn.native.pq-rekey-advance.1");
        assert_eq!(v["action"]["payload_sha256"], pins[5]);
        cached = response(&next, req, &x.proposal);
        cached.clone()
    })
    .unwrap();
    assert_eq!(result["local_write"], true);
    assert_eq!(result["next"], json!(["wtn-asset", "pq-rekey", "read"]));
    assert_eq!(result["reuse_reply"], false);
    assert_eq!(result["height"], 3);
    assert_eq!(result["release"], 3);
    assert_eq!(result["incoming"][6], 4);
    assert_eq!(result["retiring"][6], 3);
    assert_eq!(result["verification"]["finality"]["vote"], 3);
    for key in ["chain_write", "ready", "sign", "activation", "install", "approved", "retry"] {
        assert_eq!(result[key], false);
    }
    assert_eq!(result["authority"], json!([]));
    let after = fs::read(x.dir.file()).unwrap();
    assert_ne!(after, before);
    assert_eq!(next.call("read", &x.dir).unwrap()["height"], 3);
    assert_eq!(exchange(&raw, &args, held), Err("pq_floor_mismatch"));
    assert!(exchange(&raw, &read, |_| cached).is_err());
    let restart = exchange(&raw, &read, |req| response(&next, req, &x.proposal)).unwrap();
    assert_eq!(restart["local_write"], false);
    assert_eq!(fs::read(x.dir.file()).unwrap(), after);
    assert_eq!(x.prior.call("read", &x.dir), Err("pq_floor_mismatch"));
    let mut update = current(3);
    update.prior = next.cert.checkpoint.state.clone();
    update.retiring = roster(3);
    update.incoming = roster(4);
    sign(&mut update, 3, 4);
    let upgrade = Case::new(update, &next.latest());
    assert_eq!(upgrade.call("advance", &x.dir).unwrap()["release"], 4);
    assert_eq!(exchange(&raw, &read, held), Err("pq_floor_mismatch"));
}

#[test]
fn rekey_missing_or_wrong_authority_cannot_prompt_or_commit() {
    let x = Exchange::new("rekey-authority");
    let (next, pins, rows) = x.approvals();
    let before = fs::read(x.dir.file()).unwrap();
    let args = x.args("advance", &pins);
    let held = |_: &[u8]| panic!("premature challenge");
    for i in 0..18 {
        let mut wrong = rows.clone();
        wrong[i].as_array_mut().unwrap().pop();
        let expected = if i < N { "pq_quorum" } else { "pq_possession" };
        assert_eq!(exchange(&x.bundle(&next, &wrong), &args, held), Err(expected));
    }
    let mut wrong = rows.clone();
    wrong.swap(0, 1);
    assert_eq!(exchange(&x.bundle(&next, &wrong), &args, held), Err("pq_signature"));
    for i in 0..6 {
        let mut wrong = pins.clone();
        wrong[i] = digest(b"other");
        assert_eq!(x.plan(&wrong), Err("pq_proposal_pins"));
    }
    let mut weak = x.proposal.clone();
    weak["incoming"][3] = json!(batch(3)[3].trust);
    weak["incoming"][3]["start"] = json!(3);
    let mut raw = x.prior.frame("read");
    push(&mut raw, &weak);
    assert_eq!(rekey::run(raw.as_slice(), io::sink(), &x.args("plan", &[])), Err("pq_mixed_suite"));
    for phase in ["incoming", "retiring"] {
        let mut archived = x.proposal.clone();
        for role in archived[phase].as_array_mut().unwrap() {
            role["version"] = json!(SUITE);
            role["algorithm"] = json!(ALGORITHM);
        }
        let mut raw = x.prior.frame("read");
        push(&mut raw, &archived);
        assert_eq!(rekey::run(raw.as_slice(), io::sink(), &x.args("plan", &[])), Err("pq_rekey_suite"));
    }
    let mut overlap = x.proposal.clone();
    overlap["incoming"][6]["keys"] = overlap["retiring"][6]["keys"].clone();
    let mut raw = x.prior.frame("read");
    push(&mut raw, &overlap);
    assert_eq!(rekey::run(raw.as_slice(), io::sink(), &x.args("plan", &[])), Err("pq_key_overlap"));
    let raw = x.bundle(&next, &rows);
    assert_eq!(fs::read(x.dir.file()).unwrap(), before);
    fs::remove_file(x.dir.file()).unwrap();
    assert_eq!(exchange(&raw, &args, held), Err("pq_floor_missing"));
    assert!(!x.dir.file().exists());
}

#[test]
fn rekey_rechecks_recovery_header_image_and_disk_before_commit() {
    let x = Exchange::new("rekey-changed");
    let (next, pins, rows) = x.approvals();
    let raw = x.bundle(&next, &rows);
    let args = x.args("advance", &pins);
    let before = fs::read(x.dir.file()).unwrap();
    for role in ["vote", "prepare", "action", "events", "trailing"] {
        assert!(
            exchange(&raw, &args, |req| {
                let reply = response(&next, req, &x.proposal);
                let mut lines = reply.split(|&b| b == b'\n');
                let mut out = lines.next().unwrap().to_vec();
                out.push(b'\n');
                let mut proof: Value = serde_json::from_slice(lines.next().unwrap()).unwrap();
                if role == "events" {
                    proof[role] = json!(digest(b"other events"));
                } else if role != "trailing" {
                    proof[role] = json!([]);
                }
                push(&mut out, &proof);
                if role == "trailing" {
                    out.push(0);
                }
                out
            })
            .is_err()
        );
        assert_eq!(fs::read(x.dir.file()).unwrap(), before);
    }
    let race = exchange(&raw, &args, |req| {
        fs::write(x.dir.file(), canonical(&next.cert.checkpoint).unwrap()).unwrap();
        response(&next, req, &x.proposal)
    });
    assert_eq!(race, Err("pq_floor_conflict"));
    assert_eq!(fs::read(x.dir.file()).unwrap(), canonical(&next.cert.checkpoint).unwrap());
    fs::write(x.dir.file(), &before).unwrap();
    let changed = exchange(&raw, &args, |req| {
        fs::remove_file(x.bin.0.join("wtn-credit")).unwrap();
        response(&next, req, &x.proposal)
    });
    assert_eq!(changed, Err("pq_images_incomplete"));
    assert_eq!(fs::read(x.dir.file()).unwrap(), before);
}

#[test]
fn rekey_is_not_an_upgrade_or_a_substitute_for_retained_history() {
    let mut x = Exchange::new("rekey-separation");
    let (next, pins, rows) = x.approvals();
    let raw = x.bundle(&next, &rows);
    let assert_no_prompt = |bytes: &[u8], args: &[OsString]| exchange(bytes, args, |_| panic!("unexpected challenge"));
    let prior = fs::read(x.dir.file()).unwrap();
    let args = x.args("advance", &pins);
    let mut wrong = args.clone();
    wrong[4] = digest(b"another checkpoint").into();
    assert_eq!(assert_no_prompt(&raw, &wrong), Err("pq_latest_pin"));
    let mut wrong = args.clone();
    wrong[3] = digest(b"other retiring checkpoint trust").into();
    assert_eq!(assert_no_prompt(&raw, &wrong), Err("pq_trust"));
    let mut bad = raw.clone();
    bad.truncate(bad.len() - 1);
    assert_eq!(assert_no_prompt(&bad, &args), Err("pq_extent"));
    let mut e = current(2);
    let manifest = images::manifest(&x.bin.0).unwrap();
    e.prior.artifact_sha256 = digest(&manifest);
    e.plan.next.artifact_sha256 = digest(&manifest);
    e.plan.artifact_bytes = manifest.len() as u64;
    sign(&mut e, 2, 3);
    assert_eq!(check(wire(&e, &manifest).as_slice(), &pin(&e.prior), &pin(&e.plan)), Err("pq_sequence"));
    let mut wrong_phase = rows.clone();
    let scope = Scope {
        purpose: Purpose::Prepare,
        height: 3,
        parent: next.cert.checkpoint.parent.clone(),
        subject_sha256: pins[5].clone(),
    };
    let msg = message("retiring", &x.prior.cert.checkpoint.state.trust[0], &scope).unwrap();
    wrong_phase[0] = signatures(2, Purpose::Prepare, &msg, 3);
    assert_eq!(assert_no_prompt(&x.bundle(&next, &wrong_phase), &args), Err("pq_signature"));
    let start = x.proposal.clone();
    x.proposal["incoming"][5]["start"] = json!(2);
    assert_eq!(x.plan(&[]), Err("pq_rekey_scope"));
    x.proposal = start.clone();
    x.proposal["events_sha256"] = json!(wtn::json_digest(("wtn-chain-v2", ["", ""])).unwrap().0);
    assert_eq!(x.plan(&[]), Err("pq_rekey_scope"));
    x.proposal = start;
    fs::remove_file(x.bin.0.join("wtn")).unwrap();
    fs::write(x.bin.0.join("wtn"), b"replacement").unwrap();
    fs::set_permissions(x.bin.0.join("wtn"), fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(assert_no_prompt(&raw, &args), Err("pq_image_pin"));
    assert_eq!(fs::read(x.dir.file()).unwrap(), prior);
}
