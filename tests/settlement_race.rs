use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Barrier, mpsc},
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(30);

struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Process(Child);
impl Process {
    fn start(dir: &Path, args: &[&str]) -> Self {
        Self(
            Command::new(env!("CARGO_BIN_EXE_wtn"))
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
    fn finish(mut self) -> bool {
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
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Agent {
    process: Process,
    lines: mpsc::Receiver<String>,
}
impl Agent {
    fn open(dir: &Path) -> Self {
        let mut child = Process::start(dir, &["mcp", "--as", "m"]);
        let stdout = child.0.stdout.take().unwrap();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if send.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut agent = Self { process: child, lines: receive };
        agent.request("initialize", json!({}));
        agent
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        let msg = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        writeln!(self.process.0.stdin.as_mut().unwrap(), "{msg}").unwrap();
        let line = self.lines.recv_timeout(WAIT).unwrap_or_else(|e| panic!("{msg} {e}"));
        let mut reply: Value = serde_json::from_str(&line).unwrap();
        assert!(reply["result"].is_object(), "{msg} {reply}");
        reply["result"].take()
    }
    fn call(&mut self, name: &str, args: Value) -> Value {
        let mut r = self.request("tools/call", json!({"name":name,"arguments":args}));
        assert!(r["structuredContent"].is_object(), "{name} {r}");
        r["structuredContent"].take()
    }
    fn commit(&mut self, barrier: &Barrier, plan: &Value) -> bool {
        let params = json!({"name":"commit_exact","arguments":{"ticket":plan["ticket"]}});
        barrier.wait();
        let result = self.request("tools/call", params);
        if result["isError"] == true {
            assert!(result["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"), "{result}");
            return false;
        }
        assert_eq!(result["structuredContent"]["status"], "paid", "{result}");
        true
    }
    fn state(&mut self, ids: &Value) -> [Value; 4] {
        [
            self.call("ledger_head", json!({})),
            self.call("audit", json!({})),
            self.call("balances", json!({"people":["m","p"]})),
            self.call("phases", json!({"ids":ids,"revision":"latest"})),
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Cancel {
    None,
    Race,
    First,
}

fn race(n: usize, extra: usize, overlap: bool, cancel: Cancel) {
    let root = std::env::temp_dir().join(format!("wtn-race-{}-{n}-{extra}-{overlap}-{cancel:?}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let dir = Directory(root);
    let serial = dir.0.join("serial");
    fs::create_dir(&serial).unwrap();
    let path = dir.0.join("market.deals");
    let replay = serial.join("market.deals");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    let mut initial = format!("deposit p 1000000\noffer src p 10 {proof}\nprove src m 78\n");
    let count = 2 * n + extra;
    fs::write(&path, &initial).unwrap();
    let range = |start: usize, len: usize| json!({"prefix":"j","first":format!("{start:05}"),"count":len});
    let ids = range(0, count);
    let mut left = Agent::open(&dir.0);
    let mut right = Agent::open(&dir.0);
    let mut reference = Agent::open(&serial);
    let watch =
        |a: &mut Agent, ids: Value| a.call("watch_phases", json!({"ids":ids,"counts_only":true}))["watch"].clone();
    let offset = if overlap { n / 2 } else { 0 };
    let scopes = overlap.then(|| [watch(&mut left, range(0, n)), watch(&mut right, range(offset, n))]);
    let at = initial.len();
    for i in 0..count {
        writeln!(initial, "offer j{i:05} p 20 {proof}").unwrap();
    }
    fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(&initial.as_bytes()[at..]).unwrap();
    fs::write(&replay, &initial).unwrap();
    let prepare = |a: &mut Agent, i: usize| {
        let mut args = json!({"limit":n,"range_ids":true,"prepare":true,"unit_cost":1,"min_margin":1});
        if let Some(tokens) = &scopes {
            args["watch"] = tokens[i].clone();
            args["max_event_bytes"] = json!(1048576);
        }
        a.call("reuse_exact", args)
    };
    let x = prepare(&mut left, 0);
    let y = prepare(&mut right, 1);
    let token = watch(&mut left, ids.clone());
    assert_eq!(token, watch(&mut right, ids.clone()));
    assert_eq!(token, watch(&mut reference, ids.clone()));
    assert_eq!(x["revision"], y["revision"]);
    assert_eq!(x["ids"], range(0, n));
    assert_eq!(y["ids"], range(offset, n));
    let cancellation = format!("cancel j{offset:05} p\n");
    let submit = |mut child: Process| {
        child.0.stdin.as_mut().unwrap().write_all(cancellation.as_bytes()).unwrap();
        child.finish()
    };
    let mut third = (cancel != Cancel::None).then(|| Process::start(&dir.0, &["add", "-"]));
    if cancel == Cancel::First {
        assert!(submit(third.take().unwrap()));
    }
    let gate = Barrier::new(2 + usize::from(third.is_some()));
    let (a, b, c) = thread::scope(|scope| {
        let one = scope.spawn(|| left.commit(&gate, &x));
        let two = scope.spawn(|| right.commit(&gate, &y));
        let cancelled = cancel == Cancel::First
            || third.is_some_and(|child| {
                gate.wait();
                submit(child)
            });
        (one.join().unwrap(), two.join().unwrap(), cancelled)
    });
    let written = fs::read_to_string(&path).unwrap();
    let suffix = written.strip_prefix(&initial).unwrap();
    eprintln!(
        "n={n} extra={extra} overlap={overlap} cancel={cancel:?} winners={a},{b},{c} first={:?} lines={}",
        suffix.lines().next(),
        suffix.lines().count()
    );
    assert_eq!(u8::from(a) + u8::from(b) + u8::from(c), 1);
    let start = if b { offset } else { 0 };
    let expected =
        if c { cancellation } else { (start..start + n).map(|i| format!("reuse j{i:05} m src\n")).collect() };
    assert_eq!(suffix, expected);
    fs::OpenOptions::new().append(true).open(replay).unwrap().write_all(expected.as_bytes()).unwrap();
    let poll = |agent: &mut Agent| agent.call("phase_changes", json!({"watch":token,"by_id":true}));
    let changes = poll(&mut reference);
    assert_eq!(
        changes["changed_ids"][if c { "cancelled" } else { "paid" }].as_array().unwrap().len(),
        if c { 1 } else { n }
    );
    let state = reference.state(&ids);
    let settled = if c { 0 } else { n };
    let outstanding = count - settled - usize::from(c);
    assert_eq!(state[1]["places"]["held"], 20 * outstanding);
    assert_eq!(state[2]["accounts"]["m"]["earned"], 9 + 19 * settled);
    assert_eq!(state[2]["accounts"]["p"]["earned"], 1000000 - 10 - 20 * (count - usize::from(c)));
    assert_eq!(state[1]["adds_up"], true);
    assert_eq!(state[1]["places"]["fees"], 1 + if c { 0 } else { n });
    for mut agent in [left, right] {
        assert_eq!(poll(&mut agent), changes);
        assert_eq!(agent.state(&ids), state);
        assert!(agent.process.finish());
    }
    assert!(reference.process.finish());
    if dir.0.join("cache").exists() {
        fs::rename(dir.0.join("cache"), dir.0.join("closed-cache")).unwrap();
    }
    let mut reopened = Agent::open(&dir.0);
    assert_eq!(reopened.state(&ids), state);
    assert!(reopened.process.finish());
}

#[test]
fn concurrent_tickets_and_cancellation_match_serial_replay() {
    thread::scope(|scope| {
        for n in [1024, 8192] {
            for extra in [0, 1] {
                scope.spawn(move || race(n, extra, false, Cancel::None));
            }
            for cancel in [Cancel::None, Cancel::Race, Cancel::First] {
                scope.spawn(move || race(n, 1, true, cancel));
            }
        }
    });
}
