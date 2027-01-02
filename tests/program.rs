use std::path::{Path, PathBuf};
use std::process::Command;

use lines::{Value, json};

fn call(folder: &Path, program: &str, words: &[&str]) -> (bool, Value) {
    let mut call = Command::new(program);
    call.current_dir(folder).env("LINES_CACHE", folder.join("cache")).env("LINES_KEYS", folder.join("keys"));
    let done = call.args(words).stdin(std::process::Stdio::null()).output().unwrap();
    let said = String::from_utf8([done.stdout, done.stderr].concat()).unwrap();
    (done.status.success(), said.parse().unwrap_or_else(|_| panic!("{words:?}: {said}")))
}

#[test]
fn production_holds_new_keys_claims_credits_and_unauthorized_activation() {
    let dir = folder("pq");
    for (exe, words) in [
        (env!("CARGO_BIN_EXE_wtn"), &["m", "key", "alice"][..]),
        (env!("CARGO_BIN_EXE_wtn-credit"), &["open", "epoch", "100", "10"]),
        (env!("CARGO_BIN_EXE_wtn-credit"), &["claim", "file"]),
        (env!("CARGO_BIN_EXE_wtn-credit"), &["credit", "run"]),
    ] {
        let (ok, v) = call(&dir, exe, words);
        assert!(!ok && v.to_string().contains("pqc_activation_required"), "{v}");
        assert!(!dir.join("keys").exists());
        assert!(!dir.join("credits").exists());
    }
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq"]);
    assert!(ok);
    assert_eq!(v["algorithm"], "ML-DSA-65");
    assert_eq!(v["accepted_live_suites"], json!([]));
    assert_eq!(v["activation"], false);
    assert_eq!(v["transition"]["argv"][1], "pq-rehearse");
    assert_eq!(v["transition"]["writes"], false);
    assert_eq!(v["transition"]["operator_count"], 1);
    assert_eq!(v["transition"]["third_party_required"], false);
    assert_eq!(v["transition"]["independent_consensus"], false);
    let rekey = &v["transition"]["floor"]["observe"]["rekey"];
    assert_eq!(rekey["argv"][1], "pq-rekey");
    assert_eq!(rekey["suite"], "wtn.native.ml-dsa-87.1");
    assert_eq!(rekey["recovery_without_quorum"], false);
    for mode in ["plan", "init", "advance", "read"] {
        let (ok, refusal) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-rekey", mode, "uncreated"]);
        assert!(!ok && refusal["error"] == "pq_pins" && refusal["authority"] == json!([]));
        assert!(!dir.join("uncreated").exists());
    }
    assert_eq!(v["transition"]["proposal"]["candidate_is_approval"], false);
    assert_eq!(v["transition"]["proposal"]["argv"][1], "pq-plan");
    let (accepted, plan) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-plan", "uncreated", "partial"]);
    assert!(!accepted && plan["error"] == "pq_pins" && plan["authority"] == json!([]));
    let (accepted, plan) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-plan", "uncreated"]);
    assert!(!accepted && plan.get("error").is_some() && plan["authority"] == json!([]));
    assert!(!dir.join("uncreated").exists());
    assert_eq!(v["transition"]["floor"]["observe"]["argv"][1], "pq-observe");
    assert_eq!(v["transition"]["floor"]["observe"]["installed"]["argv"][1], "pq-installed");
    assert_eq!(v["anchor"]["required"], 3);
    assert_eq!(v["transition"]["floor"]["observe"]["cutover"]["argv"][1], "pq-cutover");
    let cutover = &v["transition"]["floor"]["observe"]["cutover"];
    assert_eq!(cutover["id"], "wtn.native.pq-cutover.2");
    assert_eq!(cutover["finality"]["suite"], "wtn.native.ml-dsa-87.1");
    assert_eq!(cutover["finality"]["action"]["argv_replace"][1], "pq-action");
    assert_eq!(cutover["adopt"]["argv_replace"][1], "pq-adopt");
    assert_eq!(cutover["adopt"]["activation"], false);
    let custody = &v["transition"]["floor"]["custody"];
    assert_eq!(custody["argv"][1], "pq-custody");
    assert_eq!(custody["role_order"].as_array().unwrap().len(), 7);
    assert_eq!(custody["activation"], false);
    assert_eq!(custody["opening_only"]["argv"], json!(["wtn-asset", "pq-custody", "opening"]));
    for args in [&["pq-custody", "opening"][..], &["pq-custody", "opening", "extra"]] {
        let (ok, refusal) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), args);
        let expected = if args.len() == 2 { "pq_genesis_extent" } else { "pq_pins" };
        assert!(!ok && refusal["error"] == expected && refusal["authority"] == json!([]), "{refusal}");
    }
    let (ok, refusal) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-custody", "uncreated", "absent"]);
    assert!(!ok && refusal["error"] == "pq_pins" && refusal["authority"] == json!([]));
    let handover = &v["transition"]["floor"]["handover"];
    assert_eq!(handover["argv"][1], "pq-handover");
    assert_eq!(handover["order"].as_array().unwrap().len(), 16);
    assert_eq!(handover["on_uncertain_stage"], "read");
    assert_eq!(handover["activation"], false);
    let first = &v["transition"]["floor"]["first"];
    assert_eq!(first["records"]["argv"][1], "pq-records");
    assert_eq!(first["pins"].as_array().unwrap().len(), 10);
    assert_eq!(first["live_order"].as_array().unwrap().len(), 15);
    assert_eq!(first["activation"], false);
    for args in [&["pq-records", "bad", "bad"][..], &["pq-first", "init", "bin", "absent"], &["pq-first", "sign"]] {
        let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), args);
        assert!(!ok && v["authority"] == json!([]) && v["retry"] == false && v["error"] == "pq_pins");
    }
    for mode in ["plan", "stage", "read", "sign", "apply"] {
        let (ok, refusal) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-handover", mode, "uncreated"]);
        assert!(!ok && refusal["authority"] == json!([]) && refusal["retry"] == false);
    }
    for args in [vec!["pq-adopt", "uncreated"], vec!["pq-adopt", "uncreated", "absent", "one"]] {
        let (ok, refusal) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &args);
        assert!(!ok && refusal["error"] == "pq_pins" && refusal["authority"] == json!([]));
    }
    assert!(!dir.join("absent").exists() && !dir.join("uncreated").exists());
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-action", "m"]);
    assert!(!ok && v["error"] == "pq_pins", "{v}");
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-anchor"]);
    assert!(!ok && v["error"] == "pq_genesis_extent", "{v}");
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-cutover", "m"]);
    assert!(!ok && v["ready"] == false && v["complete"] == false && v["authority"] == json!([]), "{v}");
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-cutover", "m", "unknown"]);
    assert!(!ok && v["error"] == "pq_pins", "{v}");
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-check", "0", "0"]);
    assert!(!ok && v["error"] == "pq_pins");
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-rehearse", "0", "0"]);
    assert!(!ok && v == json!({"error":"pq_pins","authority":[],"retry":false}));
    let pin = "1".repeat(64);
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-rehearse", &pin, &pin]);
    assert!(!ok && v == json!({"error":"pq_extent","authority":[],"retry":false}));
    for mode in ["init", "read", "advance"] {
        let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-floor", mode, "absent", &pin, &pin]);
        assert!(!ok && v == json!({"error":"pq_extent","authority":[],"retry":false}));
        assert!(!dir.join("absent").exists());
    }
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-observe", "absent", &pin, &pin, &pin]);
    assert!(!ok && v == json!({"error":"pq_pins","authority":[],"retry":false}));
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-installed", "absent", &pin, "0", &pin]);
    assert!(!ok && v["error"] == "pq_pins");
    let (ok, v) = call(&dir, env!("CARGO_BIN_EXE_wtn-asset"), &["pq-inventory", "m"]);
    assert!(ok && v["complete"] == false && v["artifact_sha256"].is_null());
    assert_eq!(v["images"].as_array().unwrap().len(), 4);
    assert_eq!(v["images"][0], json!(["wallet", "wtn", "absent", null, null]));
    assert_eq!(v["authority"], json!([]));
    assert!(!dir.join("absent").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("wtn-program-{name}-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(folder.join("m")).unwrap();
    folder
}

#[test]
fn each_answer_and_each_error_of_the_market_is_one_value() {
    let folder = folder("market");
    let wtn = |words: &[&str]| call(&folder, env!("CARGO_BIN_EXE_wtn"), words);
    let (done, start) = wtn(&[]);
    assert!(done && start["calls"][0][0] == "wait WHO" && start["trade"].is_array(), "{start}");
    for (tool, argument, wanted) in [
        ("add", "deposit ann 100", json!({"added":1})),
        ("want", "t ann 5 has blue", json!({"offered":"t","rules":"has blue"})),
        ("give", "t bob The blue sky", json!({"given":"t","paid_to":"bob"})),
        ("read", "t", json!("The blue sky")),
        ("wait", "eve 0", json!([])),
        ("poll", "eve", json!({})),
    ] {
        assert_eq!(wtn(&["m", tool, argument]), (true, wanted), "{tool}");
    }
    for (tool, argument, code) in [
        ("sell", "x", "no_tool"),
        ("help", "xyzzy", "no_help"),
        ("give", "x", "no_argument"),
        ("snapshot", "all", "questions_on_stdin"),
        ("then", "x", "then_outside_batch"),
        ("forget", "none", "no_such_text"),
        ("buy", "none", "refused"),
        ("mcp", "--as", "refused"),
    ] {
        let (done, said) = wtn(&["m", tool, argument]);
        assert!(!done && said["error"] == code, "{tool}: {said}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn each_answer_and_each_error_of_the_chain_is_one_value() {
    let folder = folder("chain");
    let chain = |words: &[&str]| call(&folder, env!("CARGO_BIN_EXE_wtn-chain"), words);
    for op in [
        "key",
        "propose",
        "prepare",
        "vote",
        "commit",
        "round",
        "learn",
        "accuse",
        "restore",
        "recover",
        "rotate",
        "activate",
        "release",
        "update",
        "transfer",
        "init-fixed",
        "init-agents",
    ] {
        let (done, said) = chain(&["n", op]);
        assert!(!done && said["error"] == "pqc_activation_required", "{said}");
        assert!(!folder.join("n").exists());
    }
    for (words, code) in [
        (&[][..], "no_command"),
        (&["n", "init", "m", "a", "b", "b"], "pqc_activation_required"),
        (&["n", "init", "m", "a", "b", "c"], "pqc_activation_required"),
        (&["n", "supply-stream"], "needs_checkpoint"),
        (&["none", "status"], "io"),
    ] {
        let (done, said) = chain(words);
        assert!(!done && said["error"] == code, "{words:?}: {said}");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { sources(&path, found) } else { found.push(path) }
    }
}

#[test]
fn nothing_prints_prose() {
    // What prints, and only values. The operators' trial is frozen until it ends.
    const PRINTS: [(&str, &str); 5] = [
        ("main.rs", r#"eprintln!("{}", lines::fault(&error));"#),
        ("main.rs", r#"println!("{}", lines::fault(&error));"#),
        ("bin/wtn-chain.rs", r#"println!("{output}");"#),
        ("bin/wtn-chain.rs", r#"eprintln!("{}", fault(&*error));"#),
        ("bin/wtn-credit.rs", r#"println!("{said}");"#),
    ];
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&source, &mut files);
    let mut printed = Vec::new();
    for path in files {
        let name = path.strip_prefix(&source).unwrap().to_str().unwrap().to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        let used = text.split("#[test]").next().unwrap();
        // Tests of the server print measurements.
        if !name.starts_with("bin/wtn-trial/") && !name.contains("tests") && !used.contains("measured ") {
            let lines =
                used.lines().map(str::trim).filter(|line| line.contains("print!(") || line.contains("println!("));
            printed.extend(lines.map(|line| (name.clone(), line.to_string())));
        }
    }
    for (name, line) in &printed {
        assert!(PRINTS.contains(&(name, line)), "{name} prints {line}");
    }
    assert_eq!(printed.len(), PRINTS.len());
    let chain = ["wtn-chain.rs", "wtn-chain/light.rs", "wtn-chain/rounds.rs", "wtn-chain/work.rs"]
        .map(|name| std::fs::read_to_string(source.join("bin").join(name)).unwrap())
        .concat();
    for start in ["Err(\"", "ok_or(\"", "map_err(|_| \""] {
        for code in chain.split(start).skip(1).map(|rest| rest.split('"').next().unwrap()) {
            assert!(code.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'), "{code}");
        }
    }
}

#[test]
fn new_retirement_needs_an_explicit_external_mandate_before_any_prompt() {
    let dir = folder("pq-succession");
    let exe = env!("CARGO_BIN_EXE_wtn-asset");
    let (_, view) = call(&dir, exe, &["pq"]);
    let floor = &view["transition"]["floor"];
    let spec = &floor["succession"];
    assert_eq!(spec["suite"], "wtn.native.ml-dsa-87.1");
    assert_eq!(spec["retirement"]["threshold"], 3);
    assert_eq!(spec["retirement"]["keys"], 3);
    assert_eq!(spec["activation"], false);
    assert_eq!(floor["first"]["modes"], json!(["plan", "read"]));
    assert_eq!(floor["observe"]["cutover"]["adopt"]["effect"], "historical_read_only");
    assert_eq!(view["transition"]["proposal"]["emit_signing_bytes"], false);
    let zero = "0".repeat(64);
    let valid = "a".repeat(64);
    for (pin, action, expected) in [
        ("untrusted", "handover", "pq_succession_pin"),
        (&zero, "handover", "pq_succession_pin"),
        (&valid, "sign", "pq_pins"),
        (&valid, "handover", "pq_genesis_extent"),
    ] {
        let (ok, r) = call(&dir, exe, &["pq-succession", pin, action, "plan", "unavailable"]);
        assert!(!ok);
        assert_eq!(r, json!({"error":expected,"authority":[],"retry":false}));
    }
    std::fs::remove_dir_all(dir).unwrap();
}
