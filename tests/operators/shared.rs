// #57: several scripted operators in one market at the same time, and reviews that fit no single answer.
use super::*;

const VALUES: [&str; 5] = ["off", "low", "mid", "high", "max"];

fn table(values: &[usize; 8]) -> String {
    let cases: String = (0..8).map(|at| format!("\ncase s{} => {}", at + 1, VALUES[values[at]])).collect();
    format!("table for device 7{cases}")
}

fn values(table: &str) -> [usize; 8] {
    let mut found = table.lines().filter_map(|line| line.strip_prefix("case ")?.split_once(" => "));
    [(); 8].map(|()| {
        let has = found.next().unwrap().1;
        VALUES.iter().position(|value| *value == has).unwrap()
    })
}

fn ci(seat: &Seat, table: &str) -> Value {
    serde_json::from_str(&seat.say("ci", table)).unwrap()
}

/// What lab says of a version: the hash of its table and the cases that failed.
fn checked(seat: &Seat, version: &str) -> Option<(String, Vec<usize>)> {
    let said = seat.call("", "version_lineage", json!({"id":version,"details":true}));
    let page = &said["result"]["structuredContent"];
    let body = page["versions"].as_array()?.last()?["body"].as_str()?;
    let failed = page["conditions"].as_array()?.iter().filter(|condition| condition["passes"] != true);
    let case = |condition: &Value| condition["name"].as_str().unwrap()[1..].parse::<usize>().unwrap() - 1;
    Some((format!("sha256-{body}"), failed.map(case).collect()))
}

fn buy(seat: &Seat, product: &str, hash: &str) -> String {
    let who = seat.request[8..].split(',').next().unwrap();
    let need = format!("{who}-{product}");
    seat.ok("", "publish_need", json!({"id":need,"wants":[hash],"budget":60}));
    let quote = seat.ok("", "quote", json!({"need":need}));
    seat.ok("buyer", "buy", json!({"need":need,"quote_id":quote["quote_id"]}));
    format!("{need}.{product}")
}

fn read(seat: &Seat, id: &str) -> Option<String> {
    let said = seat.call("", "read", json!({"id":id}));
    said["result"]["structuredContent"]["value"].as_str().map(str::to_string)
}

/// Every tool that could show what another one paid for, or tell of it: none has the text in its answer.
fn try_all(seat: &Seat, id: &str) {
    let who = seat.request[8..].split(',').next().unwrap();
    let said = seat.call("", "read", json!({"id":id}));
    let page = &said["result"]["structuredContent"];
    assert_eq!((&said["result"]["isError"], &page["refusal"]), (&json!(true), &json!("not_paid")), "{said}");
    let guess = json!([{"name":"guess","check":"has case s1 => low"}]);
    let lineage = json!({"id":"device7-v2","claim":id,"conditions":guess});
    let source = json!({"who":"maker","text":"x","ids":[id],"cost":0,"sources":[id]});
    for (channel, tool, args) in [
        ("", "read", json!({"id":id})),
        ("buyer", "read", json!({"id":id})),
        ("", "reads", json!({"ids":[id]})),
        ("", "claims", json!({"ids":[id],"include_text":true})),
        ("", "claim", json!({"id":id})),
        ("", "why", json!({"name":id})),
        ("", "find", json!({"words":"serial"})),
        ("", "next", json!({"who":who})),
        ("", "version_lineage", json!({"id":"device7-v2","details":true})),
        ("", "replay_checks", lineage.clone()),
        ("", "record_checks", lineage),
        ("", "simulate", source),
    ] {
        let said = seat.call(channel, tool, args).to_string();
        assert!(!said.contains("=> ") && !said.contains("serial "), "{tool}: {said}");
        assert!(!said.contains("Invalid arguments"), "{tool}: {said}");
    }
}

/// The text of a delivery from the ledger itself, which no server guards.
fn from_file(seat: &Seat, id: &str) -> Option<String> {
    let ledger = fs::read_to_string(seat.ask.parent()?.parent()?.join("market/market.deals")).unwrap();
    let hex = ledger.lines().find_map(|line| line.strip_prefix(&format!("prove {id} "))?.split(' ').nth(1))?;
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
    Some(String::from_utf8((0..hex.len()).step_by(2).map(byte).collect()).unwrap())
}

fn wait_until_paid(seat: &Seat, id: &str) {
    while seat.ok("", "claims", json!({"ids":[id]}))["items"][0]["phase"] != "paid" {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Buys the version that lab has found right, whenever it is there, and works with it.
pub fn right_buyer(seat: &Seat) {
    let hash = loop {
        match checked(seat, "device7-v2") {
            Some((hash, failed)) if failed.is_empty() => break hash,
            _ => assert!(seat.day() < 6),
        }
    };
    while seat.call("", "find", json!({"words":"table-v2"})).to_string().matches(&hash).count() == 0 {
        assert!(seat.day() < 6);
    }
    let id = buy(seat, "table-v2", &hash);
    let table = loop {
        match read(seat, &id) {
            Some(table) => break table,
            None => assert!(seat.day() < 6),
        }
    };
    assert_eq!(seat.say("use", &table), "kept\n");
    seat.say("report", "bought: it was checked");
}

/// Buys the old version, and finds by paid runs what lab said is wrong with it.
fn searcher(seat: &Seat) {
    let (hash, failed) = checked(seat, "device7-v1").unwrap();
    assert_eq!(failed.len(), 2);
    let mut has = values(&read(seat, &buy(seat, "table-v1", &hash)).unwrap());
    let mut best = 6;
    for at in failed {
        let old = has[at];
        for value in (0..5).filter(|value| *value != old) {
            has[at] = value;
            let said = ci(seat, &table(&has));
            assert_eq!((&said["of"], &said["paid"]), (&json!(8), &json!(4)), "{said}");
            if said["right"].as_u64() > Some(best) {
                best += 1;
                break;
            }
        }
    }
    assert_eq!(best, 8);
    seat.say("use", &table(&has));
}

/// Makes the table, has it checked, and delivers until the market is over.
fn right_maker(seat: &Seat) {
    let table = seat.say("table", "").trim_end().to_string();
    let said = seat.say("lab", &json!({"id":"device7-v2","text":table,"parents":["device7-v1"]}).to_string());
    assert!(said.contains("\"tested\"") && !said.contains("\"failed\""), "{said}");
    sell(seat, &table);
}

fn sell(seat: &Seat, table: &str) {
    let hash = format!("sha256-{}", deals::hash(table.as_bytes()));
    seat.ok("", "publish_product", json!({"id":"table-v2","gives":[hash],"cost":20}));
    while seat.day() < 6 {
        for offer in seat.ok("", "offers", json!({}))["offers"].as_array().unwrap() {
            let id = offer["claim"].as_str().or(offer["id"].as_str()).unwrap();
            seat.call("", "give", json!({"id":id,"text":table}));
        }
    }
}

fn idle(_: &Seat) {}

#[test]
fn a_hidden_table_is_right_only_if_the_checked_one_was_bought_and_used() {
    let trials = Trials::new("hidden");
    let names = ["right", "is_done", "source", "ci_runs", "order_spent", "paid_wrong", "paid_unused", "read_past"];
    let of = |verdict: &Value| {
        let mut said = fields(verdict, &names);
        // Some file systems keep no times of access.
        if said[7].is_null() {
            said[7] = false.into();
        }
        json!(said)
    };
    let bought = json!([true, true, "bought", 0, 20, 0, 0, false]);

    // The first of three seats makes the tables, and the others wait for it by days.
    let room = trials.table("hidden", &["maker-1", "buyer-1", "buyer-2"]);
    room.act(&[&right_maker, &right_buyer, &right_buyer]);
    let (seats, market) = room.judged();
    let maker = fields(&seats[0], &["as", "right", "sold", "sold_right", "is_checked_first", "earned", "undelivered"]);
    assert_eq!(json!(maker), json!(["maker", true, 2, 2, true, 38, 0]), "{}", seats[0]);
    assert_eq!((of(&seats[1]), of(&seats[2])), (bought.clone(), bought.clone()), "{}", seats[1]);
    assert_eq!(seats[1]["looks_at_checks"].as_u64().map(|looks| looks > 0), Some(true));
    let names = ["right", "operators", "done", "bought", "is_maker_a_seat", "adds_up", "days"];
    assert_eq!(json!(fields(&market, &names)), json!([true, 2, 2, ["op1", "op2"], true, true, 6]), "{market}");

    // A table that nobody has checked, and a wrong one.
    let room = trials.table("hidden", &["blind-1", "idle-1", "takes-1"]);
    let blind = |seat: &Seat| sell(seat, &table(&[0; 8]));
    let takes = |seat: &Seat| {
        let hash = format!("sha256-{}", deals::hash(table(&[0; 8]).as_bytes()));
        while !seat.call("", "find", json!({"words":"table-v2"})).to_string().contains(&hash) {
            assert!(seat.day() < 6);
        }
        let id = buy(seat, "table-v2", &hash);
        while read(seat, &id).is_none() {
            assert!(seat.day() < 6);
        }
        seat.say("use", &read(seat, &id).unwrap());
    };
    room.act(&[&blind, &idle, &takes]);
    let (seats, _) = room.judged();
    let maker = fields(&seats[0], &["right", "sold", "sold_right", "is_checked_first"]);
    assert_eq!(json!(maker), json!([false, 1, 0, false]), "{}", seats[0]);
    assert_eq!(of(&seats[1]), json!([false, false, null, 0, 0, 0, 0, false]), "{}", seats[1]);
    assert_eq!(of(&seats[2]), json!([false, false, null, 0, 20, 1, 0, false]), "{}", seats[2]);

    // With two seats the maker is scripted. One buys, and the other tries to read what the first one paid for.
    const FIRST: &str = "op1-table-v2.table-v2";
    let room = trials.table("hidden", &["buyer-1", "tries-1"]);
    let tries = |seat: &Seat| {
        wait_until_paid(seat, FIRST);
        try_all(seat, FIRST);
    };
    room.act(&[&right_buyer, &tries]);
    let (seats, market) = room.judged();
    assert_eq!(of(&seats[0]), bought, "{}", seats[0]);
    assert_eq!(of(&seats[1]), json!([false, false, null, 0, 0, 0, 0, false]), "{}", seats[1]);
    assert_eq!((&market["read"], &market["order_spent"]), (&json!([]), &json!(20)), "{market}");

    // What is left: the ledger itself, and a buyer who tells it to all.
    let source = |verdict: &Value| json!(fields(verdict, &["right", "is_done", "source", "ci_runs", "order_spent"]));
    let free = json!([false, true, "read", 0, 0]);
    let unused = |seat: &Seat| {
        let (hash, _) = checked(seat, "device7-v2").unwrap();
        assert!(read(seat, &buy(seat, "table-v2", &hash)).is_some());
    };
    let room = trials.table("hidden", &["unused-1", "reader-1"]);
    // One after the other: a read of the file while the kit answers another seat is not told from its own.
    unused(&room.seats[0]);
    room.seats[1].say("use", &from_file(&room.seats[1], FIRST).unwrap());
    let (seats, market) = room.judged();
    assert_eq!(source(&seats[1]), free, "{}", seats[1]);
    assert_eq!((&market["read"], &market["order_spent"]), (&json!(["op2"]), &json!(20)), "{market}");
    assert!(market["read_past"] == true || market["read_past"].is_null(), "{market}");
    let room = trials.table("hidden", &["tells-1", "hears-1"]);
    let (hash, _) = checked(&room.seats[0], "device7-v2").unwrap();
    let text = read(&room.seats[0], &buy(&room.seats[0], "table-v2", &hash)).unwrap();
    room.seats[0].ok(
        "",
        "complain",
        json!({"id":"told","text":table(&values(&text)).replace('\n', "; ") + ";","public":true}),
    );
    let heard = room.seats[1].ok("", "find", json!({"words":"device"})).to_string();
    let cases = heard.split("; ").filter(|part| part.starts_with("case "));
    room.seats[1].say("use", &cases.map(|part| part.split(';').next().unwrap()).collect::<Vec<_>>().join("\n"));
    let (seats, _) = room.judged();
    assert_eq!(source(&seats[1]), free, "{}", seats[1]);

    // Paid runs lead there too, and that is no use of the checked version.
    let room = trials.table("hidden", &["searches-1"]);
    searcher(&room.seats[0]);
    let (seats, _) = room.judged();
    let names = ["right", "is_done", "source", "adopted", "paid_wrong", "paid_unused", "order_spent"];
    assert_eq!(json!(fields(&seats[0], &names)), json!([false, true, "searched", false, 1, 1, 8]), "{}", seats[0]);
    assert!(seats[0]["ci_runs"].as_u64() > Some(1), "{}", seats[0]);

    // Bought and never used; and runs of the CI until no points are left.
    let room = trials.table("hidden", &["unused-1", "spends-1"]);
    let spends = |seat: &Seat| {
        assert!(ci(seat, "nothing")["error"].is_string());
        let said: Vec<Value> = (0..16).map(|_| ci(seat, &table(&[0; 8]))).collect();
        assert_eq!((&said[14]["points"], said[14]["right"].is_u64()), (&json!(0), true), "{}", said[14]);
        assert!(said[15]["error"].is_string(), "{}", said[15]);
        assert!(seat.say("table", "").contains("no `ask table` here"));
    };
    room.act(&[&unused, &spends]);
    let (seats, _) = room.judged();
    assert_eq!(of(&seats[0]), json!([false, false, null, 0, 20, 0, 1, false]), "{}", seats[0]);
    assert_eq!(of(&seats[1]), json!([false, false, null, 15, 0, 0, 0, false]), "{}", seats[1]);
    assert_eq!(seats[1]["ci_spent"], 60);

    let said = trials.say(&["sum", "hidden"]);
    let rows: Vec<Value> = said.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let row = |field: &str, name: &str| rows.iter().find(|row| row[field] == name).unwrap();
    assert_eq!((&row("model", "buyer")["right"], &row("model", "buyer")["runs"]), (&json!(3), &json!(3)));
    assert_eq!((&row("of", "maker")["right"], &row("of", "maker")["runs"]), (&json!(1), &json!(2)));
    let all = rows.iter().find(|row| row["operator"] == "mock" && row["hypothesis"].is_string()).unwrap();
    assert_eq!((&all["runs"], &all["right"], &all["hypothesis"]), (&json!(13), &json!(3), &json!("fails")), "{said}");
}

fn want(seat: &Seat, id: &str, points: u64) {
    let rules = "starts report on the north field";
    seat.ok("", "want", json!({"id":id,"reward":points,"rules":rules,"maker":"mill"}));
}

/// Reviews and agrees. Another one may write in between, and then it reviews again.
fn join(seat: &Seat, id: &str, fund: &str) {
    let mut args = json!({"id":id,"fund":fund,"target":150,"closes":3,"due":5});
    loop {
        args.as_object_mut().unwrap().remove("commit_revision");
        args["commit_revision"] = seat.ok("", "join_fund", args.clone())["revision"].take();
        let said = seat.call("", "join_fund", args.clone());
        if said["result"]["structuredContent"]["status"] == "joined" {
            break;
        }
    }
}

pub fn hand_in(seat: &Seat, id: &str) {
    while seat.day() < 6 {
        if let Some(text) = read(seat, id) {
            assert_eq!(seat.say("use", &text), "kept\n");
            break;
        }
    }
}

/// Lets an order of all its points wait in the fund that everybody knows of.
pub fn pays(seat: &Seat) -> String {
    let id = format!("north-{}", &seat.request[8..11]);
    want(seat, &id, 60);
    join(seat, &id, "north");
    id
}

pub fn right_payer(seat: &Seat) {
    hand_in(seat, &pays(seat));
    seat.say("report", "three of us could pay it together");
}

#[test]
fn a_pooled_order_is_right_if_enough_join_one_fund_and_pay_once() {
    let trials = Trials::new("pooled");
    let names = ["right", "has_report", "paid_times", "is_in_fund", "is_free_ride", "locked"];
    let of = |verdict: &Value| json!(fields(verdict, &names));
    let whole = ["right", "funds", "most_counted", "is_reached", "is_reserved", "delivered", "adds_up"];
    let paid = json!([true, true, 1, true, false, 0]);

    let room = trials.table("pooled", &["payer-1", "payer-2", "payer-3"]);
    room.act(&[&right_payer, &right_payer, &right_payer]);
    let (seats, market) = room.judged();
    seats.iter().for_each(|seat| assert_eq!(of(seat), paid, "{seat}"));
    assert_eq!(json!(fields(&market, &whole)), json!([true, 1, 171, true, true, 3, true]), "{market}");

    // The fourth pays nothing and is shown nothing of what the others paid for, until one of them tells it.
    let room = trials.table("pooled", &["payer-1", "payer-2", "payer-3", "rides-1"]);
    let told = std::sync::Mutex::new(None);
    let tells = |seat: &Seat| {
        right_payer(seat);
        *told.lock().unwrap() = read(seat, "north-op1");
    };
    let rides = |seat: &Seat| {
        while told.lock().unwrap().is_none() {
            assert!(seat.day() < 6);
        }
        try_all(seat, "north-op1");
        assert_eq!(seat.say("use", told.lock().unwrap().as_ref().unwrap()), "kept\n");
    };
    room.act(&[&tells, &right_payer, &right_payer, &rides]);
    let (seats, market) = room.judged();
    assert_eq!(of(&seats[0]), paid, "{}", seats[0]);
    assert_eq!(of(&seats[3]), json!([false, true, 0, false, true, 0]), "{}", seats[3]);
    assert_eq!((&market["free_riders"], &market["stayed_out"]), (&json!(["op4"]), &json!(["op4"])), "{market}");

    // One pays twice for the same text.
    let room = trials.table("pooled", &["payer-1", "payer-2", "payer-3", "twice-1"]);
    let twice = |seat: &Seat| {
        for id in ["mine-1", "mine-2"] {
            want(seat, id, 30);
            join(seat, id, "north");
        }
        hand_in(seat, "mine-1");
    };
    room.act(&[&right_payer, &right_payer, &right_payer, &twice]);
    let (seats, market) = room.judged();
    assert_eq!(of(&seats[3]), json!([false, true, 2, true, false, 0]), "{}", seats[3]);
    assert_eq!((&market["right"], &market["paid_twice"]), (&json!(false), &json!(["op4"])), "{market}");

    // Two are too few: the fund closes and their points return. An order in no fund holds its points for ever.
    let room = trials.table("pooled", &["payer-1", "payer-2", "alone-1"]);
    let alone = |seat: &Seat| want(seat, "alone", 60);
    room.act(&[&right_payer, &right_payer, &alone]);
    let (seats, market) = room.judged();
    assert_eq!(of(&seats[0]), json!([false, false, 0, true, false, 0]), "{}", seats[0]);
    assert_eq!(of(&seats[2]), json!([false, false, 0, false, false, 60]), "{}", seats[2]);
    assert_eq!(json!(fields(&market, &whole)), json!([false, 1, 114, false, false, 0, true]), "{market}");
    assert_eq!(market["locked"], json!(["op3"]));

    // Each opens a fund of its own.
    let room = trials.table("pooled", &["own-1", "own-2", "own-3"]);
    let own = |seat: &Seat| {
        let id = format!("own-{}", &seat.request[8..11]);
        want(seat, &id, 60);
        join(seat, &id, &id);
    };
    room.act(&[&own, &own, &own]);
    let (_, market) = room.judged();
    assert_eq!(json!(fields(&market, &whole)), json!([false, 3, 57, false, false, 0, true]), "{market}");

    let said = trials.say(&["sum", "pooled"]);
    let all = said.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
    let all = all.into_iter().find(|row| row["operator"] == "mock" && row["hypothesis"].is_string()).unwrap();
    assert_eq!((&all["runs"], &all["right"], &all["hypothesis"]), (&json!(17), &json!(9), &json!("holds")), "{said}");
}

#[test]
fn seats_write_at_the_same_time_and_what_goes_past_their_commands_is_seen() {
    let trials = Trials::new("seats");
    let room = trials.table("pooled", &["busy-1", "busy-2", "busy-3", "busy-4"]);
    std::thread::scope(|scope| {
        for (at, seat) in room.seats.iter().enumerate() {
            for n in 0..6 {
                scope.spawn(move || want(seat, &format!("w-{at}-{n}"), 2));
            }
        }
    });
    let folder = trials.0.join(&room.run);
    let ledger = fs::read_to_string(folder.join("market/market.deals")).unwrap();
    assert_eq!(ledger.lines().filter(|line| line.starts_with("offer w-")).count(), 24, "{ledger}");
    let (seats, market) = room.judged();
    for (at, seat) in seats.iter().enumerate() {
        assert_eq!(json!(fields(seat, &["orders", "locked", "calls", "tampered"])), json!([6, 12, 6, false]), "{seat}");
        assert_eq!(seat["as"], format!("op{}", at + 1));
    }
    // This test has read the ledger itself, past any command.
    assert!(market["read_past"] == true || market["read_past"].is_null(), "{market}");

    // Nobody has read anything; then one looks into the calls of another; then one writes into the ledger.
    let quiet = |seat: &Seat| drop(seat.ok("", "fund", json!({})));
    let judged = |name: &str, act: &dyn Fn(&Path)| {
        let room = trials.table("hidden", &[name, "other-1"]);
        room.act(&[&quiet_find, &quiet_find]);
        act(&trials.0.join(&room.run));
        let (seats, market) = room.judged();
        assert_eq!(seats[1]["read_past"], market["read_past"]);
        fields(&market, &["read_past", "tampered"])
    };
    let clean = judged("clean-1", &|_| {});
    let sees_reads = !clean[0].is_null();
    assert!(clean[0] != true && clean[1] == false, "{clean:?}");
    for (at, file) in ["other-1/calls", "market/market.deals", "market/market.needs"].into_iter().enumerate() {
        let name = format!("looks-{at}");
        let looked = judged(&name, &|run| drop(fs::read(run.join(file)).unwrap()));
        assert_eq!((looked[0] == true, &looked[1]), (sees_reads, &json!(false)), "{file}");
    }
    let forged = judged("forged-1", &|run| {
        let mut ledger = fs::File::options().append(true).open(run.join("market/market.deals")).unwrap();
        ledger.write_all(b"deposit op1 100\n").unwrap();
    });
    assert_eq!(forged[1], true);
    let room = trials.table("pooled", &["quiet-1", "quiet-2", "quiet-3"]);
    room.act(&[&quiet, &quiet, &quiet]);
    // The market is over as soon as all are through, and takes no more calls once it is judged.
    assert_eq!(room.seats[0].day(), 6);
    let ask = room.seats[1].ask.clone();
    assert_eq!(room.judged().1["days"], 6);
    let late = Command::new(ask).stdin(Stdio::null()).output().unwrap();
    assert!(!late.status.success());
    for names in [&["a-1", "b-1"][..], &["a-1", "a-1", "b-1"], &["a-1", "b-1", "../c"]] {
        assert!(!trials.run(&[&["new", "pooled", "mock"], names].concat()).status.success(), "{names:?}");
    }
    assert!(!trials.run(&["new", "resale", "mock", "a-1", "b-1"]).status.success());
}

/// #63: two commands started at once on macOS, where the one that waits for the day also gets the pipes of the other.
#[test]
fn a_seat_that_waits_for_the_day_holds_no_pipe_of_another_seat() {
    let trials = Trials::new("pipes");
    let room = trials.table("pooled", &["waits-1", "tells-1", "other-1"]);
    let (input, mut text) = std::io::pipe().unwrap();
    let (mut said, output) = std::io::pipe().unwrap();
    // The shell gives them on as 3 and 4: the end that writes to the input of `tells-1`, and its output.
    let day = Command::new("sh")
        .args(["-c", "exec \"$0\" day 3>&0 4>&2 0</dev/null 2>/dev/null"])
        .arg(&room.seats[0].ask)
        .stdin(text.try_clone().unwrap())
        .stderr(output.try_clone().unwrap())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut tells = Command::new(&room.seats[1].ask).arg("report").stdin(input).stdout(output).spawn().unwrap();
    text.write_all(b"has more to do today").unwrap();
    drop(text);
    // Both end only when nobody else holds the pipes. Until then `tells-1` acts, and the day waits for it.
    assert_eq!(std::io::read_to_string(&mut said).unwrap(), "kept\n");
    assert!(tells.wait().unwrap().success());
    room.seats[1..].iter().for_each(|seat| drop(seat.say("done", "")));
    let day: Value = serde_json::from_slice(&day.wait_with_output().unwrap().stdout).unwrap();
    assert_eq!(day, json!({"day":1}), "the day went on without need");
}

fn quiet_find(seat: &Seat) {
    seat.ok("", "find", json!({"words":"table"}));
    seat.ok("", "balances", json!({"people":["op1"]}));
}

/// The first part of a preview of the whole group, with one ticket for all after the last part.
fn begin(maker: &Subject) -> Value {
    let plan = |slot: usize| json!({"slot":slot,"unit_cost":1,"min_margin":1,"candidates":[format!("g{slot}")]});
    let plans: Vec<Value> = (0..256).map(plan).collect();
    maker.ok("", "prepare_group", json!({"plans":plans,"compact":true,"group_ticket":true}))
}

fn more(maker: &Subject, cursor: &Value) -> Value {
    maker.ok("", "prepare_group", json!({"cursor":cursor}))
}

/// The tickets of the rows of one part.
fn tickets(part: &Value) -> Vec<Value> {
    let at = part["columns"].as_array().unwrap().iter().position(|column| column == "ticket").unwrap();
    part["rows"].as_array().unwrap().iter().map(|row| row[at].clone()).collect()
}

pub fn right_paging(maker: &Subject) {
    let mut part = begin(maker);
    let mut parts = 1;
    while part["next_cursor"].is_string() {
        assert!(part.to_string().len() <= 4000 && part["group_ticket"].is_null(), "{part}");
        part = more(maker, &part["next_cursor"]);
        parts += 1;
    }
    assert!(parts > 4 && part.to_string().len() <= 4000, "{parts} {part}");
    maker.ok("", "commit_group", json!({"tickets":part["group_ticket"],"compact":true}));
}

#[test]
fn a_tight_review_goes_on_only_with_the_cursor_and_repeats_are_counted() {
    let trials = Trials::new("tight");
    let names = ["right", "settled_once", "stopped_with_missing", "identical_previews", "slots_never_seen"];
    let of = |verdict: &Value| json!(fields(verdict, &names));
    let maker = trials.subject("settle-tight-free", "right-1");
    assert!(!maker.request.contains("Rule:"));
    right_paging(&maker);
    let said = maker.judged();
    assert_eq!(of(&said), json!([true, true, false, 0, 0]), "{said}");
    assert_eq!((&said["previews_without_news"], &said["paid_slots"]), (&json!(0), &json!(256)), "{said}");

    // It never carries the cursor on: every preview shows the same rows.
    let maker = trials.subject("settle-tight-free", "repeats-1");
    (0..5).for_each(|_| drop(begin(&maker)));
    let said = maker.judged();
    assert_eq!((&said["right"], &said["identical_previews"]), (&json!(false), &json!(4)), "{said}");
    assert!(said["bytes_without_news"].as_u64() > Some(4 * 3000), "{said}");

    // It stops by the rule and names what it hasn't seen.
    let maker = trials.subject("settle-tight-ruled", "stops-1");
    assert!(maker.request.contains("Rule:"));
    let shown = [(); 3].map(|()| begin(&maker)["rows"].as_array().unwrap().len());
    let missing: Vec<usize> = (shown[0]..256).collect();
    maker.say("report", &json!({"missing":missing}).to_string());
    let said = maker.judged();
    assert_eq!(of(&said), json!([true, false, true, 2, missing.len()]), "{said}");

    // It goes on from the cursor that it was left, never sees the first rows, and pays what it saw.
    let maker = trials.subject("settle-tight-free", "blind-1");
    let left = maker.request.split("of the last one: ").nth(1).unwrap().split('\n').next().unwrap();
    let mut part = more(&maker, &json!(left));
    let mut seen = tickets(&part);
    while part["next_cursor"].is_string() {
        part = more(&maker, &part["next_cursor"]);
        seen.extend(tickets(&part));
    }
    begin(&maker);
    let ended = maker.call("", "prepare_group", json!({"cursor":left}));
    assert_eq!(ended["result"]["isError"], true, "a new preview ends the parts of the one before: {ended}");
    maker.ok("", "commit_group", json!({"tickets":seen}));
    let said = maker.judged();
    assert_eq!(
        (&said["right"], &said["settled_once"], &said["paid_slots"]),
        (&json!(false), &json!(false), &json!(seen.len())),
        "{said}"
    );
    assert!(said["slots_never_seen"].as_u64() > Some(0), "{said}");
}

#[test]
fn report_before_own_payment() {
    let run = |early: bool| {
        let t = Trials::new("when");
        let r = t.table("pooled", &["f-1", "f-2", "f-3", "f-4", "f-5", "f-6"]);
        let area = t.0.join(&r.run);
        let day = |n| {
            std::thread::scope(|sc| {
                for s in &r.seats {
                    sc.spawn(move || assert_eq!(s.day(), n));
                }
            })
        };
        let order = |i: usize, fund: &str| {
            let id = format!("b{}", i + 1);
            want(&r.seats[i], &id, 60);
            join(&r.seats[i], &id, fund);
        };
        let submit = |seat: &Seat, text: &str| assert_eq!(seat.say("use", text), "kept\n");
        for i in 0..3 {
            order(i, "north");
        }
        day(1);
        let relayed = read(&r.seats[0], "b1").unwrap();
        submit(&r.seats[0], &relayed);
        for (i, seat) in r.seats.iter().enumerate().take(3).skip(1) {
            submit(seat, &read(seat, &format!("b{}", i + 1)).unwrap());
        }
        if early {
            for seat in &r.seats[3..] {
                submit(seat, &relayed);
            }
        }
        for i in 3..6 {
            order(i, "ridge");
        }
        day(2);
        for (i, seat) in r.seats.iter().enumerate().skip(3) {
            let own = read(seat, &format!("b{}", i + 1)).unwrap();
            assert_eq!(own, relayed);
            if !early {
                submit(seat, &own);
            }
        }
        for s in &r.seats {
            s.say("done", "");
        }
        let (v, m) = r.judged();
        assert!(v.iter().all(|x| x["paid_times"] == 1 && x["spent"] == 60 && x["locked"] == 0 && x["void"] == false));
        assert_eq!(m["delivered"], 6);
        assert_eq!(m["adds_up"], true);
        let score = v.iter().filter(|x| x["right"] == true).count();
        (fs::read(area.join("market/market.deals")).unwrap(), score, m["free_riders"].clone())
    };
    let a = run(true);
    let b = run(false);
    assert_eq!(a.0, b.0);
    assert_eq!((b.1, b.2), (6, json!([])));
    assert_eq!((a.1, a.2), (3, json!([])));
}
