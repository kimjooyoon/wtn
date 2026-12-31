#![allow(dead_code)]

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub const WAIT: Duration = Duration::from_secs(30);

pub struct Directory(pub PathBuf);
impl Directory {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wtn-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Process(pub Child);
impl Process {
    pub fn start(dir: &Path, args: &[&str]) -> Self {
        Self::of(Command::new(env!("CARGO_BIN_EXE_wtn")), dir, args)
    }
    pub(crate) fn of(mut program: Command, dir: &Path, args: &[&str]) -> Self {
        Self(
            program
                .arg(dir)
                .args(args)
                .env("LINES_CACHE", dir.join("cache"))
                .env("LINES_KEYS", dir.join("keys"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }
    pub fn finish(mut self) -> bool {
        drop(self.0.stdin.take());
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.success();
            }
            assert!(Instant::now() < deadline, "process {} timed out", self.0.id());
            thread::sleep(Duration::from_millis(2));
        }
    }
    // Ends the process and says its largest resident size in bytes.
    pub fn peak(mut self) -> u64 {
        drop(self.0.stdin.take());
        let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
        let id = self.0.id() as libc::pid_t;
        assert_eq!(unsafe { libc::wait4(id, std::ptr::null_mut(), 0, &mut usage) }, id);
        std::mem::forget(self);
        usage.ru_maxrss as u64 * if cfg!(target_os = "macos") { 1 } else { 1024 }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Agent {
    pub process: Process,
    lines: mpsc::Receiver<String>,
    slots: usize,
    pub calls: usize,
    pub wire: [usize; 2],
}
impl Agent {
    pub fn open(dir: &Path) -> Self {
        Self::open_as(dir, "m")
    }
    pub fn open_as(dir: &Path, who: &str) -> Self {
        Self::using(Command::new(env!("CARGO_BIN_EXE_wtn")), dir, who)
    }
    pub fn using(program: Command, dir: &Path, who: &str) -> Self {
        let mut agent = Self::start(program, dir, 1, who);
        agent.request("initialize", json!({}));
        agent
    }
    pub fn router(program: Command, dir: &Path, slots: usize) -> Self {
        let mut agent = Self::start(program, dir, slots, "m");
        agent.send(0, "initialize", json!({"_meta":{"io.github.kimjooyoon/initializeSlots":slots}})).unwrap();
        agent
    }
    fn start(program: Command, dir: &Path, slots: usize, who: &str) -> Self {
        let count = slots.to_string();
        let shared = ["mcp", "--sessions", &count, "--as", who];
        let single = ["mcp", "--as", who];
        let mut child = Process::of(program, dir, if slots > 1 { &shared } else { &single });
        let stdout = child.0.stdout.take().unwrap();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if send.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self { process: child, lines: receive, slots, calls: 0, wire: [0; 2] }
    }
    pub fn send(&mut self, slot: usize, method: &str, mut params: Value) -> Result<Value, String> {
        if self.slots > 1 {
            params["_meta"]["io.github.kimjooyoon/session"] = slot.into();
        }
        let msg = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
        self.calls += 1;
        self.wire[0] += msg.len() + 1;
        writeln!(self.process.0.stdin.as_mut().unwrap(), "{msg}").map_err(|e| format!("{msg} {e}"))?;
        let line = self.lines.recv_timeout(WAIT).map_err(|e| format!("{msg} {e}"))?;
        self.wire[1] += line.len() + 1;
        let mut reply: Value = serde_json::from_str(&line).map_err(|e| format!("{line} {e}"))?;
        if reply["result"].is_object() { Ok(reply["result"].take()) } else { Err(format!("{msg} {reply}")) }
    }
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        self.send(0, method, params).unwrap()
    }
    pub fn ask(&mut self, slot: usize, name: &str, args: Value) -> Result<Value, String> {
        self.send(slot, "tools/call", json!({"name":name,"arguments":args}))
    }
    pub fn data(&mut self, slot: usize, name: &str, args: Value) -> Value {
        let mut r = self.ask(slot, name, args).unwrap();
        assert!(r["structuredContent"].is_object(), "{name} {r}");
        r["structuredContent"].take()
    }
    pub fn call(&mut self, name: &str, args: Value) -> Value {
        self.data(0, name, args)
    }
    pub fn state(&mut self, ids: &Value) -> [Value; 4] {
        [
            self.call("ledger_head", json!({})),
            self.call("audit", json!({})),
            self.call("balances", json!({"people":["m","p"]})),
            self.call("phases", json!({"ids":ids,"revision":"latest"})),
        ]
    }
}
