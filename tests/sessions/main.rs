// Many real `wtn` processes on one ledger, measured from outside.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod confirm;
mod idle;
mod load;
mod lost;
mod orders;
mod queue;
mod watch;
mod watch_choice;
mod watch_drift;
mod watch_format;
mod watch_loop;
mod watch_scope;
mod watch_sparse;
mod watch_terms;

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub const WAIT: Duration = Duration::from_secs(60);
const SLOT: &str = "io.github.kimjooyoon/session";

pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("crowd-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    pub fn ledger(&self) -> PathBuf {
        self.0.join("market.deals")
    }
    pub fn write(&self, text: &str) {
        fs::write(self.ledger(), text).unwrap();
    }
    pub fn append(&self, text: &str) {
        fs::OpenOptions::new().append(true).open(self.ledger()).unwrap().write_all(text.as_bytes()).unwrap();
    }
    pub fn read(&self) -> String {
        fs::read_to_string(self.ledger()).unwrap()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn command(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wtn"));
    command.arg(dir).env("LINES_CACHE", dir.join("cache")).env("LINES_KEYS", dir.join("keys"));
    command
}

pub struct Mcp {
    child: Child,
    input: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    reaped: bool,
    id: u64,
    pub sent: u64,
    pub received: u64,
    pub calls: u64,
}

impl Mcp {
    pub fn spawn(dir: &Path, options: &[&str]) -> Self {
        let mut child =
            command(dir).arg("mcp").args(options).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let output = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let Ok(line) = line else { break };
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let input = child.stdin.take();
        Self { child, input, lines, reaped: false, id: 0, sent: 0, received: 0, calls: 0 }
    }
    // One process, initialized.
    pub fn open(dir: &Path, options: &[&str]) -> Self {
        let mut mcp = Self::spawn(dir, options);
        mcp.request(None, "initialize", json!({}));
        mcp
    }
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
    pub fn send(&mut self, slot: Option<usize>, method: &str, mut params: Value) {
        if let Some(slot) = slot {
            params["_meta"][SLOT] = slot.into();
        }
        self.id += 1;
        self.calls += 1;
        let line = json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}).to_string() + "\n";
        self.sent += line.len() as u64;
        self.input.as_mut().unwrap().write_all(line.as_bytes()).unwrap();
    }
    pub fn receive(&mut self, limit: Duration) -> Option<Value> {
        let line = self.lines.recv_timeout(limit).ok()?;
        self.received += line.len() as u64 + 1;
        Some(serde_json::from_str(&line).unwrap())
    }
    pub fn request(&mut self, slot: Option<usize>, method: &str, params: Value) -> Value {
        self.send(slot, method, params);
        let mut reply = self.receive(WAIT).unwrap_or_else(|| panic!("no reply to {method}"));
        assert!(reply["result"].is_object(), "{method} {reply}");
        reply["result"].take()
    }
    pub fn send_call(&mut self, slot: Option<usize>, name: &str, args: Value) {
        self.send(slot, "tools/call", json!({"name":name,"arguments":args}));
    }
    // The structured answer, or the text of a refusal.
    pub fn try_call(&mut self, slot: Option<usize>, name: &str, args: Value) -> Result<Value, String> {
        let mut result = self.request(slot, "tools/call", json!({"name":name,"arguments":args}));
        if result["isError"] == true {
            return Err(result["content"][0]["text"].as_str().unwrap().to_string());
        }
        Ok(result["structuredContent"].take())
    }
    pub fn call(&mut self, slot: Option<usize>, name: &str, args: Value) -> Value {
        self.try_call(slot, name, args).unwrap_or_else(|e| panic!("{name} {e}"))
    }
    // Ends the input, waits and returns the most memory the process ever took, in KiB.
    pub fn close(mut self) -> u64 {
        self.input.take();
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some((status, peak)) = reap(self.child.id()) {
                self.reaped = true;
                assert_eq!(status, 0, "wtn mcp exit status");
                return peak;
            }
            assert!(Instant::now() < deadline, "wtn mcp did not exit");
            thread::sleep(Duration::from_millis(1));
        }
    }
}
impl Drop for Mcp {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

unsafe extern "C" {
    fn wait4(pid: i32, status: *mut i32, options: i32, usage: *mut i64) -> i32;
}

// getrusage of this one child: ru_maxrss is bytes on macOS and KiB on Linux.
fn reap(pid: u32) -> Option<(i32, u64)> {
    const NO_HANG: i32 = 1;
    let (mut status, mut usage) = (0, [0i64; 32]);
    let done = unsafe { wait4(pid as i32, &mut status, NO_HANG, usage.as_mut_ptr()) };
    assert!(done >= 0, "wait4");
    let unit = if cfg!(target_os = "macos") { 1024 } else { 1 };
    (done != 0).then(|| (status, usage[4] as u64 / unit))
}

// KiB. `private` is what stopping the process frees; `shared` is resident minus private.
#[derive(Clone, Copy, Default)]
pub struct Memory {
    pub resident: u64,
    pub private: u64,
    pub shared: u64,
}

#[cfg(target_os = "linux")]
pub fn memory(pid: u32) -> Memory {
    let text = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap();
    let kib = |key: &str| -> u64 {
        let line = text.lines().find(|line| line.starts_with(key)).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    Memory {
        resident: kib("Rss:"),
        private: kib("Private_Clean:") + kib("Private_Dirty:"),
        shared: kib("Shared_Clean:") + kib("Shared_Dirty:"),
    }
}

#[cfg(target_os = "macos")]
pub fn memory(pid: u32) -> Memory {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
    }
    // rusage_info_v0: uuid[2], 5 counters, wired, resident_size, phys_footprint, ...
    let mut info = [0u64; 32];
    assert_eq!(unsafe { proc_pid_rusage(pid as i32, 0, info.as_mut_ptr()) }, 0, "proc_pid_rusage");
    let (resident, private) = (info[8] / 1024, info[9] / 1024);
    Memory { resident, private, shared: resident.saturating_sub(private) }
}

pub fn percentile(values: &[u64], percent: usize) -> u64 {
    let mut values = values.to_vec();
    values.sort_unstable();
    values[(values.len() * percent).div_ceil(100).saturating_sub(1)]
}

pub fn measured(name: &str, value: impl std::fmt::Display, unit: &str) {
    println!("measured {name} {value} {unit}");
}

pub fn under(mode: &str, processes: usize, sessions: usize, at_once: usize, span: &str) {
    println!("under mode={mode} processes={processes} sessions={sessions} at_once={at_once} span={span}");
}

pub fn micros(start: Instant) -> u64 {
    start.elapsed().as_micros() as u64
}

pub fn hex(bytes: &str) -> String {
    bytes.bytes().map(|b| format!("{b:02x}")).collect()
}

pub fn proof(text: &str) -> String {
    format!("sha256-{}", deals::hash(text.as_bytes()))
}
