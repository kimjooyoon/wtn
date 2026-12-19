//! `check`: do the specifications hold, and do the generated files follow from them?

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::{Result, docs, files, setup};

pub fn check() -> Result<()> {
    setup::installed()?;
    let mut problems = Vec::new();

    // AnTT prints warnings also when it accepts. They count as problems here, so
    // that a passing check prints nothing to read.
    let antt = Command::new(Path::new(setup::ANTT).canonicalize()?).args(["check", docs::SPECS]).output()?;
    let report = String::from_utf8_lossy(&[antt.stdout, antt.stderr].concat()).into_owned();
    let findings: Vec<&str> = report
        .lines()
        .filter(|l| !l.starts_with("antt: cache:") && !l.contains(" declaration(s) admitted, "))
        .collect();
    if !antt.status.success() || !findings.is_empty() {
        problems.push(format!("{}: {}\n{}", docs::SPECS, antt.status, findings.join("\n")));
    }

    let models = files(Path::new("spec/smt"), "smt2")?;
    for path in &models {
        let text = fs::read_to_string(path)?;
        let expected = text
            .lines()
            .find_map(|l| l.strip_prefix("(set-info :status ")?.strip_suffix(')'))
            .ok_or(format!("{path}: no :status"))?;
        let output = Command::new("z3").arg(path).output().map_err(|e| format!("z3: {e}\nnext: install Z3"))?;
        let actual = String::from_utf8(output.stdout)?;
        if actual.trim() != expected {
            problems.push(format!("{path}: expected {expected}, got {}", actual.trim()));
        }
    }

    // Values can't be computed from specifications that don't hold.
    let mut generated = 0;
    if problems.is_empty() {
        let outputs = docs::outputs()?;
        generated = outputs.len();
        for (path, text) in &outputs {
            if fs::read_to_string(path).ok().as_ref() != Some(text) {
                problems.push(format!("{path} is out of date\nnext: cargo wtn gen"));
            }
        }
        for path in files(Path::new("."), "md")? {
            if !outputs.contains_key(&path) {
                problems.push(format!("{path} isn't generated\nnext: write it as `@doc` blocks (see tools/docs.rs)"));
            }
        }
    }

    if !problems.is_empty() {
        return Err(problems.join("\nerror: ").into());
    }
    println!("ok: specs proved, {} Z3 models, {generated} generated files", models.len());
    Ok(())
}
