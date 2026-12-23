// #58: what it costs to know whom a payer named as the maker of an order, on a large ledger.
#![cfg(any(target_os = "macos", target_os = "linux"))]
mod agent;
use agent::{Agent, Market, check, proof};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const RULE: &str = "has part";
const FILLER: usize = 50_000;

/// Loaded into the server: counts in a shared file how often the ledger is opened and how many bytes are read of it.
const COUNTER: &str = r##"
use std::{ffi::*, sync::{atomic::{AtomicU64, Ordering::Relaxed}, OnceLock}};
extern "C" {
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn read(fd: c_int, to: *mut c_void, size: usize) -> isize;
    fn pread(fd: c_int, to: *mut c_void, size: usize, at: i64) -> isize;
    fn mmap(at: *mut c_void, size: usize, prot: c_int, flags: c_int, fd: c_int, from: i64) -> *mut c_void;
}
struct Seen { counts: &'static [AtomicU64; 2], ledger: (u64, u64) }
static SEEN: OnceLock<Option<Seen>> = OnceLock::new();
thread_local!(static BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
fn seen() -> Option<&'static Seen> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    SEEN.get_or_init(|| {
        let counts = std::fs::File::options().read(true).write(true).open(std::env::var_os("COUNTS")?).ok()?;
        let at = unsafe { mmap(std::ptr::null_mut(), 16, 3, 1, counts.as_raw_fd(), 0) };
        let ledger = std::fs::metadata(std::env::var_os("COUNTED")?).ok()?;
        Some(Seen { counts: unsafe { &*at.cast() }, ledger: (ledger.dev(), ledger.ino()) })
    }).as_ref()
}
fn count(fd: c_int, which: usize, by: isize) {
    use std::os::{fd::FromRawFd, unix::fs::MetadataExt};
    if fd < 3 || by <= 0 || BUSY.replace(true) { return }
    if let Some(seen) = seen() {
        let file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
        if file.metadata().is_ok_and(|m| (m.dev(), m.ino()) == seen.ledger) {
            seen.counts[which].fetch_add(by as u64, Relaxed);
        }
    }
    BUSY.set(false);
}
unsafe fn opened(path: *const c_char, flags: c_int, mode: c_uint) -> c_int {
    let fd = open(path, flags, mode);
    count(fd, 0, 1);
    fd
}
#[cfg_attr(target_os = "linux", no_mangle)]
unsafe extern "C" fn NAME_pread64(fd: c_int, to: *mut c_void, size: usize, at: i64) -> isize {
    let n = pread(fd, to, size, at);
    count(fd, 1, n);
    n
}
"##;

const MAC: &str = r##"
// What a variadic function gets after its named arguments is on the stack there.
#[cfg(target_arch = "aarch64")]
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn my_open(path: *const c_char, flags: c_int, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, mode: u64) -> c_int {
    opened(path, flags, mode as c_uint)
}
#[cfg(not(target_arch = "aarch64"))]
unsafe extern "C" fn my_open(path: *const c_char, flags: c_int, mode: c_uint) -> c_int { opened(path, flags, mode) }
unsafe extern "C" fn my_read(fd: c_int, to: *mut c_void, size: usize) -> isize {
    let n = read(fd, to, size);
    count(fd, 1, n);
    n
}
#[repr(C)]
struct Swap(*const c_void, *const c_void);
unsafe impl Sync for Swap {}
#[used]
#[link_section = "__DATA,__interpose"]
static SWAPS: [Swap; 3] = [
    Swap(my_open as *const c_void, open as *const c_void),
    Swap(my_read as *const c_void, read as *const c_void),
    Swap(my_pread64 as *const c_void, pread as *const c_void),
];
"##;

// There the real functions have other names than the ones that Rust calls or that are asked here.
const LINUX: &str = r##"
extern "C" { fn syscall(number: c_long, ...) -> c_long; }
#[no_mangle]
unsafe extern "C" fn open64(path: *const c_char, flags: c_int, mode: c_uint) -> c_int { opened(path, flags, mode) }
#[no_mangle]
unsafe extern "C" fn readv(fd: c_int, parts: *const c_void, many: c_int) -> isize {
    let n = syscall(if cfg!(target_arch = "x86_64") { 19 } else { 65 }, fd, parts, many) as isize;
    count(fd, 1, n);
    n
}
#[no_mangle]
unsafe extern "C" fn read_counted(fd: c_int, to: *mut c_void, size: usize) -> isize {
    let n = read(fd, to, size);
    count(fd, 1, n);
    n
}
"##;

struct Counter {
    library: PathBuf,
    counts: PathBuf,
}

impl Counter {
    fn new(dir: &Path) -> Self {
        let (library, counts, source) = (dir.join("counter.so"), dir.join("counts"), dir.join("counter.rs"));
        let is_mac = cfg!(target_os = "macos");
        let text = COUNTER.replace("NAME_", if is_mac { "my_" } else { "" }) + if is_mac { MAC } else { LINUX };
        fs::write(&source, text).unwrap();
        fs::write(&counts, [0; 16]).unwrap();
        let rustc = env::var("RUSTC").unwrap_or("rustc".into());
        let args = ["--edition=2021", "--crate-type=cdylib", "-O", "-Awarnings", "-o"];
        assert!(Command::new(rustc).args(args).arg(&library).arg(&source).status().unwrap().success());
        Self { library, counts }
    }

    /// A server that is counted. The variables are for it alone.
    fn agent(&self, market: &Market, options: &[&str]) -> Agent {
        let preload = if cfg!(target_os = "macos") { "DYLD_INSERT_LIBRARIES" } else { "LD_PRELOAD" };
        let set = [
            (preload, self.library.clone()),
            ("COUNTS", self.counts.clone()),
            ("COUNTED", market.0.join("market.deals")),
        ];
        // One thread runs here.
        set.iter().for_each(|(name, value)| unsafe { env::set_var(name, value) });
        let agent = Agent::new(&market.0, options);
        set.iter().for_each(|(name, _)| unsafe { env::remove_var(name) });
        agent
    }

    fn read(&self) -> [u64; 2] {
        let counts = fs::read(&self.counts).unwrap();
        [0, 8].map(|at| u64::from_ne_bytes(counts[at..at + 8].try_into().unwrap()))
    }
}

/// More than 100,000 lines of others, then `n.t` from `cat` and as many deliveries of `bob` that take it.
fn market(orders: usize) -> Market {
    let rule = proof(RULE);
    let hex = |text: &str| text.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let mut lines = check(RULE);
    for who in ["ann", "bob", "cat", "dan", "q", "m"] {
        writeln!(lines, "deposit {who} 1000000").unwrap();
    }
    for i in 0..FILLER {
        writeln!(lines, "offer x{i} q 10 m {rule}\nprove x{i} m {}", hex(&format!("part {i}"))).unwrap();
    }
    writeln!(lines, "offer n.t ann 10 cat\nclaim n.t cat {}", hex("the part")).unwrap();
    for i in 1..64 {
        writeln!(lines, "offer o.{i}.t ann 10 cat\nclaim o.{i}.t cat {}", hex("another part")).unwrap();
    }
    for i in 1..=orders {
        writeln!(lines, "offer n.{i}.s ann 10 bob\nclaim n.{i}.s bob {}", hex("sum")).unwrap();
    }
    assert!(lines.lines().count() > 100_000);
    let market = Market::new(&format!("grant-cost-{orders}"), &lines);
    let needs = "need n by ann wants summary\nproduct t by cat gives table cost=10\n\
        product s by bob takes table gives summary cost=10\n";
    fs::write(market.0.join("market.needs"), needs).unwrap();
    // So that every server starts from the same saved state.
    drop(market.once("balances", json!({"people":["ann"]})));
    market
}

fn is_told(said: &Value, texts: usize) -> bool {
    said.to_string().contains("the part") == (texts > 0)
}

/// Another product each time.
fn numbered(args: &Value, number: usize) -> Value {
    serde_json::from_str(&args.to_string().replace("NEW", &number.to_string())).unwrap()
}

#[test]
#[ignore = "a measurement"]
fn grant_cost() {
    let ids: Vec<_> = std::iter::once("n.t".to_string()).chain((1..64).map(|i| format!("o.{i}.t"))).collect();
    let part = json!({"id":"n.t"});
    let product = json!({"id":"newNEW","takes":["table"],"gives":["summary"],"cost":10});
    for orders in [1, 100, 1000] {
        let market = market(orders);
        let counter = Counter::new(&market.0);
        for (name, who, tool, args, texts) in [
            ("maker.read", "bob", "read", &part, 1),
            ("payer.read", "ann", "read", &part, 1),
            ("stranger.read", "dan", "read", &part, 0),
            ("maker.claims64", "bob", "claims", &json!({"ids":ids,"include_text":true}), 1),
            ("maker.publish", "bob", "publish_product", &product, 0),
        ] {
            let of = format!("grant.{orders}.{name}");
            let mut agent = counter.agent(&market, &["--as", who]);
            agent.ok("balances", json!({"people":["ann"]}));
            // `later` is the same call again, `grown` after a line of somebody else.
            for (at, when) in ["first", "later", "grown"].iter().enumerate() {
                if *when == "grown" {
                    market.append(&format!("pay q m 10 {name}\n"));
                    agent.ok("balances", json!({"people":["ann"]}));
                }
                let before = counter.read();
                let said = agent.call(tool, numbered(args, at + 10 * orders));
                let after = counter.read();
                assert!(is_told(&said, texts), "{of} {said}");
                println!("measured {of}.{when}.opened {} files", after[0] - before[0]);
                println!("measured {of}.{when}.read {} bytes", after[1] - before[1]);
            }
            drop(agent);
            let mut agent = Agent::new(&market.0, &["--as", who]);
            agent.ok("balances", json!({"people":["ann"]}));
            for (when, calls) in [("first", 1), ("later", 20)] {
                let started = std::time::Instant::now();
                for i in 0..calls {
                    agent.call(tool, numbered(args, 100_000 * calls + 100 * orders + i));
                }
                println!("measured {of}.{when}.us {:.0} us", started.elapsed().as_secs_f64() * 1e6 / calls as f64);
            }
        }
        // The payer needs no grant: that is what a pinned page costs anyway.
        pinned(&market, &counter, orders, ("maker", "bob"));
        pinned(&market, &counter, orders, ("payer", "ann"));
    }
}

/// Reads of a page that stays at its revision while others write.
fn pinned(market: &Market, counter: &Counter, orders: usize, (name, who): (&str, &str)) {
    for is_counted in [true, false] {
        let options = ["--as", who];
        let mut agent = if is_counted { counter.agent(market, &options) } else { Agent::new(&market.0, &options) };
        let page = agent.ok("reads", json!({"ids":["n.t"],"revision":"snapshot"}));
        let old = json!({"ids":["n.t"],"revision":page["revision"]});
        for when in ["first", "later", "grown"] {
            if when != "later" {
                market.append(&format!("pay q m 10 pin{name}{when}{is_counted}\n"));
            }
            let (before, started) = (counter.read(), std::time::Instant::now());
            let said = agent.ok("reads", old.clone());
            let took = started.elapsed().as_secs_f64() * 1e6;
            assert_eq!(said, page);
            let after = counter.read();
            if is_counted {
                println!("measured grant.{orders}.{name}.pinned.{when}.opened {} files", after[0] - before[0]);
                println!("measured grant.{orders}.{name}.pinned.{when}.read {} bytes", after[1] - before[1]);
            } else {
                println!("measured grant.{orders}.{name}.pinned.{when}.us {took:.0} us");
            }
        }
    }
}
