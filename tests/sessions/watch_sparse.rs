// #33: a watch of many numbers of which few are offered, from the outside: what is ranked and paid, how long the first
// preview takes and the most memory. The ways to search are compared in src/mcp/watching.rs.
use super::*;
use lines::dice::Dice;
use std::cmp::Reverse;
use std::fmt::Write as _;

const SHARES: [u64; 4] = [1, 10, 50, 100];

#[derive(Clone, Copy, Debug)]
enum Layout {
    Dense,
    Holes,
    // From four digits to five: the order by name is not the order by number.
    Grow,
}
const LAYOUTS: [(&str, Layout); 3] = [("dense", Layout::Dense), ("holes", Layout::Holes), ("grow", Layout::Grow)];

struct Paid {
    prepare_us: u64,
    peak: u64,
    count: usize,
}

fn run(name: &str, layout: Layout, count: usize, share: u64) -> Paid {
    let mut dice = Dice(share + count as u64);
    let (ids, numbers): (Value, Vec<usize>) = match layout {
        Layout::Dense => (json!({"prefix":"j","first":"100000","count":count}), (100_000..100_000 + count).collect()),
        Layout::Grow => {
            (json!({"prefix":"j","first":"9000","count":count,"grow":true}), (9000..9000 + count).collect())
        }
        Layout::Holes => {
            let gaps: Vec<usize> = (1..count).map(|_| 1 + dice.roll(5) as usize).collect();
            let text = gaps.iter().map(usize::to_string).collect::<Vec<_>>().join(" ");
            let mut numbers = vec![100_000];
            gaps.iter().for_each(|gap| numbers.push(numbers.last().unwrap() + gap));
            (json!({"prefix":"j","first":"100000","gaps":text}), numbers)
        }
    };
    let dir = Dir::new(name);
    let mut text = String::from("deposit p 1000000000\n");
    for k in 0..2 {
        let delivery = format!("x{k}");
        writeln!(text, "offer src{k} p 10 {}\nprove src{k} m {}", proof(&delivery), hex(&delivery)).unwrap();
    }
    dir.write(&text);
    let mut mcp = Mcp::open(&dir.0, &["--as", "m"]);
    let watch = mcp.call(None, "watch_phases", json!({"ids":ids,"counts_only":true}))["watch"].take();
    let (mut offers, mut open) = (String::new(), Vec::new());
    for number in numbers {
        if dice.roll(100) >= share {
            continue;
        }
        let (id, reward, source) = (format!("j{number}"), 20 + dice.roll(300), dice.roll(2));
        writeln!(offers, "offer {id} p {reward} {}", proof(&format!("x{source}"))).unwrap();
        if dice.roll(20) == 0 {
            writeln!(offers, "cancel {id} p").unwrap();
        } else {
            open.push((Reverse(reward - deals::fee(reward)), Reverse(reward), id, source));
        }
    }
    // Nobody watches these.
    (0..count / 10).for_each(|i| writeln!(offers, "offer other{i} p 900 {}", proof("x0")).unwrap());
    dir.append(&offers);
    mcp.call(None, "ledger_head", json!({}));
    let args = json!({"watch":watch,"unit_cost":0,"min_margin":1,"limit":32768,"max_event_bytes":1 << 20,
        "prepare":true,"range_ids":true});
    let start = Instant::now();
    let plan = mcp.call(None, "reuse_exact", args);
    let prepare_us = micros(start);
    open.sort();
    let earned: u64 = open.iter().map(|order| order.0.0).sum();
    assert_eq!((&plan["earned"], &plan["eligible"]), (&json!(earned), &json!(true)));
    let before = dir.read();
    let paid = mcp.call(None, "commit_exact", json!({"ticket":plan["ticket"],"summary":true}));
    assert_eq!(paid["earnings"]["counts"], json!({"paid":open.len()}));
    let mut expected = before;
    open.iter().for_each(|(.., id, source)| writeln!(expected, "reuse {id} m src{source}").unwrap());
    assert!(dir.read() == expected, "{layout:?} {share}: another order, source or job was paid");
    Paid { prepare_us, peak: mcp.close(), count: open.len() }
}

#[test]
fn sparse_watches_pay_each_offered_job_in_rank_order() {
    for (name, layout) in LAYOUTS {
        // Below 4096 the watch is walked, above it the index of offers is visited while few are offered.
        for (count, share) in [(600, 10), (5000, 1), (5000, 50)] {
            assert!(run(&format!("sparse-{name}-{count}-{share}"), layout, count, share).count > 0);
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn crowd_sparse() {
    under("alone", 1, 1, 1, "first-preview");
    for (name, layout) in LAYOUTS {
        for share in SHARES {
            let runs: Vec<Paid> =
                (0..9).map(|i| run(&format!("sparse-m-{name}-{share}-{i}"), layout, 32768, share)).collect();
            let times: Vec<u64> = runs.iter().map(|run| run.prepare_us).collect();
            let peaks: Vec<u64> = runs.iter().map(|run| run.peak).collect();
            measured(&format!("sparse.tool.{name}.{share}.prepare.p50"), percentile(&times, 50), "us/preview");
            measured(&format!("sparse.tool.{name}.{share}.prepare.p95"), percentile(&times, 95), "us/preview");
            measured(&format!("sparse.tool.{name}.{share}.peak"), percentile(&peaks, 50), "KiB/process");
            println!("answered sparse.tool.{name}.{share}.paid = {}", runs[0].count);
        }
    }
}
