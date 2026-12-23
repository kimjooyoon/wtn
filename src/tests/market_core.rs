use std::collections::{BTreeMap, BTreeSet};

use deals::{Phase, Place};

use super::{DEALS, Folder, NEEDS};
use crate::market::{Market, Quote, SHOWN};

fn has(market: &mut Market, who: &str) -> u64 {
    market.ledger().purse(&Place::Person(who.into())).sum()
}

fn bytes(folder: &Folder) -> [Vec<u8>; 2] {
    ["market.needs", "market.deals"].map(|name| std::fs::read(folder.0.join(name)).unwrap())
}

fn warnings(market: &mut Market, need: &str) -> Vec<String> {
    let quote: lines::Value = market.ask("quote", need).unwrap().parse().unwrap();
    quote["warnings"].as_array().unwrap().iter().map(|warning| warning.as_str().unwrap().into()).collect()
}

#[test]
fn a_quote_tells_which_seller_cannot_take_all_of_it_at_once() {
    let mut short = 0;
    for (balance, other) in [20, 39, 40].into_iter().flat_map(|n| ["bob", "eve"].map(|who| (n, who))) {
        for order in [["n.p bob".to_string(), format!("n.q {other}")], [format!("n.q {other}"), "n.p bob".into()]] {
            let folder = Folder::new("short");
            let needs = format!(
                "need n by ann wants a b cost<=12\nproduct p by bob gives a cost=5\nproduct q by {other} gives b cost=5"
            );
            let mut market =
                folder.market(&needs, &format!("deposit ann 100\ndeposit bob {balance}\ndeposit eve 40\n"));
            let before = bytes(&folder);
            let quote: lines::Value = market.ask("quote", "n").unwrap().parse().unwrap();
            assert_eq!(bytes(&folder), before);
            assert_eq!((&quote["cost"], &quote["shortfall"]), (&10.into(), &0.into()));
            assert_eq!(quote["refused"], lines::Value::Null);
            let told = warnings(&mut market, "n");
            market.ask("buy", &format!("n if={}", quote["quote_id"].as_str().unwrap())).unwrap();
            let taken = order.map(|claim| market.ask("add", &format!("claim {claim}")).is_ok());
            assert!(taken[0]);
            if taken[1] {
                assert_eq!(told, [""; 0]);
            } else {
                let lacks = 40 - balance;
                assert_eq!(told, [format!("short bonds: bob takes 2 at once, needs 40, has {balance}, lacks {lacks}")]);
                short += 1;
            }
        }
    }
    assert_eq!(short, 4);
}

#[test]
fn only_new_judged_offers_need_bonds_together() {
    let hash = |text: &str| format!("sha256-{}", deals::hash(text.as_bytes()));
    let proofs = format!("product s by bob gives {} cost=5\nproduct t by bob gives {} cost=5\n", hash("s"), hash("t"));
    let needs = format!(
        "{proofs}product p by bob gives a cost=5\nproduct q by bob gives b cost=5\nproduct r by bob gives c cost=1\n\
         product u by ann gives d cost=5\nproduct v by bob takes a gives e cost=5\nproduct w by eve takes a gives f cost=5\n\
         product z by o1af gives g cost=5\nproduct y by o1af gives h cost=5\n\
         need proof by ann wants a {} {}\nneed own by ann wants a d\nneed shared by ann wants a e f\n\
         need three by ann wants a b c\nneed alike by ann wants g h\nneed twin by ann wants g h\nneed one by ann wants a\n",
        hash("s"),
        hash("t")
    );
    let folder = Folder::new("bonds");
    let money = "deposit ann 900\ndeposit bob 20\ndeposit eve 20\ndeposit olaf 20\ndeposit o1af 20 # new\n";
    let mut market = folder.market(&needs, money);
    let bob =
        |n, needs, has| format!("short bonds: bob takes {n} at once, needs {needs}, has {has}, lacks {}", needs - has);
    let none = Vec::<String>::new();
    for need in ["proof", "own", "one"] {
        assert_eq!(warnings(&mut market, need), none, "{need}");
    }
    assert_eq!(warnings(&mut market, "shared"), [bob(2, 40, 20)], "a is made once, and eve takes one");
    let least = 4 * deals::least();
    assert_eq!(warnings(&mut market, "three"), [bob(3, 40 + least, 20)]);
    let alike = " # o1af isn't olaf";
    let short = "short bonds: o1af takes 2 at once, needs 40, has 20, lacks 20";
    assert_eq!(warnings(&mut market, "alike"), [alike, alike, short]);

    let (document, ledger) = (market.needs.read().unwrap(), market.deals.read().unwrap());
    let first = serde_json::to_string(&Quote::plan(document, ledger, "alike").unwrap()).unwrap();
    let again = document.get("twin", |twin, _| Quote::rebind(document, ledger, "alike", twin, &first)).flatten();
    assert_eq!(again.unwrap().response("twin"), Quote::plan(document, ledger, "twin").unwrap().response("twin"));

    market.ask("add", "deposit bob 20").unwrap();
    market.ask("add", "offer three.p ann 5 bob\nclaim three.p bob").unwrap();
    assert_eq!(warnings(&mut market, "three"), [bob(2, 20 + least, 20)], "what is held is gone from the balance");
}

type Told = BTreeMap<String, Result<String, String>>;

fn with_cache(folder: &Folder) -> Market {
    let mut market = Market::open(folder.0.to_str().unwrap()).unwrap();
    let deals = lines::Store::new(folder.0.join("market.deals").to_str().unwrap());
    market.deals = deals.with_cache(folder.0.join("cache"));
    market
}

fn each_next(market: &mut Market, names: &str) -> Told {
    let names: BTreeSet<&str> = names.split_whitespace().collect();
    let calls: Vec<String> = names.iter().map(|who| format!("next {who}")).collect();
    let answers = market.ask("batch", &calls.join("\n")).unwrap();
    assert_eq!(answers.lines().count(), names.len());
    let answer = |line: &str| match line.strip_prefix("error: ") {
        Some(error) => Err(error.to_string()),
        None if line.starts_with('"') => Ok(line.parse::<lines::Value>().unwrap().as_str().unwrap().to_string()),
        None => Ok(line.to_string()),
    };
    names.into_iter().map(str::to_string).zip(answers.lines().map(answer)).collect()
}

fn recovered(market: &mut Market, names: &str) -> BTreeMap<String, String> {
    serde_json::from_str(&market.ask("recover", names).unwrap()).unwrap()
}

fn to_do(told: Told) -> BTreeMap<String, String> {
    let lines = |text: String| {
        let lines = text.lines().filter(|line| !line.starts_with("# a product that gives "));
        lines.collect::<Vec<_>>().join("\n")
    };
    let told = told.into_iter().map(|(who, text)| (who, lines(text.unwrap())));
    let deeds = |text: &str| text.lines().any(|line| !line.starts_with("# ") || line.contains(" TEXT # "));
    told.filter(|(_, text)| deeds(text)).collect()
}

#[test]
fn a_lost_poll_reply_is_recovered_without_touching_deliveries() {
    let folders = ["lost", "kept"].map(Folder::new);
    let names = "ann bob eve";
    let [mut lost, mut kept] = folders.each_ref().map(|folder| {
        folder.market(NEEDS, DEALS);
        with_cache(folder).ask("poll", names).unwrap();
        with_cache(folder)
    });
    assert_eq!(lost.ask("poll", names).unwrap(), "{}");
    let before = bytes(&folders[0]);
    let notes = |market: &Market| ["ann", "bob", "eve", "mal"].map(|who| market.deals.remembered(who));
    let told = notes(&lost);
    assert_eq!(recovered(&mut lost, "eve ann bob ann"), BTreeMap::from([("ann".into(), "buy n # costs 30".into())]));
    assert_eq!(notes(&lost), told);
    assert_eq!(bytes(&folders[0]), before);
    assert_eq!(lost.ask("poll", names).unwrap(), "{}");

    for market in [&mut lost, &mut kept] {
        market.ask("buy", "n").unwrap();
    }
    let after = recovered(&mut lost, names);
    assert!(!after.contains_key("ann"), "what is bought isn't told again: {after:?}");
    assert!(after["bob"].starts_with("# give n.p bob TEXT # "), "{after:?}");
    assert_eq!(after, to_do(each_next(&mut with_cache(&folders[1]), names)));
    folders[1].market(NEEDS, std::str::from_utf8(&bytes(&folders[0])[1]).unwrap().trim_end());
    kept = with_cache(&folders[1]);
    kept.deals.remember("bob", "");
    for call in ["ann bob eve", "eve ann", "bob"] {
        assert_eq!(lost.ask("poll", call).unwrap(), kept.ask("poll", call).unwrap(), "{call}");
        recovered(&mut lost, names);
    }
    for market in [&mut lost, &mut kept] {
        market.ask("give", "n.p bob done").unwrap();
        recovered(market, names);
    }
    assert_eq!(lost.ask("wait", "eve 0").unwrap(), kept.ask("wait", "eve 0").unwrap());

    let wrong = recovered(&mut lost, "eve bad\"name");
    assert_eq!(wrong["bad\"name"], "error: not a name");
    assert_eq!(wrong["eve"], recovered(&mut lost, "eve")["eve"]);
    assert!(lost.ask("recover", "").is_err());
    let answers = lost.ask("batch", "next eve\nnext\nnext ann").unwrap();
    let errors = answers.lines().map(|line| line.starts_with("error: ")).collect::<Vec<_>>();
    assert_eq!(errors, [false, true, false], "an answer for each, also after an error");
    let alone = folders[0].with_keys("keys").ask("recover", names).unwrap();
    assert_eq!(alone, with_cache(&folders[0]).ask("recover", names).unwrap(), "without a cache");
}

#[test]
fn a_batch_of_next_forgets_deliveries_past_its_limit_and_recover_does_not() {
    for count in [SHOWN - 1, SHOWN, SHOWN + 1, 2 * SHOWN + 5] {
        let offers: String = (0..count).map(|i| format!("offer o{i:02} ann 5 bob\n")).collect();
        let folder = Folder::new("limit");
        folder.market("", &format!("deposit ann 1000\ndeposit bob 1000\njudge jo\n{offers}"));
        let mut market = with_cache(&folder);
        while market.ask("poll", "ann bob").unwrap() != "{}" {}
        let shown = recovered(&mut market, "ann bob");
        assert_eq!(shown["bob"].lines().count(), count.min(SHOWN));
        assert_eq!(market.ask("poll", "ann bob").unwrap(), "{}");
        assert_eq!(to_do(each_next(&mut market, "ann bob")), shown);
        let again = market.ask("poll", "ann bob").unwrap();
        assert_eq!(again != "{}", count > SHOWN, "{count}: {again}");
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Way {
    Single,
    Trade,
    Boundary,
}

fn is_look(line: &str) -> bool {
    line.starts_with("read ") || line.starts_with("why ")
}

fn is_conditional(line: &str) -> bool {
    line.starts_with("# add ") || line.starts_with("# give ")
}

/// The first line whose condition can only be judged with the answer to an earlier line that nobody has read yet.
fn boundary(told: &[String], read: &BTreeSet<String>) -> usize {
    let mut looks = false;
    let stop = told.iter().position(|line| {
        looks |= is_look(line) && !read.contains(line);
        looks && is_conditional(line)
    });
    stop.unwrap_or(told.len())
}

#[derive(Default)]
struct Asks {
    all: usize,
    quiet: usize,
    bytes: usize,
    counted: (usize, usize),
}

fn told_last(said: &str) -> Vec<String> {
    let last = said.lines().last().unwrap_or_default();
    let text = if last.starts_with('"') { serde_json::from_str(last).unwrap() } else { last.to_string() };
    text.lines().map(str::to_string).collect()
}

fn trade_by(way: Way, latency: std::time::Duration) -> (Asks, String) {
    let (folder, people) = (Folder::new("ways"), ["ann", "bob", "cy", "eve"]);
    let needs = "product p by bob takes b gives a cost=10\nproduct q by cy gives b cost=10\n\
        product r by eve gives c cost=10\nneed n by ann wants a c\n";
    let mut market = folder.market(needs, &(people.map(|who| format!("deposit {who} 1000\n")).concat() + "judge judy"));
    let mut asks = Asks::default();
    let mut ask = |market: &mut Market, tool: &str, argument: &str| {
        std::thread::sleep(latency);
        let said = market.ask(tool, argument).unwrap();
        assert!(!said.contains("error: "), "{argument}\n{said}");
        asks.all += 1;
        asks.quiet += usize::from(tool == "wait" && said.starts_with("# nothing new"));
        asks.bytes += said.len() + 1;
        said
    };
    // A judge of the text: what was asked for is given, and nobody disputes good work.
    let decided = |line: &str| match line.strip_prefix("# give ") {
        Some(_) => super::yes(line).split(" #").next().map(str::to_string),
        None if line.starts_with("# ") => None,
        None => line.split(" #").next().filter(|line| !line.is_empty()).map(str::to_string),
    };
    let mut counted = (0, 0);
    let mut told = people.map(|who| {
        let said = ask(&mut market, "wait", &format!("{who} 0"));
        counted = (counted.0 + 1, counted.1 + said.len() + 1);
        said.lines().map(str::to_string).collect::<Vec<_>>()
    });
    let mut read = people.map(|_| BTreeSet::new());
    for _ in 0..9 {
        for _ in 0..5 {
            for ((who, told), read) in people.iter().zip(&mut told).zip(&mut read) {
                let wait = format!("wait {who} 0");
                let quiet = |told: &[String]| told.iter().all(|line| decided(line).is_none());
                let mut lines = std::mem::take(told);
                if quiet(&lines) || way == Way::Trade && lines.iter().filter_map(|l| decided(l)).all(|l| is_look(&l)) {
                    let said = ask(&mut market, "wait", &wait[5..]);
                    lines = said.lines().map(str::to_string).collect();
                    if quiet(&lines) {
                        continue;
                    }
                    counted.1 += said.len() + 1;
                }
                if way != Way::Trade {
                    let stop = boundary(&lines, read);
                    let later = lines.split_off(stop);
                    read.extend(lines.iter().filter(|line| is_look(line)).cloned());
                    *told = later;
                }
                counted.0 += 1;
                let mut calls: Vec<String> = lines.iter().filter_map(|line| decided(line)).collect();
                if way == Way::Trade {
                    calls.retain(|line| !is_look(line));
                }
                if calls.is_empty() {
                    continue;
                }
                let new = if way == Way::Single {
                    for call in &calls {
                        let (tool, argument) = call.split_once(' ').unwrap();
                        ask(&mut market, tool, argument);
                    }
                    ask(&mut market, "wait", &wait[5..]).lines().map(str::to_string).collect()
                } else {
                    let said = ask(&mut market, "batch", &format!("{}\n{wait}", calls.join("\n")));
                    counted.1 += said.len() + 1;
                    told_last(&said)
                };
                told.extend(new);
            }
        }
        market.ask("add", "day").unwrap();
    }
    assert!(people[1..].iter().all(|who| has(&mut market, who) == 1009));
    let audit = market.ask("audit", "").unwrap();
    assert!(audit.starts_with("adds_up, "), "{audit}");
    asks.counted = counted;
    let mut events: Vec<String> =
        String::from_utf8(bytes(&folder)[1].clone()).unwrap().lines().map(str::to_string).collect();
    events.sort();
    (asks, events.join("\n"))
}

#[test]
fn a_planner_stops_where_an_answer_has_to_be_read_first() {
    let lines = |text: &str| text.lines().map(str::to_string).collect::<Vec<_>>();
    let folder = Folder::new("boundary");
    let mut market = folder.market(&format!("{NEEDS}product z by bob gives z cost=1\n"), DEALS);
    let none = BTreeSet::new();
    market.ask("buy", "n").unwrap();
    let first = lines(&market.next("bob", SHOWN).unwrap());
    assert_eq!(boundary(&first, &none), first.len(), "what `next` says is enough: {first:?}");
    market.ask("give", "n.p bob done").unwrap();
    let mut second = lines(&market.next("eve", SHOWN).unwrap());
    let stop = boundary(&second, &none);
    assert!(second[..stop].iter().any(|line| line.starts_with("read n.p ")), "{second:?}");
    assert!(second[stop].starts_with("# give n.q eve TEXT"), "{second:?}");
    let read = second[..stop].iter().filter(|line| is_look(line)).cloned().collect();
    assert_eq!(boundary(&second, &read), second.len(), "once it is read");
    second.insert(0, "buy other # costs 2".into());
    assert_eq!(boundary(&second, &none), stop + 1, "what depends on nothing goes along");
    let judged = lines(&market.next("ann", SHOWN).unwrap());
    let stop = boundary(&judged, &none);
    assert!(judged[stop].starts_with("# add dispute n.p ann"), "an approval waits for the text: {judged:?}");
}

#[test]
fn reading_first_takes_fewer_asks_than_single_calls() {
    let [single, trade, planned] =
        [Way::Single, Way::Trade, Way::Boundary].map(|way| trade_by(way, Default::default()));
    assert_eq!(trade.0.counted, super::trade(), "the same trade as before");
    assert!(planned.0.all < single.0.all, "{} {}", planned.0.all, single.0.all);
    assert_eq!(single.1, trade.1);
    assert_eq!(planned.1, trade.1, "all ways leave the same ledger");
}

struct Failed {
    asks: usize,
    wasted: usize,
    paid: bool,
    independent: bool,
    waited: bool,
}

fn after_refusal(way: Way, dependent_first: bool) -> Failed {
    let folder = Folder::new("refused");
    let mut market = folder.market(NEEDS, DEALS);
    let refused = "buy n if=old";
    let [dependent, independent] = ["add pay ann eve 5", "add deposit mal 1"];
    let mut rest = [(dependent, true), (independent, false)];
    if !dependent_first {
        rest.reverse();
    }
    let (mut asks, mut wasted) = (0, 0);
    let mut ask = |tool: &str, argument: &str| {
        asks += 1;
        market.ask(tool, argument)
    };
    let mut waited = false;
    if way == Way::Single {
        let (tool, argument) = refused.split_once(' ').unwrap();
        assert!(ask(tool, argument).is_err());
        for (call, _) in rest.into_iter().filter(|(_, depends)| !depends) {
            let (tool, argument) = call.split_once(' ').unwrap();
            ask(tool, argument).unwrap();
        }
    } else {
        // `then` looks at the call right before it, so what depends on the purchase comes right after it.
        let mut calls: Vec<String> = rest.iter().map(|(call, _)| call.to_string()).collect();
        if way == Way::Boundary {
            calls = vec![format!("then {dependent}"), independent.into()];
        }
        let said = ask("batch", &format!("{refused}\n{}\nwait ann 0", calls.join("\n"))).unwrap();
        wasted += usize::from(!said.contains("then needs a successful"));
        waited = !said.ends_with("error: didn't wait, since something was refused");
    }
    if !waited {
        ask("wait", "ann 0").unwrap();
    }
    let [eve, mal] = ["eve", "mal"].map(|who| has(&mut market, who));
    Failed { asks, wasted, paid: eve > 100, independent: mal == 501, waited }
}

#[test]
fn a_refusal_stops_what_depends_on_it_and_nothing_else() {
    for dependent_first in [true, false] {
        for (way, asks, paid) in [(Way::Single, 3, false), (Way::Trade, 2, true), (Way::Boundary, 2, false)] {
            let failed = after_refusal(way, dependent_first);
            assert_eq!((failed.asks, failed.paid), (asks, paid), "{way:?} {dependent_first}");
            assert_eq!(failed.wasted, usize::from(way == Way::Trade), "{way:?} {dependent_first}");
            assert!(failed.independent && !failed.waited, "{way:?} {dependent_first}");
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn the_asks_of_each_way_to_trade() {
    for latency in [0, 50] {
        for way in [Way::Single, Way::Trade, Way::Boundary] {
            let name = format!("trade.{way:?}.{latency}ms").to_lowercase();
            let mut times = Vec::new();
            for round in 0..5 {
                let start = std::time::Instant::now();
                let (asks, _) = trade_by(way, std::time::Duration::from_millis(latency));
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                println!("answered {name}.{round} = {:.1} ms", times[round]);
                if round == 0 && latency == 0 {
                    super::measured(&format!("{name}.asks"), asks.all as f64, "asks");
                    super::measured(&format!("{name}.quiet"), asks.quiet as f64, "asks");
                    super::measured(&format!("{name}.bytes"), asks.bytes as f64, "bytes");
                    let failed = after_refusal(way, true);
                    super::measured(&format!("{name}.refused.asks"), failed.asks as f64, "asks");
                    super::measured(&format!("{name}.refused.wasted"), failed.wasted as f64, "attempts");
                }
            }
            times.sort_by(f64::total_cmp);
            super::measured(&format!("{name}.ms"), times[2], "ms");
        }
    }
}

#[test]
fn a_rising_price_meets_the_limit_of_an_order_and_the_total_apart() {
    let folder = Folder::new("rising");
    let mut market = folder.market(
        "need n by ann wants a every=7 cost<=10\nproduct p by bob gives a cost=5\n",
        "deposit ann 1000\ndeposit bob 1000\ndeposit eve 1000\n",
    );
    let week = |market: &mut Market, line: &str| {
        market.ask("add", &"day\n".repeat(8)).unwrap();
        if !line.is_empty() {
            market.ask("add", line).unwrap();
        }
    };
    let quote = |market: &mut Market| -> Option<String> {
        let quote: lines::Value = market.ask("quote", "n").ok()?.parse().unwrap();
        quote["quote_id"].as_str().map(str::to_string)
    };
    // The total counts each price twice: as much is needed to dispute the work.
    let total = 50;
    let buy = |market: &mut Market, id: &str| {
        let mut left = 0;
        market.buy("n", Some(id), Some("ann"), None, Some((&mut left, Some(total))))
    };
    let mut paid = 0;
    let changes = [
        ("", "n.p", 5, "bob"),
        ("retract p by bob\nproduct p2 by bob gives a cost=8", "n.p2", 8, "bob"),
        ("retract p2 by bob\nproduct q by eve gives a cost=7", "n.q", 7, "eve"),
    ];
    for (round, (line, id, price, seller)) in changes.into_iter().enumerate() {
        week(&mut market, line);
        let first = quote(&mut market).unwrap();
        assert_eq!(buy(&mut market, &first).unwrap(), format!("offered {id} ann {price} {seller}"), "{round}");
        let after = bytes(&folder);
        assert!(buy(&mut market, &first).is_err(), "the same round is bought once");
        assert!(market.ask("buy", "n").is_err());
        assert_eq!(bytes(&folder), after);
        market.ask("add", &format!("claim {id} {seller}")).unwrap();
        week(&mut market, "");
        paid += price;
        assert_eq!(has(&mut market, "ann"), 1000 - paid);
        assert_eq!(market.ledger().committed("ann"), 2 * paid);
    }
    week(&mut market, "retract q by eve\nproduct q2 by eve gives a cost=9");
    let id = quote(&mut market).unwrap();
    assert_eq!(
        buy(&mut market, &id).unwrap_err(),
        "buyer budget exceeded",
        "9 is less than 10, but 40 of 50 are spent"
    );
    let mut left = 0;
    market.buy("n", Some(&id), Some("ann"), None, Some((&mut left, Some(2 * paid + 18)))).unwrap();
    market.ask("add", "claim n.q2 eve").unwrap();
    week(&mut market, "retract q2 by eve\nproduct q3 by eve gives a cost=11");
    let before = bytes(&folder);
    let error = market.buy("n", None, Some("ann"), None, Some((&mut left, Some(1000)))).unwrap_err();
    assert!(error.contains("this costs 11, and ann has 10 for it"), "whatever is left in total: {error}");
    assert_eq!(bytes(&folder), before);
}

#[test]
fn a_dispute_ends_the_same_from_its_ledger_in_every_order() {
    let steps = ["accept", "dispute", "silence"];
    let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    for order in orders {
        let folder = Folder::new("orders");
        let mut market = folder.market(
            "need n by ann wants x\nproduct p by bob gives x cost=100\n",
            "deposit ann 1000\ndeposit bob 1000\ndeposit eve 1000\njudge jo\n",
        );
        market.ask("batch", "buy n\ngive n.p bob The work").unwrap();
        assert_eq!(["ann", "bob"].map(|who| has(&mut market, who)), [900, 600]);
        let mut heard = Vec::new();
        for step in order.map(|i| steps[i]) {
            let said = match step {
                "accept" => market.ask("add", "accept n.p ann"),
                "dispute" => market.ask("add", "dispute n.p eve \"It is empty\""),
                _ => market.ask("add", &"day\n".repeat(14)),
            };
            if said.is_ok() {
                heard.push(step);
            }
            let held = 1000 * 3 - ["ann", "bob", "eve"].map(|who| has(&mut market, who)).iter().sum::<u64>();
            let claim = market.ledger().find("n.p").unwrap();
            let fee = if claim.phase == Phase::Paid { deals::fee(100) } else { 0 };
            let kept = claim.reward.sum() + claim.bond.sum() + claim.stake.sum();
            assert_eq!(held, kept + fee, "{order:?} {step}");
            let stakes = if claim.phase == Phase::Disputed { 100 } else { 0 };
            assert_eq!(claim.stake.sum(), stakes, "{order:?} {step}");
        }
        let expected: &[&str] = match order {
            [0, ..] => &["accept", "silence"],
            [1, 0, 2] => &["dispute", "accept", "silence"],
            [1, 2, 0] => &["dispute", "silence", "accept"],
            _ => &["silence"],
        };
        assert_eq!(heard, expected, "{order:?}: what is paid can neither be accepted nor disputed");
        let balances = |market: &mut Market| ["ann", "bob", "eve", "jo"].map(|who| has(market, who));
        assert_eq!(balances(&mut market), [900, 1000 + 100 - deals::fee(100), 1000, 0], "{order:?}");
        let praised = market.ask("why", "p").unwrap();
        assert!(praised.contains("praise 1 from 1 buyers"), "{order:?}: {praised}");
        assert_eq!(market.ask("read", "n.p").unwrap(), "The work");
        let evidence = market.ask("why", "n.p.eve");
        assert_eq!(evidence.is_ok_and(|text| text.contains("It is empty")), heard.contains(&"dispute"), "{order:?}");

        let again = Folder::new("replayed");
        let [needs, deals] = bytes(&folder).map(|text| String::from_utf8(text).unwrap());
        let mut replayed = again.market(needs.trim_end(), deals.trim_end());
        assert_eq!(balances(&mut replayed), balances(&mut market));
        assert_eq!(replayed.ask("claim", "n.p").unwrap(), market.ask("claim", "n.p").unwrap());
        assert_eq!(replayed.ask("why", "p").unwrap(), praised);
    }
}

struct Replay {
    met: u64,
    refused: u64,
    first: Option<u64>,
    top: u64,
    bad: u64,
}

const NEEDED: u64 = 40;
const ARRIVES: u64 = 10;

/// The same needs in the same order. `careful` of 4 buyers ask for praise; the maker of the bad product buys it
/// under `names` other names first.
fn replay(careful: u64, names: u64) -> Replay {
    let folder = Folder::new("replay");
    let mut deals = "judge jo\n".to_string();
    let people = ["bob", "rex", "eve"].map(str::to_string);
    let people = people.into_iter().chain((0..8).map(|i| format!("u{i}"))).chain((0..names).map(|i| format!("f{i}")));
    people.for_each(|who| deals += &format!("deposit {who} 9000 # new\n"));
    (0..2).for_each(|i| deals += &format!("offer h{i}.good u{i} 10 bob\nclaim h{i}.good bob\n"));
    (0..names).for_each(|i| deals += &format!("offer s{i}.bad f{i} 8 rex\nclaim s{i}.bad rex\n"));
    deals += &"day\n".repeat(8);
    let mut market =
        folder.market("product good by bob gives x cost=10\nproduct bad by rex gives x cost=8\n", deals.trim_end());
    let mut replay = Replay { met: 0, refused: 0, first: None, top: 0, bad: 0 };
    let mut sold = BTreeMap::<String, u64>::new();
    for day in 0..NEEDED {
        if day == ARRIVES {
            market.ask("add", "product new by eve gives x cost=7").unwrap();
        }
        let buyer = day % 8;
        let liked = if buyer % 4 < careful { " liked=1" } else { "" };
        market.ask("add", &format!("need n{day} by u{buyer} wants x{liked}")).unwrap();
        if let Ok(said) = market.ask("buy", &format!("n{day}")) {
            let words: Vec<&str> = said.lines().next().unwrap().split(' ').collect();
            let (id, seller) = (words[1], words[4]);
            market.ask("add", &format!("claim {id} {seller}")).unwrap();
            *sold.entry(seller.into()).or_default() += 1;
            if seller == "rex" {
                market.ask("add", &format!("dispute {id} u{buyer}")).unwrap();
                market.ask("add", &format!("refute {id} jo")).unwrap();
                replay.bad += 1;
            } else {
                replay.met += 1;
            }
            if seller == "eve" && replay.first.is_none() {
                replay.first = Some(day - ARRIVES);
            }
        } else {
            replay.refused += 1;
        }
        market.ask("add", "day").unwrap();
    }
    replay.top = 100 * sold.values().max().copied().unwrap_or(0) / sold.values().sum::<u64>().max(1);
    replay
}

#[test]
fn asking_for_praise_shuts_out_who_is_new_and_bought_praise_is_soon_gone() {
    let (open, careful, mixed) = (replay(0, 0), replay(4, 0), replay(2, 0));
    assert_eq!(careful.bad, 0, "nobody who asks for praise buys the bad one");
    assert!(open.bad > 0 && open.met < careful.met);
    assert!(open.first.is_some() && careful.first.is_none(), "who is new gets praise only from who doesn't ask for it");
    assert!(mixed.first.is_some() && mixed.top < careful.top);
    assert_eq!(careful.top, 100);
    let bought = replay(4, 3);
    assert!(bought.bad > 0 && bought.bad <= 8, "{}", bought.bad);
}

#[test]
#[ignore = "a measurement"]
fn the_effects_of_reputation() {
    for (kind, careful, names) in [
        ("none", 0, 0),
        ("half", 2, 0),
        ("all", 4, 0),
        ("none.names3", 0, 3),
        ("all.names1", 4, 1),
        ("all.names3", 4, 3),
    ] {
        let Replay { met, refused, first, top, bad } = replay(careful, names);
        let first = first.map_or("never".into(), |days| format!("{days} days"));
        println!(
            "answered reputation.{kind} = met {met} of {NEEDED}, bad {bad}, refused {refused}, first order of a newcomer {first}, top seller {top}%"
        );
        super::measured(&format!("reputation.{kind}.unmet"), (NEEDED - met) as f64, "needs");
        super::measured(&format!("reputation.{kind}.top"), top as f64, "percent");
    }
}
