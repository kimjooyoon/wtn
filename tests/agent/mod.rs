#![allow(dead_code)]
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Lines, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub struct Market(pub PathBuf);

impl Market {
    pub fn new(name: &str, data: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wtn-agent-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("market.deals"), data).unwrap();
        Self(dir)
    }

    pub fn append(&self, lines: &str) {
        let path = self.0.join("market.deals");
        write!(fs::OpenOptions::new().append(true).open(path).unwrap(), "{lines}").unwrap();
    }

    pub fn ledger(&self) -> deals::Ledger {
        let mut ledger = deals::Ledger::default();
        for line in fs::read_to_string(self.0.join("market.deals")).unwrap().lines() {
            lines::Document::add(&mut ledger, 0, line).unwrap();
        }
        ledger
    }

    pub fn once(&self, name: &str, args: Value) -> Value {
        Agent::new(&self.0, &[]).ok(name, args)
    }
}

impl Drop for Market {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Agent {
    child: Child,
    input: Option<ChildStdin>,
    output: Lines<BufReader<ChildStdout>>,
}

impl Agent {
    pub fn new(dir: &Path, options: &[&str]) -> Self {
        Self::using(env!("CARGO_BIN_EXE_wtn"), dir, options)
    }
    pub fn using(program: &str, dir: &Path, options: &[&str]) -> Self {
        let mut child = Command::new(program)
            .arg(dir)
            .arg("mcp")
            .args(options)
            .env("LINES_CACHE", dir.join("cache"))
            .env("LINES_KEYS", dir.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let input = child.stdin.take();
        let mut agent = Self { child, input, output };
        let slots = if options.first() == Some(&"--sessions") { options[1].parse().unwrap() } else { 1 };
        for slot in 0..slots {
            agent.send(
                slot,
                "initialize",
                json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}}),
            );
            assert!(agent.reply()["result"].is_object());
        }
        agent
    }

    pub fn send(&mut self, slot: usize, method: &str, mut params: Value) {
        params["_meta"]["io.github.kimjooyoon/session"] = slot.into();
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})).unwrap();
    }

    pub fn reply(&mut self) -> Value {
        serde_json::from_str(&self.output.next().unwrap().unwrap()).unwrap()
    }

    pub fn on(&mut self, slot: usize, name: &str, args: Value) -> Value {
        self.send(slot, "tools/call", json!({"name":name,"arguments":args}));
        self.reply()
    }

    pub fn call(&mut self, name: &str, args: Value) -> Value {
        self.on(0, name, args)
    }

    pub fn ok(&mut self, name: &str, args: Value) -> Value {
        let mut reply = self.call(name, args);
        assert!(reply["result"]["isError"].is_null() && reply["error"].is_null(), "{reply}");
        reply["result"]["structuredContent"].take()
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn finish(mut self) -> (f64, f64) {
        drop(self.input.take());
        while self.output.next().is_some() {}
        let mut status = 0;
        let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
        let pid = self.child.id() as libc::pid_t;
        assert_eq!(unsafe { libc::wait4(pid, &mut status, 0, &mut usage) }, pid);
        assert_eq!(status, 0);
        let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        let unit = if cfg!(target_os = "macos") { 1024.0 } else { 1.0 };
        (usage.ru_maxrss as f64 / unit, (seconds(usage.ru_utime) + seconds(usage.ru_stime)) * 1000.0)
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        if self.input.take().is_some() {
            while self.output.next().is_some() {}
            let _ = self.child.wait();
        }
    }
}

pub fn proof(rule: &str) -> String {
    format!("check-{}", deals::hash(rule.as_bytes()))
}

pub fn check(rule: &str) -> String {
    format!("check {}\n", rule.bytes().map(|b| format!("{b:02x}")).collect::<String>())
}

pub fn text_of(reply: &Value) -> &str {
    reply["result"]["content"][0]["text"].as_str().unwrap()
}
