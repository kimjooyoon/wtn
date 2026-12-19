//! Local experiment. No external programs, existing markets, network or real assets.
use deals::{Ledger, Place};
use lines::{Store, json};
use needs::Document;
use std::{fs, os::unix::fs::DirBuilderExt, path::PathBuf};

type Result<T> = std::result::Result<T, String>;

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Two built-in candidates make the check reproducible without executing an untrusted submission.
#[derive(Clone, Copy)]
enum Candidate {
    Rounded,
    Broken,
}

impl Candidate {
    fn fee(self, n: u64) -> u64 {
        match self {
            Self::Broken if n == 9973 => 0,
            _ => n.div_ceil(20),
        }
    }

    fn witness(self) -> Option<String> {
        (2..=10000).find_map(|n| {
            let (old, new) = (deals::fee(n), self.fee(n));
            (old != new).then(|| deals::hash(format!("fee {n} {old} {new}").as_bytes()))
        })
    }
}

struct Round {
    candidate: Candidate,
    root: Sandbox,
    funds: Store<Ledger>,
    evidence: Store<Document>,
    id: String,
    closes: u64,
}

impl Round {
    fn start(label: &str, candidate: Candidate) -> Result<Self> {
        let path = std::env::temp_dir().join(format!("wtn-review-{}-{label}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path).map_err(|e| e.to_string())?;
        let root = Sandbox(path);
        let mut funds =
            Store::<Ledger>::with_keys(root.0.join("market.deals").to_str().unwrap(), root.0.join("pool")).with_sync();
        let mut evidence =
            Store::<Document>::with_keys(root.0.join("market.needs").to_str().unwrap(), root.0.join("pool"));
        funds.key("pool")?;
        evidence.key("pool")?;
        let variant = match candidate {
            Candidate::Rounded => "rounded",
            Candidate::Broken => "broken",
        };
        let mut r = Self {
            candidate,
            root,
            funds,
            evidence,
            id: deals::hash(format!("demo-v1 {label} baseline-v1 {variant} suite-v1").as_bytes()),
            closes: 0,
        };
        for who in ["maker", "alice", "bob", "finder"] {
            let (key, _) = r.writer(who).key(who)?;
            r.evidence.add(&key)?;
            r.funds.add(&key)?;
        }
        r.funds.add("deposit pool 1000")?;
        r.evidence.add(&format!("goal job by pool \"{}\"", r.id))?;
        r.writer("maker").add(&format!("product patch by maker about job gives fix \"{}\"", r.id))?;
        r.closes = r.funds.read()?.day + 7;
        Ok(r)
    }

    fn writer(&self, who: &str) -> Store<Document> {
        Store::with_keys(self.root.0.join("market.needs").to_str().unwrap(), self.root.0.join(who))
    }

    fn attest(&self, who: &str, name: &str, report: &str) -> Result<()> {
        self.writer(who)
            .add(&format!("evidence {name} by {who} about patch level=executed \"{} {report}\"", self.id))?;
        Ok(())
    }

    fn close(&mut self) -> Result<()> {
        self.funds.add(&"day\n".repeat(7))?;
        Ok(())
    }

    fn decide(&mut self) -> Result<String> {
        let receipt = format!("review-{}", self.id);
        let ledger = self.funds.read()?;
        if ledger.has(&receipt) {
            return Err("already settled".into());
        }
        if ledger.day < self.closes {
            return Err("review window open".into());
        }
        let doc = self.evidence.read()?;
        let read = |name: &str, who: &str| {
            doc.get(name, |s, _| {
                if s.by != who || s.retracted || s.kind != "evidence" || s.level < 4 || s.about != ["patch"] {
                    return None;
                }
                s.text.strip_prefix(&self.id)?.strip_prefix(' ').map(str::to_owned)
            })
            .flatten()
            .ok_or_else(|| format!("missing or invalid attestation by {who}"))
        };
        if doc.get("patch", |s, _| s.by == "maker" && !s.retracted && s.text == self.id) != Some(true) {
            return Err("invalid patch".into());
        }
        let a = read("first", "alice")?;
        let b = read("second", "bob")?;
        let challenged = doc.get("challenge", |_, _| ()).is_some();
        // A dissent or a new challenge holds the round until independent reproduction.
        let mut pays = vec![("alice", 100), ("bob", 100)];
        let replay = self.candidate.witness();
        let outcome = if challenged {
            let witness = read("challenge", "finder")?;
            if replay.as_deref() != Some(&witness) || a != format!("reproduced {witness}") || a != b {
                return Err("unresolved challenge".into());
            }
            pays.push(("finder", 200));
            "refuted"
        } else {
            // Measured by independent runners in a real deployment. Fixtures here use synthetic units.
            let left = passes(&a)?;
            let right = passes(&b)?;
            if replay.is_some() && (left || right) {
                return Err("replay contradicts review".into());
            }
            if left != right {
                return Err("disagreement".into());
            }
            if left {
                pays.push(("maker", 800));
                "accepted"
            } else {
                "declined"
            }
        };
        let batch = pays
            .iter()
            .enumerate()
            .map(|(i, (who, n))| {
                let name = if i == 0 { receipt.clone() } else { format!("{receipt}-{i}") };
                format!("pay pool {who} {n} {name}")
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.funds
            .add_if(&batch, |current| if current.has(&receipt) { Err("already settled".into()) } else { Ok(()) })?;
        Ok(outcome.into())
    }
}

// Correctness, integrity and safety must all pass. Each cost is relative to a pinned baseline of 100.
fn passes(report: &str) -> Result<bool> {
    let words = report.split_whitespace().collect::<Vec<_>>();
    let [checks, tail @ ..] = words.as_slice() else { return Err("missing checks".into()) };
    if tail.len() != 5 || !matches!(*checks, "pass" | "fail") {
        return Err("incomplete report".into());
    }
    let costs = tail
        .iter()
        .map(|v| v.parse::<u64>().map_err(|_| "invalid metric"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(*checks == "pass" && costs.iter().all(|n| (1..=100).contains(n)) && costs.iter().any(|n| *n < 100))
}

fn run() -> Result<()> {
    for label in ["accepted", "declined", "refuted"] {
        let candidate = if label == "refuted" { Candidate::Broken } else { Candidate::Rounded };
        let mut r = Round::start(label, candidate)?;
        let witness = deals::hash(format!("fee 9973 {} 0", deals::fee(9973)).as_bytes());
        let report = match label {
            "accepted" => "pass 80 90 100 100 100".into(),
            "declined" => "pass 1 101 100 100 100".into(),
            _ => {
                r.attest("finder", "challenge", &witness)?;
                format!("reproduced {witness}")
            }
        };
        r.attest("alice", "first", &report)?;
        r.attest("bob", "second", &report)?;
        assert_eq!(r.decide().unwrap_err(), "review window open");
        r.close()?;
        assert_eq!(r.decide()?, label);
        for _ in 0..1000 {
            assert_eq!(r.decide().unwrap_err(), "already settled");
        }
        let ledger = r.funds.read()?;
        let balance = |who: &str| ledger.purse(&Place::Person(who.into())).sum();
        let totals =
            [balance("pool"), balance("maker"), balance("alice"), balance("bob"), balance("finder"), ledger.fees.sum()];
        assert_eq!(
            totals,
            match label {
                "accepted" => [0, 760, 95, 95, 0, 50],
                "declined" => [800, 0, 95, 95, 0, 10],
                _ => [600, 0, 95, 95, 190, 20],
            }
        );
        println!(
            "{}",
            json!({"decision":label,"pool":totals[0],"maker":totals[1],"reviewers":[totals[2],totals[3]],"finder":totals[4],"fees":totals[5],"replays_refused":1000})
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    run()
}

#[test]
fn payouts_conserve_and_reject_replays() {
    run().unwrap()
}

#[test]
fn forged_incomplete_and_conflicting_reviews_do_not_pay() {
    for (case, author, second) in [
        ("self", "maker", "pass 90 100 100 100 100"),
        ("missing", "bob", "pass 90"),
        ("split", "bob", "fail 90 100 100 100 100"),
        ("unresolved", "bob", "pass 90 100 100 100 100"),
    ] {
        let mut r = Round::start(case, Candidate::Rounded).unwrap();
        r.attest("alice", "first", "pass 90 100 100 100 100").unwrap();
        r.attest(author, "second", second).unwrap();
        if case == "unresolved" {
            r.attest("finder", "challenge", &deals::hash(b"case")).unwrap();
        }
        r.close().unwrap();
        assert!(r.decide().is_err());
        assert_eq!(r.funds.read().unwrap().purse(&Place::Person("pool".into())).sum(), 1000);
    }
}

#[test]
fn two_positive_reviews_cannot_override_a_reproduced_regression() {
    let mut r = Round::start("collusion", Candidate::Broken).unwrap();
    r.attest("alice", "first", "pass 1 1 1 1 1").unwrap();
    r.attest("bob", "second", "pass 1 1 1 1 1").unwrap();
    r.close().unwrap();
    assert_eq!(r.decide().unwrap_err(), "replay contradicts review");
    assert_eq!(r.funds.read().unwrap().purse(&Place::Person("pool".into())).sum(), 1000);
}

#[test]
fn a_fabricated_witness_cannot_collect_even_with_two_confirmations() {
    let mut r = Round::start("fabrication", Candidate::Rounded).unwrap();
    let fake = deals::hash(b"not a real difference");
    r.attest("finder", "challenge", &fake).unwrap();
    for (who, name) in [("alice", "first"), ("bob", "second")] {
        r.attest(who, name, &format!("reproduced {fake}")).unwrap();
    }
    r.close().unwrap();
    assert_eq!(r.decide().unwrap_err(), "unresolved challenge");
    assert_eq!(r.funds.read().unwrap().purse(&Place::Person("pool".into())).sum(), 1000);
}
