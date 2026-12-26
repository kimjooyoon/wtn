#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str, needs: &str, deals: &str) -> Folder {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("core-{name}-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("market.needs"), needs).unwrap();
        fs::write(folder.join("market.deals"), deals).unwrap();
        Folder(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        _ = fs::remove_dir_all(&self.0);
    }
}

struct Run {
    said: Vec<u8>,
    ms: f64,
    cpu: f64,
    rss: f64,
    cycles: Option<[u64; 2]>,
}

#[cfg(target_os = "macos")]
fn cycles(child: u32) -> Option<[u64; 2]> {
    // Only an ended child that nobody has waited for yet has its last count.
    let mut about = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
    let mut usage = unsafe { std::mem::zeroed::<libc::rusage_info_v4>() };
    let ended = unsafe { libc::waitid(libc::P_PID, child, &mut about, libc::WEXITED | libc::WNOWAIT) } == 0;
    let to = (&raw mut usage).cast();
    let known = ended && unsafe { libc::proc_pid_rusage(child as i32, libc::RUSAGE_INFO_V4, to) } == 0;
    known.then_some([usage.ri_cycles, usage.ri_instructions]).filter(|n| n[0] > 0)
}

#[cfg(not(target_os = "macos"))]
fn cycles(_: u32) -> Option<[u64; 2]> {
    None
}

fn run(program: &Path, folder: &Path, args: &[&str], input: &[u8]) -> Run {
    let mut command = Command::new(program);
    command.arg(folder).args(args).env("LINES_CACHE", folder.join("cache")).env("LINES_KEYS", folder.join("keys"));
    finished(command, input)
}

fn build(source: &Path, args: &[&str]) -> Run {
    let mut command = Command::new(env!("CARGO"));
    command.current_dir(source).args(args);
    finished(command, b"")
}

fn finished(mut command: Command, input: &[u8]) -> Run {
    let start = Instant::now();
    #[allow(clippy::zombie_processes)]
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut stdin, mut stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let mut said = Vec::new();
    std::thread::scope(|scope| {
        scope.spawn(move || stdin.write_all(input).unwrap());
        stdout.read_to_end(&mut said).unwrap();
    });
    let cycles = cycles(child.id());
    let (mut status, mut usage) = (0, unsafe { std::mem::zeroed::<libc::rusage>() });
    assert_eq!(unsafe { libc::wait4(child.id() as i32, &mut status, 0, &mut usage) }, child.id() as i32);
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(status, 0, "{command:?}");
    let time = |t: libc::timeval| t.tv_sec as f64 * 1000.0 + t.tv_usec as f64 / 1000.0;
    let unit = if cfg!(target_os = "macos") { 1024.0 } else { 1.0 };
    Run { said, ms, cpu: time(usage.ru_utime) + time(usage.ru_stime), rss: usage.ru_maxrss as f64 / unit, cycles }
}

// WTN_BEFORE: another build to put beside this one.
fn programs() -> Vec<(&'static str, PathBuf)> {
    let before = std::env::var_os("WTN_BEFORE").map(|path| ("before.", path.into()));
    before.into_iter().chain([("", env!("CARGO_BIN_EXE_wtn").into())]).collect()
}

fn at(mut values: Vec<f64>, percent: usize) -> f64 {
    values.sort_by(f64::total_cmp);
    values[(values.len() * percent).div_ceil(100).max(1) - 1]
}

fn measured(name: &str, value: f64, unit: &str) {
    println!("measured {name} {value:.3} {unit}");
}

fn costs(name: &str, runs: &[Run]) {
    let all = |of: fn(&Run) -> f64| runs.iter().map(of).collect::<Vec<_>>();
    measured(&format!("{name}.ms"), at(all(|run| run.ms), 50), "ms");
    measured(&format!("{name}.cpu"), at(all(|run| run.cpu), 50), "ms");
    measured(&format!("{name}.rss"), at(all(|run| run.rss), 100), "KiB");
    measured(&format!("{name}.bytes"), runs[0].said.len() as f64, "bytes");
}

const ROUNDS: usize = 5;

#[test]
#[ignore = "a measurement"]
fn the_cost_of_a_large_snapshot() {
    let deposits: String = (0..1000).map(|i| format!("deposit u{i} {}\n", i + 1)).collect();
    let folder = Folder::new("snapshot", "", &deposits);
    let questions = |end: &str| (0..100_000).map(|i| format!("balance u{}{end}\n", i % 1000)).collect::<String>();
    let [plain, commented] = ["", " # next"].map(questions);
    for (program, path) in programs() {
        run(&path, &folder.0, &["audit"], b"");
        for (kind, questions) in [("plain", &plain), ("commented", &commented)] {
            let runs: Vec<Run> =
                (0..ROUNDS).map(|_| run(&path, &folder.0, &["snapshot", "-"], questions.as_bytes())).collect();
            for run in &runs {
                let mut wrong = 0;
                let mut rows = 0;
                for (i, line) in std::str::from_utf8(&run.said).unwrap().lines().enumerate() {
                    let row: Value = serde_json::from_str(line).unwrap();
                    let i = i % 1000;
                    let right = json!({"who":format!("u{i}"),"has":i + 1,"can_withdraw":null,"today":0,"held":[]});
                    wrong += usize::from(row != right);
                    rows += 1;
                }
                assert_eq!((rows, wrong), (100_000, 0));
            }
            costs(&format!("snapshot.{program}{kind}"), &runs);
        }
    }
}

fn quoted(count: usize, sellers: usize) -> Folder {
    let mut needs = "need n by ann wants".to_string();
    (0..count).for_each(|i| write!(needs, " t{i}").unwrap());
    needs.push('\n');
    (0..count).for_each(|i| writeln!(needs, "product p{i} by m{:03}x gives t{i} cost=5", i % sellers).unwrap());
    let mut deals = "deposit ann 100000\n".to_string();
    (0..sellers).for_each(|i| writeln!(deals, "deposit m{i:03}x 20").unwrap());
    Folder::new("quotes", &needs, &deals)
}

#[test]
#[ignore = "a measurement"]
fn the_cost_of_quotes_with_many_offers() {
    const QUOTES: usize = 10_000;
    for count in [1, 10, 100] {
        for (kind, sellers) in [("one_seller", 1), ("each_its_own", count)] {
            let folder = quoted(count, sellers);
            let input = "n\n".repeat(QUOTES);
            for (program, path) in programs() {
                let runs: Vec<Run> =
                    (0..ROUNDS).map(|_| run(&path, &folder.0, &["quote", "-"], input.as_bytes())).collect();
                let name = format!("quote.{program}{kind}.{count}");
                costs(&name, &runs);
                let said = std::str::from_utf8(&runs[0].said).unwrap();
                assert_eq!(said.lines().count(), QUOTES);
                let first: Value = serde_json::from_str(said.lines().next().unwrap()).unwrap();
                assert!(said.lines().all(|line| line == said.lines().next().unwrap()));
                assert!(first["quote_id"].is_string() && first["offers"].as_array().unwrap().len() == count);
                let short = usize::from(sellers == 1 && count > 1);
                let told = first["warnings"].to_string().matches("short bonds").count();
                measured(&format!("{name}.wrong"), (told.abs_diff(short) * QUOTES) as f64, "warnings");
            }
        }
    }
}

fn notes(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let files = fs::read_dir(folder.join("cache")).into_iter().flatten().map(|entry| entry.unwrap().path());
    let files = files.filter(|path| path.extension().is_some_and(|end| end == "note"));
    files.map(|path| (path.clone(), fs::read(path).unwrap())).collect()
}

fn deeds(text: &str) -> BTreeSet<String> {
    text.lines().filter(|line| line.starts_with("# give ")).map(str::to_string).collect()
}

fn spoken(line: &str) -> String {
    if line.starts_with('"') { serde_json::from_str(line).unwrap() } else { line.to_string() }
}

#[test]
#[ignore = "a measurement"]
fn the_cost_of_recovering_lost_instructions() {
    const AGAIN: usize = 10;
    let program = Path::new(env!("CARGO_BIN_EXE_wtn"));
    let mut wrong = BTreeMap::<&str, [usize; 3]>::new();
    for count in [1, 100, 1000] {
        for percent in [0, 1, 100usize] {
            let names: Vec<String> = (0..count).map(|i| format!("w{i:04}")).collect();
            let active = (count * percent).div_ceil(100);
            let mut deals = "deposit ann 10000000\njudge jo\n".to_string();
            names.iter().for_each(|who| writeln!(deals, "deposit {who} 1000").unwrap());
            // The first has more to do than one answer shows.
            for (i, who) in names.iter().take(active).enumerate() {
                let jobs = if i == 0 { 45 } else { 1 };
                (0..jobs).for_each(|job| writeln!(deals, "offer {who}.{job:02} ann 5 {who}").unwrap());
            }
            let folder = Folder::new("recover", "", &deals);
            let all = names.join(" ");
            let nexts: String = names.iter().map(|who| format!("next {who}\n")).collect();
            let (mut firsts, mut right) = (Vec::new(), BTreeMap::new());
            for way in ["next", "batch", "recover"] {
                let mut runs = Vec::new();
                for round in 0..AGAIN {
                    _ = fs::remove_dir_all(folder.0.join("cache"));
                    while run(program, &folder.0, &["poll", &all], b"").said != b"{}\n" {}
                    let before = notes(&folder.0);
                    let mut told = BTreeMap::new();
                    let run = match way {
                        "next" => {
                            let start = Instant::now();
                            let each = names.iter().map(|who| (who, run(program, &folder.0, &["next", who], b"")));
                            let mut sum = Run { said: Vec::new(), ms: 0.0, cpu: 0.0, rss: 0.0, cycles: None };
                            for (who, one) in each {
                                told.insert(who.clone(), deeds(std::str::from_utf8(&one.said).unwrap()));
                                sum.said.extend(&one.said);
                                (sum.cpu, sum.rss) = (sum.cpu + one.cpu, sum.rss.max(one.rss));
                            }
                            Run { ms: start.elapsed().as_secs_f64() * 1000.0, ..sum }
                        }
                        "batch" => {
                            let run = run(program, &folder.0, &["batch", "-"], nexts.as_bytes());
                            let lines = std::str::from_utf8(&run.said).unwrap().lines();
                            told.extend(names.iter().cloned().zip(lines.map(|line| deeds(&spoken(line)))));
                            run
                        }
                        _ => {
                            let run = run(program, &folder.0, &["recover", &all], b"");
                            let ready: BTreeMap<String, String> = serde_json::from_slice(&run.said).unwrap();
                            told.extend(ready.iter().map(|(who, text)| (who.clone(), deeds(text))));
                            run
                        }
                    };
                    told.retain(|_, deeds| !deeds.is_empty());
                    if way == "next" && round == 0 {
                        right = told.clone();
                        assert_eq!(right.len(), active);
                    }
                    let after = notes(&folder.0);
                    let changed =
                        after.iter().filter(|(path, note)| before.get(*path).unwrap_or(&Vec::new()) != *note).count();
                    let missing = right.iter().filter(|(who, deeds)| told.get(*who) != Some(deeds)).count();
                    let extra = told.keys().filter(|who| !right.contains_key(*who)).count();
                    let sum = wrong.entry(way).or_default();
                    *sum = [sum[0] + missing, sum[1] + extra, sum[2] + changed];
                    runs.push(run);
                }
                let name = format!("recover.{way}.{count}.{percent}");
                firsts.push((name.clone(), runs[0].ms));
                costs(&name, &runs[1..]);
                measured(&format!("{name}.p95"), at(runs.iter().map(|run| run.ms).collect(), 95), "ms");
                let processes = if way == "next" { count } else { 1 };
                measured(&format!("{name}.processes"), processes as f64, "processes");
            }
            for (name, ms) in firsts {
                measured(&format!("{name}.first"), ms, "ms");
            }
        }
    }
    for (way, [missing, extra, changed]) in wrong {
        measured(&format!("recover.{way}.missing"), missing as f64, "names");
        measured(&format!("recover.{way}.misplaced"), extra as f64, "names");
        measured(&format!("recover.{way}.changed"), changed as f64, "notes");
    }
}

fn answers(folder: &Path, options: &[&str], calls: &[(&str, Value)]) -> Vec<Value> {
    let start = json!({"jsonrpc":"2.0","method":"initialize","id":"start","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}});
    let mut input = format!("{start}\n{}\n", json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    for (id, (name, args)) in calls.iter().enumerate() {
        let call = json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}});
        writeln!(input, "{call}").unwrap();
    }
    let args: Vec<&str> = ["mcp"].iter().chain(options).copied().collect();
    let said = run(Path::new(env!("CARGO_BIN_EXE_wtn")), folder, &args, input.as_bytes()).said;
    let replies = std::str::from_utf8(&said).unwrap().lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
    replies.filter(|reply| reply["id"].is_u64()).map(|mut r| r["result"]["structuredContent"].take()).collect()
}

#[test]
fn shared_quotes_repeat_short_bonds_and_a_pick_still_chooses_them() {
    let needs = "product p by bob gives a cost=5\nproduct q by bob gives b cost=5\nproduct r by eve gives a b cost=11\n\
        need n by ann wants a b\nneed m by ann wants a b\nneed k by ann wants a b\n";
    let folder = Folder::new("shared", needs, "deposit ann 100\ndeposit bob 20\ndeposit eve 100\n");
    let pick = json!({"payer":"ann","sellers":["bob","eve"],"max_cost":20,"max_stake":20,"reserve":0});
    let told = answers(
        &folder.0,
        &[],
        &[
            ("quote", json!({"need":"n"})),
            ("quotes", json!({"needs":["m","n","k","m"]})),
            ("quotes", json!({"needs":["k","m"],"compact":true})),
            ("quotes", json!({"needs":["n","m"],"pick":pick})),
        ],
    );
    let short = json!(["short bonds: bob takes 2 at once, needs 40, has 20, lacks 20"]);
    assert_eq!(told[0]["warnings"], short, "{told:?}");
    for items in [&told[1]["items"], &told[2]["items"]] {
        assert!(items.as_array().unwrap().iter().all(|quote| quote["warnings"] == short), "{items}");
    }
    assert_eq!((&told[3]["eligible"], &told[3]["winner"]["warnings"]), (&json!(2), &short), "{}", told[3]);
}

fn million_deals() -> Folder {
    let mut needs = String::new();
    (0..2000)
        .for_each(|p| writeln!(needs, "product p{p} by m{} gives t{} cost={}", p % 500, p % 1000, 2 + p % 9).unwrap());
    let mut deals = String::new();
    (0..2000).for_each(|u| writeln!(deals, "deposit u{u} 10000000").unwrap());
    (0..500).for_each(|m| writeln!(deals, "deposit m{m} 100000000").unwrap());
    for deal in 0..1_000_000u64 {
        let p = deal * 7919 % 2000;
        let (who, price, maker) = (deal % 2000, 2 + p % 9, p % 500);
        writeln!(deals, "offer x{deal}.p{p} u{who} {price} m{maker}\nclaim x{deal}.p{p} m{maker}").unwrap();
        if deal % 10_000 == 9_999 {
            deals.push_str("day\n");
        }
    }
    Folder::new("million", &needs, &deals)
}

#[test]
#[ignore = "a measurement"]
fn the_costs_of_build_profiles() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let work = here.join("target/profiles");
    let source = work.join("source");
    _ = fs::remove_dir_all(&source);
    fs::create_dir_all(&source).unwrap();
    let copied = ["src", "crates", "tools", "examples", "tests", ".cargo", "Cargo.toml", "Cargo.lock"];
    let mut copy = Command::new("cp");
    copy.arg("-R").args(copied.map(|name| here.join(name))).arg(&source);
    assert!(copy.status().unwrap().success());
    let edited = source.join("src/mcp/tools/market.rs");
    let (code, text) = (fs::read_to_string(&edited).unwrap(), "Preview cost, funding split");
    assert!(code.contains(text));
    let profiles: [(&str, &[&str]); 9] = [
        ("incremental", &["incremental=true"]),
        ("incremental.deps1", &["incremental=true", "package.'*'.codegen-units=1"]),
        ("incremental.thin", &["incremental=true", "lto='thin'"]),
        ("units16", &["incremental=false"]),
        ("units1", &["incremental=false", "codegen-units=1"]),
        ("thin", &["incremental=false", "lto='thin'"]),
        ("thin.units1", &["incremental=false", "lto='thin'", "codegen-units=1"]),
        ("fat", &["incremental=false", "lto='fat'"]),
        ("fat.units1", &["incremental=false", "lto='fat'", "codegen-units=1"]),
    ];
    let wanted = std::env::var("WTN_PROFILES").unwrap_or_default();
    let profiles: Vec<_> =
        profiles.into_iter().filter(|(name, _)| wanted.is_empty() || wanted.split(',').any(|w| w == *name)).collect();
    let mut runs: Vec<Vec<Run>> = profiles.iter().map(|_| Vec::new()).collect();
    for round in 0..=ROUNDS {
        fs::write(&edited, code.replace(text, &format!("{text} {round}"))).unwrap();
        for ((name, settings), builds) in profiles.iter().zip(&mut runs) {
            let target = work.join(name);
            let configs: Vec<String> = settings.iter().map(|one| format!("profile.release.{one}")).collect();
            let mut args = vec!["build", "--quiet", "--locked", "--release", "--bin", "wtn", "--target-dir"];
            args.push(target.to_str().unwrap());
            configs.iter().for_each(|config| args.extend(["--config", config]));
            let build = build(&source, &args);
            // The first one builds everything.
            if round > 0 {
                builds.push(build);
            }
        }
    }
    for ((name, _), builds) in profiles.iter().zip(&runs) {
        costs(&format!("profile.{name}.build"), builds);
        let size = fs::metadata(work.join(name).join("release/wtn")).unwrap().len();
        measured(&format!("profile.{name}.size"), size as f64 / 1024.0, "KiB");
    }
    let (deals, quotes) = (million_deals(), quoted(10, 10));
    let many = "n\n".repeat(10_000);
    let works: [(&str, &Folder, &[&str], &[u8]); 2] =
        [("replay", &deals, &["audit"], b""), ("quotes", &quotes, &["quote", "-"], many.as_bytes())];
    for (kind, folder, args, input) in works {
        let mut runs: Vec<Vec<Run>> = profiles.iter().map(|_| Vec::new()).collect();
        for _ in 0..ROUNDS {
            for ((name, _), runs) in profiles.iter().zip(&mut runs) {
                _ = fs::remove_dir_all(folder.0.join("cache"));
                runs.push(run(&work.join(name).join("release/wtn"), &folder.0, args, input));
            }
        }
        for ((name, _), runs) in profiles.iter().zip(&runs) {
            let name = format!("profile.{name}.{kind}");
            costs(&name, runs);
            for (i, unit) in ["Gcycles", "Ginstructions"].into_iter().enumerate() {
                let counts: Option<Vec<f64>> = runs.iter().map(|run| Some(run.cycles?[i] as f64 / 1e9)).collect();
                if let Some(counts) = counts {
                    measured(&format!("{name}.{}", unit.to_lowercase()), at(counts, 50), unit);
                }
            }
        }
    }
}

/// Sellers of x, each dearer than the one before. The first `failing` of them have nothing for a bond.
fn market_of_failing_sellers(name: &str, sellers: usize, failing: usize) -> Folder {
    let mut needs = "need n by ann wants x\n".to_string();
    (0..sellers).for_each(|i| writeln!(needs, "product p{i} by m{i:03}x gives x cost={}", 2 + i).unwrap());
    let mut deals = "deposit ann 100000\n".to_string();
    (failing..sellers).for_each(|i| writeln!(deals, "deposit m{i:03}x 1000").unwrap());
    Folder::new(name, &needs, &deals)
}

/// The offer a quote of that market has to make.
fn offer_after(failing: usize) -> String {
    format!("offer n.p{failing} ann {} m{failing:03}x", 2 + failing)
}

/// The longest search queue of needs for that market. No quote tells it, so needs is asked here, and refuses
/// the same sellers as a quote does.
fn longest_queue(folder: &Folder, failing: usize) -> usize {
    let file = folder.0.join("market.needs");
    let mut store = lines::Store::<needs::Document>::with_keys(file.to_str().unwrap(), "none".into());
    let broke: BTreeSet<String> = (0..failing).map(|i| format!("m{i:03}x")).collect();
    let plan = needs::priced_offers(
        store.read().unwrap(),
        "n",
        &needs::Held::default(),
        &needs::Known::default(),
        |product| !broke.contains(product.by),
        |_, _| None,
        0,
    )
    .unwrap();
    assert_eq!(plan.lines[1..], [offer_after(failing)]);
    plan.queued
}

#[test]
fn the_search_queue_of_a_quote_holds_at_most_one_entry_for_each_seller() {
    for sellers in [3, 100] {
        for failing in [0, 1, 2] {
            let folder = market_of_failing_sellers("queue", sellers, failing);
            let quote = run(Path::new(env!("CARGO_BIN_EXE_wtn")), &folder.0, &["quote", "n"], b"");
            let quote: Value = serde_json::from_slice(&quote.said).unwrap();
            assert_eq!(quote["offers"], json!([offer_after(failing)]));
            // When the first seller passes there is no search. Otherwise all who take nothing wait at once.
            assert_eq!(longest_queue(&folder, failing), if failing == 0 { 0 } else { sellers });
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn the_cost_of_quotes_whose_first_sellers_fail() {
    for sellers in [3, 100] {
        for failing in [0, 1, 2] {
            let folder = market_of_failing_sellers("failing", sellers, failing);
            let input = "n\n".repeat(10_000);
            let path = Path::new(env!("CARGO_BIN_EXE_wtn"));
            let runs: Vec<Run> = (0..ROUNDS).map(|_| run(path, &folder.0, &["quote", "-"], input.as_bytes())).collect();
            let first: Value = serde_json::from_slice(runs[0].said.split(|b| *b == b'\n').next().unwrap()).unwrap();
            assert_eq!(first["offers"], json!([offer_after(failing)]));
            costs(&format!("quote.of{sellers}.failing{failing}"), &runs);
            let queued = longest_queue(&folder, failing) as f64;
            measured(&format!("quote.of{sellers}.failing{failing}.queue"), queued, "entries");
        }
    }
}
