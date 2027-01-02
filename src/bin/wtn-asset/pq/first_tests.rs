use super::*;
use handover::{custody::opening::Opening, first};
use lines::{
    Signer, Store,
    records::{Pins, RecordDocument, Records},
};

const DIR: &str = "wtn.pq-active.1";
const ID: &str = "wtn.native.pq-first.1";

fn signed(m: &Value, i: usize) -> Vec<(usize, String)> {
    let bytes = STANDARD.decode(m[1].as_str().unwrap()).unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    let (epoch, role) = slot(i);
    assert_eq!(v[5]["purpose"], json!(role));
    assert_eq!(v[5]["height"], 2);
    assert_eq!(v[5]["parent"], crate::HEAD);
    keys(epoch, role, true)
        .into_iter()
        .take(3)
        .enumerate()
        .map(|(idx, k)| {
            let mut signature = vec![0; 4627];
            k.sign(&bytes, &mut signature).unwrap();
            (idx, STANDARD.encode(signature))
        })
        .collect()
}

fn answer(q: Value) -> Lists {
    let bytes = STANDARD.decode(q["challenge"].as_str().unwrap()).unwrap();
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(request[0], ID);
    assert_eq!(request[2].as_array().unwrap().len(), 10);
    assert_eq!(request[3], 2);
    assert_eq!(request[7].as_u64().unwrap() - request[6].as_u64().unwrap(), 90);
    let rows = q["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 15);
    rows.iter()
        .enumerate()
        .map(|(j, r)| {
            let raw = STANDARD.decode(r[1].as_str().unwrap()).unwrap();
            let message: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(message[0], ID);
            assert_eq!(message[5]["subject_sha256"], pin(&json!([ID, r[0], digest(&bytes)])));
            signed(r, j + 1)
        })
        .collect()
}

fn tail(opening: &mut Opening, dir: &Temp) -> Value {
    let file = dir.0.join("test.needs");
    let mut store = Store::<needs::Document>::with_fixture_keys(file.to_str().unwrap(), dir.0.join("test-keys"));
    store.key("ann").unwrap();
    store.add("need earlier by ann wants scan").unwrap();
    drop(store);
    let before = fs::read_to_string(file).unwrap();
    let key = PqdsaKeyPair::from_seed(&ML_DSA_87_SIGNING, &[253; 32]).unwrap();
    let public = key.public_key().as_ref();
    let pins = Pins {
        stream: [8; 32],
        archive: Sha256::digest(before.as_bytes()).into(),
        keys: &[(Signer::Name("ann"), public)],
    };
    let r = Records::<needs::Document>::new(pins, &before).unwrap();
    let line = "need current by ann wants report";
    let mut sig = vec![0; 4627];
    key.sign(&r.message(line).unwrap(), &mut sig).unwrap();
    let tip = lines::to_hex(&r.verify(line, &sig).unwrap().tip());
    opening.archive[0] = before;
    json!({"archive":"","records":[[line,STANDARD.encode(sig)]],
        "trust":{"domain":needs::Document::DOMAIN,"keys":[["ann",STANDARD.encode(public)]],
        "stream":lines::to_hex(&[8;32]),"suite":Records::<needs::Document>::SUITE,"version":"wtn.records.1"},
        "scope":{"archive_sha256":digest(opening.archive[0].as_bytes()),"subject":{"demand":{"author":"ann","need":"current"}},"tip":tip}})
}

struct Trial {
    s: Setup,
    opening: Opening,
    history: Lists,
    packet: Value,
    credentials: Vec<u8>,
    pins: Vec<OsString>,
    candidate: Value,
}

impl Trial {
    fn new(label: &str) -> Self {
        let s = Setup::new(label);
        let mut history = vec![];
        s.run("stage", 0, |q| {
            history = response(&q, None);
            encode(&history)
        })
        .unwrap();
        history.truncate(15);
        fs::DirBuilder::new().mode(0o700).create(s.dir.0.join(DIR)).unwrap();
        let (g, b, h) = custody_tests::fixture();
        let mut opening = custody_tests::replay(&g, &b, &h).unwrap();
        let packet = tail(&mut opening, &s.dir);
        let mut pins = s.pins.clone();
        for k in ["trust", "scope"] {
            pins.push(pin(&packet[k]).into());
        }
        let mut t = Self { s, history, opening, packet, pins, credentials: vec![], candidate: Value::Null };
        let c = t.run("plan", 0, |_| panic!()).unwrap();
        assert!(c.get("messages").is_none());
        for k in ["plan_sha256", "checkpoint_sha256"] {
            t.pins.push(c[k].as_str().unwrap().into());
        }
        let plan = t.run("plan", 0, |_| panic!()).unwrap();
        let rows = &plan["messages"];
        let bytes = STANDARD.decode(plan["checkpoint_base64"].as_str().unwrap()).unwrap();
        let latest = digest(&bytes);
        assert_eq!(latest, plan["checkpoint_sha256"]);
        let cert = json!({"checkpoint":serde_json::from_slice::<Value>(&bytes).unwrap(),"proof":{
            "trust":t.s.input["incoming"][5],"signatures":signed(&rows[0],9),
            "scope":{"purpose":"checkpoint","height":2,"parent":crate::HEAD,"subject_sha256":latest}}});
        t.credentials = format!("{cert}\n").into_bytes();
        t.credentials.extend(encode(&vec![signed(&rows[1], 4), signed(&rows[2], 5)]));
        t.candidate = plan;
        t
    }

    fn run(&self, op: &str, age: u64, fill: impl FnOnce(Value) -> Vec<u8>) -> Result<Value> {
        let mut args = vec![op.into(), self.s.bin.0.clone().into_os_string(), self.s.dir.0.clone().into_os_string()];
        args.extend_from_slice(&self.pins);
        let mut data = self.s.prefix().into_bytes();
        data.extend(encode(&self.history));
        data.extend(format!("{}\n", self.packet).bytes());
        if op != "plan" {
            data.extend_from_slice(&self.credentials);
        }
        let prompt = RefCell::new(vec![]);
        let reply =
            Response { fill: RefCell::new((op != "plan").then_some(fill)), prompt: &prompt, bytes: Cursor::default() };
        let mut input = BufReader::new(data.as_slice().chain(reply));
        let v = first::frames(
            &mut input,
            Prompt(&prompt),
            &args,
            Some(&self.s.mandate),
            |_| Ok((Origin(self.s.old.clone()), self.opening.clone())),
            |_| Ok((floor::observe::now().unwrap(), age)),
        )?;
        Ok(serde_json::from_str(&v).unwrap())
    }

    fn floor(&self) -> PathBuf {
        self.s.dir.0.join(DIR).join("wtn.pq-floor.1")
    }
}

#[test]
fn first_joins_real_records_rules_and_appointed_roles_to_a_restartable_floor() {
    let t = Trial::new("first");
    let before = fs::read(t.s.path()).unwrap();
    let mut old = vec![];
    let v = t
        .run("init", 0, |q| {
            old = answer(q);
            encode(&old)
        })
        .unwrap();
    assert_eq!(v["verification"]["prepare"], 3);
    assert_eq!(v["verification"]["vote"], 3);
    assert_eq!(v["verification"]["checkpoint"], 3);
    let line = format!("{}\n", t.packet["records"][0][0].as_str().unwrap());
    let needs = [t.opening.archive[0].as_str(), &line].concat();
    let raw = STANDARD.decode(t.candidate["header_base64"].as_str().unwrap()).unwrap();
    assert_eq!(v["head"], digest(&raw));
    let header: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(header[0], "wtn-chain-v2");
    assert_eq!(header[1][0], 2);
    assert_eq!(header[1][1], crate::HEAD);
    assert_eq!(header[1][2]["needs"], json!([needs.len(), digest(needs.as_bytes())]));
    assert_eq!(header[1][2]["deals"], t.opening.checkpoint);
    assert_eq!(header[1][3], pin(&json!(["wtn-chain-v2", [line, ""]])));
    let bytes = fs::read(t.floor()).unwrap();
    assert_eq!(digest(&bytes), v["checkpoint_sha256"]);
    assert!(!String::from_utf8(bytes.clone()).unwrap().contains("ann"));
    assert_eq!(t.run("init", 0, |_| panic!()), Err("pq_floor_exists"));
    assert!(t.run("read", 0, |_| encode(&old)).is_err());
    let after = t.run("read", 0, |q| encode(&answer(q))).unwrap();
    assert_eq!(v["next"], json!(["wtn-asset", "pq-succession", t.s.mandate, "first", "read"]));
    assert_eq!(after["next"], v["next"]);
    assert_eq!(after["local_write"], false);
    assert_eq!(after["chain_write"], false);
    assert!(after["current"].is_null());
    assert_eq!(after["authority"], json!([]));
    assert_eq!(fs::read(t.floor()).unwrap(), bytes);
    assert_eq!(before, fs::read(t.s.path()).unwrap());
    let cert = t.credentials.split_inclusive(|&b| b == b'\n').next().unwrap();
    let trust: Trust = serde_json::from_value(t.s.input["incoming"][5].clone()).unwrap();
    let pin = pin(&trust);
    assert_eq!(v["checkpoint_trust_sha256"], pin);
    assert!(
        floor::run(cert, "read".as_ref(), &t.s.dir.0.join(DIR), &pin, v["checkpoint_sha256"].as_str().unwrap()).is_ok()
    );
}

#[test]
fn first_refuses_unbound_inputs_before_challenge() {
    let mut t = Trial::new("first-early");
    assert_eq!(t.run("read", 0, |_| panic!()), Err("pq_floor_missing"));
    for i in 0..10 {
        let good = std::mem::replace(&mut t.pins[i], digest(&[i as u8]).into());
        assert!(t.run("init", 0, |_| panic!()).is_err(), "{i}");
        t.pins[i] = good;
    }
    t.history.swap(1, 2);
    assert!(t.run("init", 0, |_| panic!()).is_err());
    t.history.swap(1, 2);
    t.s.input["incoming"][4]["algorithm"] = json!("ML-DSA-65");
    assert!(t.run("init", 0, |_| panic!()).is_err());
    t.s.input["incoming"][4]["algorithm"] = json!(suite::DSA);
    let good = t.packet.clone();
    t.packet["records"][0][0] = json!("need current by ann wants other");
    assert!(t.run("init", 0, |_| panic!()).is_err());
    t.packet = good;
    t.packet["archive"] = json!(" ".repeat(512 << 10));
    assert_eq!(t.run("init", 0, |_| panic!()), Err("pq_extent"));
    t.packet["archive"] = json!("");
    let mut parts = t.credentials.split_inclusive(|&b| b == b'\n').collect::<Vec<_>>();
    parts.swap(1, 2);
    t.credentials = parts.concat();
    assert!(t.run("init", 0, |_| panic!()).is_err());
    assert!(!t.floor().exists());
}

#[test]
fn first_requires_every_live_role_and_fresh_external_latest_before_persist() {
    let t = Trial::new("first-roles");
    for i in 0..18 {
        let r = t.run("init", if i == 15 { 90 } else { 0 }, |q| {
            let mut rows = answer(q);
            match i {
                0..=14 => rows[i].clear(),
                16 => return [encode(&rows), vec![0]].concat(),
                17 => fs::write(t.s.bin.0.join("extra"), []).unwrap(),
                _ => {}
            }
            encode(&rows)
        });
        assert!(r.is_err(), "{i}");
        assert!(!t.floor().exists());
    }
}

#[test]
fn first_competing_initializations_recheck_the_exact_predecessor() {
    let trial = Trial::new("first-race");
    let barrier = Barrier::new(2);
    let run = || {
        trial.run("init", 0, |q| {
            let rows = answer(q);
            barrier.wait();
            encode(&rows)
        })
    };
    std::thread::scope(|s| {
        let a = s.spawn(run);
        let b = s.spawn(run);
        let result = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(result.iter().filter(|r| r.is_ok()).count(), 1);
        assert!(result.contains(&Err("pq_floor_exists")));
    });
    assert!(trial.floor().exists());
}
