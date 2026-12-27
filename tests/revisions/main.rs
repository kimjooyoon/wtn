// The server speaks 2025-11-25 and 2026-07-28 (wtn#64) at once: each request says which.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod cost;
mod originals;
mod rules;
mod script;

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Lines, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

pub const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub const CLIENT: &str = "io.modelcontextprotocol/clientInfo";
pub const SERVER: &str = "io.modelcontextprotocol/serverInfo";
pub const SLOT: &str = "io.github.kimjooyoon/session";
pub const LINKS: &str = "io.github.kimjooyoon/links";
pub const BRIEF: &str = "io.github.kimjooyoon/structuredOnly";

pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("revisions-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    pub fn write(&self, file: &str, text: &str) {
        fs::write(self.0.join(file), text).unwrap();
    }
    pub fn append(&self, text: &str) {
        let file = fs::OpenOptions::new().append(true).open(self.0.join("market.deals"));
        file.unwrap().write_all(text.as_bytes()).unwrap();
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

/// The fields that a request of 2026-07-28 has to bring.
pub fn stateless(mut meta: Value) -> Value {
    meta[VERSION] = "2026-07-28".into();
    meta[CAPABILITIES] = json!({});
    meta[CLIENT] = json!({"name":"test","version":"1"});
    meta
}

pub struct Wire {
    child: Child,
    input: Option<ChildStdin>,
    output: Lines<BufReader<ChildStdout>>,
    pub is_stateless: bool,
    pub sent: usize,
    pub received: usize,
}

impl Wire {
    /// `WTN_BINARY` names another build, as one from before a change, to ask it the same.
    pub fn open(dir: &Dir, options: &[&str], is_stateless: bool) -> Self {
        let binary = std::env::var("WTN_BINARY").unwrap_or(env!("CARGO_BIN_EXE_wtn").into());
        let mut child = Command::new(binary)
            .arg(&dir.0)
            .arg("mcp")
            .args(options)
            .env("LINES_CACHE", dir.0.join("cache"))
            .env("LINES_KEYS", dir.0.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let input = child.stdin.take();
        Self { child, input, output, is_stateless, sent: 0, received: 0 }
    }
    pub fn say(&mut self, line: &str) {
        self.sent += line.len() + 1;
        self.input.as_mut().unwrap().write_all(format!("{line}\n").as_bytes()).unwrap();
    }
    pub fn hear(&mut self) -> String {
        let line = self.output.next().expect("the server ended").unwrap();
        self.received += line.len() + 1;
        line
    }
    pub fn request(&self, id: Value, method: &str, mut params: Value) -> String {
        if self.is_stateless {
            params["_meta"] = stateless(params["_meta"].take());
        }
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string()
    }
    pub fn ask(&mut self, method: &str, params: Value) -> Value {
        let line = self.request(json!(1), method, params);
        self.say(&line);
        serde_json::from_str(&self.hear()).unwrap()
    }
    pub fn call(&mut self, slot: usize, name: &str, args: Value) -> Value {
        self.ask("tools/call", json!({"name":name,"arguments":args,"_meta":{(SLOT):slot}}))
    }
    pub fn data(&mut self, slot: usize, name: &str, args: Value) -> Value {
        let mut said = self.call(slot, name, args);
        assert!(said["result"]["isError"].is_null() && said["error"].is_null(), "{name} {said}");
        said["result"]["structuredContent"].take()
    }
    /// The text of a refused call.
    pub fn refused(&mut self, slot: usize, name: &str, args: Value) -> String {
        let said = self.call(slot, name, args);
        assert_eq!(said["result"]["isError"], true, "{name} {said}");
        said["result"]["content"][0]["text"].as_str().unwrap().to_string()
    }
    /// What else the server says until it ends.
    pub fn close(mut self) -> Vec<String> {
        drop(self.input.take());
        let rest = self.output.by_ref().map(Result::unwrap).collect();
        assert!(self.child.wait().unwrap().success());
        rest
    }
}
impl Drop for Wire {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn proof(rule: &str) -> String {
    format!("check-{}", deals::hash(rule.as_bytes()))
}

pub fn check(rule: &str) -> String {
    format!("check {}\n", hex(rule))
}

pub fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}
