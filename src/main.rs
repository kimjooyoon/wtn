//! `cargo plan TOOL ARGUMENT`: asks questions of the plan.

fn main() -> std::process::ExitCode {
    needs::main()
}

/// The plan can be read, and no problem in it is without a recommendation.
#[test]
fn every_finding_has_a_recommendation() {
    let found = needs::ask("plan.needs", "find", "problem").unwrap();
    let findings = (1..).map(|i| format!("F{i}")).take_while(|name| found.contains(&format!("\"name\":\"{name}\"")));
    let findings: Vec<String> = findings.collect();
    assert!(findings.len() >= 7, "{found}");
    for name in findings {
        let why = needs::ask("plan.needs", "why", &name).unwrap();
        assert!(why.contains(&format!("\"name\":\"R{}\"", &name[1..])), "{why}");
    }
}
