use super::*;
use floor::{Certificate, Checkpoint, run};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::PathBuf;
use std::sync::Barrier;

#[path = "observe_tests.rs"]
mod observe_tests;

const ID: &str = "wtn.native.pq-floor.1";

fn current(epoch: u8) -> Evidence {
    let mut e = fixture(epoch);
    e.retiring = cohort(epoch, true);
    e.incoming = cohort(epoch + 1, true);
    sign(&mut e, epoch, epoch + 1);
    e
}

#[test]
fn historical_records_and_mixed_transitions_are_read_only() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = Temp::new("historical");
    let a = Case::new(fixture(1), crate::HEAD);
    let b = Case::new(fixture(2), &a.latest());
    assert_eq!(a.call("init", &tmp), Err("pq_floor_suite"));
    assert!(!tmp.file().exists());
    let original = canonical(&a.cert.checkpoint).unwrap();
    fs::write(tmp.file(), &original).unwrap();
    fs::set_permissions(tmp.file(), fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(a.call("read", &tmp), Err("pq_floor_file"));
    fs::set_permissions(tmp.file(), fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(a.call("read", &tmp).unwrap()["local_write"], false);
    assert_eq!(b.call("advance", &tmp), Err("pq_floor_suite"));
    assert_eq!(fs::read(tmp.file()).unwrap(), original);
    let mut e = fixture(2);
    e.incoming = cohort(3, true);
    sign(&mut e, 2, 3);
    let migrated = Case::new(e, &a.latest());
    assert_eq!(migrated.call("advance", &tmp), Err("pq_floor_suite"));
    assert_eq!(fs::read(tmp.file()).unwrap(), original);
    assert_eq!(a.call("read", &tmp).unwrap()["local_write"], false);
}

struct Temp(PathBuf);
impl Temp {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wtn-pq-{label}-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
    fn file(&self) -> PathBuf {
        self.0.join("wtn.pq-floor.1")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Case {
    cert: Certificate,
    bytes: Vec<u8>,
}
impl Case {
    fn archived(&self, dir: &Temp) {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        assert_eq!(self.call("init", dir), Err("pq_floor_suite"));
        let mut f = fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(dir.file()).unwrap();
        f.write_all(&canonical(&self.cert.checkpoint).unwrap()).unwrap();
        assert_eq!(self.call("read", dir).unwrap()["local_write"], false);
    }
    fn new(e: Evidence, prev: &str) -> Self {
        let artifact = binary(e.prior.height as u8 + 1);
        Self::with_artifact(e, prev, &artifact)
    }
    fn with_artifact(e: Evidence, prev: &str, artifact: &[u8]) -> Self {
        let epoch = e.prior.height as u8 + 1;
        let bytes = wire(&e, artifact);
        let packet = e.incoming.into_iter().nth(5).unwrap();
        let c = Checkpoint {
            version: ID.into(),
            previous_checkpoint_sha256: prev.into(),
            previous_sha256: pin(&e.prior),
            parent: e.prior.head,
            plan_sha256: pin(&e.plan),
            state: e.plan.next,
        };
        let mut case = Self { cert: Certificate { checkpoint: c, proof: packet }, bytes };
        case.sign(epoch);
        case
    }
    fn sign(&mut self, epoch: u8) {
        let latest = pin(&self.cert.checkpoint);
        let p = &mut self.cert.proof;
        p.scope.subject_sha256 = latest;
        let msg = canonical(&(ID, CHAIN, GENESIS, POLICY, pin(&p.trust), &p.scope)).unwrap();
        let strong = p.trust.algorithm == suite::DSA;
        let size = if strong { 4627 } else { SIGNATURE };
        p.signatures = keys(epoch, Purpose::Checkpoint, strong)
            .iter()
            .take(p.trust.threshold)
            .enumerate()
            .map(|(i, key)| {
                let mut signature = vec![0; size];
                assert_eq!(key.sign(&msg, &mut signature).unwrap(), size);
                (i, STANDARD.encode(signature))
            })
            .collect();
    }
    fn latest(&self) -> String {
        pin(&self.cert.checkpoint)
    }
    fn trust(&self) -> String {
        pin(&self.cert.proof.trust)
    }
    fn frame(&self, mode: &str) -> Vec<u8> {
        let mut bytes = canonical(&self.cert).unwrap();
        bytes.push(b'\n');
        if mode != "read" {
            bytes.extend_from_slice(&self.bytes);
        }
        bytes
    }
    fn call(&self, mode: &str, tmp: &Temp) -> Result<Value> {
        let reply = run(self.frame(mode).as_slice(), mode.as_ref(), &tmp.0, &self.trust(), &self.latest())?;
        let v: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(v["authority"], json!([]));
        for key in ["activation", "sign", "install", "retry"] {
            assert_eq!(v[key], false)
        }
        for key in ["current", "independent_control", "settlement"] {
            assert!(v[key].is_null())
        }
        assert_eq!(v["local_write"], mode != "read");
        assert_eq!(v["artifact_checked"], mode != "read");
        assert_eq!(v["checkpoint_sha256"], self.latest());
        Ok(v)
    }
}

#[test]
fn floor_rule_requires_all_links_and_successors_before_mutation() {
    use floor::rule::{Check, Predecessor, compare};
    assert_eq!(compare(Check::Init(false)), Ok(()));
    assert_eq!(compare(Check::Init(true)), Err("pq_floor_exists"));
    assert_eq!(compare(Check::Read(None)), Err("pq_floor_missing"));
    assert_eq!(compare(Check::Read(Some(true))), Ok(()));
    assert_eq!(compare(Check::Read(Some(false))), Err("pq_floor_mismatch"));
    assert_eq!(compare(Check::Advance(None)), Err("pq_floor_missing"));
    for mask in 0..8 {
        for (counters, next) in [
            ([2, 0, 3, 1], true),
            ([2, 8, 2, 9], false),
            ([2, 3, 4, 4], false),
            ([2, 4, 3, 4], false),
            ([u64::MAX, 4, 0, 5], false),
            ([3, u64::MAX, 4, 0], false),
        ] {
            let link = Predecessor { checkpoint: mask & 1 != 0, state: mask & 2 != 0, parent: mask & 4 != 0, counters };
            let expected = if mask == 7 && next { Ok(()) } else { Err("pq_floor_conflict") };
            assert_eq!(compare(Check::Advance(Some(link))), expected);
        }
    }
}

#[test]
fn restored_files_need_the_independent_latest_pin() {
    let tmp = Temp::new("restore");
    let a = Case::new(current(1), crate::HEAD);
    let b = Case::new(current(2), &a.latest());
    assert_eq!(a.call("read", &tmp), Err("pq_floor_missing"));
    assert_eq!(b.call("advance", &tmp), Err("pq_floor_missing"));
    assert!(!tmp.file().exists());
    assert_eq!(a.call("init", &tmp).unwrap()["height"], 2);
    let saved = fs::read(tmp.file()).unwrap();
    assert_eq!(a.call("init", &tmp), Err("pq_floor_exists"));
    let earlier = a.call("read", &tmp).unwrap();
    assert_eq!(earlier["height"], 2);
    assert_eq!(b.call("advance", &tmp).unwrap()["height"], 3);
    assert_eq!(b.call("advance", &tmp), Err("pq_floor_conflict"));
    assert_eq!(a.call("read", &tmp), Err("pq_floor_mismatch"));
    assert_eq!(b.call("read", &tmp).unwrap()["height"], 3);
    fs::write(tmp.file(), &saved).unwrap();
    assert_eq!(b.call("read", &tmp), Err("pq_floor_mismatch"));
    assert_eq!(run(a.frame("read").as_slice(), "read".as_ref(), &tmp.0, &a.trust(), &b.latest()), Err("pq_latest_pin"));
    assert_eq!(a.call("read", &tmp).unwrap(), earlier);
    assert_eq!(fs::read(tmp.file()).unwrap(), saved);
}

#[test]
fn competing_plans_cannot_replace_the_winner() {
    let tmp = Temp::new("race");
    let a = Case::new(current(1), crate::HEAD);
    let b = Case::new(current(2), &a.latest());
    let mut alt = current(2);
    alt.plan.next.head = digest(b"other");
    sign(&mut alt, 2, 3);
    let c = Case::new(alt, &a.latest());
    a.call("init", &tmp).unwrap();
    let barrier = Barrier::new(2);
    let results = std::thread::scope(|s| {
        let handles = [&b, &c].map(|case| {
            let (tmp, barrier) = (&tmp, &barrier);
            s.spawn(move || {
                barrier.wait();
                case.call("advance", tmp)
            })
        });
        handles.map(|t| t.join().unwrap())
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(results.iter().filter(|r| **r == Err("pq_floor_conflict")).count(), 1);
    let winner = results.into_iter().find_map(Result::ok).unwrap();
    for case in [&b, &c] {
        assert_eq!(case.call("read", &tmp).is_ok(), winner["checkpoint_sha256"] == case.latest());
    }
    assert_eq!(fs::read_dir(&tmp.0).unwrap().count(), 1);
}

#[test]
fn approval_scope_and_artifact_fail_before_persistence() {
    let tmp = Temp::new("cert");
    let mut a = Case::new(current(1), crate::HEAD);
    let raw = a.frame("read");
    let check = |input: &[u8], key: &str, pin: &str| run(input, "read".as_ref(), &tmp.0, key, pin);
    assert_eq!(check(&raw, "", &a.latest()), Err("pq_pins"));
    assert_eq!(check(&raw, &a.trust(), ""), Err("pq_pins"));
    assert_eq!(check(&raw, &a.latest(), &a.latest()), Err("pq_trust"));
    assert_eq!(check(&a.frame("init"), &a.trust(), &a.latest()), Err("pq_extent"));
    *a.bytes.last_mut().unwrap() ^= 1;
    assert_eq!(a.call("init", &tmp), Err("pq_artifact_digest"));
    *a.bytes.last_mut().unwrap() ^= 1;
    a.cert.proof.signatures[1] = a.cert.proof.signatures[0].clone();
    assert_eq!(a.call("init", &tmp), Err("pq_duplicate"));
    a.cert.proof.signatures.pop();
    assert_eq!(a.call("init", &tmp), Err("pq_quorum"));
    a.sign(2);
    a.cert.proof.scope.purpose = Purpose::Receipt;
    assert_eq!(a.call("init", &tmp), Err("pq_scope"));
    a.cert.proof.scope.purpose = Purpose::Checkpoint;
    a.cert.checkpoint.state.head = digest(b"wrong head");
    assert_eq!(a.call("init", &tmp), Err("pq_scope"));
    a.sign(2);
    assert_eq!(a.call("init", &tmp), Err("pq_floor_scope"));
    a.cert.proof.trust.threshold = 2;
    a.cert.checkpoint.state.trust[5] = a.trust();
    a.sign(2);
    assert_eq!(a.call("read", &tmp), Err("pq_quorum"));
    assert_eq!(fs::read_dir(&tmp.0).unwrap().count(), 0);
}

#[test]
fn staged_bytes_are_never_observed_and_updates_need_the_exact_previous_checkpoint() {
    let tmp = Temp::new("stage");
    let a = Case::new(current(1), crate::HEAD);
    let b = Case::new(current(2), &a.latest());
    let wrong = Case::new(current(2), &digest(b"other checkpoint"));
    a.call("init", &tmp).unwrap();
    let original = fs::read(tmp.file()).unwrap();
    assert_eq!(wrong.call("advance", &tmp), Err("pq_floor_conflict"));
    let staged = tmp.0.join(format!(".wtn.pq-floor.1.{}", std::process::id()));
    fs::write(&staged, canonical(&b.cert.checkpoint).unwrap()).unwrap();
    assert_eq!(b.call("read", &tmp), Err("pq_floor_mismatch"));
    assert_eq!(b.call("advance", &tmp), Err("pq_floor_io"));
    assert_eq!(fs::read(tmp.file()).unwrap(), original);
    fs::remove_file(staged).unwrap();
    assert_eq!(b.call("advance", &tmp).unwrap()["height"], 3);
    let mut other = Case::new(current(3), &b.latest());
    other.cert.checkpoint.state.chain = "different".into();
    other.sign(4);
    assert_eq!(other.call("advance", &tmp), Err("pq_identity"));
    assert_eq!(b.call("read", &tmp).unwrap()["height"], 3);
}

#[test]
fn corrupt_and_linked_records_never_reset_the_floor() {
    let tmp = Temp::new("file");
    let a = Case::new(current(1), crate::HEAD);
    let b = Case::new(current(2), &a.latest());
    let other = tmp.0.join("separate");
    a.call("init", &tmp).unwrap();
    let old = fs::read(tmp.file()).unwrap();
    fs::write(tmp.file(), &old[..old.len() - 1]).unwrap();
    assert_eq!(b.call("advance", &tmp), Err("pq_floor_file"));
    fs::write(tmp.file(), &old).unwrap();
    fs::hard_link(tmp.file(), &other).unwrap();
    assert_eq!(a.call("read", &tmp), Err("pq_floor_file"));
    fs::remove_file(tmp.file()).unwrap();
    symlink(&other, tmp.file()).unwrap();
    assert_eq!(b.call("advance", &tmp), Err("pq_floor_io"));
    assert_eq!(fs::read(other).unwrap(), old);
}
