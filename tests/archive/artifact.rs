use std::sync::OnceLock;

pub fn artifact(target: &'static str) -> &'static str {
    static CHAIN: OnceLock<String> = OnceLock::new();
    static CREDIT: OnceLock<String> = OnceLock::new();
    static MARKET: OnceLock<String> = OnceLock::new();
    let path = match target {
        "archive_chain" => &CHAIN,
        "archive_credit" => &CREDIT,
        "archive_market" => &MARKET,
        _ => unreachable!(),
    };
    path.get_or_init(|| {
        let mut cmd = std::process::Command::new(env!("CARGO"));
        cmd.current_dir(env!("CARGO_MANIFEST_DIR")).args([
            "test",
            "--offline",
            "--locked",
            "--no-run",
            "--test",
            target,
            "--message-format=json-render-diagnostics",
        ]);
        if !cfg!(debug_assertions) {
            cmd.arg("--release");
        } else if std::env::var_os("GITHUB_ACTIONS").is_some() {
            cmd.args(["--config", "profile.dev.debug=false"]);
        }
        let output = cmd.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let mut executables = output
            .stdout
            .split(|&b| b == b'\n')
            .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
            .filter(|item| {
                item["reason"] == "compiler-artifact"
                    && item["target"]["name"] == target
                    && item["profile"]["test"] == true
            })
            .map(|item| item["executable"].as_str().unwrap().to_owned());
        let path = executables.next().unwrap();
        assert!(executables.next().is_none());
        path
    })
}
