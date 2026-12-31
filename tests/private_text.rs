// #58: the text of a delivery goes to the payer of its order and to its maker, whichever MCP tool is asked. This is a
// boundary of the server alone: the ledger holds the text in the clear, and the name of a session is only asserted.
mod agent;
use agent::{Agent, Market, check, proof, text_of};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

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
/// With `order` the paid delivery is a part for product `s` of `b`, and this is a line that orders the product.
fn sweep(name: &str, options: &[&str], order: Option<&str>) -> (BTreeSet<String>, usize, usize) {
    let sold = if order.is_some() { "n.t" } else { "sold" };
    let open = |name: &str| {
        let market = Market::new(name, &(ledger().replace("sold", sold) + order.unwrap_or_default()));
        if order.is_some() {
            let needs = "need n by p wants summary\nproduct t by m gives table cost=10\n\
                product s by b takes table gives summary cost=10\nproduct z by y takes table gives summary cost=20\n";
            fs::write(market.0.join("market.needs"), needs).unwrap();
        }
        market
    };
    let tools = {
        let market = open(&format!("{name}-list"));
        let mut agent = Agent::new(&market.0, options);
        agent.send(0, "tools/list", json!({}));
        agent.reply()["result"]["tools"].take()
    };
    let tools = tools.as_array().unwrap();
    let (mut told, mut answered) = (BTreeSet::new(), 0);
    for (at, tool) in tools.iter().enumerate() {
        let name_of = tool["name"].as_str().unwrap();
        let market = open(&format!("{name}-{at}"));
        // A version by the name of the order, so that the tools for versions have something to tell.
        let known = json!([{"name":"known","check":RULE}]);
        Agent::new(&market.0, AS_MAKER).ok("record_checks", json!({"id":sold,"claim":sold,"conditions":known}));
        let mut agent = Agent::new(&market.0, options);
        let mut is_answered = false;
        for is_full in [false, true] {
            let args = arguments(&tool["inputSchema"], is_full).to_string().replace("\"sold\"", &format!("\"{sold}\""));
            let said = agent.call(name_of, serde_json::from_str(&args).unwrap());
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
    let (told, answered, tools) = sweep("private-p", AS_PAYER, None);
    assert_eq!(told, direct);
    assert!(answered * 2 > tools, "{answered} of {tools}");
    for (name, options) in [("private-x", AS_OTHER), ("private-none", &[]), ("private-s", &["--sponsor", "x"])] {
        let (told, answered, tools) = sweep(name, options, None);
        assert_eq!(told, BTreeSet::new(), "{options:?}");
        assert!(answered * 2 > tools, "{options:?} {answered} of {tools}");
    }
    // A part of an order that names `b` as its maker, and the same order without a name.
    let (named, unnamed) = (Some("offer n.s p 10 b\n"), Some("offer n.s p 10\n"));
    for (name, who, order, shown) in [
        ("private-b", "b", named, &direct),
        ("private-y", "y", named, &BTreeSet::new()),
        ("private-n", "b", unnamed, &BTreeSet::new()),
    ] {
        let (told, answered, tools) = sweep(name, &["--as", who], order);
        assert_eq!(told, *shown, "{who} {order:?}");
        assert!(answered * 2 > tools, "{who} {answered} of {tools}");
    }
}

#[path = "archive/artifact.rs"]
mod archive;
fn owner(market: &Market, args: &[&str]) -> String {
    let mut command = Command::new(archive::artifact("archive_market"));
    command.arg(&market.0).args(args);
    let said = command.env("LINES_CACHE", market.0.join("cache")).env("LINES_KEYS", market.0.join("keys")).output();
    let said = said.unwrap();
    let told = String::from_utf8(said.stdout).unwrap();
    assert!(said.status.success(), "{args:?} {told}");
    told
}

#[test]
fn a_text_that_the_owner_kept_out_of_the_market_is_a_mark_in_every_answer() {
    let market = Market::new("private-marks", "");
    owner(&market, &["key", "admin"]);
    owner(&market, &["add", &format!("need n1 by admin wants summary \"~{SECRET} of n1\"")]);
    owner(&market, &["add", &format!("complaint c1 by admin \"~{SECRET} complains\"")]);
    let kept = fs::read_to_string(market.0.join("market.needs")).unwrap();
    assert!(
        !kept.contains(SECRET) && fs::read_to_string(market.0.join("market.needs.private")).unwrap().contains(SECRET)
    );
    let has_mark = |said: &str| {
        said.split('~').skip(1).any(|rest| rest.len() >= 32 && rest.as_bytes()[..32].iter().all(u8::is_ascii_hexdigit))
    };
    for options in [AS_OTHER, &["--as", "admin"], &[], &["--sponsor", "x"], &["--sessions", "2", "--as", "x"]] {
        let mut agent = Agent::new(&market.0, options);
        agent.send(0, "tools/list", json!({}));
        let tools = agent.reply()["result"]["tools"].take();
        let mut marked = BTreeSet::new();
        for tool in tools.as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            let guesses = [false, true].map(|is_full| arguments(&tool["inputSchema"], is_full));
            let named = guesses.clone().map(|args| args.to_string().replace("\"sold\"", "\"n1\""));
            let named = named.map(|args| serde_json::from_str(&args).unwrap());
            let known = [
                json!({}),
                json!({"name":"n1"}),
                json!({"name":"admin"}),
                json!({"name":"nobody"}),
                json!({"id":"n1"}),
                json!({"who":"admin"}),
                json!({"words":"summary"}),
                json!({"words":SECRET}),
                json!({"need":"n1"}),
            ];
            for args in guesses.into_iter().chain(named).chain(known) {
                let is_asked = args.to_string().contains(SECRET);
                let said = agent.call(name, args.clone());
                assert!(is_asked || !has_secret(&said), "{options:?} {name} {args} {said}");
                if has_mark(&said.to_string()) {
                    marked.insert(name.to_string());
                }
            }
        }
        // They do tell of the need and its complaint.
        assert!(marked.contains("why"), "{options:?} {marked:?}");
    }
    for args in [&["why", "n1"][..], &["find", "summary"]] {
        assert!(owner(&market, args).contains(SECRET), "{args:?}");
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
        assert_eq!(
            page["items"][0].get("local_passes"),
            Some(&if result == "withheld" { Value::Null } else { json!(true) })
        );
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

/// `ann` has bought the table of `cat`; `bob` and `eve` have products that take one. `orders` come after that.
fn parts(name: &str, orders: &str) -> Market {
    let market = Market::new(
        name,
        &format!(
            "{}{}\njudge judy\noffer n.t ann 10 cat\nclaim n.t cat {}\n{orders}",
            check(RULE),
            ["ann", "bob", "cat", "dan", "eve"].map(|who| format!("deposit {who} 500")).join("\n"),
            hex(TEXT)
        ),
    );
    let needs = "need n by ann wants summary\nproduct t by cat gives table cost=10\n\
        product s by bob takes table gives summary cost=10\nproduct z by eve takes table gives summary cost=20\n";
    fs::write(market.0.join("market.needs"), needs).unwrap();
    market
}

fn is_shown(market: &Market, who: &str, id: &str) -> bool {
    has_secret(&read(market, &["--as", who], id))
}

fn next(agent: &mut Agent, who: &str) -> Vec<String> {
    let page = agent.ok("next", json!({"who":who}));
    page["instructions"].as_array().unwrap().iter().map(|line| line.as_str().unwrap().to_string()).collect()
}

/// Does a call with links and then all that they lead to without a choice of the caller.
fn linked(agent: &mut Agent, tool: &str, args: Value) -> Value {
    const KEY: &str = "io.github.kimjooyoon/links";
    agent.send(0, "tools/call", json!({"name":tool,"arguments":args,"_meta":{(KEY):true}}));
    let mut said = agent.reply();
    assert!(said["error"].is_null() && said["result"]["isError"].is_null(), "{tool} {said}");
    for (name, link) in said["result"]["_meta"][KEY]["_links"].as_object().into_iter().flatten() {
        if link["method"].is_string() && link["fields"].is_null() && link["requires_review"].is_null() {
            agent.send(0, link["method"].as_str().unwrap(), link["params"].clone());
            let reply = agent.reply();
            assert!(reply["error"].is_null() && reply["result"]["isError"].is_null(), "{tool} {name} {reply}");
        }
    }
    said["result"]["structuredContent"].take()
}

/// Follows every line of `next` that has no condition, and says which lines there were and what was read.
fn follow(agent: &mut Agent, who: &str) -> (Vec<String>, Vec<Value>) {
    let lines = next(agent, who);
    let mut read = Vec::new();
    for line in lines.iter().filter(|line| !line.starts_with('#')) {
        let words: Vec<&str> = line.split(' ').collect();
        match words[0] {
            "read" => read.push(linked(agent, "read", json!({"id":words[1]}))["value"].take()),
            "why" => drop(linked(agent, "why", json!({"name":words[1]}))),
            "buy" => {
                let quote = linked(agent, "quote", json!({"need":words[1]}));
                linked(agent, "buy", json!({"need":words[1],"quote_id":quote["quote_id"]}));
            }
            _ => panic!("{line}"),
        }
    }
    (lines, read)
}

#[test]
fn a_part_a_product_and_its_delivery_run_over_mcp_by_following_next() {
    let market = Market::new("private-flow", "deposit ann 500\ndeposit bob 500\ndeposit cat 500\njudge judy\n");
    let [mut ann, mut bob, mut cat] = ["ann", "bob", "cat"].map(|who| Agent::new(&market.0, &["--as", who]));
    linked(&mut cat, "publish_product", json!({"id":"t","gives":["table"],"cost":10}));
    linked(&mut bob, "publish_product", json!({"id":"s","takes":["table"],"gives":["summary"],"cost":10}));
    ann.ok("publish_need", json!({"id":"n","wants":["summary"],"budget":50}));
    let has = |lines: &[String], start: &str| lines.iter().any(|line| line.starts_with(start));
    assert!(has(&follow(&mut ann, "ann").0, "buy n "));
    let (lines, read) = follow(&mut bob, "bob");
    assert!(has(&lines, "# n.s has to wait: cat") && read.is_empty(), "{lines:?}");
    assert!(has(&follow(&mut cat, "cat").0, "# give n.t cat TEXT"));
    linked(&mut cat, "give", json!({"id":"n.t","text":TEXT}));
    let (lines, read) = follow(&mut bob, "bob");
    assert!(has(&lines, "read n.t ") && has(&lines, "# give n.s bob TEXT"), "{lines:?}");
    assert_eq!(read, [json!(TEXT)]);
    // A long text goes compressed, and its links lead to the text again.
    linked(&mut bob, "give", json!({"id":"n.s","text":"a summary ".repeat(50),"zlib":true}));
    let (lines, read) = follow(&mut ann, "ann");
    assert!(has(&lines, "read n.t ") && has(&lines, "read n.s "), "{lines:?}");
    assert_eq!(read.len(), 2);
    // A judge is not sent to a text that it is not shown.
    market.append("dispute n.s ann\n");
    let mut judge = Agent::new(&market.0, &["--as", "judy"]);
    let (lines, read) = follow(&mut judge, "judy");
    assert!(has(&lines, "# only ann and bob are shown what n.s brought") && read.is_empty(), "{lines:?}");
}

#[test]
fn the_named_maker_of_a_product_reads_its_part_and_nobody_else_does() {
    let market = parts("private-named", "");
    let nobody = |market: &Market| ["bob", "dan", "eve", "judy"].iter().all(|who| !is_shown(market, who, "n.t"));
    assert!(nobody(&market), "nothing is ordered");
    let mut ann = Agent::new(&market.0, &["--as", "ann"]);
    ann.ok("want", json!({"id":"n.s","reward":10,"rules":"has sum","maker":"bob"}));
    for _ in 0..2 {
        // The second server starts from the files alone.
        let mut bob = Agent::new(&market.0, &["--as", "bob"]);
        assert_eq!(follow(&mut bob, "bob").1, [json!(TEXT)]);
        assert_eq!(bob.ok("reads", json!({"ids":["n.t"],"revision":"snapshot"}))["items"], json!([TEXT]));
        assert_eq!(bob.ok("claims", json!({"ids":["n.t"],"include_text":true}))["items"][0]["text"], TEXT);
        assert!(!is_shown(&market, "eve", "n.t") && !is_shown(&market, "dan", "n.t"));
    }
    // It stays after the delivery, which is his. What he made is not shown to the maker of the part.
    Agent::new(&market.0, &["--as", "bob"]).ok("give", json!({"id":"n.s","text":format!("sum {SECRET}")}));
    assert!(is_shown(&market, "bob", "n.t") && !is_shown(&market, "cat", "n.s"));
    market.append(&"day\n".repeat(20));
    assert_eq!(market.once("phases", json!({"ids":["n.t","n.s"]}))["phases"], json!(["paid", "paid"]));
    assert!(is_shown(&market, "bob", "n.t") && !is_shown(&market, "eve", "n.t"));
}

#[test]
fn an_order_without_a_maker_shows_nothing_and_next_says_how() {
    let market = parts("private-unnamed", "");
    let mut ann = Agent::new(&market.0, &["--as", "ann"]);
    let mut bob = Agent::new(&market.0, &["--as", "bob"]);
    ann.ok("want", json!({"id":"n.s","reward":10,"rules":"has sum"}));
    let (lines, read) = follow(&mut bob, "bob");
    let why = "# n.t, the table from cat, is withheld from bob: n.s names no maker. ann can show it by an order that names bob";
    assert!(lines.contains(&why.to_string()) && read.is_empty(), "{lines:?}");
    let refused = bob.call("read", json!({"id":"n.t"}))["result"]["structuredContent"]["message"].take();
    assert!(refused.as_str().unwrap().contains("Or ann shows it as a part, by an order"), "{refused}");
    let how = "# n.s names no maker, so bob isn't shown n.t, the table; to show it: cancel_want n.s, then want n.1.s with maker bob";
    assert!(next(&mut ann, "ann").contains(&how.to_string()));
    // Exactly that.
    ann.ok("cancel_want", json!({"id":"n.s"}));
    ann.ok("want", json!({"id":"n.1.s","reward":10,"rules":"has sum","maker":"bob"}));
    assert_eq!(follow(&mut bob, "bob").1, [json!(TEXT)]);
    // Who takes an open order, or reserves one in a fund, was not named by its payer. The ledger still tells.
    for (name, order, takes) in [
        ("private-taken", "offer n.s ann 10\n", vec![("give", json!({"id":"n.s","text":"junk"}))]),
        ("private-reserved", "", vec![("reserve_fund", json!({"fund":"f","request":"r"}))]),
    ] {
        let market = parts(name, order);
        if order.is_empty() {
            let mut ann = Agent::new(&market.0, &["--as", "ann"]);
            ann.ok("want", json!({"id":"n.s","reward":60,"rules":"has sum"}));
            let mut join = json!({"id":"n.s","fund":"f","target":50,"closes":2,"due":4});
            join["commit_revision"] = ann.ok("join_fund", join.clone())["revision"].take();
            ann.ok("join_fund", join);
        }
        let mut bob = Agent::new(&market.0, &["--as", "bob"]);
        for (tool, args) in takes {
            bob.ok(tool, args);
        }
        assert_eq!(bob.ok("claim", json!({"id":"n.s"}))["by"], "bob", "{name}");
        assert!(follow(&mut bob, "bob").1.is_empty() && !is_shown(&market, "bob", "n.t"), "{name}");
    }
}

#[test]
fn a_stranger_gains_nothing_by_an_order_that_names_the_part() {
    let market = parts("private-stranger", "");
    let mut dan = Agent::new(&market.0, &["--as", "dan"]);
    // In the need of ann, in one of his own, and as a buyer of an own part that he can read.
    dan.ok("want", json!({"id":"n.s","reward":10,"rules":"has sum","maker":"bob"}));
    dan.ok("publish_need", json!({"id":"d","wants":["summary"],"budget":50}));
    dan.ok("want", json!({"id":"d.s","reward":10,"rules":"has sum","maker":"bob"}));
    dan.ok("want", json!({"id":"n.t.s","reward":10,"rules":"has sum","maker":"bob"}));
    dan.ok("want", json!({"id":"n.2.t","reward":10,"rules":"has own","maker":"cat"}));
    Agent::new(&market.0, &["--as", "cat"]).ok("give", json!({"id":"n.2.t","text":"own"}));
    assert!(!is_shown(&market, "dan", "n.t") && !is_shown(&market, "bob", "n.t"));
    // Bob is shown the part of dan for the order of dan, and that alone.
    assert_eq!(read(&market, &["--as", "bob"], "n.2.t")["value"], "own");
    assert_eq!(follow(&mut Agent::new(&market.0, &["--as", "bob"]), "bob").1, [json!("own")]);
}

#[test]
fn the_grant_ends_with_an_order_that_ends_without_a_delivery() {
    let order = json!({"id":"n.s","reward":10,"rules":"has sum","maker":"bob"});
    // Withdrawn at once, and withdrawn after bob let it pass.
    for (days, phase) in [(0, "cancelled"), (3, "ignored")] {
        let market = parts(&format!("private-ends-{days}"), "");
        let mut ann = Agent::new(&market.0, &["--as", "ann"]);
        let mut bob = Agent::new(&market.0, &["--as", "bob"]);
        ann.ok("want", order.clone());
        let page = bob.ok("reads", json!({"ids":["n.t"],"revision":"snapshot"}));
        assert_eq!(page["items"], json!([TEXT]));
        market.append(&"day\n".repeat(days));
        // The page of the ledger as it was goes on while the grant holds.
        let old = json!({"ids":["n.t"],"revision":page["revision"]});
        assert_eq!(bob.ok("reads", old.clone()), page);
        assert!(is_shown(&market, "bob", "n.t"));
        ann.ok("cancel_want", json!({"id":"n.s"}));
        assert_eq!(market.once("phases", json!({"ids":["n.s"]}))["phases"], json!([phase]));
        // After that not by that page either, though the page itself is still there.
        let page = bob.ok("reads", old);
        assert_eq!(page["items"][0]["withheld"], "not_paid", "{phase} {page}");
        assert!(!has_secret(&bob.call("read", json!({"id":"n.t"}))), "{phase}");
        assert!(follow(&mut bob, "bob").1.is_empty());
    }
}

#[test]
fn a_maker_cannot_choose_the_parts_after_it_was_named() {
    let market = parts("private-after", "");
    let mut ann = Agent::new(&market.0, &["--as", "ann"]);
    let mut bob = Agent::new(&market.0, &["--as", "bob"]);
    ann.ok("want", json!({"id":"n.late","reward":10,"rules":"has sum","maker":"bob"}));
    let late = json!({"id":"late","takes":["table"],"gives":["summary"],"cost":10});
    let said = bob.call("publish_product", late.clone());
    assert!(text_of(&said).starts_with("order n.late names late already"), "{said}");
    let mut batch = json!({"items":[late]});
    batch["commit_revision"] = bob.ok("publish_many", batch.clone())["commit_revision"].take();
    let said = bob.call("publish_many", batch);
    assert!(text_of(&said).starts_with("order n.late names late already"), "{said}");
    assert!(!is_shown(&market, "bob", "n.t"));
    // Without inputs it shows nothing, and under a name that no order has it may take what it likes.
    bob.ok("publish_product", json!({"id":"late","gives":["summary"],"cost":10}));
    bob.ok("publish_product", json!({"id":"later","takes":["table"],"gives":["summary"],"cost":10}));
    assert!(!is_shown(&market, "bob", "n.t"));
}

#[test]
fn all_slots_of_a_router_are_one_reader() {
    let market = parts("private-router", "offer n.s ann 10 bob\n");
    for (who, is_reader) in [("ann", true), ("bob", true), ("dan", false)] {
        let mut router = Agent::new(&market.0, &["--sessions", "3", "--as", who]);
        for slot in 0..3 {
            // What a slot says of itself changes nothing: no slot is kept from what another one may read.
            for name in ["ann", "dan"] {
                let client =
                    json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":name,"version":"1"}});
                router.send(slot, "initialize", client);
                router.reply();
                assert_eq!(has_secret(&router.on(slot, "read", json!({"id":"n.t"}))), is_reader, "{who} {slot} {name}");
            }
        }
    }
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
