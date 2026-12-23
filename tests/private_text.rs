// #58: the text of a delivery goes to the payer of its order and to its maker, whichever MCP tool is asked. This is a
// boundary of the server alone: the ledger holds the text in the clear, and the name of a session is only asserted.
mod agent;
use agent::{Agent, Market, check, proof, text_of};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const RULE: &str = "has barley";
const TEXT: &str = "barley \"zebra-7431\"\nclover";
// The part of it that no order, rule or other answer has.
const SECRET: &str = "zebra-7431";
const AS_PAYER: &[&str] = &["--as", "p"];
const AS_MAKER: &[&str] = &["--as", "m"];
const AS_OTHER: &[&str] = &["--as", "x"];

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

/// One paid order `sold`, one of the same maker that nobody has met, and points for others.
fn ledger() -> String {
    let rule = proof(RULE);
    format!(
        "{}deposit p 100\ndeposit x 100\noffer sold p 10 {rule}\nprove sold m {}\noffer open p 10 {rule}\n",
        check(RULE),
        hex(TEXT)
    )
}

fn has_secret(said: &Value) -> bool {
    let said = said.to_string();
    said.contains(SECRET) || said.contains(&hex(SECRET))
}

fn read(dir: &Market, options: &[&str], id: &str) -> Value {
    Agent::new(&dir.0, options).call("read", json!({"id":id}))["result"]["structuredContent"].take()
}

/// Arguments that a schema allows, with the paid order wherever a name fits.
fn guess(key: &str, schema: &Value) -> Value {
    if let Some(one) = schema["enum"].as_array() {
        return one[0].clone();
    }
    match (key, schema["type"].as_str()) {
        ("who" | "maker" | "by", Some("string")) => json!("m"),
        ("text", Some("string")) => json!("barley"),
        ("rules" | "check", Some("string")) => json!(RULE),
        ("revision", Some("string")) => json!("latest"),
        ("conditions", _) => json!([{"name":"guess","check":format!("has {SECRET}")}]),
        ("details" | "include_text", _) => json!(true),
        (_, Some("string")) => json!("sold"),
        (_, Some("integer" | "number")) => schema["minimum"].as_u64().unwrap_or(1).max(1).into(),
        (_, Some("boolean")) => json!(false),
        (_, Some("array")) => json!([guess("", &schema["items"])]),
        (_, Some("object")) => arguments(schema, false),
        _ => json!("sold"),
    }
}

fn arguments(schema: &Value, is_full: bool) -> Value {
    let required: Vec<_> = schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let fields = schema["properties"].as_object().into_iter().flatten();
    let wanted = fields.filter(|(key, _)| {
        is_full
            || required.contains(&key.as_str())
            || ["include_text", "details", "claim", "sources"].contains(&&***key)
    });
    wanted.map(|(key, field)| (key.clone(), guess(key, field))).collect::<serde_json::Map<_, _>>().into()
}

/// Every tool that the server lists, each on a market of its own: which had the text in an answer, and how many answered.
fn sweep(name: &str, options: &[&str]) -> (BTreeSet<String>, usize, usize) {
    let tools = {
        let market = Market::new(&format!("{name}-list"), &ledger());
        let mut agent = Agent::new(&market.0, options);
        agent.send(0, "tools/list", json!({}));
        agent.reply()["result"]["tools"].take()
    };
    let tools = tools.as_array().unwrap();
    let (mut told, mut answered) = (BTreeSet::new(), 0);
    for (at, tool) in tools.iter().enumerate() {
        let name_of = tool["name"].as_str().unwrap();
        let market = Market::new(&format!("{name}-{at}"), &ledger());
        // A version by the name of the order, so that the tools for versions have something to tell.
        let known = json!([{"name":"known","check":RULE}]);
        Agent::new(&market.0, AS_MAKER).ok("record_checks", json!({"id":"sold","claim":"sold","conditions":known}));
        let mut agent = Agent::new(&market.0, options);
        let mut is_answered = false;
        for is_full in [false, true] {
            let said = agent.call(name_of, arguments(&tool["inputSchema"], is_full));
            is_answered |= said["result"].is_object() && said["result"]["isError"].is_null();
            if has_secret(&said) {
                told.insert(name_of.to_string());
            }
        }
        if !is_answered {
            println!("unanswered {options:?} {name_of}");
        }
        answered += usize::from(is_answered);
    }
    (told, answered, tools.len())
}

#[test]
fn no_tool_tells_the_text_to_a_seat_that_has_not_paid() {
    let direct = BTreeSet::from(["claims", "read", "reads"].map(String::from));
    // That the payer gets it from just these shows that the sweep asks what matters.
    let (told, answered, tools) = sweep("private-p", AS_PAYER);
    assert_eq!(told, direct);
    assert!(answered * 2 > tools, "{answered} of {tools}");
    for (name, options) in [("private-x", AS_OTHER), ("private-none", &[]), ("private-s", &["--sponsor", "x"])] {
        let (told, answered, tools) = sweep(name, options);
        assert_eq!(told, BTreeSet::new(), "{options:?}");
        assert!(answered * 2 > tools, "{options:?} {answered} of {tools}");
    }
}

#[test]
fn others_see_hash_and_size_and_what_would_give_access() {
    let market = Market::new("private-facts", &ledger());
    let (hash, size) = (deals::hash(TEXT.as_bytes()), TEXT.len());
    for options in [AS_OTHER, &[]] {
        let mut agent = Agent::new(&market.0, options);
        for args in [json!({"id":"sold"}), json!({"id":"sold","zlib":true})] {
            let said = agent.call("read", args);
            let page = &said["result"]["structuredContent"];
            assert_eq!(said["result"]["isError"], true, "{said}");
            assert_eq!((&page["refusal"], &page["sha256"]), (&json!("not_paid"), &json!(hash)), "{said}");
            assert_eq!(
                (&page["bytes"], &page["proof"], &page["rules"]),
                (&json!(size), &json!(proof(RULE)), &json!(RULE))
            );
            let why = page["message"].as_str().unwrap();
            assert!(why.starts_with("Only p, who ordered it, and m, who made it, can read it"), "{why}");
            let next = if options.is_empty() { "has no identity" } else { "want with maker m and the same rules" };
            assert!(why.contains(next), "{why}");
        }
        let shown = json!({"withheld":"not_paid","sha256":hash,"bytes":size,"proof":proof(RULE)});
        let page = agent.ok("reads", json!({"ids":["sold","sold","open"]}));
        assert_eq!((&page["items"][0], &page["items"][1]), (&shown, &shown), "a place in the page is no way round");
        assert!(page["access"].as_str().unwrap().starts_with("Only the payer and the maker"), "{page}");
        let page = agent.ok("claims", json!({"ids":["sold","open"],"include_text":true}));
        assert_eq!((&page["items"][0]["text"], &page["items"][1]["text"]), (&shown, &Value::Null));
        assert!(page["access"].is_string());
        let page = agent.ok("claims", json!({"ids":["sold"]}));
        assert_eq!((&page["items"][0]["phase"], &page["access"]), (&json!("paid"), &Value::Null), "nothing was asked");
    }
}

#[test]
fn rules_of_a_stranger_do_not_probe_the_text() {
    let market = Market::new("private-probe", &ledger());
    let ask = |name: &str| json!([{"name":name,"check":format!("has {name}")}]);
    let mut maker = Agent::new(&market.0, AS_MAKER);
    maker.ok("record_checks", json!({"id":"v1","claim":"sold","conditions":ask("barley")}));
    let source = json!({"who":"m","text":"barley","ids":["open"],"cost":0,"sources":["sold"]});
    let mut other = Agent::new(&market.0, AS_OTHER);
    for (tool, args) in [
        ("simulate", source.clone()),
        ("record_checks", json!({"id":"v2","claim":"sold","conditions":ask(SECRET)})),
        ("record_checks", json!({"id":"v1","conditions":ask(SECRET)})),
    ] {
        let said = other.call(tool, args);
        assert!(text_of(&said).starts_with("not_paid: sold: Only p"), "{tool} {said}");
    }
    // A guess that holds and one that doesn't look the same. What a reviewer has published can still be run again.
    for (name, result) in [("barley", "reproduced"), (SECRET, "withheld"), ("nothing", "withheld")] {
        let page = other.ok("replay_checks", json!({"id":"v1","conditions":ask(name)}));
        assert_eq!(page["items"][0]["result"], result, "{page}");
        assert_eq!(page["access"].is_string(), result == "withheld", "{page}");
    }
    let page = Agent::new(&market.0, AS_PAYER).ok("replay_checks", json!({"id":"v1","conditions":ask(SECRET)}));
    assert_eq!((&page["items"][0]["result"], &page["access"]), (&json!("unrecorded"), &Value::Null), "{page}");
    maker.ok("simulate", source);
}

#[test]
fn payer_and_maker_read_it_through_every_tool_and_after_a_restart() {
    let market = Market::new("private-payer", &ledger());
    for options in [AS_PAYER, AS_MAKER, &["--sessions", "2", "--as", "p"], &["--buyer", "p", "10"]] {
        // The second server starts from the ledger alone.
        for _ in 0..2 {
            let mut agent = Agent::new(&market.0, options);
            assert_eq!(agent.ok("read", json!({"id":"sold"}))["value"], TEXT, "{options:?}");
            if options[0] == "--buyer" {
                // Its few tools have no pages of texts.
                continue;
            }
            assert_eq!(agent.ok("reads", json!({"ids":["sold","sold"]}))["items"], json!([TEXT, 0]));
            let page = agent.ok("claims", json!({"ids":["sold"],"include_text":true}));
            assert_eq!((&page["items"][0]["text"], &page["access"]), (&json!(TEXT), &Value::Null));
        }
        assert_eq!(read(&market, AS_OTHER, "sold")["refusal"], "not_paid");
    }
}

#[test]
fn a_lost_reply_and_a_repeated_request_change_nobodys_access() {
    let market = Market::new("private-lost", &ledger());
    let mut maker = Agent::new(&market.0, AS_MAKER);
    let give = json!({"name":"give","arguments":{"id":"open","text":TEXT}});
    maker.send(0, "tools/call", give.clone());
    // Nobody takes the reply of the first, and the maker sends it again.
    maker.send(0, "tools/call", give);
    maker.reply();
    assert_eq!(maker.reply()["result"]["isError"], true, "paid once");
    for (options, is_shown) in [(AS_PAYER, true), (AS_OTHER, false), (AS_MAKER, true)] {
        let mut agent = Agent::new(&market.0, options);
        let ask = json!({"name":"read","arguments":{"id":"open"}});
        agent.send(0, "tools/call", ask.clone());
        agent.send(0, "tools/call", ask.clone());
        let (first, second) = (agent.reply(), agent.reply());
        assert_eq!((has_secret(&first), &first), (is_shown, &second));
        // The server goes with a reply that was never read.
        agent.send(0, "tools/call", ask);
        drop(agent);
        assert_eq!(has_secret(&read(&market, options, "open")), is_shown);
    }
}

#[test]
fn a_seat_that_pays_later_reads_its_own_order_then() {
    let market = Market::new("private-later", &ledger());
    let mut other = Agent::new(&market.0, AS_OTHER);
    let mut maker = Agent::new(&market.0, AS_MAKER);
    let refused = other.call("read", json!({"id":"sold"}))["result"]["structuredContent"].take();
    // The refusal has what the order needs.
    other.ok("want", json!({"id":"mine","reward":10,"rules":refused["rules"],"maker":"m"}));
    assert!(!has_secret(&other.call("read", json!({"id":"mine"}))), "ordered and not delivered");
    maker.ok("reuse_many", json!({"ids":["mine"],"source":"sold","min_total_earned":0}));
    assert_eq!(other.ok("read", json!({"id":"mine"}))["value"], TEXT);
    assert_eq!(other.ok("reads", json!({"ids":["mine"]}))["items"], json!([TEXT]));
    // Access goes with the order: the one of p stays p's, though the text is the same.
    assert_eq!(read(&market, AS_OTHER, "sold")["refusal"], "not_paid");
    assert_eq!(read(&market, AS_PAYER, "mine")["refusal"], "not_paid");
    let page = other.ok("claims", json!({"ids":["sold","mine","mine"],"include_text":true}));
    assert_eq!(page["items"][0]["text"]["withheld"], "not_paid");
    assert_eq!((&page["items"][1]["text"], &page["items"][2]["text"]), (&json!(TEXT), &json!(1)));
}

#[test]
fn a_payer_reads_what_it_has_to_judge_also_in_a_dispute_and_after_the_refund() {
    let start = "deposit m 100\ndeposit p 100\njudge j\noffer c p 10 m\n";
    let market = Market::new("private-dispute", &format!("{start}claim c m {}\n", hex(TEXT)));
    for line in ["", "dispute c p\n", "refute c j\n"] {
        market.append(line);
        for (who, is_shown) in [("p", true), ("m", true), ("x", false), ("j", false)] {
            let said = read(&market, &["--as", who], "c");
            assert_eq!(has_secret(&said), is_shown, "{line} {who} {said}");
        }
    }
    let state = market.once("claim", json!({"id":"c"}));
    assert_eq!(state["phase"], "refuted", "{state}");
}

#[test]
fn a_buyer_that_sells_it_on_is_the_maker_of_the_new_order() {
    let market = Market::new("private-resale", &ledger());
    market.append(&format!("deposit y 100\noffer resold y 10 {}\n", proof(RULE)));
    let mut payer = Agent::new(&market.0, AS_PAYER);
    let bought = payer.ok("read", json!({"id":"sold"}))["value"].take();
    payer.ok("give", json!({"id":"resold","text":bought}));
    for (who, sold, resold) in [("p", true, true), ("y", false, true), ("m", true, false), ("x", false, false)] {
        let seen = ["sold", "resold"].map(|id| has_secret(&read(&market, &["--as", who], id)));
        assert_eq!(seen, [sold, resold], "{who}");
    }
}

#[test]
fn every_paid_member_of_a_fund_reads_its_own_order_and_nobody_else_does() {
    let rule = proof(RULE);
    let mut lines = check(RULE);
    for who in ["a", "b", "c", "x"] {
        lines += &format!("deposit {who} 100\noffer o{who} {who} 60 {rule}\n");
    }
    let market = Market::new("private-fund", &lines);
    for who in ["a", "b", "c"] {
        let mut args = json!({"id":format!("o{who}"),"fund":"f","target":150,"closes":2,"due":4});
        let mut agent = Agent::new(&market.0, &["--as", who]);
        args["commit_revision"] = agent.ok("join_fund", args.clone())["revision"].take();
        assert_eq!(agent.ok("join_fund", args)["status"], "joined");
    }
    let mut maker = Agent::new(&market.0, AS_MAKER);
    maker.ok("reserve_fund", json!({"fund":"f","request":"r"}));
    maker.ok("give_many", json!({"ids":["oa","ob","oc"],"text":TEXT,"min_total_earned":171}));
    for who in ["a", "b", "c", "x"] {
        for id in ["oa", "ob", "oc"] {
            let is_own = id[1..] == *who;
            assert_eq!(has_secret(&read(&market, &["--as", who], id)), is_own, "{who} {id}");
        }
    }
    assert_eq!(read(&market, AS_MAKER, "oc")["value"], TEXT);
}

/// Calls and bytes of one client, both ways, of what a server that knows nothing of #58 can be asked too.
#[test]
#[ignore = "a measurement"]
fn private_text_calls_and_bytes() {
    let rule = proof(RULE);
    let ids: Vec<_> = (0..64).map(|i| format!("o{i}")).collect();
    let mut lines = check(RULE) + "deposit p 1000\ndeposit x 100\n";
    for (i, id) in ids.iter().enumerate() {
        let text = format!("barley {i} {}", "field ".repeat(100));
        lines += &format!("offer {id} p 10 {rule}\nprove {id} m {}\n", hex(&text));
    }
    let market = Market::new("private-measure", &lines);
    let one = json!({"id":"o0"});
    let all = json!({"ids":ids});
    let texts = json!({"ids":ids,"include_text":true});
    for (name, options, tool, args) in [
        ("payer.read", AS_PAYER, "read", &one),
        ("payer.reads64", AS_PAYER, "reads", &all),
        ("payer.claims64.text", AS_PAYER, "claims", &texts),
        ("payer.claims64", AS_PAYER, "claims", &all),
        ("other.claims64", AS_OTHER, "claims", &all),
        ("other.read", AS_OTHER, "read", &one),
        ("other.reads64", AS_OTHER, "reads", &all),
        ("other.claims64.text", AS_OTHER, "claims", &texts),
    ] {
        let mut agent = Agent::new(&market.0, options);
        let said = agent.call(tool, args.clone());
        assert!(said["result"].is_object(), "{said}");
        println!("measured private.{name}.calls 1 calls");
        println!("measured private.{name}.sent {} bytes", args.to_string().len());
        println!("measured private.{name}.received {} bytes", said.to_string().len() + 1);
        let started = std::time::Instant::now();
        (0..200).for_each(|_| drop(agent.call(tool, args.clone())));
        println!("measured private.{name}.us {:.0} us", started.elapsed().as_secs_f64() * 1e6 / 200.0);
    }
    for (name, options) in [("none", &[][..]), ("as", AS_PAYER)] {
        let mut agent = Agent::new(&market.0, options);
        agent.send(0, "tools/list", json!({}));
        println!("measured private.tools.{name} {} bytes", agent.reply().to_string().len() + 1);
    }
}
