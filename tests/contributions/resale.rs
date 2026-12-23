// #19: `bob` starts with nothing, earns with a first delivery, buys a part from `cat` with what was earned and
// sells a product made with it to `dan` and `eve`. All of it through the tools an outside client sees.
use super::*;
use agent::check;

const LINKS: &str = "io.github.kimjooyoon/links";
const FIRST: &str = "starts report";
const PART: &str = "parser v1: splits lines at tabs";
const PART_COST: u64 = 5;
const EARNED: u64 = 19; // 20 less the fee

fn hash(text: &str) -> String {
    format!("sha256-{}", deals::hash(text.as_bytes()))
}

/// What buyers of the product ask for: the part by its hash and by its words.
fn product_rules() -> String {
    format!("starts product; has part {} from parser.parser-v1; has {PART}", hash(PART))
}

fn product(part: &str) -> String {
    format!("product of bob\npart {} from parser.parser-v1\n{part}", hash(part))
}

/// The product names a paid order, and that order holds exactly the bytes that the product was made with.
fn is_made_of(ledger: &mut Agent, text: &str) -> bool {
    let Some((named, body)) = text.lines().nth(1).zip(text.splitn(3, '\n').nth(2)) else { return false };
    let [_, digest, _, order] = named.split(' ').collect::<Vec<_>>()[..] else { return false };
    let reply = ledger.call("read", json!({"id":order}));
    reply["result"]["structuredContent"]["value"] == body && hash(body) == digest
}

/// A market in which everything is offered and nobody has paid for anything.
fn market(name: &str) -> Market {
    let market = Market::new(
        &format!("resale-{name}"),
        &format!("deposit ann 100\ndeposit dan 100\ndeposit eve 100\n{}{}", check(FIRST), check(&product_rules())),
    );
    fs::write(market.0.join("market.needs"), "").unwrap();
    let act = |who: &str, tool: &str, args: Value| Agent::new(&market.0, &["--as", who]).ok(tool, args);
    act("ann", "want", json!({"id":"first","reward":20,"rules":FIRST}));
    act("dan", "want", json!({"id":"sale","reward":40,"rules":product_rules(),"maker":"bob"}));
    act("eve", "want", json!({"id":"sale2","reward":40,"rules":product_rules(),"maker":"bob"}));
    act("cat", "publish_product", json!({"id":"parser-v1","gives":[hash(PART)],"cost":PART_COST}));
    act("bob", "publish_need", json!({"id":"parser","wants":[hash(PART)],"budget":50}));
    market
}

/// Reads what is asked for, tests a draft and only then delivers as a fixed identity.
fn first_delivery(market: &Market) {
    let mut reader = Agent::new(&market.0, &[]);
    let demand = reader.ok("demand", json!({"who":"bob","cost":1,"include_ids":true}));
    let group = demand["items"].as_array().unwrap().iter().find(|group| group["rules"] == FIRST).unwrap();
    assert_eq!(group["open_ids"], json!(["first"]));
    assert_eq!(reader.ok("preview", json!({"id":"first","who":"bob","text":"report"}))["matches"], true);
    let before = file(market);
    refusal(&mut reader, "give", json!({"id":"first","text":"report"}));
    assert_eq!(file(market), before, "a reader can't deliver");
    let mut bob = Agent::new(&market.0, &["--as", "bob"]);
    bob.ok("give", json!({"id":"first","text":"report"}));
    let earned = bob.ok("earnings", json!({"who":"bob","ids":["first"],"cost":0}));
    let has = &bob.ok("balances", json!({"people":["bob"]}))["accounts"]["bob"];
    assert_eq!((&earned["earned"], has), (&json!(EARNED), &json!({"earned":EARNED,"free":0})));
}

/// The reviewed purchase that a quote offers: only what was earned, only from `cat`.
fn approval(quote: &Value) -> Value {
    assert_eq!(quote["spend"], json!({"free":0,"earned":PART_COST}), "{quote}");
    let guard = json!({"cost":PART_COST,"stake":quote["stake"],"reserve":0,"sellers":["cat"]});
    json!({"need":quote["need"],"quote_id":quote["quote_id"],"guard":guard})
}

#[test]
fn a_first_delivery_pays_for_a_part_that_two_sales_use() {
    let market = market("whole");
    first_delivery(&market);
    let mut buyer = Agent::new(&market.0, &["--buyer", "bob", "19"]);
    buyer.send(0, "tools/call", json!({"name":"quote","arguments":{"need":"parser"},"_meta":{LINKS:true}}));
    let quote = buyer.reply();
    let review = &quote["result"]["_meta"][LINKS]["_links"]["review"];
    let approved = approval(&quote["result"]["structuredContent"]);
    // The client is told what to send, and that somebody has to look first.
    assert_eq!((&review["params"]["name"], &review["requires_review"]), (&json!("buy"), &json!(true)), "{quote}");
    assert_eq!(review["params"]["arguments"]["quote_id"], approved["quote_id"]);
    buyer.ok("buy", approved);
    Agent::new(&market.0, &["--as", "cat"]).ok("give", json!({"id":"parser.parser-v1","text":PART}));

    let mut bob = Agent::new(&market.0, &["--as", "bob"]);
    let part = bob.ok("read", json!({"id":"parser.parser-v1"}))["value"].as_str().unwrap().to_string();
    let text = product(&part);
    assert!(is_made_of(&mut bob, &text));
    bob.ok("give", json!({"id":"sale","text":text}));
    // The part is there: a second sale finds nothing to buy, and costs nothing more.
    assert!(refusal(&mut buyer, "quote", json!({"need":"parser"})).contains("nothing is left to buy"));
    bob.ok("reuse_many", json!({"source":"sale","ids":["sale2"],"min_total_earned":38}));

    let ledger = file(&market);
    assert_eq!(ledger.matches("offer parser.").count(), 1);
    // Everything again from the ledger alone, by a process that saw none of it.
    let calls = [
        ("earnings", json!({"who":"bob","ids":["first","sale","sale2"],"cost":PART_COST})),
        ("claims", json!({"ids":["parser.parser-v1"]})),
        ("balances", json!({"people":["bob","cat"]})),
        ("audit", json!({})),
        ("read", json!({"id":"sale2"})),
    ];
    let seen = replayed("resale-again", "eve", &ledger, &calls);
    let sold = EARNED + 2 * 38;
    assert_eq!((&seen[0]["earned"], &seen[0]["margin"]), (&json!(sold), &json!(sold - PART_COST)));
    let claim = &seen[1]["items"][0];
    assert_eq!((&claim["payer"], &claim["by"], &claim["paid"]["gross"]), (&json!("bob"), &json!("cat"), &json!(5)));
    assert_eq!(seen[2]["accounts"]["bob"], json!({"earned":sold - PART_COST,"free":0}));
    assert_eq!(seen[2]["accounts"]["cat"], json!({"earned":PART_COST - deals::fee(PART_COST),"free":0}));
    assert_eq!((&seen[3]["adds_up"], &seen[4]["value"]), (&json!(true), &json!(text)));
    // Eve has paid bob for the product and not cat for its part; cat has no share in what bob sells.
    let locked = |who: &str, id: &str| {
        let reply = Agent::new(&market.0, &["--as", who]).call("read", json!({"id":id}));
        reply["result"]["structuredContent"]["refusal"].clone()
    };
    assert_eq!((locked("eve", "parser.parser-v1"), locked("cat", "sale2")), (json!("not_paid"), json!("not_paid")));
}

#[test]
fn nothing_is_ordered_without_the_earned_points_and_the_reviewed_terms() {
    let refused = |name: &str, change: &dyn Fn(&Market, &mut Value), limit: &str, why: &str| {
        let market = market(name);
        first_delivery(&market);
        let quote = Agent::new(&market.0, &[]).ok("quote", json!({"need":"parser"}));
        let mut approved = approval(&quote);
        change(&market, &mut approved);
        let before = file(&market);
        let said = refusal(&mut Agent::new(&market.0, &["--buyer", "bob", limit]), "buy", approved);
        assert!(said.contains(why), "{name}: {said}");
        assert_eq!(file(&market), before, "{name}");
    };
    let as_cat = |market: &Market, line: &str| {
        let path = market.0.join("market.needs");
        fs::write(&path, fs::read_to_string(&path).unwrap() + line).unwrap();
    };
    // Free points came in after the review, and would be spent first.
    refused("free", &|market, _| market.append("grant bob 3\n"), "19", "spending changed");
    let dearer = format!("retract parser-v1 by cat\nproduct parser-v1b by cat gives {} cost=6\n", hash(PART));
    refused("price", &|market, _| as_cat(market, &dearer), "19", "offers changed");
    refused("spent", &|market, _| market.append("pay bob ann 16 gone\n"), "19", "reserve guard");
    refused("cap", &|_, _| {}, "4", "buyer budget exceeded");
    refused("seller", &|_, buy| buy["guard"]["sellers"] = json!(["ann"]), "19", "seller not approved");
    let others = |market: &Market, need: Option<&str>, buy: &mut Value| {
        let wants = json!({"id":"dans","wants":[hash(PART)],"budget":50});
        Agent::new(&market.0, &["--as", "dan"]).ok("publish_need", wants);
        buy["quote_id"] = Agent::new(&market.0, &[]).ok("quote", json!({"need":"dans"}))["quote_id"].take();
        buy["need"] = need.unwrap_or("parser").into();
    };
    refused("others-quote", &|market, buy| others(market, None, buy), "19", "offers changed");
    refused("others-need", &|market, buy| others(market, Some("dans"), buy), "19", "different payer");

    // Before the first delivery there is nothing to spend.
    let market = market("empty");
    let quote = Agent::new(&market.0, &[]).ok("quote", json!({"need":"parser"}));
    assert_eq!((&quote["balance"], &quote["shortfall"]), (&json!(0), &json!(PART_COST)));
    assert_eq!((&quote["spend"], &quote["quote_id"]), (&Value::Null, &Value::Null));
    // A used approval buys nothing again.
    first_delivery(&market);
    let approved = approval(&Agent::new(&market.0, &[]).ok("quote", json!({"need":"parser"})));
    let mut buyer = Agent::new(&market.0, &["--buyer", "bob", "19"]);
    buyer.ok("buy", approved.clone());
    let before = file(&market);
    refusal(&mut buyer, "buy", approved);
    assert_eq!(file(&market), before);
}

#[test]
fn a_product_without_its_part_or_with_another_version_is_refused() {
    let market = market("versions");
    first_delivery(&market);
    let mut buyer = Agent::new(&market.0, &["--buyer", "bob", "19"]);
    let quote = buyer.ok("quote", json!({"need":"parser"}));
    buyer.ok("buy", approval(&quote));
    let other = "parser v2: splits lines at commas";
    let mut cat = Agent::new(&market.0, &["--as", "cat"]);
    let mut bob = Agent::new(&market.0, &["--as", "bob"]);
    assert!(!is_made_of(&mut bob, &product(PART)), "the part isn't delivered yet");
    let before = file(&market);
    refusal(&mut cat, "give", json!({"id":"parser.parser-v1","text":other}));
    assert_eq!(file(&market), before, "cat is paid for the ordered version only");
    cat.ok("give", json!({"id":"parser.parser-v1","text":PART}));
    let before = file(&market);
    let renamed = product(PART).replace(PART, other);
    for wrong in ["product of bob".to_string(), product(""), product(other), renamed] {
        assert_eq!(bob.ok("preview", json!({"id":"sale","who":"bob","text":wrong}))["matches"], false, "{wrong}");
        refusal(&mut bob, "give", json!({"id":"sale","text":wrong}));
        assert!(!is_made_of(&mut bob, &wrong), "{wrong}");
    }
    assert_eq!(file(&market), before);
    assert!(is_made_of(&mut bob, &product(PART)));
}

/// What a client needs for this cycle, read from the server alone: which tools there are and what each requires.
#[test]
fn a_client_finds_every_step_and_its_required_fields_in_the_tool_list() {
    let market = market("client");
    let required = |options: &[&str]| {
        let mut agent = Agent::new(&market.0, options);
        agent.send(0, "tools/list", json!({}));
        let list = agent.reply();
        let tools = list["result"]["tools"].as_array().unwrap().clone();
        let fields =
            |tool: &Value| (tool["name"].as_str().unwrap().to_string(), ids_of(&tool["inputSchema"]["required"]));
        tools.iter().map(fields).collect::<std::collections::BTreeMap<_, _>>()
    };
    let (reader, actor, buyer) = (required(&[]), required(&["--as", "bob"]), required(&["--buyer", "bob", "19"]));
    let set = |fields: &[&str]| fields.iter().map(|field| field.to_string()).collect::<BTreeSet<_>>();
    for (tool, fields) in [
        ("demand", &["who", "cost"][..]),
        ("preview", &["id", "who", "text"]),
        ("earnings", &["who", "ids", "cost"]),
        ("balances", &["people"]),
        ("quote", &["need"]),
        ("read", &["id"]),
    ] {
        assert_eq!(reader[tool], set(fields), "{tool}");
    }
    // An issue becomes a demand with a name and one line, and an order with a reward and rules.
    for (tool, fields) in [
        ("complain", &["id", "text"][..]),
        ("want", &["id", "reward", "rules"]),
        ("publish_need", &["id", "wants", "budget"]),
        ("publish_product", &["id", "gives", "cost"]),
        ("give", &["id", "text"]),
    ] {
        assert_eq!(actor[tool], set(fields), "{tool}");
        assert!(!reader.contains_key(tool) && !buyer.contains_key(tool), "{tool}");
    }
    assert_eq!(buyer["buy"], set(&["need", "quote_id"]));
    assert!(!reader.contains_key("buy"));
}

#[test]
#[ignore = "a measurement"]
fn a_cycle_of_earning_and_buying() {
    let market = market("measured");
    let started = events(&file(&market), "offer");
    first_delivery(&market);
    let mut buyer = Agent::new(&market.0, &["--buyer", "bob", "19"]);
    let quote = buyer.ok("quote", json!({"need":"parser"}));
    buyer.ok("buy", approval(&quote));
    Agent::new(&market.0, &["--as", "cat"]).ok("give", json!({"id":"parser.parser-v1","text":PART}));
    let mut bob = Agent::new(&market.0, &["--as", "bob"]);
    bob.ok("give_many", json!({"ids":["sale","sale2"],"text":product(PART),"reuse":true}));
    let end = earnings(&mut bob, "bob", &["first", "sale", "sale2"].map(String::from), PART_COST);
    answered("resale.mock", json!({"operators":1,"orders":started + 1,"earned":end["earned"],"margin":end["margin"]}));
    answered("resale.other_operators", json!({"operators":0,"orders":null,"earned":null,"margin":null}));
    measured("resale.part_bought", events(&file(&market), "offer") - started, "times/cycle");
    measured("resale.fees", market.ledger().fees.sum(), "points/cycle");
}
