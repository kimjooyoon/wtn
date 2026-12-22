// #23: what stopping idle sessions frees, against what resuming them costs.
use super::*;
use std::fmt::Write as _;

const ORDERS: usize = 2000;
const REQUESTS: usize = 96;
const PERIOD: Duration = Duration::from_millis(25);
const TIMEOUT: Duration = Duration::from_secs(10);
const AGENT: [&str; 2] = ["--as", "p"];

fn market() -> String {
    let mut text = String::from("deposit p 1000000\n");
    for i in 0..ORDERS {
        writeln!(text, "offer j{i} p 20 {}", proof("x")).unwrap();
    }
    text
}

// What the other process does while the sessions are idle or stopped.
const OUTSIDE: &str =
    "offer late p 30 sha256-2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881\ncancel j7 p\n";

fn outside(dir: &Dir) {
    let mut child = command(&dir.0).args(["add", "-"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(OUTSIDE.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
}

fn state(mcp: &mut Mcp) -> [Value; 2] {
    [mcp.call(None, "ledger_head", json!({})), mcp.call(None, "audit", json!({}))]
}

// The same edit, made to a copy by a run that never idled.
fn reference(before: &str) -> [Value; 2] {
    let dir = Dir::new("idle-reference");
    dir.write(&format!("{before}{OUTSIDE}"));
    let mut mcp = Mcp::open(&dir.0, &AGENT);
    let state = state(&mut mcp);
    mcp.close();
    state
}

// Used memory and used swap of the whole machine, in KiB. Other programs move both.
#[cfg(target_os = "linux")]
fn system() -> (i64, i64) {
    let text = fs::read_to_string("/proc/meminfo").unwrap();
    let kib = |key: &str| -> i64 {
        let line = text.lines().find(|line| line.starts_with(key)).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    (kib("MemTotal:") - kib("MemAvailable:"), kib("SwapTotal:") - kib("SwapFree:"))
}

#[cfg(target_os = "macos")]
fn system() -> (i64, i64) {
    let said = |program: &str, args: &[&str]| {
        String::from_utf8(Command::new(program).args(args).output().unwrap().stdout).unwrap()
    };
    let pages = said("vm_stat", &[]);
    let number = |text: &str| -> f64 { text.trim().trim_end_matches(['.', 'M']).parse().unwrap() };
    let size = number(pages.split_once("page size of ").unwrap().1.split(' ').next().unwrap());
    let count = |key: &str| number(pages.lines().find_map(|line| line.strip_prefix(key)).unwrap());
    let used = count("Anonymous pages:") + count("Pages wired down:") + count("Pages occupied by compressor:");
    let swap = said("sysctl", &["-n", "vm.swapusage"]);
    let swapped = number(swap.split_once("used = ").unwrap().1.split_whitespace().next().unwrap());
    ((used * size / 1024.0) as i64, (swapped * 1024.0) as i64)
}

#[derive(Default)]
struct Seen {
    first_us: Vec<u64>,
    timeouts: usize,
    wire: u64,
    calls: u64,
    starts: u64,
    peak: u64,
    memory: Vec<Memory>,
    system: [(i64, i64); 3],
    equal: usize,
    ledger: u64,
}

// The first response of a session that is asked `phases` when the request is due.
fn ask(mcp: &mut Mcp, at: usize) -> bool {
    let ids: Vec<String> = (0..32).map(|i| format!("j{}", (at * 32 + i) % ORDERS)).collect();
    mcp.send_call(None, "phases", json!({"ids":ids}));
    let reply = mcp.receive(TIMEOUT);
    reply.is_some_and(|r| {
        assert_eq!(r["result"]["structuredContent"]["phases"][0], "offered", "{r}");
        true
    })
}

fn replay(name: &str, n: usize, restart: bool, requests: usize, period: Duration) -> Seen {
    let dir = Dir::new(name);
    dir.write(&market());
    let mut seen = Seen { ledger: dir.read().len() as u64, ..Seen::default() };
    seen.system[0] = system();
    let mut kept: Vec<Mcp> = if restart { Vec::new() } else { (0..n).map(|_| Mcp::open(&dir.0, &AGENT)).collect() };
    seen.starts = kept.len() as u64;
    let count = |seen: &mut Seen, mcp: &Mcp| {
        seen.wire += mcp.sent + mcp.received;
        seen.calls += mcp.calls;
    };
    let began = Instant::now();
    for i in 0..requests {
        // A fixed rate: the next request is due at its own time, however long the last one took.
        thread::sleep((period * i as u32).saturating_sub(began.elapsed()));
        let start = Instant::now();
        if restart {
            let mut mcp = Mcp::open(&dir.0, &AGENT);
            seen.starts += 1;
            if ask(&mut mcp, i) {
                seen.first_us.push(micros(start));
                count(&mut seen, &mcp);
                seen.peak = seen.peak.max(mcp.close());
            } else {
                seen.timeouts += 1;
            }
        } else if ask(&mut kept[i % n], i) {
            seen.first_us.push(micros(start));
        } else {
            seen.timeouts += 1;
        }
    }
    seen.memory = kept.iter().map(|mcp| memory(mcp.pid())).collect();
    seen.system[1] = system();
    let expected = reference(&dir.read());
    outside(&dir);
    if restart {
        kept = (0..n).map(|_| Mcp::open(&dir.0, &AGENT)).collect();
    }
    seen.equal = kept.iter_mut().filter_map(|mcp| (state(mcp) == expected).then_some(())).count();
    for mcp in kept {
        if !restart {
            count(&mut seen, &mcp);
        }
        seen.peak = seen.peak.max(mcp.close());
    }
    seen.system[2] = system();
    seen
}

fn measure(n: usize) {
    under("alone", n, n, 1, "request-due-to-first-response");
    for restart in [false, true] {
        let policy = if restart { "restart" } else { "kept" };
        let name = format!("idle.n{n}.{policy}");
        let seen = replay(&format!("idle-{n}-{policy}"), n, restart, REQUESTS, PERIOD);
        measured(&format!("{name}.first.p50"), percentile(&seen.first_us, 50), "us/request");
        measured(&format!("{name}.first.p95"), percentile(&seen.first_us, 95), "us/request");
        measured(&format!("{name}.timeouts"), seen.timeouts, "timeouts");
        measured(&format!("{name}.wire"), seen.wire / seen.calls.max(1), "bytes/call");
        measured(&format!("{name}.starts"), seen.starts, "starts");
        measured(&format!("{name}.replayed"), seen.starts * seen.ledger, "bytes/run");
        measured(&format!("{name}.peak"), seen.peak, "KiB/process");
        // While idle. Stopped sessions hold nothing. Only private pages are freed by stopping.
        let sum = |f: fn(&Memory) -> u64| seen.memory.iter().map(f).sum::<u64>();
        let largest = |f: fn(&Memory) -> u64| seen.memory.iter().map(f).max().unwrap_or(0);
        measured(&format!("{name}.idle.private"), sum(|m| m.private), "KiB/group");
        measured(&format!("{name}.idle.shared_pages"), sum(|m| m.shared), "KiB/group");
        measured(&format!("{name}.idle.resident_sum"), sum(|m| m.resident), "KiB/group");
        measured(&format!("{name}.idle.largest_private"), largest(|m| m.private), "KiB/process");
        measured(&format!("{name}.idle.largest_resident"), largest(|m| m.resident), "KiB/process");
        let [before, idle, stopped] = seen.system;
        measured(&format!("{name}.system.idle_minus_before"), idle.0 - before.0, "KiB/machine");
        measured(&format!("{name}.system.idle_minus_stopped"), idle.0 - stopped.0, "KiB/machine");
        measured(&format!("{name}.swap.idle_minus_before"), idle.1 - before.1, "KiB/machine");
        println!("answered {name}.head_and_audit_equal_reference = {} of {n}", seen.equal);
        assert_eq!(seen.equal, n);
    }
}

#[test]
#[ignore = "a measurement"]
fn crowd_idle_1() {
    measure(1);
}

#[test]
#[ignore = "a measurement"]
fn crowd_idle_8() {
    measure(8);
}

#[test]
#[ignore = "a measurement"]
fn crowd_idle_32() {
    measure(32);
}

#[test]
fn stopped_sessions_resume_to_the_reference_state() {
    for restart in [false, true] {
        let seen = replay(&format!("resume-{restart}"), 2, restart, 4, Duration::ZERO);
        assert_eq!((seen.equal, seen.timeouts, seen.first_us.len()), (2, 0, 4));
    }
}

// Stopping an idle session is closing its input: a write already asked for still happens.
#[test]
fn stopping_a_session_does_not_interrupt_its_write() {
    let dir = Dir::new("stop-write");
    dir.write("deposit p 1000\n");
    let mut mcp = Mcp::open(&dir.0, &AGENT);
    mcp.send_call(None, "want", json!({"id":"a","reward":10,"rules":"starts done"}));
    mcp.close();
    assert_eq!(dir.read().lines().filter(|line| line.starts_with("offer a p 10 ")).count(), 1);
    let mut resumed = Mcp::open(&dir.0, &AGENT);
    assert_eq!(resumed.call(None, "audit", json!({}))["places"]["held"], 10);
    resumed.close();
}
