use super::*;
use floor::handover;
use std::{
    cell::RefCell,
    ffi::OsString,
    io::{BufReader, Cursor, Write},
};

fn slot(i: usize) -> (u8, Purpose) {
    match i {
        0 => (1, Purpose::Checkpoint),
        1..=3 => (i as u8 + 2, Purpose::Update),
        4..=12 => (2, ROLES[i - 4]),
        13..=14 => (i as u8 - 10, Purpose::Transfer),
        _ => (5, Purpose::Checkpoint),
    }
}

fn fixture_data() -> (Value, [String; 3]) {
    let mut incoming = cohort(2, true).map(|row| row.trust);
    for i in [0, 1, 5] {
        incoming[i].keys.truncate(3);
    }
    let mut template = cohort(3, true).map(|row| row.trust);
    let mut trust = |i| {
        let (epoch, purpose) = slot(i);
        let t = &mut template[ROLES.iter().position(|&x| x == purpose).unwrap()];
        t.keys = keys(epoch, purpose, true).iter().map(|k| STANDARD.encode(k.public_key().as_ref())).collect();
        json!(t)
    };
    let p = json!({"first_appointments":["transfer","credit","receipt","recovery","release","update"],
        "approvals":[trust(1),trust(2),trust(3)],"incoming":incoming,"holders":[trust(13),trust(14)],"latest":trust(15)});
    let old = keys(1, Purpose::Checkpoint, false);
    (p, std::array::from_fn(|i| STANDARD.encode(old[i].public_key().as_ref())))
}

#[path = "custody_tests.rs"]
mod custody_tests;

#[path = "first_tests.rs"]
mod first_tests;

#[path = "succession_tests.rs"]
mod succession_tests;

type Lists = Vec<Vec<(usize, String)>>;
struct Response<'a, F> {
    fill: RefCell<Option<F>>,
    prompt: &'a RefCell<Vec<u8>>,
    bytes: Cursor<Vec<u8>>,
}

impl<F: FnOnce(Value) -> Vec<u8>> Read for Response<'_, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(fill) = self.fill.take() {
            self.bytes = Cursor::new(fill(serde_json::from_slice(&self.prompt.borrow()).unwrap()));
        }
        self.bytes.read(buf)
    }
}

struct Prompt<'a>(&'a RefCell<Vec<u8>>);
impl Write for Prompt<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn response(q: &Value, previous: Option<&Lists>) -> Lists {
    let offset = if previous.is_some() { 15 } else { 0 };
    let messages = q["messages"].as_array().unwrap();
    assert_eq!(messages.len(), if q["challenge"][0] == "read" { 1 } else { 16 });
    let mut all = previous.cloned().unwrap_or_default();
    all.truncate(offset);
    for (n, req) in messages[messages.len() - (16 - offset)..].iter().enumerate() {
        let i = n + offset;
        let (epoch, role) = slot(i);
        let data = STANDARD.decode(req[1].as_str().unwrap()).unwrap();
        let v: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(v[0], "wtn.native.pq-handover.2");
        assert_eq!(v[1], CHAIN);
        assert_eq!(v[2], GENESIS);
        assert_eq!(v[3], POLICY);
        let bound = if i == 15 { q["challenge"].clone() } else { Value::Null };
        let sha = pin(&json!([v[0], req[0], q["candidate"][5], bound]));
        assert_eq!(v[5], json!({"purpose":role,"height":2,"parent":crate::HEAD,"subject_sha256":sha}));
        let count = match i {
            0 | 4 | 5 | 9 | 15 => 3,
            10 => 4,
            _ => 1,
        };
        all.push(
            keys(epoch, role, true)
                .into_iter()
                .take(count)
                .enumerate()
                .map(|(j, key)| {
                    let mut sig = vec![0; 4627];
                    assert_eq!(key.sign(&data, &mut sig).unwrap(), sig.len());
                    (j, STANDARD.encode(sig))
                })
                .collect(),
        );
    }
    all
}

fn encode(rows: &Lists) -> Vec<u8> {
    rows.iter()
        .flat_map(|r| {
            let mut row = canonical(r).unwrap();
            row.push(b'\n');
            row
        })
        .collect()
}

struct Setup {
    input: Value,
    retirement: Value,
    mandate: String,
    old: [String; 3],
    bin: Temp,
    dir: Temp,
    pins: Vec<OsString>,
}
impl Setup {
    fn new(label: &str) -> Self {
        let (input, old) = fixture_data();
        let bin = Temp::new(&format!("{label}-images"));
        let (_, image) = images(&bin);
        let dir = Temp::new(label);
        let retirement = succession_tests::trust();
        let mandate = succession_tests::authority(&old, &retirement, &input, &image);
        let mut case = Self { input, old, bin, dir, pins: vec![], retirement, mandate };
        let view = case.plan().unwrap();
        assert_eq!(view["candidate"][4], image);
        assert_eq!(view["candidate"][5], pin(&view["statement"]));
        assert_eq!(view["local_write"], false);
        assert_eq!(view["authority"], json!([]));
        case.pins = view["candidate"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().into()).collect();
        case
    }
    fn prefix(&self) -> String {
        format!("{}\n{}\n", self.retirement, self.input)
    }
    fn plan(&self) -> Result<Value> {
        let input = self.prefix();
        let mut out = vec![];
        let args = ["plan".into(), self.bin.0.clone().into_os_string()];
        let result = handover::frames(
            &mut input.as_bytes(),
            &mut out,
            &args,
            Some(&self.mandate),
            |_| Ok(Origin(self.old.clone())),
            |_| unreachable!(),
        );
        assert!(out.is_empty());
        Ok(serde_json::from_str(&result?).unwrap())
    }
    fn run(&self, op: &str, age: u64, reply: impl FnOnce(Value) -> Vec<u8>) -> Result<Value> {
        let mut args = vec![op.into(), self.bin.0.clone().into_os_string(), self.dir.0.clone().into_os_string()];
        args.extend_from_slice(&self.pins);
        let prompt = RefCell::new(vec![]);
        let data = self.prefix();
        let rest = Response { fill: RefCell::new(Some(reply)), prompt: &prompt, bytes: Cursor::default() };
        let mut input = BufReader::new(data.as_bytes().chain(rest));
        let s = handover::frames(
            &mut input,
            Prompt(&prompt),
            &args,
            Some(&self.mandate),
            |_| Ok(Origin(self.old.clone())),
            |_| Ok((floor::observe::now().unwrap(), age)),
        )?;
        Ok(serde_json::from_str(&s).unwrap())
    }
    fn path(&self) -> PathBuf {
        self.dir.0.join("wtn.pq-handover.1")
    }
}

#[test]
fn handover_binds_six_appointments_two_holders_original_roster_and_all_pins() {
    let mut s = Setup::new("mandates");
    for i in 0..6 {
        let saved = std::mem::replace(&mut s.pins[i], digest(&[i as u8]).into());
        assert_eq!(s.run("stage", 0, |_| panic!()), Err("pq_handover_pins"));
        s.pins[i] = saved;
    }
    s.old.swap(0, 1);
    assert_eq!(s.run("stage", 0, |_| panic!()), Err("pq_succession_pin"));
    s.old.swap(0, 1);
    let good = s.input.clone();
    for i in 0..13 {
        match i {
            0 => s.input["first_appointments"][0] = json!("prepare"),
            1 => s.input["incoming"][3]["algorithm"] = json!("ML-DSA-65"),
            2 => s.input["holders"][0] = good["holders"][1].clone(),
            3 => s.input["incoming"][5]["keys"] = good["latest"]["keys"].clone(),
            4 => s.input["approvals"][1] = good["approvals"][0].clone(),
            5 => s.input["approvals"][1]["keys"] = good["holders"][0]["keys"].clone(),
            6 => s.input["latest"]["threshold"] = json!(2),
            7 => s.input["latest"]["keys"] = good["incoming"][0]["keys"].clone(),
            8 => s.input["incoming"][6]["threshold"] = json!(1),
            9 => s.input["mint"] = json!(1),
            10 => s.input["holders"][0]["end"] = json!(2),
            11 => s.input["approvals"][0]["purpose"] = json!("transfer"),
            _ => s.input["incoming"][0]["threshold"] = json!(u64::MAX),
        }
        assert!(s.plan().is_err(), "{i}");
        s.input = good.clone();
    }
    assert!(fs::read_dir(&s.dir.0).unwrap().next().is_none());
}

#[test]
fn handover_requires_every_proof_fresh_external_time_and_unchanged_images() {
    let s = Setup::new("external");
    let mut archived = vec![];
    for i in 0..23 {
        let r = s.run("stage", if i == 19 { 90 } else { 0 }, |q| {
            if archived.is_empty() {
                archived = response(&q, None)
            }
            let mut lists = if i == 0 { archived.clone() } else { response(&q, Some(&archived)) };
            match i {
                0..=15 => lists[i].clear(),
                16 => lists[15] = archived[15].clone(),
                17 => lists[0][1] = lists[0][0].clone(),
                18 => lists.swap(2, 3),
                19 => {}
                20 => return [encode(&lists), vec![0]].concat(),
                21 => lists[10].truncate(3),
                _ => fs::write(s.bin.0.join("other"), []).unwrap(),
            }
            encode(&lists)
        });
        assert!(r.is_err(), "{i}");
        assert!(fs::read_dir(&s.dir.0).unwrap().next().is_none());
    }
}

#[test]
fn competing_handover_lost_reply_recovers_only_by_exact_fresh_read() {
    let s = Setup::new("handover-race");
    assert_eq!(s.run("read", 0, |_| panic!()), Err("pq_floor_missing"));
    let gate = Barrier::new(2);
    let attempt = || {
        let mut proofs = vec![];
        let r = s.run("stage", 1, |q| {
            gate.wait();
            proofs = response(&q, None);
            encode(&proofs)
        });
        (r, proofs)
    };
    let [(a, pa), (b, pb)] = std::thread::scope(|scope| {
        let t = scope.spawn(attempt);
        [attempt(), t.join().unwrap()]
    });
    let (ok, saved, refused) = match a {
        Ok(v) => (v, pa, b),
        Err(e) => (b.unwrap(), pb, Err(e)),
    };
    assert_eq!(refused, Err("pq_floor_exists"));
    assert_eq!(ok["local_write"], true);
    assert_eq!(ok["next"], "read");
    assert_eq!(s.run("stage", 0, |_| panic!()), Err("pq_floor_exists"));
    assert_eq!(s.run("read", 0, |_| encode(&saved)), Err("pq_signature"));
    let original = fs::read(s.path()).unwrap();
    assert_eq!(digest(&original), ok["candidate"][5]);
    assert!(original.len() < 4096);
    let r = s.run("read", 0, |q| encode(&response(&q, Some(&saved)))).unwrap();
    assert_eq!(r["signature_counts"], json!([3, 1, 1, 1, 3, 3, 1, 1, 1, 3, 4, 1, 1, 1, 1, 3]));
    for report in [r, ok] {
        for k in ["activation", "ready", "sign", "chain_write", "install", "approved", "retry"] {
            assert_eq!(report[k], false)
        }
        for k in ["issuer_authorized", "external_pins_authenticated", "current", "runtime"] {
            assert!(report[k].is_null())
        }
        assert_eq!(report["authority"], json!([]));
        assert_eq!(report["height"], 1);
        assert_eq!(report["head"], crate::HEAD);
        assert_eq!(report["issued_period"], 0);
        assert_eq!(report["issued"], crate::TOTAL);
        assert_eq!(report["mint"], 0);
        assert_eq!(report["balance_delta"], 0);
    }
    assert_eq!(fs::read(s.path()).unwrap(), original);
    let fresh = Case::new(current(1), crate::HEAD);
    assert_eq!(fresh.call("init", &s.dir), Err("pq_floor_conflict"));
    assert!(!s.dir.file().exists());
    fs::write(s.path(), b"other").unwrap();
    assert_eq!(s.run("read", 0, |_| panic!()), Err("pq_floor_mismatch"));
    fs::remove_file(s.path()).unwrap();
    fresh.call("init", &s.dir).unwrap();
    assert_eq!(s.run("stage", 0, |_| panic!()), Err("pq_floor_conflict"));
}
