// Every refusal of a write or a preview, and what each slot still holds after it.
use crate::common::{Agent, Directory};
use crate::proof;
use serde_json::{Value, json};
use std::{fs, io::Write, os::unix::process::CommandExt, path::PathBuf, process::Command, thread, time::Duration};

const SLOTS: usize = 8;

struct Held {
    dir: Directory,
    agent: Agent,
    ledger: String,
    revision: String,
    ticket: Value,
    group: Value,
    // Two groupable tickets for the same jobs.
    overlapping: [Value; 2],
    policy: Value,
    resume: Value,
    phases: Value,
    offers: Value,
    activity: Value,
    earnings: Value,
    news: Value,
}

fn jobs(first: usize, count: usize) -> Value {
    json!({"prefix":"j","first":format!("{first:03}"),"count":count})
}

fn long() -> String {
    "x".repeat(4000)
}

fn news(since: &Value) -> Value {
    json!({"who":"m","cost":0,"since":since})
}

fn earnings(watch: bool) -> Value {
    json!({"who":"m","ids":jobs(0, 256),"cost":[{"count":256,"cost":1}],"summary":true,"revision":"latest",
        "watch":watch})
}

impl Held {
    fn new(name: &str) -> Self {
        Self::with_room(name, None)
    }

    // With `room`, the server can't make a file longer than its ledger and that many bytes, as on a full disk.
    fn with_room(name: &str, room: Option<u64>) -> Self {
        let dir = Directory::new(&format!("refused-{name}"));
        let (x, y) = (proof(), format!("sha256-{}", deals::hash(b"y")));
        let mut ledger =
            format!("deposit p 100000\ndeposit m 50\ndeposit bob 100\noffer src p 10 {x}\nprove src m 78\n");
        (0..256).for_each(|i| ledger += &format!("offer j{i:03} p {} {x}\n", 40 + i % 12));
        ledger += &format!("offer a p 30 {x}\noffer b p 30 {y}\n");
        // Funds: one short of its target, one that m reserved, one of m that bob reserved.
        ledger += &format!("offer fs p 30 {y}\noffer fr p 30 {y}\noffer mine m 10 {y}\noffer own m 10 {y}\n");
        ledger += "join fs p short 1000 5 9 30\njoin fr p taken 10 5 9 30\njoin own m other 5 5 9 10\n";
        ledger += "reserve taken m once\nreserve other bob once\n";
        fs::write(dir.0.join("market.deals"), &ledger).unwrap();
        let needs = "product thing by bob gives it cost=5\nneed n by m wants it\n";
        fs::write(dir.0.join("market.needs"), needs).unwrap();
        let mut program = Command::new(env!("CARGO_BIN_EXE_wtn"));
        if let Some(room) = room {
            let long = format!("sha256-{}", deals::hash(long().as_bytes()));
            (0..16).for_each(|i| ledger += &format!("offer long{i:02} p 10 {long}\n"));
            fs::write(dir.0.join("market.deals"), &ledger).unwrap();
            let most = ledger.len() as u64 + room;
            let limit = move || {
                let limit = libc::rlimit { rlim_cur: most, rlim_max: most };
                // Ignored, the signal of a file too long leaves the write to fail halfway.
                let set = unsafe {
                    libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                    libc::setrlimit(libc::RLIMIT_FSIZE, &limit)
                };
                if set == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
            };
            unsafe { program.pre_exec(limit) };
        }
        let mut agent = Agent::router(program, &dir.0, SLOTS);
        let exact = |first: usize, count: usize, groupable: bool| json!({"candidates":jobs(first, count),"unit_cost":1,"min_margin":1,"prepare":true,"groupable":groupable});
        let ticket = agent.data(0, "reuse_exact", exact(0, 2, false))["ticket"].take();
        let policy = json!({"candidates":jobs(0, 12),"unit_cost":[1, 2],"min_margin":[1, 1],"prepare":true,
            "save_policy":true,"limit":1});
        let policy = agent.data(1, "reuse_exact", policy)["policy"].take();
        let phases = agent.data(1, "watch_phases", json!({"ids":jobs(0, 12)}))["watch"].take();
        let offers = agent.data(2, "offer_changes", json!({}))["revision"].take();
        let retain = json!({"candidates":["j008", "j009"],"unit_cost":1,"min_margin":1,"prepare":true,"retain":true});
        let resume = agent.data(2, "reuse_exact", retain)["resume"].take();
        let activity = agent.data(3, "watch_activity", json!({"payers":["p"]}))["watch"].take();
        let earnings = agent.data(4, "earnings", earnings(true))["watch"].take();
        let news = agent.data(5, "subscribe", news(&json!("start")))["poll"].take();
        let overlapping = [(3, 6), (4, 7)]
            .map(|(slot, first)| agent.data(slot, "reuse_exact", exact(first, 2, true))["ticket"].take());
        let plans = json!({"plans":[{"slot":5,"candidates":["j004"],"unit_cost":1,"min_margin":1},
            {"slot":6,"candidates":["j005"],"unit_cost":1,"min_margin":1}],"group_ticket":true});
        let group = agent.data(7, "prepare_group", plans)["group_ticket"].take();
        let revision = agent.data(7, "ledger_head", json!({}))["revision"].as_str().unwrap().to_string();
        let tokens =
            [&ticket, &group, &overlapping[0], &policy, &resume, &phases, &offers, &activity, &earnings, &news];
        assert!(tokens.iter().all(|token| token.is_string()), "{tokens:?}");
        Self {
            dir,
            agent,
            ledger,
            revision,
            ticket,
            group,
            overlapping,
            policy,
            resume,
            phases,
            offers,
            activity,
            earnings,
            news,
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.0.join("market.deals")
    }

    // The refusal of a request made while a folder has the place of `file`.
    fn away(&mut self, file: &str, slot: usize, tool: &str, args: Value) -> Value {
        let (path, aside) = (self.dir.0.join(file), self.dir.0.join("aside"));
        fs::rename(&path, &aside).unwrap();
        fs::create_dir(&path).unwrap();
        let answer = self.agent.ask(slot, tool, args).unwrap();
        fs::remove_dir(&path).unwrap();
        fs::rename(&aside, &path).unwrap();
        assert_eq!(answer["isError"], true, "{tool} {answer}");
        answer
    }

    // The answer to a request while another process writes `lines` after the request read the ledger and
    // before it may write: readers share the lock that this holds, and a writer waits for it.
    fn raced(&mut self, slot: usize, tool: &str, args: Value, lines: &str) -> Value {
        let path = self.path();
        let held = fs::File::open(&path).unwrap();
        held.lock_shared().unwrap();
        self.ledger += lines;
        let agent = &mut self.agent;
        thread::scope(|scope| {
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(300));
                fs::OpenOptions::new().append(true).open(path).unwrap().write_all(lines.as_bytes()).unwrap();
                drop(held);
            });
            agent.ask(slot, tool, args).unwrap()
        })
    }

    // What no longer answers, once a group is paid and there is news for each watch.
    fn lost(self) -> Vec<&'static str> {
        self.lost_after("paid", &["j004", "j005"])
    }

    // The same when these offers are gone since j004 and j005 are paid, or cancelled by another process.
    fn lost_after(mut self, phase: &str, gone: &[&str]) -> Vec<&'static str> {
        let mut lost = Vec::new();
        let mut keeps = |agent: &mut Agent, what, slot, name, args: Value, field: &str, wanted: Value| {
            let answer = agent.ask(slot, name, args).unwrap();
            let found =
                if field == "text" { &answer["content"][0]["text"] } else { &answer["structuredContent"][field] };
            if *found != wanted && !(wanted == "any" && found.is_string()) {
                lost.push(what);
            }
            answer["structuredContent"].clone()
        };
        // Each watch tells its news once: the next poll has none.
        let once = |agent: &mut Agent, slot, name, args: Value, none: &[(&str, Value)]| {
            if args.as_object().unwrap().values().any(Value::is_null) {
                return;
            }
            let answer = agent.data(slot, name, args);
            none.iter().for_each(|(field, none)| assert_eq!(answer[field], *none, "{name} {answer}"));
        };
        assert_eq!(fs::read_to_string(self.path()).unwrap(), self.ledger, "a refused request wrote");
        let agent = &mut self.agent;
        let unchanged = json!("prepare_next requires a retained preview. Ticket unchanged.");
        keeps(agent, "ticket", 0, "commit_exact", json!({"ticket":self.ticket,"prepare_next":true}), "text", unchanged);
        keeps(agent, "group", 7, "commit_group", json!({"tickets":self.group}), "status", json!("paid"));
        let told = keeps(
            agent,
            "phases",
            1,
            "phase_changes",
            json!({"watch":self.phases,"by_id":true}),
            "changed_ids",
            json!({phase:["j004", "j005"]}),
        );
        let next = json!({"watch":told["watch"],"by_id":true});
        once(agent, 1, "phase_changes", next, &[("changed_ids", json!({}))]);
        let told = keeps(agent, "offers", 2, "offer_changes", json!({"since":self.offers}), "removed", json!(gone));
        let none = [("added", json!([])), ("removed", json!([]))];
        once(agent, 2, "offer_changes", json!({"since":told["revision"]}), &none);
        let poll = json!({"watch":self.activity});
        let told = keeps(agent, "activity", 3, "activity_changes", poll, "watch", json!("any"));
        once(agent, 3, "activity_changes", json!({"watch":told["watch"]}), &[("changes", json!([]))]);
        let poll = json!({"watch":self.earnings});
        let told = keeps(agent, "earnings", 4, "earnings_changes", poll, "watch", json!("any"));
        once(agent, 4, "earnings_changes", json!({"watch":told["watch"]}), &[("changes", json!([]))]);
        if told["watch"].is_string() {
            let fresh = agent.data(7, "earnings", earnings(false));
            assert_eq!(told["changes"], json!([[0, fresh["rows"][0]]]), "{told} {fresh}");
        }
        keeps(agent, "news", 5, "subscribe", news(&self.news), "unchanged", json!(true));
        let policy = json!({"candidates":jobs(8, 4),"policy":self.policy,"prepare":true,"limit":1});
        keeps(agent, "policy", 1, "reuse_exact", policy, "ticket", json!("any"));
        let resume = json!({"resume":self.resume,"unit_cost":1,"min_margin":1,"prepare":true});
        keeps(agent, "resume", 2, "reuse_exact", resume, "ticket", json!("any"));
        lost
    }
}

type Case = (&'static str, usize, &'static str, fn(&Held) -> Value, &'static str);

const CASES: &[Case] = &[
    ("none", 7, "ledger_head", |_| json!({}), ""),
    ("give-unknown", 0, "give", |_| json!({"id":"nothing","text":"x"}), "there is no claim"),
    ("give-wrong", 0, "give", |_| json!({"id":"a","text":"y"}), ""),
    ("give-many-wrong", 0, "give_many", |_| json!({"ids":["a", "b"],"text":"x"}), "statement 2: "),
    (
        "give-many-own",
        0,
        "give_many",
        |_| json!({"ids":["a", "j000", "b"],"text":"x","reuse":true}),
        "statement 3: this isn't what b wants",
    ),
    (
        "give-many-poor",
        0,
        "give_many",
        |_| json!({"ids":["a", "j000"],"text":"x","min_total_earned":900}),
        "Batch earns",
    ),
    ("give-many-gone", 0, "give_many", |_| json!({"ids":["a", "src"],"text":"x"}), "Job unavailable"),
    ("reuse-many-wrong", 0, "reuse_many", |_| json!({"ids":["a", "b"],"source":"src"}), "statement 2: "),
    ("want-taken", 0, "want", |_| json!({"id":"j000","reward":10,"rules":"starts x"}), "statement 2: there is a claim"),
    ("want-poor", 0, "want", |_| json!({"id":"w","reward":900,"rules":"starts x"}), "statement 2: m has only"),
    ("want-self", 0, "want", |_| json!({"id":"w","reward":10,"rules":"starts x","maker":"m"}), "statement 2: m can't"),
    ("want-rules", 0, "want", |_| json!({"id":"w","reward":10,"rules":"nonsense x"}), ""),
    (
        "want-many-poor",
        0,
        "want_many",
        |h| json!({"ids":["v", "w"],"reward":40,"rules":"starts x","commit_revision":h.revision}),
        "m has only",
    ),
    (
        "want-many-stale",
        0,
        "want_many",
        |_| json!({"ids":["v", "w"],"reward":10,"rules":"starts x","commit_revision":"0".repeat(64)}),
        "ledger_changed",
    ),
    ("buy-wrong", 0, "buy", |_| json!({"need":"n","quote_id":"0".repeat(64)}), "offers changed"),
    ("commit-other", 0, "commit_exact", |h| json!({"ticket":h.policy}), "preview_expired"),
    (
        "exact-stale",
        0,
        "reuse_exact",
        |_| json!({"unit_cost":1,"min_margin":1,"commit_revision":"0".repeat(64)}),
        "ledger_changed",
    ),
    (
        "exact-loss",
        0,
        "reuse_exact",
        |h| json!({"candidates":["a"],"unit_cost":1,"min_margin":900,"commit_revision":h.revision}),
        "No eligible batch",
    ),
    (
        "prepare-stale",
        0,
        "reuse_exact",
        |_| json!({"unit_cost":1,"min_margin":1,"prepare":true,"if_revision":"0".repeat(64)}),
        "ledger_changed",
    ),
    (
        "prepare-since",
        0,
        "reuse_exact",
        |_| json!({"unit_cost":1,"min_margin":1,"prepare":true,"since":"0".repeat(64)}),
        "offer_watch_expired",
    ),
    (
        "prepare-resume",
        0,
        "reuse_exact",
        |_| json!({"unit_cost":1,"min_margin":1,"prepare":true,"resume":"0".repeat(64)}),
        "",
    ),
    (
        "prepare-watch",
        0,
        "reuse_exact",
        |_| json!({"unit_cost":1,"min_margin":1,"prepare":true,"watch":"0".repeat(64)}),
        "watch_expired",
    ),
    (
        "prepare-policy",
        0,
        "reuse_exact",
        |_| json!({"candidates":["a"],"policy":"0".repeat(64),"prepare":true}),
        "policy_expired",
    ),
    (
        "group-overlapping",
        7,
        "prepare_group",
        |_| {
            json!({"plans":[{"slot":5,"candidates":["j004"],"unit_cost":1,"min_margin":1},
                {"slot":6,"candidates":["j004"],"unit_cost":1,"min_margin":1}]})
        },
        "Overlapping jobs",
    ),
    (
        "group-private",
        7,
        "prepare_group",
        |_| {
            json!({"plans":[{"slot":5,"candidates":["j004"],"unit_cost":1,"min_margin":1},
                {"slot":0,"candidates":["j005"],"unit_cost":1,"min_margin":1}]})
        },
        "slot 0: private ticket pending",
    ),
    (
        "group-loss",
        7,
        "prepare_group",
        |_| {
            json!({"plans":[{"slot":5,"candidates":["j004"],"unit_cost":1,"min_margin":1},
                {"slot":6,"candidates":["j005"],"unit_cost":1,"min_margin":900}]})
        },
        "slot 6: no eligible batch",
    ),
    ("commit-overlapping", 7, "commit_group", |h| json!({"tickets":h.overlapping}), "Overlapping jobs"),
    ("commit-private", 7, "commit_group", |h| json!({"tickets":[h.overlapping[0], h.ticket]}), "preview_expired"),
    ("join-unknown", 0, "join_fund", |_| joining("nothing", 1000), "order_unknown"),
    ("join-other", 0, "join_fund", |_| joining("a", 1000), "not_payer"),
    ("join-terms", 0, "join_fund", |_| joining("mine", 999), "terms_differ"),
    (
        "join-stale",
        0,
        "join_fund",
        |_| {
            let mut args = joining("mine", 1000);
            args["commit_revision"] = "0".repeat(64).into();
            args
        },
        "ledger_changed",
    ),
    ("leave-unknown", 0, "leave_fund", |_| json!({"id":"a"}), "not_joined"),
    ("leave-other", 0, "leave_fund", |_| json!({"id":"fs"}), "not_payer"),
    ("leave-reserved", 0, "leave_fund", |_| json!({"id":"own"}), "order_reserved"),
    ("cancel-unknown", 0, "cancel_want", |_| json!({"id":"none"}), "order_unknown"),
    ("cancel-other", 0, "cancel_want", |_| json!({"id":"a"}), "not_payer"),
    ("cancel-reserved", 0, "cancel_want", |_| json!({"id":"own"}), "order_reserved"),
    ("reserve-unknown", 0, "reserve_fund", |_| json!({"fund":"none","request":"r"}), "fund_unknown"),
    ("reserve-short", 0, "reserve_fund", |_| json!({"fund":"short","request":"r"}), "below_target"),
    ("reserve-taken", 0, "reserve_fund", |_| json!({"fund":"taken","request":"r"}), "fund_reserved"),
    ("reserve-reused", 0, "reserve_fund", |_| json!({"fund":"short","request":"once"}), "request_reused"),
    // Not refused, but the ledger is asked and adds nothing.
    ("reserve-again", 0, "reserve_fund", |_| json!({"fund":"taken","request":"once"}), ""),
];

fn joining(id: &str, target: u64) -> Value {
    json!({"id":id,"fund":"short","target":target,"closes":5,"due":9})
}

#[test]
fn a_refusal_keeps_the_watches_policies_and_tickets_of_all_slots() {
    let mut failed = Vec::new();
    for (case, slot, tool, args, why) in CASES {
        let mut held = Held::new(case);
        let answer = held.agent.ask(*slot, tool, args(&held)).unwrap();
        assert_eq!(answer["isError"] == true, !matches!(*case, "none" | "reserve-again"), "{case} {answer}");
        let text = answer["content"][0]["text"].as_str().unwrap();
        let code = answer["structuredContent"]["refusal"].as_str();
        assert!(code.map_or(text.starts_with(why), |code| code == *why), "{case}: {text}");
        let lost = held.lost();
        if !lost.is_empty() {
            failed.push(format!("{case}: {text}: {lost:?}"));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn a_write_refused_for_what_another_process_just_wrote_keeps_all_watches() {
    type Write = (&'static str, usize, &'static str, fn(&Value) -> Value, &'static str);
    const WRITES: &[Write] = &[
        ("none", 7, "ledger_head", |_| json!({}), ""),
        ("want-taken", 0, "want", |_| json!({"id":"w","reward":10,"rules":"starts x"}), "statement 2: there is"),
        ("want-poor", 0, "want", |_| json!({"id":"v","reward":20,"rules":"starts x"}), "statement 2: m has only"),
        ("give", 0, "give", |_| json!({"id":"a","text":"x"}), ""),
        ("give-many", 0, "give_many", |_| json!({"ids":["j000", "a"],"text":"x"}), ""),
        ("reuse-many", 0, "reuse_many", |_| json!({"ids":["j000", "a"],"source":"src"}), ""),
        ("buy", 0, "buy", |quote| json!({"need":"n","quote_id":quote}), ""),
    ];
    let y = format!("sha256-{}", deals::hash(b"y"));
    let lines = format!("offer w p 30 {y}\noffer z m 35 {y}\ncancel a p\ncancel j004 p\ncancel j005 p\n");
    for (case, slot, tool, args, why) in WRITES {
        let mut held = Held::new(&format!("raced-{case}"));
        let quote = held.agent.data(0, "quote", json!({"need":"n"}))["quote_id"].take();
        let answer = held.raced(*slot, tool, args(&quote), &lines);
        assert_eq!(answer["isError"] == true, *case != "none", "{case} {answer}");
        let text = answer["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with(why), "{case}: {text}");
        // The ticket of the group is spent on a ledger that changed, also where nothing was refused.
        let lost = held.lost_after("cancelled", &["a", "j004", "j005"]);
        assert_eq!(lost, ["group"], "{case}: {text}");
    }
}

#[test]
fn an_order_delivered_by_another_process_before_the_withdrawal_stays_and_keeps_all_watches() {
    let mut held = Held::new("raced-cancel");
    let lines = "prove mine p 79\ncancel j004 p\ncancel j005 p\n";
    let answer = held.raced(0, "cancel_want", json!({"id":"mine"}), lines);
    assert_eq!(answer["structuredContent"]["refusal"], "order_paid", "{answer}");
    assert_eq!(held.lost_after("cancelled", &["j004", "j005", "mine"]), ["group"]);
}

// By then the document that holds the watches has the lines that failed. It is read again without them,
// and takes the watches over.
#[test]
fn a_write_that_fails_halfway_adds_nothing_and_ends_no_watch() {
    // Polled in between, a watch says that nothing changed. Not polled, it tells later what did.
    for polls in [false, true] {
        let mut held = Held::with_room(&format!("halfway-{polls}"), Some(64 << 10));
        let ids: Vec<_> = (0..16).map(|i| format!("long{i:02}")).collect();
        for _ in 0..3 {
            let answer = held.agent.ask(0, "give_many", json!({"ids":ids,"text":long()})).unwrap();
            let text = answer["content"][0]["text"].as_str().unwrap();
            assert!(answer["isError"] == true && text.contains("File too large"), "{text}");
            let head = held.agent.data(7, "ledger_head", json!({}));
            assert_eq!(head["revision"], held.revision);
            for (slot, tool, args, field, none) in [
                (1, "phase_changes", json!({"watch":held.phases,"by_id":true}), "changed_ids", json!({})),
                (2, "offer_changes", json!({"since":held.offers}), "removed", json!([])),
                (3, "activity_changes", json!({"watch":held.activity}), "changes", json!([])),
                (4, "earnings_changes", json!({"watch":held.earnings}), "changes", json!([])),
            ] {
                if polls {
                    let answer = held.agent.data(slot, tool, args.clone());
                    assert_eq!(answer[field], none, "{tool} {answer}");
                    if slot == 4 {
                        // This token is new with every poll.
                        held.earnings = answer["watch"].clone();
                        continue;
                    }
                    let token = if slot == 2 { &answer["revision"] } else { &answer["watch"] };
                    assert_eq!(*token, args[if slot == 2 { "since" } else { "watch" }], "{tool}");
                }
            }
        }
        // So do the tickets, the policy, the retained set and the news, and the group is paid.
        assert_eq!(held.lost(), [""; 0], "polls: {polls}");
    }
}

// A ledger that can't be opened, here as a folder has its place, refuses every write before it begins.
#[test]
fn a_ledger_out_of_reach_costs_no_ticket_and_no_watch() {
    type Write = (&'static str, usize, fn(&Held) -> Value);
    const WRITES: &[Write] = &[
        ("commit_exact", 0, |h| json!({"ticket":h.ticket})),
        ("commit_group", 7, |h| json!({"tickets":h.group})),
        ("give_many", 0, |_| json!({"ids":["a"],"text":"x"})),
        ("want", 0, |_| json!({"id":"w","reward":10,"rules":"starts x"})),
        ("leave_fund", 0, |_| json!({"id":"own"})),
        ("cancel_want", 0, |_| json!({"id":"mine"})),
        ("reserve_fund", 0, |_| json!({"fund":"short","request":"r"})),
    ];
    for (tool, slot, args) in WRITES {
        let mut held = Held::new(&format!("away-{tool}"));
        let answer = held.away("market.deals", *slot, tool, args(&held));
        assert_eq!(held.lost(), [""; 0], "{tool} {answer}");
    }
    let mut held = Held::new("away-listings");
    let items = json!({"items":["w wants api 5"],"retain":true});
    let listings = held.agent.data(0, "publish_many", items)["next"]["arguments"].take();
    held.away("market.needs", 0, "publish_many", listings.clone());
    assert_eq!(held.agent.data(0, "publish_many", listings)["status"], "published");
    assert_eq!(held.lost(), [""; 0]);
}
