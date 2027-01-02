use aws_lc_rs::signature::{KeyPair, ML_DSA_87_SIGNING, PqdsaKeyPair};
use base64::{Engine, engine::general_purpose::STANDARD};
use lines::records::{Pins, RecordDocument, Records};
use lines::{Signer, Store, Value, json};
use sha2::Digest;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("wtn-records-{name}-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        Self(folder)
    }

    fn call(&self, argv: &[&str], input: &[u8]) -> (bool, Value) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .env_clear()
            .current_dir(&self.0)
            .env("LINES_CACHE", self.0.join("cache"))
            .env("LINES_KEYS", self.0.join("unused"))
            .env("XDG_CACHE_HOME", &self.0)
            .args(argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        if !input.is_empty() {
            child.stdin.take().unwrap().write_all(input).unwrap();
        }
        let output = child.wait_with_output().unwrap();
        (output.status.success(), serde_json::from_slice(&output.stdout).unwrap())
    }

    fn check(&self, packet: &Value, pinned: &Value, wanted: Option<&str>) -> Value {
        let trust = deals::hash(pinned["trust"].to_string().as_bytes());
        let scope = deals::hash(pinned["scope"].to_string().as_bytes());
        let (ok, receipt) = self.call(&["--records-check", &trust, &scope], packet.to_string().as_bytes());
        assert_eq!(ok, wanted.is_some(), "{receipt}");
        assert_eq!(receipt["verified"], ok);
        assert_eq!(receipt["activation"], false);
        assert_eq!(receipt["writes"], false);
        assert_eq!(receipt["payment_authorized"], false);
        assert_eq!(receipt["authority"], json!([]));
        assert!(receipt.get("records").is_none() && receipt.get("archive").is_none());
        if let Some(checked) = wanted {
            assert_eq!(receipt["checked"], checked);
            assert_eq!(receipt["evidence"], "pinned_records_only");
            for field in [
                "identity_attributed",
                "independent_buyers_verified",
                "external_settlement_verified",
                "reward_authorized",
            ] {
                assert_eq!(receipt[field], false);
            }
            assert_eq!(receipt["suite"], "kimjooyoon/lines 2 ML-DSA-87");
            assert_eq!(receipt["version"], "wtn.records.1");
            assert_eq!(receipt["domain"], packet["trust"]["domain"]);
            assert_eq!(receipt["trust_sha256"], trust);
            assert_eq!(receipt["scope_sha256"], scope);
            assert_eq!(receipt["tip"], packet["scope"]["tip"]);
            assert_eq!(receipt["archive_sha256"], deals::hash(packet["archive"].as_str().unwrap().as_bytes()));
            assert_eq!(receipt["verified_records"], packet["records"].as_array().unwrap().len());
        } else {
            assert_eq!(receipt["retry"], false);
            assert!(receipt["error"].is_string());
        }
        receipt
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn key(index: u8) -> PqdsaKeyPair {
    PqdsaKeyPair::from_seed(&ML_DSA_87_SIGNING, &[index; 32]).unwrap()
}

fn packet<D: RecordDocument>(
    archive: &str,
    names: &[(Option<&str>, &PqdsaKeyPair)],
    rows: &[(&str, &PqdsaKeyPair)],
    subject: Value,
) -> Value {
    let keys: Vec<_> =
        names.iter().map(|(name, key)| (name.map_or(Signer::Admin, Signer::Name), key.public_key().as_ref())).collect();
    let listed: Vec<_> = names.iter().map(|(name, key)| (name, STANDARD.encode(key.public_key().as_ref()))).collect();
    let pins = Pins { stream: [7; 32], archive: sha2::Sha256::digest(archive.as_bytes()).into(), keys: &keys };
    let mut state = Records::<D>::new(pins, archive).unwrap();
    let mut records = Vec::new();
    for &(line, signer) in rows {
        let message = state.message(line).unwrap();
        let mut signature = vec![0; 4627];
        signer.sign(&message, &mut signature).unwrap();
        state = state.verify(line, &signature).unwrap();
        records.push((line, STANDARD.encode(signature)));
    }
    json!({"trust":{"domain":D::DOMAIN,"keys":listed,"stream":lines::to_hex(&[7;32]),
                    "suite":Records::<D>::SUITE,"version":"wtn.records.1"},
           "scope":{"archive_sha256":deals::hash(archive.as_bytes()),"subject":subject,"tip":lines::to_hex(&state.tip())},
           "archive":archive,"records":records})
}

#[test]
fn demand_and_author_are_bound_to_current_statements() {
    let dir = Fixture::new("needs");
    let (ann, bob) = (key(1), key(2));
    let keys = [(Some("ann"), &ann), (Some("bob"), &bob)];
    let rows = [("need n by ann wants report \"by bob\"", &ann), ("product p by bob gives report cost=5", &bob)];
    let subject = json!({"demand":{"author":"ann","need":"n"}});
    let good = packet::<needs::Document>("", &keys, &rows, subject.clone());
    dir.check(&good, &good, Some("need_statement"));
    let mut changed = good.clone();
    changed["scope"]["subject"] = json!({"identity":{"author":"bob","statement":"p"}});
    assert_eq!(dir.check(&changed, &good, None)["error"], "record_pin");
    dir.check(&changed, &changed, Some("statement_author"));
    for wrong in [
        json!({"identity":{"author":"bob","statement":"n"}}),
        json!({"demand":{"author":"bob","need":"p"}}),
        json!({"demand":{"author":"ann","need":"absent"}}),
    ] {
        changed["scope"]["subject"] = wrong;
        assert_eq!(dir.check(&changed, &changed, None)["error"], "record_author");
    }
    let retracted = packet::<needs::Document>("", &keys, &[rows[0], ("retract n by ann", &ann)], subject);
    dir.check(&retracted, &retracted, None);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}

#[test]
fn unsupported_or_incomplete_packets_never_open_a_market() {
    let dir = Fixture::new("pins");
    let ann = key(1);
    let good = packet::<needs::Document>(
        "",
        &[(Some("ann"), &ann)],
        &[("need n by ann wants report", &ann)],
        json!({"demand":{"author":"ann","need":"n"}}),
    );
    for (pointer, wrong) in [
        ("/trust/version", json!("wtn.records.2")),
        ("/trust/domain", json!("kimjooyoon/deals")),
        ("/trust/suite", json!("kimjooyoon/lines 2 ML-DSA-65")),
        ("/trust/keys/0/1", json!(STANDARD.encode(key(2).public_key().as_ref()))),
        ("/trust/keys/0/0", Value::Null),
        ("/trust/stream", json!("00".repeat(32))),
        ("/scope/tip", json!("11".repeat(32))),
        ("/archive", json!("need n by ann wants report\n")),
        ("/records/0/0", json!("need n by ann wants altered")),
        ("/records/0/1", json!(STANDARD.encode([0; 3309]))),
        ("/records", json!([])),
    ] {
        let mut bad = good.clone();
        *bad.pointer_mut(pointer).unwrap() = wrong;
        dir.check(&bad, &bad, None);
        if pointer.starts_with("/trust") {
            assert_eq!(dir.check(&bad, &good, None)["error"], "record_pin");
        }
    }
    let mut extra = good.clone();
    extra["authority"] = json!(["pay"]);
    assert_eq!(dir.check(&extra, &good, None)["error"], "record_format");
    let hash = "11".repeat(32);
    for args in
        [vec!["--records-check"], vec!["--records-check", "mcp"], vec!["--records-check", &hash, &hash, "extra"]]
    {
        let (ok, v) = dir.call(&args, b"");
        assert!(!ok && v["error"] == "record_pins" && v["authority"] == json!([]));
    }
    let (ok, v) = dir.call(&["--records-check", &hash, &hash], &vec![b' '; (512 << 10) + 1]);
    assert!(!ok && v["error"] == "record_extent");
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}

fn paid() -> Value {
    json!({"paid_claim":{"amount":10,"claim":"a","content_sha256":deals::hash(b"abc"),"maker":"m","payer":"p"}})
}

#[test]
fn paid_requires_the_exact_order_parties_delivery_and_final_state() {
    let dir = Fixture::new("paid");
    let (bank, p, m) = (key(1), key(2), key(3));
    let keys = [(None, &bank), (Some("p"), &p), (Some("m"), &m)];
    let offer = format!("offer a p 10 m sha256-{}", deals::hash(b"abc"));
    let rows = [("deposit p 100", &bank), (offer.as_str(), &p), ("prove a m 616263", &m)];
    let good = packet::<deals::Ledger>("", &keys, &rows, paid());
    let receipt = dir.check(&good, &good, Some("paid_claim"));
    assert!(receipt.get("content").is_none() && receipt.get("text").is_none());
    for (field, bad) in [
        ("amount", json!(11)),
        ("payer", json!("m")),
        ("maker", json!("p")),
        ("claim", json!("b")),
        ("content_sha256", json!(deals::hash(b"abd"))),
    ] {
        let mut changed = good.clone();
        changed["scope"]["subject"]["paid_claim"][field] = bad;
        assert_eq!(dir.check(&changed, &changed, None)["error"], "record_claim");
    }
    let pending = packet::<deals::Ledger>("", &keys, &rows[..2], paid());
    dir.check(&pending, &pending, None);
    let free = packet::<deals::Ledger>("", &keys, &[("grant p 100", &bank), rows[1], rows[2]], paid());
    assert_eq!(dir.check(&free, &free, None)["error"], "record_claim");
    let direct = packet::<deals::Ledger>(
        "",
        &keys,
        &[rows[0], ("deposit m 100", &bank), ("offer a p 10 m", &p), ("claim a m 616263", &m), ("accept a p", &p)],
        paid(),
    );
    dir.check(&direct, &direct, Some("paid_claim"));
    let mut another = paid();
    another["paid_claim"]["claim"] = json!("b");
    let offer_b = format!("offer b p 10 m sha256-{}", deals::hash(b"abc"));
    let reused =
        packet::<deals::Ledger>("", &keys, &[rows[0], rows[1], rows[2], (&offer_b, &p), ("reuse b m a", &m)], another);
    assert_eq!(dir.check(&reused, &reused, None)["error"], "record_claim");
    let mut cut = good.clone();
    cut["records"].as_array_mut().unwrap().pop();
    assert_eq!(dir.check(&cut, &cut, None)["error"], "record_tip");
    let mut swapped = good.clone();
    swapped["records"].as_array_mut().unwrap().swap(1, 2);
    dir.check(&swapped, &swapped, None);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}

#[test]
fn signed_books_are_read_only_and_old_authors_and_payments_are_not_reissued() {
    let dir = Fixture::new("archive");
    let needs_file = dir.0.join("market.needs");
    let deals_file = dir.0.join("market.deals");
    let mut needs =
        Store::<needs::Document>::with_fixture_keys(needs_file.to_str().unwrap(), dir.0.join("needs-fixture"));
    needs.key("ann").unwrap();
    needs.add("need old by ann wants report").unwrap();
    let mut ledger =
        Store::<deals::Ledger>::with_fixture_keys(deals_file.to_str().unwrap(), dir.0.join("deals-fixture"));
    for name in ["bank", "p", "m"] {
        let (registration, present) = ledger.key(name).unwrap();
        if !present {
            ledger.add(&registration).unwrap();
        }
    }
    ledger.add(&format!("deposit p 100\noffer a p 10 m sha256-{}\nprove a m 616263", deals::hash(b"abc"))).unwrap();
    drop((needs, ledger));
    let before = || [fs::read_to_string(&needs_file).unwrap(), fs::read_to_string(&deals_file).unwrap()];
    let books = before();
    let (ok, found) = dir.call(&["market.needs", "find", "report"], b"");
    assert!(ok && found["found"][0]["name"] == "old" && found["found"][0]["by"] == "ann", "{found}");
    let (ok, claim) = dir.call(&[".", "snapshot", "-"], b"claim a\n");
    assert!(ok && claim["phase"] == "paid" && claim["payer"] == "p" && claim["by"] == "m", "{claim}");
    for args in [
        [".", "key", "other"],
        ["market.needs", "key", "other"],
        [".", "add", "claim a m 616263"],
        [".", "add", "need extra by ann wants report"],
        ["market.needs", "add", "need another by ann wants report"],
    ] {
        let (ok, answer) = dir.call(&args, b"");
        assert!(!ok && answer.to_string().contains("pqc_activation_required"), "{args:?} {answer}");
        assert_eq!(before(), books);
    }
    let (ann, bank) = (key(1), key(2));
    let mut overlay = packet::<needs::Document>(
        &books[0],
        &[(Some("ann"), &ann)],
        &[("need new by ann wants report", &ann)],
        json!({"demand":{"author":"ann","need":"new"}}),
    );
    dir.check(&overlay, &overlay, Some("need_statement"));
    let replay = |w: &Value, books: &[String; 2]| {
        let trust = deals::hash(w["trust"].to_string().as_bytes());
        let scope = deals::hash(w["scope"].to_string().as_bytes());
        wtn::records::detached(w.to_string().as_bytes(), &trust, &scope, books)
    };
    assert_eq!(replay(&overlay, &books), Err("record_embedded_archive"));
    let mut detached = overlay.clone();
    detached["archive"] = json!("");
    let (proof, line) = replay(&detached, &books).unwrap();
    assert_eq!(proof, dir.check(&overlay, &overlay, Some("need_statement")));
    assert_eq!(line.as_deref(), Some("need new by ann wants report\n"));
    let mut other = books.clone();
    other.swap(0, 1);
    assert_eq!(replay(&detached, &other), Err("record_archive"));
    let (p, m) = (key(3), key(4));
    let mut next = paid();
    next["paid_claim"]["claim"] = json!("b");
    let offer = format!("offer b p 10 m sha256-{}", deals::hash(b"abc"));
    let mut settled = packet::<deals::Ledger>(
        &books[1],
        &[(Some("p"), &p), (Some("m"), &m)],
        &[(offer.as_str(), &p), ("prove b m 616263", &m)],
        next,
    );
    let expected = dir.check(&settled, &settled, Some("paid_claim"));
    settled["archive"] = json!("");
    assert_eq!(replay(&settled, &books), Ok((expected, None)));
    assert_eq!(replay(&settled, &other), Err("record_archive"));
    settled["scope"]["tip"] = json!("ab".repeat(32));
    assert_eq!(replay(&settled, &books), Err("record_tip"));
    settled["trust"]["suite"] = json!("kimjooyoon/lines 2 ML-DSA-65");
    assert_eq!(replay(&settled, &books), Err("record_policy"));
    overlay["scope"]["subject"] = json!({"identity":{"author":"ann","statement":"old"}});
    assert_eq!(dir.check(&overlay, &overlay, None)["error"], "record_author");
    overlay["scope"]["subject"] = json!({"demand":{"author":"ann","need":"new"}});
    overlay["archive"] = json!(books[0].replace('\n', "\r\n"));
    assert_eq!(dir.check(&overlay, &overlay, None)["error"], "record_input");
    let inherited = packet::<deals::Ledger>(&books[1], &[(None, &bank)], &[("day", &bank)], paid());
    assert_eq!(dir.check(&inherited, &inherited, None)["error"], "record_claim");
    assert_eq!(before(), books);
    assert!(!dir.0.join("unused").exists());
}
