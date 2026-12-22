use std::collections::{BTreeMap, BTreeSet};

use deals::Place;

use super::{DEALS, Folder, NEEDS};
use crate::market::{Market, Quote, SHOWN};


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
