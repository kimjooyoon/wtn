// #8: total cost per adoption of A each team makes its own, B one result shared through a repository and
// CI, C one WTN order delivered to every team and checked by the same CI. Responses are fixed and replayed;
// teams are mock operators. Costs are milli-units of an abstract cost unit; points are counted apart.
use super::*;
use std::{collections::BTreeSet, time::Instant};

const PRODUCE: u64 = 100_000;
const APPLY: u64 = 100;
const LIMIT_S: u64 = 60;
const REWARD: u64 = 20;
const TRIES: u64 = 3;
// The public input, the rule that WTN pays by, and the cases that each team's CI runs.
const RULE: &str = "starts report";
const CASES: [&str; 3] = ["a=1", "b=2", "c=3"];
const GOOD: &str = "report a=1 b=2 c=3";
const POOR: &str = "report a=1";
const WRONG: &str = "draft";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Path {
    Own,
    Shared,
    Order,
}

#[derive(Clone, Copy)]
struct Luck {
    wrong: u64, // percent of productions that answer wrongly or too late
    flaky: u64, // percent of CI runs that fail once and are retried
    idle: u64,  // percent of teams that get the result and never apply it
    poor: bool, // the common result passes the order's rule and fails the CI
}

const CLEAN: Luck = Luck { wrong: 0, flaky: 0, idle: 0, poor: false };
const ROUGH: Luck = Luck { wrong: 20, flaky: 10, idle: 5, poor: false };

#[derive(Default)]
struct Seen {
    milli: u64,
    teams: u64,
    adopted: BTreeSet<(u64, String)>,
    quality: u64, // CI cases passed by what teams applied
    applied: u64,
    calls: u64,
    bytes: u64,
    retries: u64,
    points: (u64, u64), // free, earned
    latency_us: Vec<u64>,
    rows: Vec<Value>,
}

impl Seen {
    fn per_adoption(&self) -> Option<f64> {
        (!self.adopted.is_empty()).then(|| self.milli as f64 / self.adopted.len() as f64 / 1000.0)
    }
}

fn passed(text: &str) -> u64 {
    CASES.iter().filter(|case| text.split(' ').any(|word| word == **case)).count() as u64
}

// One CI run of one version by one team. Only a passing run is adoption, once per team and version.
fn ci(adopted: &mut BTreeSet<(u64, String)>, team: u64, text: &str) -> bool {
    let ok = passed(text) == CASES.len() as u64;
    if ok {
        adopted.insert((team, deals::hash(text.as_bytes()).to_string()));
    }
    ok
}

fn times(a: Option<f64>, c: Option<f64>) -> Option<f64> {
    Some(a? / c?)
}

// A gain only if cheaper and no worse than the baseline's quality.
fn is_improvement(ratio: Option<f64>, quality: f64, base: f64) -> bool {
    ratio.is_some_and(|ratio| ratio > 1.0) && quality >= base
}

// Replayed responses of one maker until one is in time and accepted; every try costs.
fn produce(seed: u64, maker: u64, luck: Luck, mut accept: impl FnMut(&str) -> bool) -> (u64, Option<&'static str>) {
    for attempt in 0..TRIES {
        let mut dice = dice(&[seed, 1, maker, attempt]);
        let seconds = 1 + dice.roll(LIMIT_S);
        let is_bad = dice.roll(100) < luck.wrong;
        let text = match (is_bad, luck.poor) {
            (true, _) => WRONG,
            (false, true) => POOR,
            (false, false) => GOOD,
        };
        // A late answer is as useless as a wrong one; the clean case is never late.
        let is_late = luck.wrong > 0 && seconds > LIMIT_S * (100 - luck.wrong / 4) / 100;
        if !is_late && accept(text) {
            return (attempt + 1, Some(text));
        }
    }
    (TRIES, None)
}

fn run(path: Path, teams: u64, seed: u64, luck: Luck) -> Seen {
    let mut seen = Seen { teams, ..Seen::default() };
    let dir = Dir::new(&format!("cost-{path:?}-{teams}-{seed}-{}{}{}", luck.wrong, luck.idle, u64::from(luck.poor)));
    let mut market = None;
    let mut common = None;
    let started = Instant::now();
    match path {
        Path::Own => {}
        Path::Shared => {
            let (tries, text) = produce(seed, 0, luck, |text| text != WRONG);
            seen.milli += tries * PRODUCE;
            seen.retries += tries - 1;
            if let Some(text) = text {
                std::fs::write(dir.0.join("result"), text).unwrap();
                common = Some(text.to_string());
            }
        }
        Path::Order => {
            let (check, proof) = rules(RULE);
            let mut ledger = format!("{check}\n");
            for team in 0..teams {
                ledger += &format!("deposit team{team} {REWARD}\noffer o{team} team{team} {REWARD} {proof}\n");
            }
            dir.write(&ledger);
            let mut maker = Mcp::open(&dir, Some("maker"));
            // The real ledger refuses what breaks the order's rule.
            let (tries, text) =
                produce(seed, 0, luck, |text| maker.call("give", json!({"id":"o0","text":text})).is_ok());
            seen.milli += tries * PRODUCE;
            seen.retries += tries - 1;
            if text.is_some() {
                let ids: Vec<String> = (1..teams).map(|team| format!("o{team}")).collect();
                for some in ids.chunks(64) {
                    maker.call("reuse_many", json!({"source":"o0","ids":some})).unwrap();
                }
                common = text.map(str::to_string);
            }
            (seen.calls, seen.bytes) = (maker.calls, maker.bytes);
            market = Some(Mcp::open(&dir, None));
        }
    }
    let making_us = started.elapsed().as_micros() as u64;
    for team in 0..teams {
        let started = Instant::now();
        let (mut calls, mut bytes, mut produced, mut retries) = (0, 0, 0, 0);
        let text = match (path, &mut market) {
            (Path::Own, _) => {
                let (tries, text) = produce(seed, team, luck, |text| text != WRONG);
                (produced, retries) = (tries * PRODUCE, tries - 1);
                text.map(str::to_string)
            }
            (Path::Shared, _) => common.as_ref().map(|_| {
                let text = std::fs::read_to_string(dir.0.join("result")).unwrap();
                (calls, bytes) = (1, text.len() as u64);
                text
            }),
            (Path::Order, Some(market)) => common.as_ref().map(|_| {
                let before = market.bytes;
                let read = market.call("read", json!({"id":format!("o{team}")})).unwrap();
                (calls, bytes) = (1, market.bytes - before);
                read["value"].as_str().unwrap().to_string()
            }),
            (Path::Order, None) => unreachable!(),
        };
        let (mut verify, mut adopted) = (0, false);
        let mut dice = dice(&[seed, 2, team]);
        if let Some(text) = &text
            && dice.roll(100) >= luck.idle
        {
            verify = APPLY;
            if dice.roll(100) < luck.flaky {
                (verify, retries) = (verify + APPLY, retries + 1);
            }
            adopted = ci(&mut seen.adopted, team, text);
            seen.quality += passed(text);
            seen.applied += 1;
        }
        let latency = started.elapsed().as_micros() as u64 + if team == 0 { making_us } else { 0 };
        let points = if path == Path::Order && common.is_some() { deals::fee(REWARD) } else { 0 };
        let earned = if points > 0 { REWARD - points } else { 0 };
        seen.milli += produced + verify;
        seen.retries += retries;
        (seen.calls, seen.bytes) = (seen.calls + calls, seen.bytes + bytes);
        seen.points.1 += earned;
        seen.latency_us.push(latency);
        seen.rows.push(json!({
            "order": format!("o{team}"), "artifact": text.as_ref().map(|t| deals::hash(t.as_bytes()).to_string()),
            "run": format!("{path:?}-{seed}-{team}"), "team": team, "path": format!("{path:?}"),
            "calls": calls, "bytes": bytes, "latency_us": latency, "retries": retries,
            "produce_milli": produced, "verify_milli": verify, "human_review_s": null, "tokens": null,
            "unit_price": null, "free_points": 0, "earned_points": earned, "adopted": adopted, "operator": "mock"
        }));
    }
    if path == Path::Order {
        dir.audit();
    }
    drop(market);
    seen
}

// The cost model alone: `share` percent of production is common to all teams, all of which adopt.
fn modelled(teams: u64, share: u64, tries: u64) -> (f64, f64) {
    let own = (tries * PRODUCE) as f64;
    let common = (tries * PRODUCE * share) as f64 / 100.0;
    let each = (tries * PRODUCE * (100 - share)) as f64 / 100.0 + APPLY as f64;
    (own, common / teams as f64 + each)
}

#[test]
fn a_version_counts_once_per_team_and_only_when_applied() {
    let mut adopted = BTreeSet::new();
    for _ in 0..3 {
        assert!(ci(&mut adopted, 7, GOOD));
    }
    assert_eq!(adopted.len(), 1);
    let delivered_only = run(Path::Order, 3, 1, Luck { idle: 100, ..CLEAN });
    assert_eq!((delivered_only.adopted.len(), delivered_only.per_adoption()), (0, None));
    assert_eq!(times(Some(100.0), delivered_only.per_adoption()), None);
}

#[test]
fn a_common_result_for_a_thousand_is_500_times_cheaper_and_failures_cost() {
    let ratio = |share, tries| {
        let (a, c) = modelled(1000, share, tries);
        a / c
    };
    assert_eq!(ratio(100, 1), 500.0);
    assert!((ratio(80, 1) - 4.955).abs() < 0.001, "{}", ratio(80, 1));
    assert!(ratio(0, 1) < 1.0 && ratio(0, 1) > 0.99);
    // A retried apply and a retried production of the common result.
    let retried = (PRODUCE as f64) / ((2 * PRODUCE) as f64 / 1000.0 + 2.0 * APPLY as f64);
    assert!(retried < 500.0);
    // Run with failures, each path pays more per adoption than without.
    for path in [Path::Own, Path::Shared, Path::Order] {
        let (clean, rough) = (run(path, 20, 1, CLEAN).per_adoption(), run(path, 20, 1, ROUGH).per_adoption());
        assert!(rough > clean, "{path:?} {rough:?} {clean:?}");
    }
}

#[test]
fn lower_quality_is_no_improvement_and_the_ledger_adds_up() {
    let own = run(Path::Own, 3, 1, CLEAN);
    let order = run(Path::Order, 3, 1, CLEAN);
    let shared = run(Path::Shared, 3, 1, CLEAN);
    let quality = |seen: &Seen| seen.quality as f64 / seen.applied as f64;
    let ratio = times(own.per_adoption(), order.per_adoption());
    assert!(is_improvement(ratio, quality(&order), quality(&own)), "{ratio:?}");
    assert_eq!(shared.per_adoption(), order.per_adoption());
    assert_eq!(order.points, (0, 3 * (REWARD - deals::fee(REWARD))));
    // Paid by the order's rule, refused by every team's CI.
    let poor = run(Path::Order, 3, 1, Luck { poor: true, ..CLEAN });
    assert_eq!(poor.per_adoption(), None);
    assert!(!is_improvement(Some(2.0), quality(&poor), quality(&own)));
    for row in order.rows {
        assert!(row["tokens"].is_null() && row["unit_price"].is_null());
        assert!(!row.to_string().contains(GOOD));
    }
}

#[test]
#[ignore = "a measurement"]
fn the_cost_per_adoption() {
    const TEAMS: u64 = 1000;
    answered("cost.unit", "abstract units, produce=100 apply=0.1, mock operators, responses replayed, not cash");
    answered("cost.tokens_unit_price_human_review", "null (not observed)");
    for share in [0, 80, 100] {
        let (a, c) = modelled(TEAMS, share, 1);
        answered(&format!("cost.model.share{share}.a_over_c"), format!("{:.3}", a / c));
    }
    let mut raw = String::new();
    for (name, luck) in [("clean", CLEAN), ("rough", ROUGH), ("poor", Luck { poor: true, ..ROUGH })] {
        let (mut over_c, mut b_over_c, mut latency) = (vec![], vec![], vec![]);
        let mut quality = [0.0; 3];
        for seed in 1..=3 {
            let all = [Path::Own, Path::Shared, Path::Order].map(|path| run(path, TEAMS, seed, luck));
            for (at, (seen, path)) in all.iter().zip(["a", "b", "c"]).enumerate() {
                let key = format!("cost.{name}.seed{seed}.{path}");
                match seen.per_adoption() {
                    Some(cost) => measured(&format!("{key}.per_adoption"), format!("{cost:.3}"), "units"),
                    None => answered(&format!("{key}.per_adoption"), "null"),
                }
                answered(&format!("{key}.success"), format!("{}/{}", seen.adopted.len(), seen.teams));
                measured(&format!("{key}.calls"), seen.calls, "calls");
                measured(&format!("{key}.bytes"), seen.bytes, "bytes");
                measured(&format!("{key}.retries"), seen.retries, "retries");
                answered(&format!("{key}.points_free_earned"), format!("{}/{}", seen.points.0, seen.points.1));
                quality[at] += seen.quality as f64 / seen.applied.max(1) as f64 / 3.0;
                raw.extend(seen.rows.iter().map(|row| row.to_string() + "\n"));
            }
            over_c.extend(times(all[0].per_adoption(), all[2].per_adoption()).map(|r| (r * 1000.0) as u64));
            b_over_c.extend(times(all[1].per_adoption(), all[2].per_adoption()).map(|r| (r * 1000.0) as u64));
            latency.extend(all[2].latency_us.iter().copied());
        }
        for (ratio, values) in [("a_over_c", &over_c), ("b_over_c", &b_over_c)] {
            let median = (!values.is_empty()).then(|| percentile(values, 50) as f64 / 1000.0);
            let each: Vec<f64> = values.iter().map(|&v| v as f64 / 1000.0).collect();
            answered(
                &format!("cost.{name}.{ratio}.median"),
                format!("{} of {each:?}", median.map_or("null".into(), |m| format!("{m:.3}"))),
            );
        }
        // Against the fixed baseline of 100 a retry only loses; A/C itself can rise, as A retries for every team.
        let against: Vec<String> = (1..=3)
            .map(|seed| run(Path::Order, TEAMS, seed, luck).per_adoption())
            .map(|cost| cost.map_or("null".into(), |cost| format!("{:.3}", 100.0 / cost)))
            .collect();
        answered(&format!("cost.{name}.baseline100_over_c"), format!("{against:?}"));
        let gain = is_improvement(over_c.first().map(|&r| r as f64 / 1000.0), quality[2], quality[0]);
        answered(&format!("cost.{name}.c_is_improvement_over_a"), gain);
        measured(&format!("cost.{name}.c.latency.p50"), percentile(&latency, 50), "us");
        measured(&format!("cost.{name}.c.latency.p95"), percentile(&latency, 95), "us");
    }
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("sim-cost.jsonl");
    std::fs::write(&file, raw).unwrap();
    answered("cost.raw_jsonl", file.display());
}
