// #26: what confirming 256 mixed orders takes, full reply against summary, alone and while others wait.
use super::*;
use std::fmt::Write as _;
use std::sync::Barrier;

const ORDERS: usize = 256;
const REPEATS: usize = 8;

// `ORDERS` orders in `groups` groups, each with rules and a reward of its own.
fn order_groups(buyer: usize, groups: usize) -> Value {
    let size = ORDERS / groups;
    (0..groups)
        .map(|g| {
            let ids: Vec<String> = (0..size).map(|i| format!("o{buyer}-{}", g * size + i)).collect();
            json!({"ids":ids,"reward":2 + g % 5,"rules":format!("starts item{g}")})
        })
        .collect()
}

#[derive(Default)]
struct Seen {
    preview_us: Vec<u64>,
    commit_us: Vec<u64>,
    peak: Vec<u64>,
    waiting: Vec<Memory>,
    idle: Vec<Memory>,
    wire: u64,
    calls: u64,
    refused: u64,
    events: u64,
    confirmed: u64,
}

// Every buyer previews and waits, then all confirm at once. A buyer who lost the revision previews again.
fn confirm(dir: &Dir, buyers: usize, groups: usize, summary: bool, seen: &mut Seen) {
    let ledger: String = (0..buyers).map(|b| format!("deposit b{b} 100000\n")).collect();
    dir.write(&ledger);
    let gate = Barrier::new(buyers);
    let results = thread::scope(|scope| {
        let gate = &gate;
        let all: Vec<_> = (0..buyers)
            .map(|b| {
                scope.spawn(move || {
                    let mut mcp = Mcp::open(&dir.0, &["--as", &format!("b{b}")]);
                    let mut args = json!({"groups":order_groups(b, groups),"summary":summary});
                    let start = Instant::now();
                    let mut preview = mcp.call(None, "want_groups", args.clone());
                    let preview_us = micros(start);
                    gate.wait();
                    let waiting = memory(mcp.pid());
                    gate.wait();
                    let (start, mut refused) = (Instant::now(), 0);
                    let receipt = loop {
                        args["commit_revision"] = preview["revision"].clone();
                        match mcp.try_call(None, "want_groups", args.clone()) {
                            Ok(receipt) => break receipt,
                            Err(error) => assert!(error.starts_with("ledger_changed"), "{error}"),
                        }
                        refused += 1;
                        assert!(start.elapsed() < WAIT, "buyer {b} never confirmed");
                        args.as_object_mut().unwrap().remove("commit_revision");
                        preview = mcp.call(None, "want_groups", args.clone());
                    };
                    let commit_us = micros(start);
                    assert_eq!((&receipt["status"], &receipt["count"]), (&json!("offered"), &json!(ORDERS)));
                    assert_eq!(receipt.get("groups").is_none(), summary);
                    gate.wait();
                    let idle = memory(mcp.pid());
                    let numbers = [preview_us, commit_us, refused, mcp.sent + mcp.received, mcp.calls - 1];
                    (numbers, waiting, idle, mcp.close())
                })
            })
            .collect();
        all.into_iter().map(|buyer| buyer.join().unwrap()).collect::<Vec<_>>()
    });
    for ([preview_us, commit_us, refused, wire, calls], waiting, idle, peak) in results {
        seen.preview_us.push(preview_us);
        seen.commit_us.push(commit_us);
        seen.refused += refused;
        seen.wire += wire;
        seen.calls += calls;
        seen.waiting.push(waiting);
        seen.idle.push(idle);
        seen.peak.push(peak);
        seen.confirmed += 1;
    }
    let written = dir.read();
    assert_eq!(written.lines().filter(|line| line.starts_with("offer ")).count(), buyers * ORDERS);
    seen.events += (written.len() - ledger.len()) as u64;
}

fn report(name: &str, seen: &Seen) {
    for (what, values) in [("preview", &seen.preview_us), ("confirm", &seen.commit_us)] {
        measured(&format!("{name}.{what}.p50"), percentile(values, 50), "us/session");
        measured(&format!("{name}.{what}.p95"), percentile(values, 95), "us/session");
    }
    measured(&format!("{name}.peak.p50"), percentile(&seen.peak, 50), "KiB/process");
    measured(&format!("{name}.peak.max"), seen.peak.iter().max().unwrap(), "KiB/process");
    for (what, all) in [("waiting", &seen.waiting), ("idle", &seen.idle)] {
        let private: Vec<u64> = all.iter().map(|m| m.private).collect();
        let resident: Vec<u64> = all.iter().map(|m| m.resident).collect();
        measured(&format!("{name}.{what}.private.p50"), percentile(&private, 50), "KiB/process");
        measured(&format!("{name}.{what}.resident.p50"), percentile(&resident, 50), "KiB/process");
    }
    measured(&format!("{name}.wire"), seen.wire / seen.confirmed, "bytes/confirm");
    measured(&format!("{name}.calls"), seen.calls as f64 / seen.confirmed as f64, "calls/confirm");
    measured(&format!("{name}.refused"), seen.refused, "refusals/run");
    println!("answered {name}.confirmed = {} of {}", seen.confirmed, seen.peak.len());
}

fn measure(buyers: usize) {
    under("alone", buyers, buyers, buyers, "confirm-call-to-receipt");
    for groups in [1, 8, 64, 256] {
        let mut seen = [Seen::default(), Seen::default()];
        for at in 0..REPEATS {
            // Each view goes first as often as the other.
            for summary in [at % 2, 1 - at % 2] {
                let dir = Dir::new(&format!("confirm-{buyers}-{groups}-{at}-{summary}"));
                confirm(&dir, buyers, groups, summary == 1, &mut seen[summary]);
            }
        }
        for (view, seen) in ["full", "summary"].into_iter().zip(&seen) {
            let name = format!("confirm.s{buyers}.g{groups}.{view}");
            report(&name, seen);
            measured(&format!("{name}.events"), seen.events / seen.confirmed, "bytes/confirm");
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn crowd_confirm_single() {
    measure(1);
}

#[test]
#[ignore = "a measurement"]
fn crowd_confirm_concurrent() {
    measure(8);
}

// Peak memory of a process that only previews and of one that only confirms, on a small and a large
// ledger: the difference is what building events and copying the ledger take.
#[test]
#[ignore = "a measurement"]
fn crowd_confirm_split() {
    under("alone", 1, 1, 1, "one-call-per-process");
    for old in [0, 50_000] {
        let mut ledger = String::from("deposit b0 1000000\n");
        for i in 0..old {
            writeln!(ledger, "offer old{i} b0 2 {}", proof("x")).unwrap();
        }
        let (mut replay, mut preview, mut commit) = (Vec::new(), Vec::new(), Vec::new());
        let mut events = 0;
        for at in 0..REPEATS {
            let dir = Dir::new(&format!("confirm-split-{old}-{at}"));
            dir.write(&ledger);
            // Replaying a large ledger takes the most: both processes start from the snapshot this leaves.
            let mut warm = Mcp::open(&dir.0, &["--as", "b0"]);
            warm.call(None, "ledger_head", json!({}));
            replay.push(warm.close());
            let mut args = json!({"groups":order_groups(0, ORDERS),"summary":true});
            let mut first = Mcp::open(&dir.0, &["--as", "b0"]);
            args["commit_revision"] = first.call(None, "want_groups", args.clone())["revision"].clone();
            preview.push(first.close());
            let mut second = Mcp::open(&dir.0, &["--as", "b0"]);
            assert_eq!(second.call(None, "want_groups", args)["status"], "offered");
            commit.push(second.close());
            events = dir.read().len() - ledger.len();
        }
        let name = format!("confirm.split.ledger{old}");
        measured(&format!("{name}.replay.peak"), percentile(&replay, 50), "KiB/process");
        measured(&format!("{name}.preview.peak"), percentile(&preview, 50), "KiB/process");
        measured(&format!("{name}.commit.peak"), percentile(&commit, 50), "KiB/process");
        let more = percentile(&commit, 50) as i64 - percentile(&preview, 50) as i64;
        measured(&format!("{name}.events_and_copy"), more, "KiB/process");
        measured(&format!("{name}.size"), ledger.len(), "bytes/ledger");
        measured(&format!("{name}.events"), events, "bytes/confirm");
        println!("answered {name}.orders = {ORDERS}");
    }
}

// Eight sessions confirm the same reviewed groups at once: one writes, and the money is settled once.
#[test]
fn concurrent_group_confirms_succeed_once_and_settle() {
    let dir = Dir::new("confirm-once");
    let start = "deposit p 100\n";
    dir.write(start);
    let groups = json!([
        {"ids":["a","b"],"reward":10,"rules":"starts done","maker":"m"},
        {"ids":["c"],"reward":50,"rules":"starts done"}
    ]);
    let gate = Barrier::new(8);
    let receipts = thread::scope(|scope| {
        let (gate, groups, dir) = (&gate, &groups, &dir);
        let all: Vec<_> = (0..8)
            .map(|i| {
                scope.spawn(move || {
                    let mut mcp = Mcp::open(&dir.0, &["--as", "p"]);
                    let mut args = json!({"groups":groups,"summary":i % 2 == 0});
                    let preview = mcp.call(None, "want_groups", args.clone());
                    args["commit_revision"] = preview["revision"].clone();
                    gate.wait();
                    let receipt = mcp.try_call(None, "want_groups", args.clone());
                    gate.wait();
                    // Without the old revision the same orders are refused as duplicates.
                    args.as_object_mut().unwrap().remove("commit_revision");
                    let again = mcp.try_call(None, "want_groups", args);
                    assert!(again.unwrap_err().starts_with("duplicate or existing order"));
                    mcp.close();
                    receipt
                })
            })
            .collect();
        all.into_iter().map(|session| session.join().unwrap()).collect::<Vec<_>>()
    });
    let (won, lost): (Vec<_>, Vec<_>) = receipts.into_iter().partition(Result::is_ok);
    assert_eq!((won.len(), lost.len()), (1, 7));
    assert!(lost.iter().all(|r| r.as_ref().unwrap_err().starts_with("ledger_changed")), "{lost:?}");
    let receipt = won[0].as_ref().unwrap();
    assert_eq!((&receipt["total"], &receipt["count"]), (&json!(70), &json!(3)));
    assert_eq!(dir.read().lines().filter(|line| line.starts_with("offer ")).count(), 3);
    let mut maker = Mcp::open(&dir.0, &["--as", "m"]);
    for id in ["a", "b", "c"] {
        maker.call(None, "give", json!({"id":id,"text":format!("done {id}")}));
    }
    let balances = maker.call(None, "balances", json!({"people":["p","m"]}));
    let audit = maker.call(None, "audit", json!({}));
    // Of the 100, 30 stay with the payer. The 70 reserved are now the maker's and the fees.
    assert_eq!(balances["accounts"]["p"]["earned"], 30);
    let earned = balances["accounts"]["m"]["earned"].as_u64().unwrap();
    assert_eq!((&audit["adds_up"], &audit["places"]["held"]), (&json!(true), &json!(0)));
    assert_eq!(earned + audit["places"]["fees"].as_u64().unwrap(), 70);
    maker.close();
}
