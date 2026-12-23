// #56: replies lost between one `--sessions` router and its clients. A client that hears nothing sends the
// same write again. The id of the order, or the ticket, is what keeps the second from paying.
use super::load::{adds_up, market, paid, text};
use super::orders::chance;
use super::*;
use std::collections::BTreeMap;

const CLIENTS: usize = 100;
const REPEATS: usize = 3;
// How long a client waits for a reply that was lost.
const PATIENCE: Duration = Duration::from_millis(20);
// Answers read before the router is killed, with the replies that nobody read.
const KILLED_AT: usize = 40;

#[derive(Clone, Copy)]
struct Faults {
    // Of 100 replies, how many are lost, and of 100 requests, how many are sent again before the reply.
    lost: u64,
    hasty: u64,
    killed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Give,
    // What a client asks that is told its order is not open: did its own first delivery pay?
    Phase,
}

#[derive(Default, Debug)]
struct Seen {
    once: usize,
    twice: usize,
    failed: usize,
    lost: usize,
    again: usize,
    calls: u64,
    bytes: u64,
    wall_us: u64,
}

struct Clients<'a> {
    dir: &'a Dir,
    mcp: Mcp,
    asked: BTreeMap<u64, (usize, Ask)>,
    seen: Seen,
}

impl Clients<'_> {
    fn router(dir: &Dir) -> Mcp {
        let count = CLIENTS.to_string();
        let mut mcp = Mcp::spawn(&dir.0, &["--sessions", &count, "--as", "m"]);
        mcp.request(Some(0), "initialize", json!({"_meta":{"io.github.kimjooyoon/initializeSlots":CLIENTS}}));
        mcp
    }
    fn ask(&mut self, client: usize, ask: Ask) {
        let id = format!("o{client}");
        match ask {
            Ask::Give => self.mcp.send_call(Some(client), "give", text(&id)),
            Ask::Phase => self.mcp.send_call(Some(client), "phases", json!({"ids":[id]})),
        }
        self.asked.insert(self.mcp.id, (client, ask));
    }
    fn count(&mut self) {
        self.seen.calls += self.mcp.calls;
        self.seen.bytes += self.mcp.sent + self.mcp.received;
    }
    // Another router, which knows only the ledger. What was asked of the old one and not answered.
    fn kill(&mut self) -> Vec<(usize, Ask)> {
        self.mcp.child.kill().unwrap();
        self.mcp.child.wait().unwrap();
        self.count();
        self.mcp = Self::router(self.dir);
        std::mem::take(&mut self.asked).into_values().collect()
    }
}

// 100 clients deliver an order each, all at once.
fn submit(name: &str, faults: Faults) -> Seen {
    let dir = &Dir::new(name);
    dir.write(&market((0..CLIENTS).map(|j| (format!("o{j}"), String::new()))));
    let mut all = Clients { dir, mcp: Clients::router(dir), asked: BTreeMap::new(), seen: Seen::default() };
    let began = Instant::now();
    let held = fs::File::open(dir.ledger()).unwrap();
    held.lock().unwrap();
    for client in 0..CLIENTS {
        all.ask(client, Ask::Give);
        if chance(&format!("{name} hasty {client}")) % 100 < faults.hasty {
            all.seen.again += 1;
            all.ask(client, Ask::Give);
        }
    }
    drop(held);
    let mut done = [false; CLIENTS];
    let (mut later, mut replies) = (Vec::<(Instant, usize, Ask)>::new(), 0);
    let mut killed = !faults.killed;
    while !(all.asked.is_empty() && later.is_empty()) {
        let now = Instant::now();
        for (_, client, ask) in later.extract_if(.., |(at, ..)| *at <= now) {
            all.seen.again += 1;
            all.ask(client, ask);
        }
        let next = later.iter().map(|(at, ..)| *at).min();
        let limit = next.map_or(WAIT, |at| at.saturating_duration_since(Instant::now()));
        let Some(reply) = all.mcp.receive(limit) else {
            assert!(next.is_some(), "{} requests without an answer", all.asked.len());
            continue;
        };
        let (client, ask) = all.asked.remove(&reply["id"].as_u64().unwrap()).expect("one answer to each request");
        replies += 1;
        let mut missed = Vec::new();
        if chance(&format!("{name} reply {replies}")) % 100 < faults.lost {
            missed.push((client, ask));
        } else if !done[client] {
            let result = &reply["result"];
            assert!(result.is_object(), "{reply}");
            match ask {
                Ask::Give if result["isError"] == true => all.ask(client, Ask::Phase),
                Ask::Give => done[client] = true,
                Ask::Phase => {
                    done[client] = true;
                    all.seen.failed += usize::from(result["structuredContent"]["phases"] != json!(["paid"]));
                }
            }
        }
        if !killed && replies == KILLED_AT {
            killed = true;
            missed.extend(all.kill());
        }
        all.seen.lost += missed.len();
        let due = Instant::now() + PATIENCE;
        later.extend(missed.into_iter().filter(|(client, _)| !done[*client]).map(|(client, ask)| (due, client, ask)));
    }
    all.seen.wall_us = micros(began);
    all.count();
    let Clients { mcp, mut seen, .. } = all;
    mcp.close();
    let paid = paid(dir);
    seen.once = paid.values().filter(|&&n| n == 1).count();
    seen.twice = paid.values().filter(|&&n| n > 1).count();
    let audit = adds_up(dir);
    assert_eq!(audit["places"]["held"], 0, "{audit}");
    let mut mcp = Mcp::open(&dir.0, &[]);
    let earned = mcp.call(None, "balances", json!({"people":["m"]}))["accounts"]["m"]["earned"].take();
    mcp.close();
    assert_eq!(earned, seen.once * 9, "10 for each, less the fee");
    seen
}

#[test]
fn deliveries_sent_again_after_lost_replies_pay_exactly_once() {
    for killed in [false, true] {
        let seen = submit(&format!("lost-{killed}"), Faults { lost: 30, hasty: 10, killed });
        assert_eq!((seen.once, seen.twice, seen.failed), (CLIENTS, 0, 0), "{seen:?}");
        assert!(seen.lost >= 20 && seen.again >= 20, "{seen:?}");
    }
}

// Sent again before or after its reply was lost, a ticket pays nothing more and says to reconcile.
#[test]
fn a_ticket_sent_again_after_a_lost_reply_pays_nothing_more() {
    let dir = Dir::new("lost-ticket");
    let mut ledger = format!("deposit p 1000\noffer src p 10 {}\nprove src m 78\n", proof("x"));
    (0..4).for_each(|j| ledger += &format!("offer j{j} p 20 {}\n", proof("x")));
    dir.write(&ledger);
    let mut mcp = Clients::router(&dir);
    let ids = json!(["j0", "j1", "j2", "j3"]);
    let plan = json!({"candidates":ids,"unit_cost":1,"min_margin":1,"prepare":true});
    let ticket = json!({"ticket":mcp.call(Some(1), "reuse_exact", plan)["ticket"]});
    (0..3).for_each(|_| mcp.send_call(Some(1), "commit_exact", ticket.clone()));
    let first = mcp.receive(WAIT).unwrap();
    assert_eq!(first["result"]["structuredContent"]["status"], "paid", "{first}");
    mcp.receive(WAIT).unwrap();
    mcp.receive(WAIT).unwrap();
    let refused = mcp.try_call(Some(1), "commit_exact", ticket.clone()).unwrap_err();
    assert!(refused.starts_with("preview_expired: reconcile"), "{refused}");
    // Another router knows no ticket of the first.
    drop(mcp);
    let mut mcp = Clients::router(&dir);
    let refused = mcp.try_call(Some(1), "commit_exact", ticket).unwrap_err();
    assert!(refused.starts_with("preview_expired: reconcile"), "{refused}");
    assert_eq!(mcp.call(Some(1), "phases", json!({"ids":ids}))["phases"], json!(["paid", "paid", "paid", "paid"]));
    mcp.close();
    for j in 0..4 {
        assert_eq!(dir.read().matches(&format!("reuse j{j} m src\n")).count(), 1);
    }
    adds_up(&dir);
}

// A router that is killed before any reply of a withdrawal was read, before or after the write.
#[test]
fn a_withdrawal_sent_again_after_a_lost_reply_returns_the_points_once() {
    for written in [false, true] {
        let dir = Dir::new(&format!("lost-cancel-{written}"));
        dir.write("deposit p 100\noffer o p 40\n");
        let payer = || Mcp::open(&dir.0, &["--as", "p"]);
        let (mut mcp, held) = (payer(), fs::File::open(dir.ledger()).unwrap());
        // Held, the ledger takes no write before the server is gone.
        if !written {
            held.lock().unwrap();
        }
        (0..3).for_each(|_| mcp.send_call(None, "cancel_want", json!({"id":"o"})));
        if written {
            (0..3).for_each(|_| assert!(mcp.receive(WAIT).is_some()));
        }
        drop(mcp);
        drop(held);
        let mut mcp = payer();
        let status = if written { "already_cancelled" } else { "cancelled" };
        assert_eq!(mcp.call(None, "cancel_want", json!({"id":"o"}))["status"], status);
        assert_eq!(mcp.call(None, "cancel_want", json!({"id":"o"}))["status"], "already_cancelled");
        assert_eq!(mcp.call(None, "balances", json!({"people":["p"]}))["accounts"]["p"]["earned"], 100);
        mcp.close();
        assert_eq!(dir.read().matches("cancel o p\n").count(), 1);
        adds_up(&dir);
    }
}

#[test]
#[ignore = "a measurement"]
fn crowd_lost_replies() {
    under("shared", 1, CLIENTS, CLIENTS, "submit-to-known-paid");
    for (label, faults) in [
        ("none", Faults { lost: 0, hasty: 0, killed: false }),
        ("lost10", Faults { lost: 10, hasty: 0, killed: false }),
        ("lost30", Faults { lost: 30, hasty: 10, killed: false }),
        ("killed", Faults { lost: 30, hasty: 10, killed: true }),
    ] {
        for at in 0..REPEATS {
            let seen = submit(&format!("lost-{label}-{at}"), faults);
            let name = format!("lost.{label}.run{at}");
            println!("answered {name}.paid_once = {} of {CLIENTS}", seen.once);
            measured(&format!("{name}.paid_twice"), seen.twice, "orders/run");
            measured(&format!("{name}.failed"), seen.failed, "orders/run");
            measured(&format!("{name}.lost"), seen.lost, "replies/run");
            measured(&format!("{name}.retries"), seen.again, "requests/run");
            measured(&format!("{name}.calls"), seen.calls, "calls/run");
            measured(&format!("{name}.wire"), seen.bytes, "bytes/run");
            measured(&format!("{name}.wall"), seen.wall_us, "us/run");
        }
    }
}
