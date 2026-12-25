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
    let (done, said) = chain(&["n", "key"]);
    assert!(done && said["key"].as_str().is_some_and(|key| key.len() == 64), "{said}");
    for (words, code) in [
        (&[][..], "no_command"),
        (&["n", "init", "m", "a", "b", "b"], "needs_3_to_64_distinct_validators"),
        (&["n", "init", "m", "a", "b", "c"], "not_lowercase_hex"),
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
