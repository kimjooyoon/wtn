use crate::common::{Agent, Directory};
use crate::{expand, planned, proof};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, io::Write, process::Command};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Summary,
    Earnings,
    SummaryNext,
    EarningsNext,
    Group,
}
const MODES: [Mode; 5] = [Mode::Summary, Mode::Earnings, Mode::SummaryNext, Mode::EarningsNext, Mode::Group];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fault {
    None,
    Stale,
    Receipt,
    Reply,
    Request,
}
const FAULTS: [Fault; 5] = [Fault::None, Fault::Stale, Fault::Receipt, Fault::Reply, Fault::Request];

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Cost {
    again: usize,
    calls: usize,
    bytes: usize,
}

struct Buyer {
    dir: Directory,
    agent: Agent,
    mode: Mode,
    n: usize,
    all: Vec<String>,
    seen: BTreeMap<String, usize>,
    before: [usize; 2],
}

impl Buyer {
    fn router(dir: &Directory, mode: Mode) -> Agent {
        if mode == Mode::Group {
            Agent::router(Command::new(env!("CARGO_BIN_EXE_wtn")), &dir.0, 2)
        } else {
            Agent::open(&dir.0)
        }
    }

    fn restart(&mut self) {
        self.before[0] += self.agent.calls;
        self.before[1] += self.agent.wire.iter().sum::<usize>();
        self.agent = Self::router(&self.dir, self.mode);
    }

    fn review(&mut self, ids: &[String]) {
        ids.iter().for_each(|id| *self.seen.entry(id.clone()).or_default() += 1);
    }

    // The jobs of the next ticket, and what pays it.
    fn prepare(&mut self, open: &[String]) -> (Vec<String>, Value) {
        let (ids, pay) = if self.mode == Mode::Group {
            let half = open.len().div_ceil(2);
            let plans: Vec<_> = open
                .chunks(half)
                .enumerate()
                .map(|(slot, ids)| json!({"slot":slot,"candidates":ids,"unit_cost":1,"min_margin":1,"limit":half}))
                .collect();
            let plan = self.agent.call("prepare_group", json!({"plans":plans,"range_ids":true,"group_ticket":true}));
            let ids = plan["results"].as_array().unwrap().iter().flat_map(planned).collect();
            (ids, json!({"tickets":plan["group_ticket"],"range_ids":true}))
        } else {
            let next = matches!(self.mode, Mode::SummaryNext | Mode::EarningsNext);
            let mut args =
                json!({"prepare":true,"candidates":open,"unit_cost":1,"min_margin":1,"limit":self.n,"range_ids":true});
            if next {
                args["retain"] = true.into();
            }
            let plan = self.agent.call("reuse_exact", args);
            (planned(&plan), self.pay(&plan["ticket"]))
        };
        self.review(&ids);
        (ids, pay)
    }

    fn pay(&self, ticket: &Value) -> Value {
        let summary = matches!(self.mode, Mode::Summary | Mode::SummaryNext);
        let mut pay = json!({"ticket":ticket,"range_ids":true});
        pay[if summary { "summary" } else { "with_earnings" }] = true.into();
        if matches!(self.mode, Mode::SummaryNext | Mode::EarningsNext) {
            pay["prepare_next"] = true.into();
        }
        pay
    }

    // Which of these the ledger says are paid: always asked before anything is paid again.
    fn reconcile(&mut self, ids: &[String]) -> Vec<String> {
        self.review(ids);
        let said = self.agent.call("phases", json!({"ids":ids,"revision":"latest"}));
        let phases = said["phases"].as_array().unwrap();
        ids.iter().zip(phases).filter(|(_, phase)| *phase == "paid").map(|(id, _)| id.clone()).collect()
    }
}

fn settle(mode: Mode, fault: Fault, n: usize) -> Cost {
    let dir = Directory::new(&format!("retry-{mode:?}-{fault:?}-{n}"));
    let path = dir.0.join("market.deals");
    let next = matches!(mode, Mode::SummaryNext | Mode::EarningsNext);
    let all: Vec<String> = (0..if next { 2 * n } else { n }).map(|i| format!("j{i:05}")).collect();
    let hash = proof();
    let mut ledger = format!("deposit p 1000000\noffer src p 10 {hash}\nprove src m 78\n");
    all.iter().for_each(|id| ledger += &format!("offer {id} p 20 {hash}\n"));
    fs::write(&path, &ledger).unwrap();
    let agent = Buyer::router(&dir, mode);
    let mut buyer = Buyer { dir, agent, mode, n, all, seen: BTreeMap::new(), before: [0; 2] };
    let tool = if mode == Mode::Group { "commit_group" } else { "commit_exact" };
    let mut fault = Some(fault).filter(|fault| *fault != Fault::None);
    let mut open = buyer.all.clone();
    let mut ticket = None;
    while !open.is_empty() {
        let (ids, pay) = ticket.take().unwrap_or_else(|| buyer.prepare(&open));
        let fault = fault.take();
        match fault {
            Some(Fault::Stale) => {
                fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"deposit q 1\n").unwrap();
            }
            Some(Fault::Request) => {
                buyer.restart();
                let paid = buyer.reconcile(&ids);
                open.retain(|id| !paid.contains(id));
                continue;
            }
            _ => {}
        }
        let mut result = buyer.agent.ask(0, tool, pay).unwrap();
        if fault == Some(Fault::Reply) {
            drop(result);
            buyer.restart();
            let paid = buyer.reconcile(&ids);
            open.retain(|id| !paid.contains(id));
            continue;
        }
        if result["isError"] == true {
            assert!(result["content"][0]["text"].as_str().unwrap().starts_with("ledger_changed"), "{result}");
            continue;
        }
        let mut paid = result["structuredContent"].take();
        assert_eq!(paid["status"], "paid");
        if fault == Some(Fault::Receipt) {
            // On the wire this is what attach_earnings answers when the ledger can't give the receipt.
            let rows = if mode == Mode::Group {
                paid["results"].as_array_mut().unwrap()
            } else {
                std::slice::from_mut(&mut paid)
            };
            let mut from = 0;
            let count = rows.len();
            for row in rows {
                let to =
                    if count == 1 { ids.len() } else { from + row["earnings"]["count"].as_u64().unwrap() as usize };
                let fields = row.as_object_mut().unwrap();
                fields.remove("earnings");
                fields.remove("next");
                fields.insert("earnings_error".into(), "Paid. Reconcile preview IDs before further action: x".into());
                if matches!(mode, Mode::Summary | Mode::SummaryNext | Mode::Group) {
                    fields.insert("reconcile_ids".into(), ids[from..to].join(" ").into());
                }
                from = to;
            }
        }
        let rows = paid["results"].as_array().map_or(std::slice::from_ref(&paid), Vec::as_slice);
        let failed = rows.iter().any(|row| row.get("earnings_error").is_some() || row.get("reconcile_ids").is_some());
        let settled = if failed {
            let named: Vec<String> = rows
                .iter()
                .filter(|row| row["reconcile_ids"].is_string())
                .flat_map(|row| expand(&row["reconcile_ids"]))
                .collect();
            buyer.reconcile(if named.is_empty() { &ids } else { &named })
        } else {
            ids
        };
        open.retain(|id| !settled.contains(id));
        if paid["next"]["ticket"].is_string() {
            let ids = planned(&paid["next"]);
            buyer.review(&ids);
            ticket = Some((ids, buyer.pay(&paid["next"]["ticket"])));
        }
    }
    let written = fs::read_to_string(&path).unwrap();
    for id in &buyer.all {
        assert_eq!(written.matches(&format!("reuse {id} m src\n")).count(), 1, "{mode:?} {fault:?} {id}");
    }
    let calls = buyer.before[0] + buyer.agent.calls;
    let bytes = buyer.before[1] + buyer.agent.wire.iter().sum::<usize>();
    let state = buyer.agent.state(&json!(buyer.all));
    assert_eq!((&state[1]["adds_up"], &state[1]["places"]["held"]), (&json!(true), &json!(0)));
    assert_eq!(state[2]["accounts"]["m"]["earned"], 9 + 19 * buyer.all.len());
    assert!(state[3]["phases"].as_array().unwrap().iter().all(|phase| phase == "paid"));
    assert_eq!(buyer.seen.len(), buyer.all.len(), "every job was reviewed before it was paid");
    Cost { again: buyer.seen.values().map(|times| times - 1).sum(), calls, bytes }
}

fn extra(mode: Mode, fault: Fault, n: usize) -> Cost {
    let (plain, all) = (settle(mode, Fault::None, n), settle(mode, fault, n));
    assert_eq!(plain.again, 0, "{mode:?}");
    Cost { again: all.again, calls: all.calls - plain.calls, bytes: all.bytes - plain.bytes }
}

#[test]
fn failed_payouts_name_every_job_to_review_and_pay_each_once() {
    for mode in MODES {
        for fault in FAULTS {
            let cost = extra(mode, fault, 8);
            assert_eq!(
                (cost.again == 0, cost.calls == 0),
                (fault == Fault::None, fault == Fault::None),
                "{mode:?} {fault:?}"
            );
            assert!(cost.again <= 16 && cost.calls <= 4, "{mode:?} {fault:?} {cost:?}");
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn payout_retry_cost() {
    for n in [8, 256] {
        for mode in MODES {
            for fault in FAULTS {
                let cost = extra(mode, fault, if mode == Mode::Group || n == 8 { n } else { 128 });
                let name = format!("retry.{n}.{mode:?}.{fault:?}");
                println!("measured {name}.review_again {} ids", cost.again);
                println!("measured {name}.extra_calls {} calls", cost.calls);
                println!("measured {name}.extra_wire {} bytes", cost.bytes);
            }
        }
    }
}
