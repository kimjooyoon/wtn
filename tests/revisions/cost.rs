// What a call costs in 2026-07-28 against 2025-11-25, in one process each on the same market.
use super::script::world;
use super::*;
use std::time::Instant;

const CALLS: usize = 1000;
const ROUNDS: usize = 5;

#[test]
#[ignore = "a measurement"]
fn a_call_in_each_revision() {
    let dir = world("cost");
    let calls = [
        ("ledger_head", "tools/call", json!({"name":"ledger_head"})),
        ("ledger_head.brief", "tools/call", json!({"name":"ledger_head","_meta":{(BRIEF):true}})),
        (
            "demand.links",
            "tools/call",
            json!({"name":"demand","arguments":{"who":"m","cost":1},"_meta":{(LINKS):true}}),
        ),
        ("refused", "tools/call", json!({"name":"phase_changes","arguments":{"watch":"none"}})),
        ("list", "tools/list", json!({})),
    ];
    let mut wires = [("2025", false), ("2026", true)].map(|(name, is_stateless)| {
        let mut wire = Wire::open(&dir, &["--as", "m"], is_stateless);
        // A client of 2026-07-28 may ask at once. This one looks first.
        let hello = if is_stateless { "server/discover" } else { "initialize" };
        wire.ask(hello, json!({}));
        if !is_stateless {
            wire.say(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string());
        }
        println!("measured revision.{name}.start.sent {} bytes", wire.sent);
        println!("measured revision.{name}.start.received {} bytes", wire.received);
        (name, wire)
    });
    for (what, method, params) in calls {
        let mut least = [f64::MAX; 2];
        for round in 0..ROUNDS {
            // Each goes first as often as the other, but for one round.
            for at in [round % 2, 1 - round % 2] {
                let (name, wire) = &mut wires[at];
                if round == 0 {
                    let before = (wire.sent, wire.received);
                    wire.ask(method, params.clone());
                    println!("measured revision.{name}.{what}.sent {} bytes", wire.sent - before.0);
                    println!("measured revision.{name}.{what}.received {} bytes", wire.received - before.1);
                }
                let line = wire.request(json!(1), method, params.clone());
                let count = if what == "list" { CALLS / 10 } else { CALLS };
                let started = Instant::now();
                for _ in 0..count {
                    wire.say(&line);
                    wire.hear();
                }
                least[at] = least[at].min(started.elapsed().as_secs_f64() * 1e6 / count as f64);
            }
        }
        for ((name, _), us) in wires.iter().zip(least) {
            println!("measured revision.{name}.{what}.us {us:.1} us");
        }
    }
}
