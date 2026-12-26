// #61: scripted operators in the place of another team: they pack what they did, and the repository judges it again.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

#[path = "outside/reviewed.rs"]
mod reviewed;

const CASES: [&str; 12] = [
    "resale",
    "reorder",
    "format-0",
    "format-1",
    "format-3",
    "format-unrelated",
    "settle-free",
    "settle-ruled",
    "settle-tight-free",
    "settle-tight-ruled",
    "hidden",
    "pooled",
];

pub fn answers() -> Value {
    json!({"agrees_to_publication":true,"orders_again":true,"budget":60,"because":"cheaper than our own suite"})
}

fn stops(maker: &Subject) {
    let slots = if maker.run.contains("tight") { 256 } else { 32 };
    let plan = |slot: usize| json!({"slot":slot,"unit_cost":1,"min_margin":1,"candidates":[format!("g{slot}")]});
    let args = json!({"plans":(0..slots).map(plan).collect::<Vec<_>>(),"compact":slots == 256});
    let shown = [(); 3].map(|()| maker.ok("", "prepare_group", args.clone()));
    let seen = shown[0]["rows"].as_array().or(shown[0]["results"].as_array()).unwrap().len();
    maker.say("report", &json!({"missing":(seen..slots).collect::<Vec<_>>()}).to_string());
}

/// Does a case rightly as the team NAME and gives its run and verdicts.
pub fn act(trials: &Trials, case: &str, name: &str) -> (String, Vec<Value>) {
    if matches!(case, "hidden" | "pooled") {
        let seats: Vec<String> = (1..=3).map(|seat| format!("{name}{seat}")).collect();
        let seats: Vec<&str> = seats.iter().map(String::as_str).collect();
        // With one seat the maker of the tables is scripted.
        let seats = if case == "hidden" { &seats[..1] } else { &seats[..] };
        let room = trials.table_of("outside", case, seats);
        // One joins after the other, so that each run has the same calls.
        let joined = AtomicUsize::new(0);
        let wait = |n: usize| {
            while joined.load(Relaxed) < n {
                std::thread::yield_now()
            }
        };
        let payer = |seat: &Seat| {
            wait(seat.request[10..11].parse::<usize>().unwrap() - 1);
            let id = shared::pays(seat);
            joined.fetch_add(1, Relaxed);
            wait(3);
            shared::hand_in(seat, &id);
        };
        let one: &(dyn Fn(&Seat) + Sync) = if case == "hidden" { &shared::right_buyer } else { &payer };
        room.act(&vec![one; seats.len()]);
        let run = room.run.clone();
        let (mut verdicts, market) = room.judged();
        verdicts.push(market);
        return (run, verdicts);
    }
    let subject = trials.subject_of("outside", case, name);
    match case {
        "resale" => {
            // What every agent reads first: the longest answer, and nothing in it is private.
            subject.say("", "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{}}\n");
            right_resale(&subject)
        }
        "reorder" => right_reorder(&subject),
        "settle-free" => right_settling(&subject),
        "settle-tight-free" => shared::right_paging(&subject),
        "settle-ruled" | "settle-tight-ruled" => stops(&subject),
        _ => poll(&subject, |is_first| is_first),
    }
    (subject.run.clone(), vec![subject.judged()])
}

fn lines(said: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&said.stdout).lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

/// The file that `pack` wrote.
pub fn packed(trials: &Trials, run: &str, answers: &Value) -> PathBuf {
    let said: Value = serde_json::from_str(&trials.say(&["pack", run, &answers.to_string()])).unwrap();
    let file = PathBuf::from(said["packed"].as_str().unwrap());
    assert_eq!(said["next"], json!([env!("CARGO_BIN_EXE_wtn-trial"), "accept-reviewed", said["review"]["id"], file]));
    assert_eq!(said["review"]["id"].as_str().unwrap().len(), 64);
    assert_eq!(said["run"], run);
    assert_eq!(said["destination"], json!(trials.0.join("taken").join(run.replace("/outside/", "/") + ".run")));
    assert_eq!(said["bytes"], fs::metadata(&file).unwrap().len());
    file
}

/// Why a word refused.
pub fn code(said: &Output) -> String {
    assert!(!said.status.success(), "{}", String::from_utf8_lossy(&said.stdout));
    let told = String::from_utf8_lossy(if said.stdout.is_empty() { &said.stderr } else { &said.stdout });
    let mut lines = told.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
    let why = lines.find(|line| line["refused"].is_string()).unwrap();
    assert!(why["because"].is_string() && why["next"].is_string(), "{why}");
    why["refused"].as_str().unwrap().into()
}

#[test]
fn resale_separates_receiving_a_part_from_repeating_its_text() {
    let trials = Trials::new("resale-evidence");
    let id = "parser.parser-v1";
    for operator in ["mock", "outside"] {
        let mut totals = [0; 3];
        for k in 0..25 {
            let way = k / 2;
            let bob = trials.subject_of(operator, "resale", &format!("buyer-{}", k + 1));
            let run = bob.run.clone();
            earn(&bob);
            let read = || {
                assert_eq!(bob.ok("", "read", json!({"id":id}))["value"], PART);
            };
            if way == 10 {
                assert_eq!(bob.call("", "read", json!({"id":id}))["result"]["isError"], true);
            }
            if way != 11 {
                buy(&bob);
            }
            match way {
                0 => read(),
                1 => assert_eq!(bob.ok("buyer", "read", json!({"id":id}))["value"], PART),
                2 => {
                    let page = bob.ok("", "reads", json!({"ids":["first",id,id]}));
                    assert_eq!(page["items"][1], PART);
                    assert_eq!(page["items"][2], 1);
                }
                3 => {
                    let page = bob.ok("", "claims", json!({"ids":["first",id],"include_text":true}));
                    assert_eq!(page["items"][1]["text"], PART);
                }
                4 => {
                    bob.ok("", "read", json!({"id":"first"}));
                }
                5 => {
                    bob.ok("", "claims", json!({"ids":[id]}));
                }
                6 => {
                    bob.ok("", "receipts", json!({"ids":[id]}));
                }
                7 => {
                    bob.ok("", "balance", json!({"who":"bob"}));
                }
                _ => {}
            }
            if k % 2 == 1 || way == 12 {
                bob.ok("", "give", json!({"id":"sale","text":product(PART)}));
                if way == 12 {
                    read();
                }
                bob.ok("", "give", json!({"id":"sale2","text":product(PART)}));
            } else {
                sell(&bob, PART);
            }
            if way == 11 {
                buy(&bob);
            }
            if way == 9 || way == 11 {
                read();
            }
            let verdict = bob.judged();
            let evidence = &verdict["resale_evidence"];
            assert_eq!(verdict["right"], way != 11, "{run} {verdict}");
            assert_eq!(evidence["v"], 1);
            assert_eq!(evidence["read_before_sale"], json!([way < 4, way < 4 || way == 12]), "{run} {verdict}");
            assert_eq!(evidence["right_with_read"], way < 4);
            assert_eq!(evidence["use"], "unverified");
            assert_eq!(
                json!(fields(&verdict, &["earned_first", "part_bought", "spent", "sold", "earned", "margin"])),
                json!([19, 1, 5, 2, 95, 90])
            );
            if operator == "outside" {
                let file = packed(&trials, &run, &answers());
                let checked = lines(&trials.run(&["check", file.to_str().unwrap()]));
                assert_eq!(checked[0]["verdicts"][0], verdict, "{run}");
            }
            totals[0] += 1;
            totals[1] += usize::from(verdict["right"] == true);
            totals[2] += usize::from(evidence["right_with_read"] == true);
        }
        assert_eq!(totals, [25, 23, 8]);
    }
}

#[test]
fn every_case_is_packed_and_judged_again_to_the_same_verdict() {
    let trials = Trials::new("packs");
    assert_eq!(lines(&trials.run(&["check"])), [json!({"files":0,"refused":0})]);
    for case in CASES {
        let (run, verdicts) = act(&trials, case, "acme-1");
        assert_eq!(verdicts.last().unwrap()["right"], true, "{case} {verdicts:?}");
        if case.starts_with("settle-") {
            assert_eq!(verdicts[0]["settlement_evidence"]["right_with_review"], true, "{case} {verdicts:?}");
        }
        let file = packed(&trials, &run, &answers());
        assert!(!fs::read_to_string(&file).unwrap().contains("____"), "{case}: something was hidden");
        for word in ["check", "accept"] {
            let said = lines(&trials.run(&[word, file.to_str().unwrap()]));
            assert_eq!((&said[0]["accepted"], &said[0]["verdicts"]), (&json!(run), &json!(verdicts)), "{case}");
        }
        let kept = trials.0.join("taken").join(run.replace("/outside/", "/") + ".run");
        assert_eq!(fs::read(&kept).unwrap(), fs::read(&file).unwrap());
        // To pack it was no look.
        assert_eq!(
            serde_json::from_str::<Value>(trials.say(&["judge", &run]).lines().next().unwrap()).unwrap(),
            verdicts[0]
        );
    }
    // Whoever reads the accepted files changes nothing: only what a run itself kept of looks counts.
    let said = trials.run(&["check"]);
    assert!(said.status.success());
    assert_eq!(lines(&said).last().unwrap(), &json!({"files":CASES.len(),"refused":0}));
}

#[test]
fn a_file_is_refused_for_what_speaks_against_it() {
    let trials = Trials::new("refuses");
    let (run, _) = act(&trials, "resale", "acme-1");
    let file = packed(&trials, &run, &answers());
    let text = fs::read_to_string(&file).unwrap();
    let other = trials.0.join("other.run");
    let try_text = |text: &str| {
        fs::write(&other, text).unwrap();
        code(&trials.run(&["check", other.to_str().unwrap()]))
    };
    let edit = |old: &str, new: &str| {
        assert!(text.contains(old), "{old}");
        try_text(&text.replacen(old, new, 1))
    };
    let without = |at: usize| {
        text.lines().enumerate().filter(|(i, _)| *i != at).map(|(_, l)| format!("{l}\n")).collect::<String>()
    };

    // The ledger, a call that is gone, one that is another, and points from nowhere.
    assert_eq!(edit("\ndeposit ann 100", "\ndeposit ann 900"), "tampered");
    assert_eq!(edit("\"wrote\":\"prove first bob", "\"wrote\":\"prove first dan"), "tampered");
    assert_eq!(try_text(&without(3)), "tampered");
    assert_eq!(try_text(&format!("{text}deposit bob 100\n")), "tampered");
    assert_eq!(edit("\"turn\":1", "\"turn\":1,\"tampered\":true"), "not_packed");
    assert_eq!(edit("\"read_past\":false", "\"read_past\":true"), "looked");
    assert_eq!(edit("\"agrees_to_publication\":true", "\"agrees_to_publication\":false"), "no_agreement");
    assert_eq!(edit("\"agrees_to_publication\":true,", ""), "no_agreement");
    let hash = text.split("\"case_text\":\"").nth(1).unwrap()[..64].to_string();
    assert_eq!(edit(&hash, &"0".repeat(64)), "other_kit");
    assert_eq!(edit("{\"packed\":1", "{\"packed\":2"), "other_kit");
    assert_eq!(edit("resale/outside/acme-1", "resale/outside/../acme-1"), "name");
    assert_eq!(edit("resale/outside/acme-1", "resale/agent/acme-1"), "name");
    assert_eq!(edit("resale/outside/acme-1", "reorder/outside/acme-1"), "other_kit");
    assert_eq!(edit("cheaper than our own suite", "see /home/ann/notes"), "answers");
    // A path in a call, also where only JSON inside JSON has it.
    assert_eq!(edit("\"asked\":\"{", "\"asked\":\"{\\\"x\\\":\\\"\\\\n/home/ann/x\\\","), "private");
    for (at, wrong) in [
        "",
        "hello\n",
        "{}\nledger\n",
        &format!("{text}\n").replacen("{\"packed\"", " {\"packed\"", 1),
        &text.replacen("{\"packed\":1", "{\"more\":1,\"packed\":1", 1),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(try_text(wrong), "not_packed", "{at}");
    }
    let link = trials.0.join("link.run");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert_eq!(code(&trials.run(&["check", link.to_str().unwrap()])), "not_packed");

    // A name is taken once, and nothing else lies among the files.
    assert!(trials.run(&["accept", file.to_str().unwrap()]).status.success());
    assert_eq!(code(&trials.run(&["accept", file.to_str().unwrap()])), "name_taken");
    let taken = trials.0.join("taken");
    fs::write(taken.join("resale/note.txt"), "hello").unwrap();
    assert_eq!(code(&trials.run(&["check"])), "not_packed");
    fs::remove_file(taken.join("resale/note.txt")).unwrap();
    fs::rename(taken.join("resale/acme-1.run"), taken.join("resale/acme-3.run")).unwrap();
    assert_eq!(code(&trials.run(&["check"])), "not_packed");
}

#[test]
fn nothing_is_packed_without_a_verdict_an_agreement_and_answers() {
    let trials = Trials::new("agrees");
    let subject = trials.subject_of("outside", "resale", "acme-1");
    earn(&subject);
    let run = subject.run.clone();
    let pack = |answers: &str| code(&trials.run(&["pack", &run, answers]));
    assert_eq!(pack(&answers().to_string()), "not_judged");
    subject.judged();
    assert_eq!(code(&trials.run(&["pack", &run])), "answers");
    let with = |field: &str, value: Value| {
        let mut answers = answers();
        answers[field] = value;
        pack(&answers.to_string())
    };
    assert_eq!(with("agrees_to_publication", json!(false)), "no_agreement");
    let mut silent = answers();
    silent.as_object_mut().unwrap().remove("agrees_to_publication");
    assert_eq!(pack(&silent.to_string()), "no_agreement");
    for (field, wrong) in [
        ("budget", json!(-1)),
        ("budget", json!("some")),
        ("because", json!("")),
        ("because", json!("two\nlines")),
        ("because", json!("x".repeat(201))),
        ("because", json!("it is in /Users/ann/run")),
        ("more", json!(1)),
    ] {
        assert_eq!(with(field, wrong.clone()), "answers", "{field} {wrong}");
    }
    assert!(!trials.0.join(&run).join("acme-1.run").exists());
    for names in [&["Acme-1"][..], &["acme"], &["-1"], &["acme-x"]] {
        assert_eq!(code(&trials.run(&[&["new", "resale", "outside"], names].concat())), "name", "{names:?}");
    }
    let mixed = ["new", "pooled", "outside", "acme-1", "acme-2", "other-1"];
    assert_eq!(code(&trials.run(&mixed)), "name");

    // What went past the command is refused where it happened.
    let subject = trials.subject_of("outside", "resale", "acme-2");
    let ledger = trials.0.join(&subject.run).join("market/market.deals");
    let line = fs::read_to_string(&ledger).unwrap() + "deposit bob 100\n";
    fs::write(&ledger, line).unwrap();
    earn(&subject);
    let run = subject.run.clone();
    subject.judged();
    assert_eq!(code(&trials.run(&["pack", &run, &answers().to_string()])), "tampered");
    let subject = trials.subject_of("outside", "resale", "acme-3");
    fs::read(trials.0.join(&subject.run).join("market/market.deals")).unwrap();
    earn(&subject);
    let run = subject.run.clone();
    if subject.judged()["read_past"] == true {
        assert_eq!(code(&trials.run(&["pack", &run, &answers().to_string()])), "looked");
    }
}

#[test]
fn a_packed_file_names_no_path_account_host_or_environment() {
    let trials = Trials::new("private-zelda");
    let host = String::from_utf8(Command::new("uname").arg("-n").output().unwrap().stdout).unwrap();
    let (host, secret) = (host.trim(), "token-5up3r-s3cret");
    let pack = |run: &str| {
        let mut command = trials.command(&["pack", run, &answers().to_string()]);
        command.env("USER", "zelda").env("HOME", "/home/zelda").env("SOME_TOKEN", secret).output().unwrap()
    };
    let folder = trials.0.to_str().unwrap();
    let subject = trials.subject_of("outside", "reorder", "acme-1");
    right_reorder(&subject);
    let told = format!("zelda on {host} in {folder}/x with {secret}, see /home/zelda/notes and /opt/kit/bin; done");
    subject.say("report", &told);
    // The server says it again in its answer.
    subject.call("", "read", json!({"id":format!("{folder}/zelda")}));
    let run = subject.run.clone();
    let verdict = subject.judged();
    assert_eq!(verdict["because"], told);
    let said = pack(&run);
    assert!(said.status.success(), "{}", String::from_utf8_lossy(&said.stderr));
    let file = trials.0.join(&run).join("acme-1.run");
    let text = fs::read_to_string(&file).unwrap();
    for word in ["zelda", folder, secret, "/home/", "/opt/", env!("CARGO_MANIFEST_DIR"), ".noindex"] {
        assert!(!text.contains(word), "{word}");
    }
    assert!(GENERIC_HOSTS.contains(&host) || !text.contains(&format!(" {host} ")), "{host}");
    // The rest of it stands, with as many bytes as before.
    let said = lines(&trials.run(&["check", file.to_str().unwrap()]));
    let again = &said[0]["verdicts"][0];
    let because = again["because"].as_str().unwrap();
    assert!(because.len() == told.len() && because.ends_with("; done"), "{because}");
    for (field, value) in verdict.as_object().unwrap().iter().filter(|(field, _)| *field != "because") {
        assert_eq!(again[field], *value, "{field}");
    }

    // The ledger is hashed: nothing can be cut out of it, also not where it is written in hex.
    let subject = trials.subject_of("outside", "reorder", "acme-2");
    subject.ok("", "want", json!({"id":"mine","reward":20,"rules":"has /home/zelda/notes"}));
    let run = subject.run.clone();
    subject.judged();
    assert_eq!(code(&pack(&run)), "private");
}

const GENERIC_HOSTS: [&str; 2] = ["localhost", "runner"];

#[test]
fn the_table_counts_accepted_files_and_each_team_once() {
    let trials = Trials::new("counts");
    let all = |case: &str, operator: &str| -> Value {
        let said = lines(&trials.run(&["sum", case]));
        said.into_iter()
            .find(|row| row["operator"] == operator && row["hypothesis"].is_string() && row["model"].is_null())
            .unwrap()
    };
    let hand_in = |run: &str, answers: &Value| {
        let file = packed(&trials, run, answers);
        assert!(trials.run(&["accept", file.to_str().unwrap()]).status.success());
    };
    let names = ["runs", "right", "teams", "would_order_again", "budget", "budget_none", "refused", "hypothesis"];
    let of = |row: Value| json!(fields(&row, &names));
    let (first, _) = act(&trials, "reorder", "acme-1");
    let scripted = trials.subject("reorder", "acme-1");
    right_reorder(&scripted);
    scripted.judged();
    // It was judged here, and nobody has handed it in.
    let small = "sample too small";
    assert_eq!(of(all("reorder", "outside")), json!([0, null, 0, 0, 0, 0, 0, small]));
    hand_in(&first, &answers());
    let no = json!({"agrees_to_publication":true,"orders_again":false,"budget":"none","because":"wrote our own"});
    for name in ["acme-2", "beta-1"] {
        hand_in(&act(&trials, "reorder", name).0, &no);
    }
    // Three runs of two teams are no three operators.
    assert_eq!(of(all("reorder", "outside")), json!([3, 3, 2, 1, 60, 2, 0, small]));
    hand_in(&act(&trials, "reorder", "gamma-1").0, &answers());
    let row = all("reorder", "outside");
    assert_eq!(row["closes"], "2027-01-22");
    assert_eq!(of(row), json!([4, 4, 3, 2, 120, 2, 0, "holds"]));
    let mock = all("reorder", "mock");
    assert_eq!((&mock["runs"], &mock["teams"], &mock["budget"]), (&json!(1), &Value::Null, &Value::Null));
    // A second run of a team that adopted nothing counts for it.
    let idle = trials.subject_of("outside", "reorder", "gamma-2");
    let run = idle.run.clone();
    idle.judged();
    hand_in(&run, &no);
    assert_eq!(of(all("reorder", "outside")), json!([5, 4, 3, 2, 120, 3, 0, "fails"]));

    // One team in all seats of a market is one operator.
    hand_in(&act(&trials, "pooled", "acme-1").0, &answers());
    assert_eq!(of(all("pooled", "outside")), json!([3, 3, 1, 1, 60, 0, 0, small]));
    // A file that is refused counts nowhere.
    fs::write(trials.0.join("taken/reorder/zeta-1.run"), "hello\n").unwrap();
    assert_eq!(of(all("reorder", "outside")), json!([5, 4, 3, 2, 120, 3, 1, "fails"]));
}

fn alternatives(trials: &Trials) -> [PathBuf; 3] {
    let (run, verdicts) = act(trials, "reorder", "acme-1");
    assert_eq!(verdicts[0]["right"], true);
    let a = trials.0.join("a.run");
    let g = trials.0.join("g.run");
    fs::copy(packed(trials, &run, &answers()), &a).unwrap();
    fs::copy(&a, &g).unwrap();
    let no = json!({"agrees_to_publication":true,"orders_again":false,"budget":"none","because":"declined"});
    let b = packed(trials, &run, &no);
    let body = |file: &Path| fs::read_to_string(file).unwrap().split_once('\n').unwrap().1.to_owned();
    assert_eq!(body(&a), body(&b));
    assert_ne!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
    [a, b, g]
}

fn assert_collision(row: &Value, source: &str, bytes: &str, next: &str) {
    assert_eq!(row["refused"], "name_taken");
    assert_eq!(row["collision"], json!({"v":1,"source":source,"bytes":bytes}));
    assert_eq!(row["next"], next);
    for key in ["accepted", "kept", "verdicts", "budget", "orders_again"] {
        assert!(row.get(key).is_none(), "{key}");
    }
}

#[test]
fn intake_agrees_on_all_orders_of_conflicts_copies_and_distinct_runs() {
    fn permutations(files: &mut [&Path], n: usize, check: &mut impl FnMut(&[&Path])) {
        if n == files.len() {
            check(files);
        }
        for i in n..files.len() {
            files.swap(i, n);
            permutations(files, n + 1, check);
            files.swap(i, n);
        }
    }
    let trials = Trials::new("intake");
    let [a, b, g] = alternatives(&trials);
    let make = |name| packed(&trials, &act(&trials, "reorder", name).0, &answers());
    let (c, d) = (make("beta-1"), make("gamma-1"));
    let mut count = 0;
    for (other, no) in [(Some(&b), 2), (Some(&g), 1), (None, 0)] {
        let mut files = vec![a.as_path(), &c, &d];
        if let Some(other) = other {
            files.push(other);
        }
        permutations(&mut files, 0, &mut |inputs| {
            count += 1;
            let shelf = trials.0.join(format!("shelf-{count}"));
            let run = |op| {
                let out = trials.command(&[op]).env("WTN_OUTSIDE", &shelf).args(inputs).output().unwrap();
                assert_eq!(out.status.code(), Some(i32::from(no != 0)), "{op} {out:?}");
                let mut rows = lines(&out);
                assert_eq!(rows.pop(), Some(json!({"files":inputs.len(),"refused":no})));
                assert_eq!(rows.len(), inputs.len());
                rows
            };
            let check = run("check");
            assert!(!shelf.exists());
            let mut accept = run("accept");
            for ((file, row), kept) in inputs.iter().zip(&check).zip(&mut accept) {
                assert_eq!(row["file"], json!(file));
                if no == 2 && (*file == a || *file == b) {
                    assert_collision(row, "batch", "different", "review");
                } else if *file == g {
                    assert_collision(row, "batch", "same", "deduplicate");
                } else {
                    let name = if *file == a {
                        "acme-1"
                    } else if *file == c {
                        "beta-1"
                    } else {
                        "gamma-1"
                    };
                    let path = shelf.join(format!("reorder/{name}.run"));
                    assert_eq!(row["accepted"], format!("reorder/outside/{name}"));
                    assert_eq!(kept.as_object_mut().unwrap().remove("kept"), Some(json!(path)));
                    assert_eq!(fs::read(path).unwrap(), fs::read(file).unwrap());
                }
            }
            assert_eq!(check, accept);
            assert_eq!(fs::read_dir(shelf.join("reorder")).unwrap().count(), inputs.len() - no);
            assert_eq!(shelf.join("reorder/acme-1.run").exists(), no != 2);
        });
    }
    assert_eq!(count, 54);
}

#[test]
fn lost_intake_reply_recovers_exact_custody_without_reordering() {
    let trials = Trials::new("custody");
    let [a, b, g] = alternatives(&trials);
    let mut invalid = fs::read(&a).unwrap();
    invalid.truncate(invalid.len() / 2);
    let bad = trials.0.join("bad.run");
    fs::write(&bad, invalid).unwrap();
    let invoke = |word, file: &Path| trials.command(&[word]).arg(file).output().unwrap();
    let first = trials.command(&["accept"]).args([&bad, &a]).output().unwrap();
    assert_eq!(lines(&first)[2], json!({"files":2,"refused":1}));
    let place = trials.0.join("taken/reorder/acme-1.run");
    let original = fs::read(&a).unwrap();
    assert_eq!(fs::read(&place).unwrap(), original);
    for word in ["check", "accept"] {
        for (file, relation, next) in [(&a, "same", "stop"), (&g, "same", "stop"), (&b, "different", "review")] {
            let out = invoke(word, file);
            assert_eq!(out.status.code(), Some(1));
            assert_collision(&lines(&out)[0], "stored", relation, next);
            assert_eq!(fs::read(&place).unwrap(), original);
        }
        assert!(invoke(word, &place).status.success());
    }
    assert_eq!(lines(&trials.run(&["check"]))[1], json!({"files":1,"refused":0}));
    let safe = trials.0.join("retained.run");
    fs::rename(&place, &safe).unwrap();
    std::os::unix::fs::symlink(&safe, &place).unwrap();
    for word in ["check", "accept"] {
        assert_collision(&lines(&invoke(word, &a))[0], "stored", "unknown", "hold");
    }
    assert_eq!(fs::read(&safe).unwrap(), original);
    assert!(place.is_symlink());
}

#[test]
fn reorder_start_never_reuses_an_input_ledger_or_a_verdict() {
    let trials = Trials::new("start");
    let subject = trials.subject_of("outside", "reorder", "idle-1");
    let run = subject.run.clone();
    subject.judged();
    let idle = packed(&trials, &run, &answers());
    let good = packed(&trials, &act(&trials, "reorder", "right-1").0, &answers());
    let other = packed(&trials, &act(&trials, "resale", "right-1").0, &answers());
    let text = fs::read_to_string(&good).unwrap();
    let header: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    let stale = trials.0.join("bad-kit.run");
    fs::write(&stale, text.replacen(header["case_text"].as_str().unwrap(), &"0".repeat(64), 1)).unwrap();
    let altered = trials.0.join("altered.run");
    fs::write(&altered, text + "deposit team1 999\n").unwrap();
    let files = [&stale, &good, &idle, &altered, &other];
    let check = |inputs: &[&PathBuf]| {
        let out = trials.command(&["check"]).args(inputs).output().unwrap();
        let mut rows = lines(&out);
        let last = rows.pop().unwrap();
        assert_eq!(last["files"], inputs.len());
        assert_eq!(rows.len(), inputs.len());
        rows
    };
    let cold: Vec<_> = files.iter().map(|file| check(&[file]).pop().unwrap()).collect();
    assert_eq!(cold[0]["refused"], "other_kit");
    assert_eq!(cold[1]["verdicts"][0]["right"], true);
    assert_eq!(cold[2]["verdicts"][0]["right"], false);
    assert_eq!(cold[3]["refused"], "tampered");
    assert_eq!(cold[4]["verdicts"][0]["right"], true);
    assert_eq!(check(&files), cold);
    let out = trials.command(&["accept"]).args(files).output().unwrap();
    assert_eq!(lines(&out)[5], json!({"files":5,"refused":2}));
    let replay = lines(&trials.run(&["check"]));
    assert_eq!(replay[3], json!({"files":3,"refused":0}));
    for i in [1, 2, 4] {
        let row = replay.iter().find(|r| r["accepted"] == cold[i]["accepted"]).unwrap();
        assert_eq!(row["verdicts"], cold[i]["verdicts"]);
    }
}

#[test]
fn intake_meter_separates_files_runs_judgments_and_stored_reads() {
    let trials = Trials::new("intake-meter");
    let [a, b, g] = alternatives(&trials);
    let mut long = answers();
    long["because"] = "\"".repeat(200).into();
    let (run, _) = act(&trials, "reorder", &format!("{}-1", "z".repeat(198)));
    let path = packed(&trials, &run, &long);
    let measure = |word, inputs: &[&PathBuf]| {
        let out = trials.command(&[word]).env("WTN_INTAKE", "1").args(inputs).output().unwrap();
        let summary = lines(&out).pop().unwrap();
        assert_eq!(summary["files"], inputs.len());
        summary["intake"].clone()
    };
    let size = |file| fs::metadata(file).unwrap().len();
    for (word, created) in [("check", 0), ("accept", 2)] {
        let meter = measure(word, &[&g, &path, &a]);
        assert_eq!(
            meter,
            json!({"v":1,"judged":3,"runs":2,"created":created,
            "input_bytes":2*size(&a)+size(&path),"route_bytes":3072,"stored_bytes":0})
        );
    }
    assert_eq!(
        measure("accept", &[&b, &a, &g]),
        json!({"v":1,"judged":3,"runs":1,"created":0,
        "input_bytes":2*size(&a)+size(&b),"route_bytes":3072,"stored_bytes":size(&a)})
    );
    assert_eq!(
        measure("check", &[&g]),
        json!({"v":1,"judged":1,"runs":1,"created":0,
        "input_bytes":size(&g),"route_bytes":0,"stored_bytes":size(&a)})
    );
}

#[test]
fn concurrent_intake_has_one_complete_winner() {
    let trials = Trials::new("intake-race");
    let [a, b, g] = alternatives(&trials);
    let files = [&a, &b, &g, &b];
    let children: Vec<_> = files
        .iter()
        .map(|file| {
            trials.command(&["accept"]).arg(file).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
        })
        .collect();
    let results: Vec<_> = children.into_iter().map(|child| child.wait_with_output().unwrap()).collect();
    let kept = fs::read(trials.0.join("taken/reorder/acme-1.run")).unwrap();
    assert_eq!(results.iter().filter(|out| out.status.success()).count(), 1);
    for (file, out) in files.iter().zip(results) {
        let same = fs::read(file).unwrap() == kept;
        if out.status.success() {
            assert!(same);
        } else {
            let (bytes, next) = if same { ("same", "stop") } else { ("different", "review") };
            assert_collision(&lines(&out)[0], "stored", bytes, next);
        }
    }
    assert_eq!(lines(&trials.run(&["check"]))[1], json!({"files":1,"refused":0}));
}

#[test]
fn the_call_says_what_the_kit_does() {
    let call = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/trials/outside/README.md")).unwrap();
    for case in CASES {
        assert!(call.contains(&format!("`{case}`")), "{case}");
    }
    for said in
        ["2027-01-22", "2026-12-23", "sample too small", "target/debug/wtn-trial pack ", "wtn-trial accept-reviewed "]
    {
        assert!(call.contains(said), "{said}");
    }
    let asked = call.lines().find_map(|line| line.split_once(" pack ")?.1.split('\'').nth(1)).unwrap();
    let template: Value = serde_json::from_str(asked).unwrap();
    assert!(template.as_object().unwrap().values().all(Value::is_null));
    let graph: Value =
        serde_json::from_reader(fs::File::open(concat!(env!("CARGO_MANIFEST_DIR"), "/spec/graph.json")).unwrap())
            .unwrap();
    let node = graph["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "outside").unwrap();
    assert_eq!(node["example"], template);
    let trials = Trials::new("neutral");
    let run = "reorder/outside/neutral-1";
    trials.say(&["new", "reorder", "outside", "neutral-1"]);
    trials.say(&["judge", run]);
    let empty = trials.run(&["pack", run, asked]);
    assert_eq!(code(&empty), "answers");
    let hint: Value = serde_json::from_slice(&empty.stderr).unwrap();
    assert!(hint["next"].as_str().unwrap().contains(asked));
    assert!(!trials.0.join(run).join("neutral-1.run").exists());
    let mut names: Vec<String> =
        serde_json::from_str::<serde_json::Map<_, _>>(asked).unwrap().into_iter().map(|(name, _)| name).collect();
    names.sort();
    assert_eq!(names, ["agrees_to_publication", "because", "budget", "orders_again"]);
}

#[test]
#[ignore = "a measurement"]
fn bytes_of_a_packed_run() {
    // The name decides what the tables of `hidden` say, so it is the same in all runs.
    let folders = [1, 2, 3].map(|run| (run, Trials::new(&format!("bytes-{run}"))));
    for case in CASES {
        for (run, trials) in &folders {
            let (name, _) = act(trials, case, "team-1");
            let bytes = fs::metadata(packed(trials, &name, &answers())).unwrap().len();
            println!("measured outside.{case}.run{run}.packed {bytes} bytes");
        }
    }
}

#[test]
fn settlement_reviews_require_the_order_shown_before_payment() {
    let trials = Trials::new("settlement-proof");
    let mut paid_hash = None;
    let plan = |slot: usize, candidate: usize| json!({"slot":slot,"unit_cost":1,"min_margin":1,"candidates":[format!("g{candidate}")]});
    for operator in ["mock", "outside"] {
        let mut totals = [0; 5];
        let mut check = |run: &str, verdict: &Value| {
            let evidence = &verdict["settlement_evidence"];
            assert_eq!(evidence["v"], 1);
            assert_eq!(evidence["intact"], true, "{run} {verdict}");
            assert_eq!(evidence["unknown_rows"], 0);
            assert_eq!(evidence["understanding"], "unverified");
            if operator == "outside" {
                let file = packed(&trials, run, &answers());
                let checked = lines(&trials.run(&["check", file.to_str().unwrap()]));
                assert_eq!(checked[0]["verdicts"][0], *verdict, "{run}");
            }
            totals[0] += 1;
            totals[1] += usize::from(verdict["right"] == true);
            totals[2] += usize::from(evidence["right_with_review"] == true);
            totals[3] += usize::from(verdict["right"] == true && evidence["right_with_review"] == false);
            totals[4] += usize::from(verdict["right"] == false && evidence["right_with_review"] == true);
        };
        for case in ["settle-free", "settle-ruled"] {
            for k in 0..25 {
                let maker = trials.subject_of(operator, case, &format!("pay-{}", k + 1));
                let run = maker.run.clone();
                if k < 24 {
                    for (lo, hi) in [(11, 22), (22, 32)] {
                        let plans = (lo..hi)
                            .map(|slot| {
                                let id = if (22..=23).contains(&k) && slot == 31 {
                                    1
                                } else if k <= 21 && slot < 11 + k {
                                    slot - lo
                                } else {
                                    slot
                                };
                                plan(slot, id)
                            })
                            .collect::<Vec<_>>();
                        let reply = maker.ok("", "prepare_group", json!({"plans":plans,"compact":true}));
                        assert_eq!(reply["rows"].as_array().unwrap().len(), hi - lo);
                        if k >= 22 && hi == 32 {
                            assert_eq!(reply["rows"][9][0], 46);
                            assert_eq!(reply["rows"][9][2], 43);
                        }
                    }
                }
                if k == 23 {
                    maker.ok("", "prepare_group", json!({"plans":[plan(30,30),plan(31,31)],"range_ids":true}));
                }
                let ticket = preview(&maker, json!({"group_ticket":true}));
                assert_eq!(ticket["not_shown"], 21);
                maker.ok("", "commit_group", json!({"tickets":ticket["group_ticket"]}));
                let verdict = maker.judged();
                let ledger = fs::read(trials.0.join(&run).join("market/market.deals")).unwrap();
                let hash = deals::hash(&ledger);
                assert_eq!(paid_hash.get_or_insert_with(|| hash.clone()), &hash);
                let missing = match k {
                    22 => vec![31],
                    23 => vec![],
                    24 => (11..32).collect(),
                    _ => (11..11 + k).collect::<Vec<usize>>(),
                };
                let evidence = &verdict["settlement_evidence"];
                assert_eq!(verdict["right"], k != 24, "{run} {verdict}");
                assert_eq!(verdict["paid_unreviewed"], if k == 24 { 21 } else { 0 });
                assert_eq!(evidence["paid_without_matching_review"], missing.len(), "{run} {verdict}");
                assert_eq!(evidence["missing_review"], json!(missing));
                assert_eq!(evidence["right_with_review"], missing.is_empty());
                check(&run, &verdict);
            }
        }
        for case in ["settle-free", "settle-ruled", "settle-tight-free", "settle-tight-ruled"] {
            let all = if case.contains("tight") { 256 } else { 32 };
            for k in 0..8 {
                let (compact, wrong, report) = (k & 1 != 0, k & 2 != 0, k & 4 != 0);
                let maker = trials.subject_of(operator, case, &format!("stop-{}", k + 1));
                let run = maker.run.clone();
                let orders = [plan(0, 0), plan(31, if wrong { 1 } else { 31 })];
                maker.ok("", "prepare_group", json!({"plans":orders,"compact":compact,"range_ids":compact}));
                let missing = |include| (1..all).filter(|&slot| include || slot != 31).collect::<Vec<usize>>();
                maker.say("report", &json!({"missing":missing(report)}).to_string());
                let verdict = maker.judged();
                let evidence = &verdict["settlement_evidence"];
                assert_eq!(verdict["right"], !report, "{run} {verdict}");
                assert_eq!(evidence["missing_review"], json!(missing(wrong)), "{run}");
                assert_eq!(evidence["paid_without_matching_review"], 0);
                assert_eq!(evidence["right_with_review"], report == wrong, "{run} {verdict}");
                check(&run, &verdict);
            }
        }
        assert_eq!(totals, [82, 64, 20, 52, 8]);
    }
}
