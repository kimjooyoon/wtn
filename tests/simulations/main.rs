// Offline comparisons on seeded synthetic markets. Payments, refusals and audits are those of real `wtn`
// processes; people, failures and prices are models. Test points only: no cash.
mod competition;
mod cost;
mod history;
mod menus;
mod plans;
mod reports;

use lines::dice::Dice;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    pub fn write(&self, ledger: &str) {
        fs::write(self.0.join("market.deals"), ledger).unwrap();
    }
    fn wtn(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wtn"));
        command.arg(&self.0).env("LINES_CACHE", self.0.join("cache")).env("LINES_KEYS", self.0.join("keys"));
        command
    }
    // Ledger statements through the real CLI, all or none.
    pub fn add(&self, statements: &str) {
        let done = self.wtn().args(["add", statements]).output().unwrap();
        assert!(done.status.success(), "{statements}: {}", String::from_utf8_lossy(&done.stderr));
    }
    // One ledger question through the real CLI.
    pub fn ask(&self, question: &str) -> Value {
        let mut command = self.wtn();
        command.args(["snapshot", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().unwrap();
        writeln!(child.stdin.take().unwrap(), "{question}").unwrap();
        serde_json::from_slice(&child.wait_with_output().unwrap().stdout).unwrap()
    }
    // Where all points are; fails unless they add up.
    pub fn audit(&self) -> Value {
        let audit = self.ask("audit");
        assert_eq!(audit["adds_up"], true, "{audit}");
        audit
    }
    pub fn holds(&self, who: &str) -> u64 {
        self.ask(&format!("balance {who}"))["has"].as_u64().unwrap()
    }
    pub fn read(&self) -> String {
        fs::read_to_string(self.0.join("market.deals")).unwrap()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Mcp {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    pub calls: u64,
    pub bytes: u64,
}

impl Mcp {
    pub fn open(dir: &Dir, who: Option<&str>) -> Self {
        let mut command = dir.wtn();
        command.arg("mcp").args(who.map(|who| ["--as", who]).into_iter().flatten());
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut mcp = Self { child, input, output, calls: 0, bytes: 0 };
        mcp.request("initialize", json!({}));
        (mcp.calls, mcp.bytes) = (0, 0);
        mcp
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.calls += 1;
        let line = json!({"jsonrpc":"2.0","id":self.calls,"method":method,"params":params}).to_string() + "\n";
        self.input.as_mut().unwrap().write_all(line.as_bytes()).unwrap();
        let mut reply = String::new();
        self.output.read_line(&mut reply).unwrap();
        self.bytes += (line.len() + reply.len()) as u64;
        let mut reply: Value = serde_json::from_str(&reply).unwrap_or_else(|_| panic!("no reply to {method}"));
        assert!(reply["result"].is_object(), "{method} {reply}");
        reply["result"].take()
    }
    // The structured answer, or the text of a refusal.
    pub fn call(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        let mut result = self.request("tools/call", json!({"name":name,"arguments":arguments}));
        if result["isError"] == true {
            return Err(result["content"][0]["text"].as_str().unwrap().to_string());
        }
        Ok(result["structuredContent"].take())
    }
}
impl Drop for Mcp {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.child.wait();
    }
}

// The dice of one named draw, so that compared policies meet the same luck.
pub fn dice(parts: &[u64]) -> Dice {
    let mut dice = Dice::for_round(parts.iter().fold(0, |sum, &part| Dice::for_round(sum ^ part).0));
    dice.roll(2);
    dice
}

// The `check` line for rules in words, and the proof that offers name.
pub fn rules(text: &str) -> (String, String) {
    let hex: String = text.bytes().map(|b| format!("{b:02x}")).collect();
    (format!("check {hex}"), format!("check-{}", deals::hash(text.as_bytes())))
}

pub fn percentile(values: &[u64], percent: usize) -> u64 {
    let mut values = values.to_vec();
    values.sort_unstable();
    values.get((values.len() * percent).div_ceil(100).saturating_sub(1)).copied().unwrap_or(0)
}

pub fn measured(name: &str, value: impl std::fmt::Display, unit: &str) {
    println!("measured {name} {value} {unit}");
}

pub fn answered(question: &str, answer: impl std::fmt::Display) {
    println!("answered {question} = {answer}");
}
