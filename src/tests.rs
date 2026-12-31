use std::collections::BTreeSet;

use deals::{Phase, Place};
use lines::dice::{Dice, rounds};

use crate::market::Market;

mod market_core;

#[test]
fn every_finding_has_a_recommendation() {
    let found = needs::TOOL.ask(&mut lines::Store::new("plan.needs"), "find", "problem").unwrap();
    let findings = (1..).map(|i| format!("F{i}")).take_while(|name| found.contains(&format!(" {name} ")));
    let findings: Vec<String> = findings.collect();
    assert!(findings.len() >= 7, "{found}");
    for name in findings {
        let why = needs::TOOL.ask(&mut lines::Store::new("plan.needs"), "why", &name).unwrap();
        let recommendation = format!("R{}", &name[1..]);
        assert!(why.split(|c: char| !c.is_alphanumeric()).any(|word| word == recommendation), "{why}");
    }
}

struct Folder(std::path::PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("wtn-{name}-{}-{count}", std::process::id()));
        _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Folder(folder)
    }

    fn with_keys(&self, keys: &str) -> Market {
        let store = |name: &str| (self.0.join(name).to_str().unwrap().to_string(), self.0.join(keys));
        let ((needs, keys), (deals, _)) = (store("market.needs"), store("market.deals"));
        Market {
            idle: Default::default(),
            named: crate::market::grants::Named::new(&deals),
            latest: None,
            needs: lines::Store::with_fixture_keys(&needs, keys.clone()),
            deals: lines::Store::with_fixture_keys(&deals, keys),
        }
    }

    fn market(&self, needs: &str, deals: &str) -> Market {
        std::fs::write(self.0.join("market.needs"), format!("{needs}\n")).unwrap();
        std::fs::write(self.0.join("market.deals"), format!("{deals}\n")).unwrap();
        Market::open(self.0.to_str().unwrap()).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

fn yes(next: &str) -> String {
    next.replace("# add ", "add ").replace("# give ", "give ").replace(" TEXT #", " done #")
}

const NEEDS: &str =
    "need n by ann has a wants c\nproduct p by bob takes a gives b cost=10\nproduct q by eve takes b gives c cost=20\n";
const DEALS: &str = "deposit ann 100\ndeposit bob 100\ndeposit eve 100\ndeposit mal 500\ndeposit pal 500\njudge judy\n";

#[test]
fn a_need_is_met_by_following_next() {
    let folder = Folder::new("follow");
    let mut market = folder.market(NEEDS, DEALS);
    assert_eq!(market.ask("next", "ann").unwrap(), "buy n # costs 30");
    market.ask("buy", "n # costs 30").unwrap();
    assert!(market.ask("buy", "n").is_err(), "it is bought once");
    for (who, done) in [("bob", "n.p bob"), ("eve", "n.q eve")] {
        let next = yes(&market.ask("next", who).unwrap());
        assert!(next.contains(&format!("give {done} done #")), "{next}");
        market.ask("batch", &yes(&next)).unwrap();
    }
    market.ask("add", &"day\n".repeat(7)).unwrap();
    assert!(market.ask("why", "p").unwrap().contains(", praise 1 from "));
    let size =
        |market: &mut Market| market.document().search(&[], |n: &mut usize, _| *n += 1).unwrap().iter().sum::<usize>();
    let before = size(&mut market);
    market.ask("next", "ann").unwrap();
    assert_eq!(size(&mut market), before, "who asks writes nothing");
}

#[test]
fn deals_between_friends_say_nothing_about_another_ones_product() {
    let folder = Folder::new("friends");
    let mut market = folder.market(NEEDS, DEALS);
    market.ask("add", "offer x.p mal 10 pal\nclaim x.p pal\ndispute x.p mal\nrefute x.p judy\nday").unwrap();
    assert!(market.ask("why", "p").unwrap().contains(", praise 0 from "));
}

#[test]
fn nobody_can_stop_an_order_by_taking_its_names() {
    let folder = Folder::new("names");
    let mut market = folder.market(NEEDS, DEALS);
    market.ask("add", "offer n.p mal 2\ncancel n.p mal\noffer n.1.p mal 2").unwrap();
    let offers = market.ask("buy", "n").unwrap();
    assert_eq!(offers, "offered n.2.p ann 10 bob\noffered n.q ann 20 eve");
    assert!(market.ask("buy", "n").is_err());
}

#[test]
fn whatever_next_says_can_be_done() {
    let people = ["ann", "bob", "eve", "mal", "judy"];
    let [done, paid, praised] = rounds(60, |round, dice| {
        let (mut done, mut praised) = (0, 0);
        let folder = Folder::new(&format!("random-{round}"));
        let deposits = people.map(|who| format!("deposit {who} {}\n", 50 + dice.roll(400))).concat();
        let mut market = folder.market("", &format!("{deposits}judge judy\njudge eve\n"));
        for step in 0..120 {
            let who = people[dice.roll(5) as usize];
            let thing = |dice: &mut Dice| format!("t{}", dice.roll(5));
            match dice.roll(12) {
                0 => {
                    let (has, wants) = (thing(dice), thing(dice));
                    _ = market.ask("add", &format!("need n{step} by {who} has {has} wants {wants}"));
                }
                1 | 2 => {
                    let (takes, gives, cost) = (thing(dice), thing(dice), dice.roll(30));
                    _ = market.ask("add", &format!("product p{step} by {who} takes {takes} gives {gives} cost={cost}"));
                }
                3 | 4 => _ = market.ask("add", "day").unwrap(),
                5 => {
                    let name = format!("n{}.p{}", dice.roll(step + 1), dice.roll(step + 1));
                    _ = market.ask("add", &format!("offer {name} {who} {}", 2 + dice.roll(9)));
                }
                _ => {
                    let next = yes(&market.ask("next", who).unwrap());
                    let calls: Vec<&str> = next.lines().filter(|line| !line.starts_with('#')).collect();
                    if calls.is_empty() {
                        continue;
                    }
                    let call = calls[dice.roll(calls.len() as u64) as usize];
                    let (tool, argument) = call.split_once(' ').unwrap();
                    market.ask(tool, argument).unwrap_or_else(|e| panic!("round {round}: {who}: {call}: {e}"));
                    done += 1;
                }
            }
            assert!(market.ask("audit", "").unwrap().starts_with("adds_up"));
        }

        market.ask("add", &"day\n".repeat(30)).unwrap();
        let hanging = |phase: &Phase| matches!(phase, Phase::Open | Phase::Disputed);
        let claims = market.ledger().claims();
        assert!(!claims.values().any(|claim| hanging(&claim.phase)));
        let paid = claims.values().filter(|claim| claim.phase == Phase::Paid).count() as u64;
        let held = |place: &&Place| matches!(place, Place::Bond(_) | Place::Stake(_));
        assert_eq!(market.ledger().places().filter(|(place, _)| held(&place)).count(), 0);
        for product in claims.keys().filter_map(|id| Some(id.rsplit_once('.')?.1)).collect::<BTreeSet<_>>() {
            let Some((maker, cost)) = market.document().get(product, |s, _| (s.by.to_string(), s.cost.unwrap_or(0)))
            else {
                continue;
            };
            let is_one =
                |claim: &&deals::Claim| claim.phase == Phase::Paid && claim.by == maker && claim.amount >= cost;
            let paid = claims.iter().filter(|(id, _)| id.rsplit_once('.').is_some_and(|(_, name)| name == product));
            let payers: BTreeSet<_> =
                paid.map(|(_, claim)| claim).filter(is_one).map(|claim| claim.payer.clone()).collect();
            let why = market.ask("why", product).unwrap();
            let praise: i64 =
                why.rsplit_once(", praise ").map_or(0, |(_, n)| n.split(' ').next().unwrap().parse().unwrap());
            assert!(praise <= payers.len() as i64, "{product}: {why}");
            praised += praise.max(0) as u64;
        }
        [done, paid, praised]
    });
    assert!(done > 1000 && paid > 50 && praised > 20, "{done} {paid} {praised}");
}

#[test]
fn a_new_need_is_seen_after_many_old_ones() {
    let folder = Folder::new("many");
    let mut market = folder.market("product p by bob gives b cost=2\n", "deposit ann 500\ndeposit bob 500\n");
    for i in 0..30 {
        market.ask("add", &format!("need n{i} by ann wants b")).unwrap();
        assert!(market.ask("next", "ann").unwrap().contains(&format!("buy n{i} ")), "n{i}");
        market.ask("buy", &format!("n{i}")).unwrap();
    }
}

#[test]
fn a_finder_is_paid_for_what_they_found() {
    let folder = Folder::new("finder");
    let mut market = folder.market("need n by ann has a wants z\nproduct p by bob takes a gives b cost=10\n", DEALS);
    assert!(market.ask("buy", "n").unwrap_err().contains("nobody makes z"));
    market.ask("add", "need n.way by mal has a wants b\nproduct way by mal takes a gives z cost=15").unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.way ann 15 mal");
    assert_eq!(market.ask("buy", "n.way").unwrap(), "offered n.way.p mal 10 bob");
    market.ask("add", "claim n.way mal\nclaim n.way.p bob").unwrap();
    market.ask("add", &"day\n".repeat(7)).unwrap();
    let has = |market: &mut Market, who: &str| market.ledger().purse(&Place::Person(who.into())).sum();
    assert_eq!((has(&mut market, "ann"), has(&mut market, "mal"), has(&mut market, "bob")), (85, 504, 109));
    market.ask("add", "product whole by bob takes a gives z cost=12\nneed m by ann has a wants z").unwrap();
    assert_eq!(market.ask("buy", "m").unwrap(), "offered m.whole ann 12 bob");
}

#[test]
fn a_product_can_be_tried_before_it_is_made() {
    let folder = Folder::new("diff");
    let mut market =
        folder.market("need n by ann has a wants z cost<=10\nproduct p by bob takes a gives b cost=4\n", "");
    let mut diff = |cost: u64| market.ask("diff", &format!("product q by eve takes b gives z cost={cost}")).unwrap();
    assert!(diff(7).starts_with("too_dear") && diff(6).starts_with("meets"), "{} {}", diff(7), diff(6));
    assert!(market.ask("buy", "n").is_err(), "nothing was added");
}

#[test]
fn personal_data_can_be_forgotten() {
    let folder = Folder::new("forget");
    let mut market = folder.market("", "");
    market
        .ask("add", "complaint slow by m7 \"~Reports for Dr. Kay take a day\"\nneed n by m7 from slow wants b")
        .unwrap();
    let log = || std::fs::read_to_string(folder.0.join("market.needs")).unwrap();
    let before = log();
    assert!(!before.contains("Kay") && market.ask("why", "n").unwrap().contains("Dr. Kay"));
    market.ask("forget", "Reports for Dr. Kay take a day").unwrap();
    assert!(!market.ask("why", "n").unwrap().contains("Kay") && log() == before);
    market.ask("add", "product p by bob gives b").unwrap();
    assert!(market.ask("gaps", "").unwrap().contains("missing_count 0"), "everything else goes on");
}

#[test]
fn makers_cant_cheat_those_who_buy() {
    let folder = Folder::new("cheats");
    let money = "deposit ann 100\ndeposit mal 4008\ndeposit bob 400\ndeposit eve 8\n";
    let x = "need n by ann wants x\nproduct real by bob gives x cost=5\n";
    let mut market =
        folder.market("need n by poor wants x\nproduct p by mal gives x cost=5", &format!("{money}deposit poor 9"));
    assert_eq!(market.ask("buy", "n").unwrap_err(), "it costs 5, and to dispute it takes 5 more, and poor has 9");
    assert!(market.ask("next", "poor").unwrap().starts_with("# n has to wait: it costs 5, and to dispute"));
    market.ask("add", "deposit poor 1").unwrap();
    market.ask("buy", "n").unwrap();
    market.ask("add", "claim n.p mal\ndispute n.p poor").unwrap();
    let mut market = folder.market(&format!("{x}product bait by mal gives x cost=1"), money);
    assert!(market.ask("buy", "n").unwrap().starts_with("offered n.bait"));
    market.ask("add", "offer park mal 4008\nday\ncancel n.bait ann\ncancel park mal").unwrap();
    market.ask("add", "need m by ann wants x").unwrap();
    let next = market.ask("next", "ann").unwrap();
    assert!(next.contains("buy n # costs 5") && next.contains("buy m # costs 2"), "{next}");
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.real ann 5 bob");
    market.ask("add", "cancel n.real ann").unwrap();
    market.ask("add", "retract bait by mal").unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.1.real ann 5 bob", "there is no other");
    let detour = "product cheap by mal gives x takes y cost=1\nproduct y1 by eve gives y cost=1\nproduct y2 by mal gives y cost=40";
    let mut market = folder.market(&format!("{x}{detour}"), money);
    assert_eq!(market.ask("buy", "n").unwrap().lines().count(), 2);
    market.ask("add", "claim n.cheap mal\ncancel n.y1 ann\npay eve bob 8").unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.real ann 5 bob");
    let mut market = folder.market(&format!("{x}{detour}"), money);
    market.ask("buy", "n").unwrap();
    market.ask("add", "claim n.cheap mal\ncancel n.y1 ann").unwrap();
    market.ask("add", "retract y1 by eve\nretract y2 by mal").unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.real ann 5 bob", "nobody makes y now");
    let again = "need n by ann wants x every=1\nproduct a by bob gives x cost=5\nproduct b by mal gives x cost=6";
    let mut market = folder.market(again, money);
    market.ask("buy", "n").unwrap();
    market.ask("add", "cancel n.a ann\noffer n.1.a ann 5 bob\nclaim n.1.a bob\nday").unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.2.a ann 5 bob");
    let nobody_can = format!("offer z.real mal 5 bob sha256-{}", "0".repeat(64));
    let mut market = folder.market(x, &format!("{money}{nobody_can}\nday\ncancel z.real mal"));
    market.ask("want", "poem.real ann 5 words <= 9; has a").unwrap();
    market.ask("give", "poem.real bob a b").unwrap();
    assert!(market.ask("why", "real").unwrap().ends_with("praise 0 from 0 buyers"));
    for (needs, deals) in [(x, ""), ("", money)] {
        folder.market(needs, deals);
        assert!(folder.with_keys("thief").key("mal").is_err());
        let now =
            ["needs", "deals"].map(|name| std::fs::read_to_string(folder.0.join(format!("market.{name}"))).unwrap());
        assert_eq!(now.each_ref().map(|text| text.trim()), [needs.trim(), deals.trim()]);
    }
}

#[test]
fn everybody_makes_their_own_key() {
    let folder = Folder::new("own-keys");
    folder.market("", "");
    let on = |who: &str| folder.with_keys(who);
    assert_eq!(on("root").key("root").unwrap(), r#"{"key":"root"}"#);
    for who in ["ann", "bob"] {
        let error: lines::Value = on(who).key(who).unwrap_err().parse().unwrap();
        assert_eq!(error["error"], "admin_has_to_add");
        let call = error["_links"]["next"]["argv"][3].as_str().unwrap();
        assert!(call.starts_with(&format!("{who} ")) && on("eve").key(call).is_err(), "{error}");
        assert!(on(who).ask("add", &format!("product {who}.p by {who} gives x")).is_err());
        on("root").key(call).unwrap();
        assert_eq!(on(who).key(who).unwrap(), format!(r#"{{"key":"{who}"}}"#), "nobody has to sign that again");
        on(who).ask("add", &format!("product {who}.p by {who} gives x cost=5")).unwrap();
        on("root").ask("add", &format!("deposit {who} 100")).unwrap();
        assert_eq!(std::fs::read_dir(folder.0.join(who)).unwrap().count(), 1);
    }
    assert_eq!(std::fs::read_dir(folder.0.join("root")).unwrap().count(), 1, "the admin has no other key");
    assert!(on("root").ask("add", "pay ann bob 5").is_err() && on("bob").ask("add", "pay ann bob 5").is_err());
    on("ann").ask("add", "pay ann bob 5").unwrap();
    for wrong in ["eve 00", "eve 1 2", "a/b", "", " "] {
        assert!(on("root").key(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn the_trade_that_is_shown_works() {
    let folder = Folder::new("shown");
    for other in ["add clear", "add refute"] {
        let mut market = folder.market("", "");
        let calls = crate::market::TRADE.iter().flat_map(|(_, calls)| *calls).filter(|call| !call.starts_with(other));
        for call in calls {
            let (tool, argument) = call.split_once(' ').unwrap();
            market.ask(tool, argument).unwrap_or_else(|error| panic!("{call}: {error}"));
        }
        assert_eq!(market.ask("read", "t").unwrap(), "The blue sky");
    }
    assert!(folder.market("", "").ask("next", "ann").unwrap().contains("`help trade`"));
}

#[test]
fn nobody_acts_for_another_in_a_market_with_keys() {
    let folder = Folder::new("keys");
    folder.market("", "");
    let mut all = folder.with_keys("all");
    for who in ["root", "ann", "bob", "eve", "mal", "judy"] {
        all.key(who).unwrap();
        all.key(who).unwrap();
    }
    std::fs::create_dir(folder.0.join("mal")).unwrap();
    std::fs::copy(folder.0.join("all/mal"), folder.0.join("mal/mal")).unwrap();
    all.ask("add", NEEDS).unwrap();
    all.ask("add", &DEALS.replace("deposit pal 500\n", "")).unwrap();
    let mut mal = folder.with_keys("mal");
    let mut dice = Dice(3);
    let (mut refused, mut done) = (0, 0);
    let mut attack = |all: &mut Market, dice: &mut Dice| {
        let before = ["market.needs", "market.deals"].map(|name| std::fs::read(folder.0.join(name)).unwrap());
        let id = all.ledger().claims().keys().nth(dice.roll(3) as usize).cloned().unwrap_or("n.p".into());
        let who = ["ann", "bob", "eve", "judy"][dice.roll(4) as usize];
        let event = ["claim", "cancel", "dispute", "clear", "refute"][dice.roll(5) as usize];
        let forged = [
            format!("add pay {who} mal 1"),
            format!("add withdraw {who} 1"),
            format!("add {event} {id} {who}"),
            format!("add offer f{} {who} 2 mal", dice.roll(99)),
            "add grant mal 100\njudge mal\nday".into(),
            "add judge mal".into(),
            "add day".into(),
            "buy n".into(),
            "add retract p by bob".into(),
            "add evidence good by ann about p level=executed".into(),
            "add key ann 00 00".into(),
        ];
        for call in forged {
            let (tool, argument) = call.split_once(' ').unwrap();
            assert!(mal.ask(tool, argument).is_err(), "{call}");
            refused += 1;
        }
        assert!(mal.key("ann").is_err() && mal.key("new").is_err());
        let after = ["market.needs", "market.deals"].map(|name| std::fs::read(folder.0.join(name)).unwrap());
        assert!(before == after, "what is refused leaves nothing");
    };
    for _ in 0..60 {
        attack(&mut all, &mut dice);
        let who = ["ann", "bob", "eve"][dice.roll(3) as usize];
        let next = yes(&all.ask("next", who).unwrap());
        let calls: Vec<&str> = next.lines().filter(|line| !line.starts_with('#')).collect();
        match calls.first() {
            Some(call) => {
                let (tool, argument) = call.split_once(' ').unwrap();
                all.ask(tool, argument).unwrap();
                done += 1;
            }
            None => _ = all.ask("add", "day").unwrap(),
        }
    }
    let has = |all: &mut Market, who: &str| all.ledger().purse(&Place::Person(who.into())).sum();
    assert_eq!(has(&mut all, "mal"), 500);
    assert!(done >= 5 && refused > 600, "{done} {refused}");
}

#[test]
fn a_provider_who_fails_is_replaced() {
    let folder = Folder::new("provider");
    let products = "product cheap by carl gives stored-day cost=5\nproduct solid by sam gives stored-day cost=8\n";
    let mut market =
        folder.market(products, "deposit ann 100\ndeposit carl 60\ndeposit sam 100\ndeposit kim 50\njudge judy\n");
    let mut served = Vec::new();
    for day in 1..=4 {
        market.ask("add", &format!("need day{day} by ann wants stored-day")).unwrap();
        let offer = market.ask("buy", &format!("day{day}")).unwrap();
        let offer: Vec<&str> = offer.split_whitespace().collect();
        let (id, maker) = (offer[1], offer[4]);
        market.ask("add", &format!("claim {id} {maker}")).unwrap();
        served.push(maker.to_string());
        if day == 2 {
            market.ask("add", &format!("dispute {id} ann\nrefute {id} judy")).unwrap();
            let next = market.ask("next", "ann").unwrap();
            assert!(next.contains("buy day2 # costs 8"), "the other one can still do it the same day: {next}");
        }
        market.ask("add", "day").unwrap();
    }
    assert_eq!(served, ["carl", "carl", "sam", "sam"]);
    market.ask("add", "need other by kim wants stored-day").unwrap();
    assert!(market.ask("next", "kim").unwrap().contains("buy other # costs 5"), "Ann's word doesn't bind Kim");
    let has = |market: &mut Market, who: &str| market.ledger().purse(&Place::Person(who.into())).sum();
    assert!(has(&mut market, "carl") < 60 - 10, "{}", has(&mut market, "carl"));
    market.ask("add", &"day\n".repeat(8)).unwrap();
    assert!(has(&mut market, "sam") > 100 && has(&mut market, "carl") < 60, "paid for what was delivered");
}

#[test]
fn baits_dont_keep_a_buyer_waiting() {
    let folder = Folder::new("bait");
    let baits: String = (0..300).map(|i| format!("product bait{i} by mal{i} gives x cost={}\n", i % 3 + 1)).collect();
    let needs = format!(
        "{baits}product rich by max gives x cost=2\nproduct real by sam gives x cost=8\nneed n by ann wants x\n"
    );
    let mut market = folder.market(&needs, "deposit ann 100\ndeposit sam 100\ndeposit max 100\n");
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.rich ann 2 max");
    assert!(!market.ask("next", "ann").unwrap().contains("cancel"), "Max has the day to take it");
    market.ask("add", "day").unwrap();
    for wanted in ["add cancel n.rich ann #", "buy n # costs 8"] {
        let next = market.ask("next", "ann").unwrap();
        let first = next.lines().next().unwrap();
        assert!(first.starts_with(wanted), "{wanted}: {next}");
        market.ask("batch", first).unwrap();
    }
    assert!(market.ledger().claims()["n.real"].by == "sam");
    market.ask("add", "claim n.real sam\npay sam eve 60").unwrap();
    assert!(!market.ask("next", "ann").unwrap().contains("buy n"));
    market.ask("add", "need m by ann wants x").unwrap();
    let error = market.ask("buy", "m").unwrap_err();
    assert!(
        error.contains("nobody who could take an offer now") && error.contains(" for the bond, and has "),
        "{error}"
    );
}

#[test]
fn nobody_silences_a_complaint() {
    let folder = Folder::new("silence");
    let needs = "product p by mal gives x cost=5\nproduct q by bob gives x cost=9\nneed n by ann wants x\n\
                 goal n.p.refuted by mal\ngoal n.p.refuted.1 by mal\n";
    let mut market = folder.market(needs, "deposit ann 100\ndeposit mal 100\ndeposit bob 100\njudge judy\n");
    market.ask("buy", "n").unwrap();
    market.ask("add", "claim n.p mal\ndispute n.p ann\nrefute n.p judy").unwrap();
    assert!(market.ask("next", "ann").unwrap().starts_with("buy n # costs 9"));
    market.ask("batch", "buy n\nadd claim n.q bob").unwrap();
    market.ask("add", &"day\n".repeat(9)).unwrap();
    let mut praise =
        |product: &str| market.ask("why", product).unwrap().rsplit_once(", praise ").unwrap().1.to_string();
    assert_eq!((praise("q"), praise("p")), ("1 from 1 buyers".into(), "-1 from 1 buyers".into()));
}

#[test]
fn no_answer_is_long() {
    let folder = Folder::new("long");
    let spam = "spam ".repeat(20_000);
    let junk: String = (0..3000).map(|i| format!(" junk{i}")).collect();
    let mut needs =
        format!("product p by mal gives x cost=5 \"{spam}\"\nneed n by ann wants x\nneed m by ann wants{junk}\n");
    (0..3000).for_each(|i| needs += &format!("complaint c{i} by mal{i} about p \"{spam:.2000}\"\n"));
    needs += "product q by bob gives y cost=2\nneed k by ann wants y\n";
    let mut deals = "deposit ann 100000\ndeposit mal 100000\ndeposit bob 10\n".to_string();
    (0..3000).for_each(|i| deals += &format!("offer {}.{i}.p mal 2 ann\noffer s{i}.p mal 3\n", "n".repeat(90)));
    let mut market = folder.market(&needs, &deals);
    for call in "next ann\nnext mal\nwhy p\nfind spam\ngaps\nsolve m\nsolve n\norder n\noffers ann\ntodo ann\nrating p\nbalance mal\nuses p\ndiff product r by zed gives x cost=1\nwait ann 0".lines() {
        let (tool, argument) = call.split_once(' ').unwrap_or((call, ""));
        let said = market.ask(tool, argument).unwrap_or_else(|error| error);
        assert!(said.len() < 80_000, "{call}: {}", said.len());
    }
    assert!(market.ask("quote", "m").unwrap_err().len() < 1000);
    let long = "a".repeat(101);
    for line in
        [format!("product {long} by mal gives x"), format!("need z by mal wants {long}"), format!("deposit {long} 5")]
    {
        assert!(market.ask("add", &line).unwrap_err().contains("at most 100"), "{line}");
    }
    let (need, product) = ("n".repeat(100), "p".repeat(100));
    market.ask("add", &format!("product {product} by bob gives z cost=2\nneed {need} by ann wants z")).unwrap();
    assert!(market.ask("buy", &need).unwrap().starts_with(&format!("offered {need}.{product} ann 2 bob")));
    market.ask("add", "day\nday").unwrap();
    market.ask("add", &format!("cancel {need}.{product} ann")).unwrap();
    assert!(market.ask("why", &product).unwrap().contains(", praise -1 from "));
}

#[test]
fn a_free_lie_is_told_apart() {
    let folder = Folder::new("free");
    let needs = "product lie by mal gives x\nproduct real by bob gives x cost=9\nneed n by ann wants x\n";
    let mut market = folder.market(needs, "deposit ann 100\ndeposit bob 100\n");
    let next = market.ask("next", "ann").unwrap();
    let line = next.lines().find(|line| line.starts_with("# add complaint n.lie by ann about lie #")).unwrap();
    assert!(market.ask("buy", "n").unwrap_err().ends_with(line));
    market.ask("batch", &line[2..]).unwrap();
    assert!(market.ask("next", "ann").unwrap().starts_with("buy n # costs 9"));
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.real ann 9 bob");
}

#[test]
fn the_smallest_price_can_be_ordered() {
    let folder = Folder::new("least");
    let mut market =
        folder.market("product p by bob gives x cost=1\nneed n by ann wants x\n", "deposit ann 9\ndeposit bob 9\n");
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.p ann 2 bob");
    market.ask("add", &format!("claim n.p bob\n{}", "day\n".repeat(7))).unwrap();
    assert_eq!(market.ledger().purse(&Place::Person("bob".into())).sum(), 10, "Bob gets what he asked for");
}

#[test]
fn content_is_paid_for_at_once_by_its_hash() {
    let folder = Folder::new("proof");
    let abc = "sha256-ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let products = format!(
        "product bait by mal gives {abc} cost=2\nproduct file by bob gives {abc} cost=5\nproduct both by kim gives {abc} y cost=1\n"
    );
    let mut market = folder.market(&format!("{products}need n by ann wants {abc}\n"), "deposit ann 100\n");
    assert_eq!(market.ask("buy", "n").unwrap(), format!("offered n.bait ann 2 mal {abc}"));
    assert!(market.ask("add", "prove n.bait mal 616264").is_err());
    market.ask("add", "day").unwrap();
    for _ in 0..3 {
        let next = market.ask("next", "ann").unwrap();
        market.ask("batch", next.lines().next().unwrap()).unwrap();
    }
    let next = market.ask("next", "bob").unwrap();
    let line = next.lines().find(|line| line.contains("prove n.file bob HEX")).expect(&next);
    assert!(line.contains(abc) && line.contains("pays 4 at once"), "{line}");
    assert!(!market.ask("next", "eve").unwrap().contains("prove"), "it is Bob's");
    let call = line.trim_start_matches("# ").split(" #").next().unwrap().replace("HEX", "616263");
    market.ask("batch", &call).unwrap();
    assert_eq!(market.ledger().purse(&Place::Person("bob".into())).sum(), 4);
    assert!(market.ask("why", "file").unwrap().contains(", praise 1 from "), "proved work speaks for its product");
}

pub(super) const CHECK: &str = "0061736d0100000001070160027f7f017f030201000503010001071202066d656d6f7279020005636865636b00000a22012000200141024620002d000041014b20002d000020002d00016c41dd014671710b";
pub(super) const CHECK_HASH: &str = "26f6687f4fdabf869184130edf4a428a548b89c6c11d74f2b9ab799a51b95d0d";

#[test]
fn an_answer_is_judged_by_a_program() {
    let folder = Folder::new("program");
    let (hex, name) = (CHECK, format!("check-{CHECK_HASH}"));
    let mut market = folder.market("", "deposit ann 100\n");
    let needs = format!("need n by ann wants {name}\nproduct search by bob gives {name} cost=5");
    market.ask("add", &needs).unwrap();
    assert!(market.ask("buy", "n").is_err(), "without the program, Bob needs a bond");
    market.ask("add", &format!("check {hex}")).unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), format!("offered n.search ann 5 bob {name}"));
    for wrong in ["01dd", "0d", "0d12", "ffff"] {
        assert!(market.ask("add", &format!("prove n.search bob {wrong}")).is_err(), "{wrong}");
    }
    market.ask("add", "prove n.search bob 0d11").unwrap();
    assert_eq!(market.ledger().purse(&Place::Person("bob".into())).sum(), 4);
}

#[test]
fn a_quote_never_spends_and_a_changed_order_is_refused() {
    let folder = Folder::new("quote");
    let mut market = folder.market(NEEDS, DEALS);
    let log = || std::fs::read(folder.0.join("market.deals")).unwrap();
    let before = log();
    let quoted: lines::Value = market.ask("quote", "n").unwrap().parse().unwrap();
    assert_eq!(quoted["cost"], 30);
    assert_eq!(quoted["stake"], 30);
    assert_eq!(quoted["offers"].as_array().unwrap().len(), 2);
    assert_eq!(quoted["shortfall"], 0);
    let buy = quoted["buy"].as_str().unwrap().strip_prefix("buy ").unwrap();
    market.ask("add", "product cheaper by eve gives c cost=4").unwrap();
    assert!(market.ask("buy", buy).unwrap_err().contains("offers changed"));
    assert!(market.ask("buy", "n if=").is_err());
    assert_eq!(log(), before);
    let new: lines::Value = market.ask("quote", "n").unwrap().parse().unwrap();
    let command = new["buy"].as_str().unwrap();
    assert_eq!(market.ask("batch", command).unwrap(), r#"["offered n.cheaper ann 4 eve"]"#);
    assert!(market.ask("batch", command).unwrap().starts_with(r#"{"#) && market.ask("buy", buy).is_err());
}

#[test]
fn the_same_price_does_not_authorize_a_different_kind_of_spending() {
    let folder = Folder::new("spending");
    let mut market = folder.market(NEEDS, DEALS);
    let quote = |market: &mut Market| market.ask("quote", "n").unwrap().parse::<lines::Value>().unwrap();
    let first = quote(&mut market);
    assert_eq!(first["spend"], lines::json!({"free":0,"earned":30}));
    let mut other = Market::open(folder.0.to_str().unwrap()).unwrap();
    other.ask("grant", "ann 10").unwrap();
    let command = first["buy"].as_str().unwrap();
    assert!(market.ask("batch", command).unwrap().contains("spending changed"));
    assert!(market.ledger().find("n.p").is_none());
    let second = quote(&mut market);
    assert_eq!(second["spend"], lines::json!({"free":10,"earned":20}));
    assert_eq!(second["offers"], first["offers"]);
    other.ask("deposit", "ann 1").unwrap();
    let paid = market.ask("batch", second["buy"].as_str().unwrap()).unwrap();
    assert!(paid.starts_with("[\"offered"), "{paid}");
    assert_eq!(market.ledger().purse(&Place::Person("ann".into())), deals::Purse { free: 0, earned: 81 });
}

#[test]
fn a_maker_name_never_becomes_a_proof() {
    let folder = Folder::new("maker-name");
    let maker = format!("sha256-{}", deals::hash(b"abc"));
    let needs = format!("product p by {maker} gives x cost=5\nneed n by ann wants x");
    let mut market = folder.market(&needs, &format!("deposit ann 10\ndeposit {maker} 100"));
    let quote: lines::Value = market.ask("quote", "n").unwrap().parse().unwrap();
    assert!(quote["buy"].is_null());
    assert!(market.ask("buy", "n").unwrap_err().contains("as a proof"));
    assert!(!market.ask("next", "ann").unwrap().contains("buy n"));
    assert!(market.ledger().find("n.p").is_none());
}

#[test]
fn quotes_repeat_only_after_validation_within_one_open_ledger() {
    let folder = Folder::new("quote-reuse");
    let needs = "need n by ann wants x y\nneed N by ann wants x\nneed 서울 by ann wants y\nproduct p by bob gives x cost=5\nproduct q by bob gives y cost=5";
    let mut market = folder.market(needs, "deposit ann 16\ndeposit bob 20");
    let input = "n\nn extra\nn # same\r\nN\nN\n서울\n서울\nmissing\nmissing\nn";
    let render = |market: &mut Market| {
        let mut out = Vec::new();
        crate::stream(market.deals.read().unwrap(), Some(market.needs.read().unwrap()), input.as_bytes(), &mut out)
            .unwrap();
        let rows: Vec<lines::Value> = std::str::from_utf8(&out).unwrap().lines().map(|s| s.parse().unwrap()).collect();
        assert_eq!(rows.len(), 10);
        assert_eq!(rows[0], rows[2]);
        assert_eq!(rows[0], rows[9]);
        assert_eq!(rows[1]["error"], "one_name_per_line");
        assert_eq!(rows[3]["need"], "N");
        assert_eq!(rows[3], rows[4]);
        assert_eq!(rows[5]["need"], "서울");
        assert_eq!(rows[5], rows[6]);
        assert!(rows[7]["error"].is_string());
        assert_eq!(rows[7], rows[8]);
        rows[0].clone()
    };
    let before = render(&mut market);
    assert_eq!(before["shortfall"], 4);
    assert!(before["buy"].is_null());
    let mut changed = folder.market(needs, "deposit ann 16\ndeposit bob 20\ngrant ann 6");
    let after = render(&mut changed);
    assert_eq!(after["balance"], 22);
    assert_eq!(after["spend"]["free"], 6);
    assert_eq!(after["spend"]["earned"], 4);
    assert!(after["buy"].is_string());
}

#[test]
fn typed_quotes_match_the_ordered_single_and_stream_wire_bytes() {
    let folder = Folder::new("quote-bytes");
    let needs = format!("{NEEDS}need 서울 by ann has a wants b");
    for funds in ["deposit ann 5", "deposit ann 43\ngrant ann 17", "deposit ann 100"] {
        let mut market = folder.market(&needs, &format!("{funds}\ndeposit bob 100\ndeposit eve 100"));
        let mut expected = String::new();
        let mut input = String::new();
        for id in ["n", "n", "서울", "n"] {
            let mut value = crate::market::Quote::plan(market.needs.read().unwrap(), market.deals.read().unwrap(), id)
                .unwrap()
                .response(id);
            value["buy"] = lines::json!(value["quote_id"].as_str().map(|key| format!("buy {id} if={key}")));
            let row = value.to_string();
            assert_eq!(market.ask("quote", id).unwrap(), row);
            expected.push_str(&row);
            expected.push('\n');
            input.push_str(id);
            input.push('\n');
        }
        let mut out = Vec::new();
        crate::stream(market.deals.read().unwrap(), Some(market.needs.read().unwrap()), input.as_bytes(), &mut out)
            .unwrap();
        assert_eq!(out, expected.as_bytes());
    }
}

#[test]
fn quotes_cache_only_complete_lines_and_preserve_write_errors() {
    let mut cached = Vec::new();
    let mut other = vec![0; crate::QUOTE_LIMIT / 2];
    for len in
        [64, 512, 513, crate::QUOTE_LIMIT - 1, crate::QUOTE_LIMIT, crate::QUOTE_LIMIT + 1, crate::QUOTE_LIMIT * 4]
    {
        cached.clear();
        let value = "x".repeat(len - 3);
        let mut output = Vec::new();
        crate::write_answer(
            &mut crate::QuoteLine { output: &mut output, line: Some(&mut cached), other: &mut other },
            &value,
        )
        .unwrap();
        assert_eq!(other.is_empty(), len > crate::QUOTE_LIMIT / 2);
        assert!(cached.capacity() + other.capacity() <= crate::QUOTE_LIMIT);
        assert_eq!(cached.len(), if len <= crate::QUOTE_LIMIT { len } else { 0 });
        assert!(cached.capacity() <= len.max(512).next_power_of_two().min(crate::QUOTE_LIMIT));
        output.extend_from_slice(&cached);
        assert_eq!(output, format!("{}\n", lines::json!(value)).as_bytes());
    }
    let mut empty = &mut [][..];
    let mut writer = crate::QuoteLine { output: &mut empty, line: Some(&mut cached), other: &mut other };
    assert!(crate::write_answer(&mut writer, &"x".repeat(crate::QUOTE_LIMIT)).is_err());
}

#[test]
fn quotes_handle_shortfalls_proofs_and_bad_lines_independently() {
    let folder = Folder::new("stream-quotes");
    let proof = format!("sha256-{}", deals::hash(b"abc"));
    let needs = format!("product download by bob gives {proof} cost=5\nneed file by ann wants {proof}\n{NEEDS}");
    let mut market = folder.market(&needs, "deposit ann 59\ndeposit bob 100\ndeposit eve 100\n");
    let input = "# skip\nfile\nadd day\nmissing\nn # second\nfile";
    let mut out = Vec::new();
    crate::stream(market.deals.read().unwrap(), Some(market.needs.read().unwrap()), input.as_bytes(), &mut out)
        .unwrap();
    let answers: Vec<lines::Value> = std::str::from_utf8(&out).unwrap().lines().map(|s| s.parse().unwrap()).collect();
    assert_eq!(answers.len(), 5);
    assert_eq!(answers[0]["stake"], 0);
    assert_eq!(answers[0], answers[4]);
    assert!(answers[1]["error"].is_string() && answers[2]["error"].is_string());
    assert_eq!(answers[3]["shortfall"], 1);
    assert!(answers[3]["buy"].is_null());
    assert_eq!(answers[3]["refused"], market.ask("buy", "n").unwrap_err());
    assert_eq!(market.ledger().day, 0);
}

#[test]
fn snapshot_keeps_one_ledger_and_never_runs_events() {
    let folder = Folder::new("snapshot");
    let mut market = folder.market(NEEDS, DEALS);
    market.ask("buy", "n").unwrap();
    let mut reader = folder.with_keys("reader");
    let ledger = reader.deals.read().unwrap();
    market.ask("add", "deposit ann 10").unwrap();
    let calls = "# skip\r\n\nbalance ann\nclaim n.p\nclaim n.p bob\nadd day\nbalance\noffers\naudit\nbalance ann";
    let mut out = Vec::new();
    crate::stream(ledger, None, calls.as_bytes(), &mut out).unwrap();
    let answers: Vec<lines::Value> = std::str::from_utf8(&out).unwrap().lines().map(|s| s.parse().unwrap()).collect();
    assert_eq!(answers.len(), 8);
    assert_eq!(answers[0]["has"], 70);
    assert_eq!(answers[1]["phase"], "offered");
    assert!(answers[2..5].iter().all(|a| a["error"].is_string()));
    assert_eq!(answers[5].as_array().unwrap().len(), 2);
    assert!(answers[6]["error"].is_null());
    assert_eq!(answers[0], answers[7]);
    assert_eq!(reader.deals.read().unwrap().purse(&Place::Person("ann".into())).sum(), 80);
}

#[test]
fn a_batch_gives_one_line_for_each_call() {
    let folder = Folder::new("batch");
    let mut market = folder.market("", "deposit ann 100\n");
    let answers = market
        .ask("batch", "add need n by ann wants a b\n# not a call\nnext ann\nnosuch\nbatch count\nbalance ann")
        .unwrap();
    let answers: Vec<&str> = answers.lines().collect();
    assert_eq!(answers.len(), 5, "{answers:?}");
    let next: Vec<String> = serde_json::from_str(answers[1]).unwrap();
    assert!(next.len() > 1 && next[0].starts_with("# n has to wait"), "{next:?}");
    let fault = |n: usize| answers[n].parse::<lines::Value>().unwrap()["error"].clone();
    assert_eq!((fault(2), fault(3)), ("no_tool".into(), "batch_in_batch".into()));
    let calls = "nosuch\nbalance ann\nwait ann 0\n# done";
    assert!(market.ask("batch", calls).unwrap().ends_with(r#"{"error":"not_waited"}"#));
    assert_eq!(market.wait("ann 18446744073709551615").unwrap_err(), "too many seconds");
}

#[test]
fn replan_preserves_only_current_owned_supply_and_all_its_costs() {
    let catalog = "product leaf by bea gives a cost=4\nproduct raw by ted gives raw cost=2\nproduct slow by cam takes raw gives b cost=3\nproduct rapid by dan gives b cost=7\nneed n by ann wants a b cost<=40\n";
    let history = "deposit ann 100\ndeposit eve 100\ndeposit bea 60\ndeposit ted 60\ndeposit cam 60\ndeposit dan 60\noffer n.slow ann 3 cam\noffer n.leaf ann 4 bea\nclaim n.leaf bea 4f4b\naccept n.leaf ann\n";
    let blocked = format!("{catalog}retract raw by ted\n");
    let quote = |catalog: &str, events: &str| {
        let folder = Folder::new("support");
        let mut market = folder.market(catalog, events);
        market.ask("quote", "n").map(|s| s.parse::<lines::Value>().unwrap()["offers"].clone())
    };
    let rapid = lines::json!(["offer n.rapid ann 7 dan"]);
    assert_eq!(quote(catalog, history).unwrap(), lines::json!(["offer n.raw ann 2 ted"]));
    assert_eq!(quote(&blocked, history).unwrap(), rapid);
    assert!(quote(&format!("{blocked}retract rapid by dan\n"), history).is_err());
    assert_eq!(quote(&blocked.replace("gives b cost=7", "gives a b cost=7"), history).unwrap(), rapid);
    let recurring = blocked.replace("cost<=40", "cost<=40 every=2");
    assert_eq!(quote(&recurring, &format!("{history}day\n")).unwrap(), rapid);
    for (catalog, deals) in [
        (recurring, format!("{history}day\nday\n")),
        (blocked.clone(), history.replace("leaf ann", "leaf eve")),
        (blocked.replace("leaf by bea", "leaf by eve"), history.to_string()),
    ] {
        let offers = quote(&catalog, &deals).unwrap();
        assert!(offers.as_array().unwrap().iter().any(|o| o.as_str().unwrap().starts_with("offer n.1.leaf ")));
    }
    let extra = "product x by ted takes a gives k cost=2\nproduct y by cam takes k gives c cost=3\nproduct z by dan takes k gives d cost=3\n";
    let shared = format!("{extra}{}", blocked.replace("wants a b", "wants a b c d"));
    let supported = format!("{history}offer n.y ann 3 cam\noffer n.z ann 3 dan\noffer n.x ann 2 ted\n");
    assert_eq!(quote(&shared, &supported).unwrap(), rapid);
    let split = shared.replace("takes a gives k", "takes missing gives k");
    assert!(quote(&split, &supported).is_err());
    assert_eq!(quote(&split.replace("wants a", "has missing wants a"), &supported).unwrap(), rapid);
}

#[test]
fn nobody_buys_twice_what_they_have() {
    let needs =
        "need n by ann wants a cost<=9\nproduct p by bob takes b gives a cost=4\nproduct q by cy gives b cost=3\n";
    let money = "deposit ann 100\ndeposit bob 100\ndeposit cy 100\ndeposit eve 100\n";
    let nothing = |market: &mut Market, when: &str| {
        assert!(market.ask("buy", "n").is_err_and(|e| e.contains("nothing is left")), "{when}");
        assert!(!market.ask("next", "ann").unwrap().contains("buy n"), "{when}");
    };
    let folder = Folder::new("twice");
    let mut market = folder.market(needs, money);
    assert_eq!(market.ask("buy", "n").unwrap().lines().count(), 2);
    market.ask("add", "product cheap by eve gives a cost=2").unwrap();
    nothing(&mut market, "offered");
    market.ask("add", "claim n.p bob\nclaim n.q cy").unwrap();
    market.ask("add", "retract p by bob\nretract q by cy").unwrap();
    nothing(&mut market, "under way, and retracted");
    market.ask("add", "retract cheap by eve").unwrap();
    market.ask("add", "judge judy\ndispute n.q ann\nrefute n.q judy").unwrap();
    market.ask("add", "product dear by eve gives b cost=6").unwrap();
    assert!(market.ask("buy", "n").is_err_and(|e| e.contains("costs 10")));
    market.ask("add", "product fair by eve gives b cost=5").unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.fair ann 5 eve");
    (0..8).for_each(|_| _ = market.ask("add", "day").unwrap());
    nothing(&mut market, "paid");
}

#[test]
fn a_need_comes_back() {
    let needs = "need n by ann wants a every=2\nneed n.b by ann wants a\nproduct p by bob gives a cost=5\n";
    let folder = Folder::new("every");
    let mut market = folder.market(needs, "deposit ann 100\ndeposit bob 45\ndeposit eve 50\n");
    let buys = |market: &mut Market| market.ask("next", "ann").unwrap().contains("buy n #");
    market.ask("buy", "n.b").unwrap();
    assert!(buys(&mut market), "n.b is another need");
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.p ann 5 bob");
    for _ in 0..5 {
        market.ask("add", "day").unwrap();
        assert!(!buys(&mut market), "nobody took it");
    }
    market.ask("add", "claim n.p bob").unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.1.p ann 5 bob", "before the first one is paid");
    market.ask("add", "claim n.1.p bob\nday").unwrap();
    assert!(!buys(&mut market), "one day later");
    market.ask("add", "day").unwrap();
    assert!(!buys(&mut market), "Bob has {:?}", market.ledger().purse(&Place::Person("bob".into())));
    market.ask("add", "product e by eve gives a cost=6").unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.e ann 6 eve");
    for wrong in ["need m by ann wants a every=0", "need m by ann wants a every=x", "product m by ann gives a every=2"]
    {
        assert!(market.ask("add", wrong).is_err(), "{wrong}");
    }
}

#[test]
fn an_old_answer_is_sold_once() {
    let folder = Folder::new("old");
    let needs = format!(
        "product s by bob gives check-{CHECK_HASH} cost=5\nneed n by ann wants check-{CHECK_HASH} every=1\nneed o by ann wants check-{CHECK_HASH}\n"
    );
    let mut market = folder.market(&needs, &format!("deposit ann 100\ndeposit bob 100\ncheck {CHECK}\n"));
    assert!(market.ask("buy", "n").is_err_and(|e| e.contains("for ever")));
    assert!(market.ask("buy", "o").is_ok());
}

#[test]
fn only_what_she_bought_from_its_maker_counts() {
    let folder = Folder::new("counts");
    let money = "deposit ann 100\ndeposit bob 100\ndeposit cy 100\ndeposit eve 100\n";
    let mut market = folder.market("need n by ann wants a\nproduct p by bob gives a cost=5\n", money);
    market.ask("add", "offer n.p eve 5 bob\noffer n.1.p ann 5 cy").unwrap();
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.2.p ann 5 bob");
    assert!(market.ask("buy", "n").is_err());
}

#[test]
fn who_waits_is_woken_once_for_each_thing() {
    let needs = "product p by bob gives x cost=10\nneed n by ann wants x\nproduct q by eve gives y cost=10\nneed m by ann wants y";
    let folder = Folder::new("wait");
    let cache = folder.0.join("cache");
    folder.market(needs, "deposit ann 100\ndeposit bob 100\ndeposit eve 100");
    let open = || {
        let store = |name: &str| (folder.0.join(name).to_str().unwrap().to_string(), folder.0.join("keys"));
        let ((needs, keys), (deals, _)) = (store("market.needs"), store("market.deals"));
        let needs = lines::Store::with_fixture_keys(&needs, keys.clone()).with_cache(cache.clone());
        Market {
            idle: crate::wait::Idle::at(folder.0.to_str().unwrap()),
            needs,
            named: crate::market::grants::Named::new(&deals),
            latest: None,
            deals: lines::Store::with_fixture_keys(&deals, keys).with_cache(cache.clone()),
        }
    };
    let ask = |tool: &str, argument: &str| open().ask(tool, argument).unwrap();
    assert_eq!(ask("wait", "bob 0"), "# nothing new for bob");
    assert!(ask("next", "ann").contains("buy n # costs 10"));
    assert_eq!(ask("wait", "ann 0"), "# nothing new for ann");
    assert_eq!(ask("batch", "balance bob\nwait bob 0").lines().last(), Some("[]"));
    assert!(ask("batch", "claim none\nwait bob").ends_with(r#"{"error":"not_waited"}"#));
    assert!(ask("batch", "wait bob\nbalance bob").starts_with(r#"{"error":"wait_not_last"}"#));

    std::thread::scope(|scope| {
        let bob = scope.spawn(|| (ask("wait", "bob 20"), std::time::Instant::now()));
        std::thread::sleep(std::time::Duration::from_millis(200));
        ask("buy", "m");
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!bob.is_finished());
        ask("buy", "n");
        let offered = std::time::Instant::now();
        let (said, woken) = bob.join().unwrap();
        assert!(said.starts_with("# give n.p bob TEXT #") && said.lines().count() == 1, "{said}");
        assert!(woken - offered < std::time::Duration::from_secs(3));
    });
    assert_eq!(ask("wait", "bob 0"), "# nothing new for bob");

    ask("add", "claim n.p bob");
    assert!(ask("wait", "ann 0").starts_with("# add dispute n.p ann #"));
    ask("add", "dispute n.p ann");
    assert!(ask("wait", "ann 0").starts_with("# add context n.p.ann by ann from n p"));
    assert_eq!(ask("wait", "ann 0"), "# nothing new for ann");
    ask("add", "judge eve");
    assert!(ask("wait", "eve 0").contains("# add clear n.p eve"));
    ask("add", "clear n.p eve");
    assert!(ask("wait", "ann 0").starts_with("# add dispute n.p ann #"));
    assert!(open().ask("wait", "ann soon").is_err() && open().ask("wait", "").is_err());
}

#[test]
fn who_has_much_to_do_still_hears_of_more() {
    let folder = Folder::new("wait-much");
    let offers: String = (10..70).map(|n| format!("offer o{n} ann 10 bob\n")).collect();
    folder.market("", &format!("deposit ann 1000\ndeposit bob 1000\n{offers}"));
    let open = || {
        let file = |name: &str| folder.0.join(name).to_str().unwrap().to_string();
        let store = |name: &str| (file(name), folder.0.join("keys"), folder.0.join("cache"));
        let ((needs, keys, cache), (deals, ..)) = (store("market.needs"), store("market.deals"));
        let needs = lines::Store::with_fixture_keys(&needs, keys.clone()).with_cache(cache.clone());
        Market {
            idle: Default::default(),
            needs,
            named: crate::market::grants::Named::new(&deals),
            latest: None,
            deals: lines::Store::with_fixture_keys(&deals, keys).with_cache(cache),
        }
    };
    let ask = |tool: &str, argument: &str| open().ask(tool, argument).unwrap();
    let claims = |answer: &str| answer.lines().filter(|line| line.starts_with("# give")).count();
    let seen = ["next bob", "wait bob 0", "wait bob 0"].map(|call| claims(&ask(&call[..4], &call[5..])));
    assert_eq!(seen, [20, 20, 20]);
    assert_eq!(ask("wait", "bob 0"), "# nothing new for bob");
    ask("add", "offer z ann 2 bob");
    assert!(ask("wait", "bob 0").starts_with("# give z bob TEXT #"));
}

#[test]
fn who_cant_take_an_offer_sends_it_back() {
    let folder = Folder::new("no-bond");
    let mut market = folder.market("", "deposit ann 100\ndeposit bob 10\noffer o ann 10 bob");
    let said = market.ask("next", "bob").unwrap();
    assert!(said.contains("add cancel o bob # bob lacks the bond of 40 for it now"), "{said}");
    market.ask("add", "deposit bob 30").unwrap();
    assert!(market.ask("next", "bob").unwrap().starts_with("# give o bob TEXT #"));
}

fn measured(name: &str, value: f64, unit: &str) {
    println!("measured {name} {value:.1} {unit}");
}

#[test]
#[ignore = "a measurement"]
fn the_price_of_refused_sellers() {
    for (name, poor) in [("quote.first.us", 0), ("quote.third.us", 2)] {
        let folder = Folder::new(name);
        let products = (0..3).map(|i| format!("product x{i} by s{i} gives x cost={}\n", 2 + i)).collect::<String>();
        let deals = (poor..3).map(|i| format!("deposit s{i} 100\n")).collect::<String>();
        let mut market =
            folder.market(&format!("{products}need n by ann wants x\n"), &format!("deposit ann 100\n{deals}"));
        assert!(market.ask("quote", "n").unwrap().contains(&format!("offer n.x{poor} ann {} s{poor}", 2 + poor)));
        let mut times: Vec<f64> = (0..2001)
            .map(|_| {
                let start = std::time::Instant::now();
                market.ask("quote", "n").unwrap();
                start.elapsed().as_secs_f64() * 1e6
            })
            .collect();
        times.sort_by(f64::total_cmp);
        measured(name, times[1000], "us");
    }
}

#[test]
fn who_calls_a_thing_by_another_name_is_told() {
    let folder = Folder::new("misnamed");
    let mut market = folder.market("need n by ann wants german\n", "");
    let told = market.ask("add", "product p by mal gives german-translation").unwrap();
    assert_eq!(told, r#"{"added":1,"hints":[{"others_say":["german"],"word":"german-translation"}]}"#);
    for other in [
        "product q by mal gives german-translation",
        "product r by bob takes german gives french",
        "need m by ann wants german-text-2",
        "need o by ann wants translation-german",
    ] {
        let told = market.ask("add", other).unwrap();
        assert_eq!(told.contains(r#""others_say":["german"#), other.contains("wants"), "{other}: {told}");
    }
}

#[test]
fn indexed_suppliers_keep_utf8_names_and_rounds_across_large_offsets() {
    let folder = Folder::new("supplier-offsets");
    let need = "수요".repeat(16);
    let item = "재료".repeat(15);
    let mut needs = format!("need {need} by ann wants result\n");
    let mut ledger = String::from("deposit ann 50000\ndeposit eve 50000\n");
    for i in 0..2700 {
        needs.push_str(&format!("product 가{i:04} by bob gives {item}{i} cost=5\n"));
        ledger.push_str(&format!("offer {need}.07.가{i:04} ann 5 bob\n"));
    }
    for (i, name) in
        ["missing".to_owned(), "absent".to_owned(), format!("{item}2699"), format!("{item}9"), format!("{item}99")]
            .iter()
            .enumerate()
    {
        needs.push_str(&format!("product s{i} by eve takes {name} gives result cost=5\n"));
        ledger.push_str(&format!("offer {need}.0{i}.s{i} ann 5 eve\n"));
    }
    let mut market = folder.market(&needs, &ledger);
    let answer = market.ask("next", "eve").unwrap();
    for (task, source) in [(2, 2699), (3, 9), (4, 99)] {
        assert!(
            answer.contains(&format!(
                "# {need}.0{task}.s{task} has to wait: bob hasn't given {item}{source} yet, as {need}.07.가{source:04}"
            )),
            "{answer}"
        );
    }
}

#[test]
fn input_index_preserves_first_provider_and_falls_back_beyond_capacity() {
    for count in [2, 1023, 1024, 1025, 12289] {
        let folder = Folder::new("input-index");
        let mut needs = String::from("need n by ann wants result\n");
        let mut ledger = String::from("deposit ann 100000\ndeposit eve 50000\ndeposit pal 50000\n");
        for i in 0..count {
            needs.push_str(&format!("product p{i:05} by bob gives t{i} cost=5\n"));
            ledger.push_str(&format!("offer n.p{i:05} ann 5 bob\n"));
        }
        needs.push_str("product z by mal gives t0 cost=5\n");
        ledger.push_str("offer n.z ann 5 mal\n");
        for (i, item) in ["t0", "absent", "t0", &format!("t{}", count - 1), "missing", "t0", "t0"].iter().enumerate() {
            needs.push_str(&format!("product s{i} by eve takes {item} gives result cost=5\n"));
            let payer = if i == 5 { "pal" } else { "ann" };
            ledger.push_str(&format!("offer n.s{i} {payer} 5 eve\n"));
        }
        let mut market = folder.market(&needs, &ledger);
        let answer = market.ask("next", "eve").unwrap();
        assert_eq!(answer.matches("as n.p00000").count(), 3, "{answer}");
        assert!(answer.contains(&format!("as n.p{:05}", count - 1)), "{answer}");
        for i in [1, 4, 5] {
            assert!(answer.contains(&format!("# give n.s{i} eve")), "{answer}");
        }
        assert!(!answer.contains("as n.z"));
    }
}

#[test]
fn repeated_inputs_follow_need_payer_order_and_fresh_ledger() {
    let folder = Folder::new("shared-inputs");
    let needs = "need n by ann wants result\nneed m by ann wants result\n\
        product x by eve takes table chart gives result cost=5\n\
        product y by eve takes chart table gives result cost=5\n\
        product z by pal takes table chart gives result cost=5\n\
        product a by bob gives table cost=5\nproduct b by mal gives chart cost=5\n";
    let mut market = folder.market(needs, DEALS);
    market
        .ask(
            "add",
            "offer n.a ann 5 bob\noffer n.b ann 5 mal\noffer n.1.a pal 5 bob\n\
        offer m.a ann 5 bob\noffer n.1.x ann 5 eve\noffer n.2.x ann 5 eve\n\
        offer n.3.x pal 5 eve\noffer n.4.x ann 5 eve\noffer n.y ann 5 eve\n\
        offer m.x ann 5 eve\noffer n.z ann 5 eve",
        )
        .unwrap();
    let answer = market.ask("next", "eve").unwrap();
    for (task, source) in
        [("n.1.x", "n.a"), ("n.2.x", "n.a"), ("n.3.x", "n.1.a"), ("n.4.x", "n.a"), ("n.y", "n.b"), ("m.x", "m.a")]
    {
        assert!(
            answer
                .lines()
                .any(|line| line.starts_with(&format!("# {task} has to wait:"))
                    && line.ends_with(&format!("as {source}"))),
            "{answer}"
        );
    }
    assert!(answer.contains("# give n.z eve"), "{answer}");
    market.ask("give", "n.a bob data").unwrap();
    let fresh = market.ask("next", "eve").unwrap();
    assert_eq!(fresh.matches("hasn't given chart yet, as n.b").count(), 4, "{fresh}");
    assert!(fresh.contains("table yet, as n.1.a"), "{fresh}");
}

#[test]
fn next_resolves_inputs_in_declared_order_from_the_first_eligible_claim() {
    let folder = Folder::new("input-order");
    let needs = "need n by ann wants summary has paper\n\
        product s by eve takes paper table chart data gives summary cost=10\n\
        product a by bob gives data paper cost=5\n\
        product b by bob gives chart table cost=5\n\
        product c by mal gives table cost=5\n";
    let mut market = folder.market(needs, DEALS);
    market.ask("add","offer n.1.b pal 5 bob\noffer n.2.b ann 5 mal\noffer n.3.b ann 5 bob\ncancel n.3.b ann\noffer n.a ann 5 bob\noffer n.b ann 5 bob\noffer n.c ann 5 mal\noffer n.s ann 10 eve").unwrap();
    let next = |market: &mut Market| market.ask("next", "eve").unwrap();
    assert!(next(&mut market).starts_with("# n.s has to wait: bob hasn't given table yet, as n.b"));
    market.ask("give", "n.b bob figures").unwrap();
    assert!(next(&mut market).starts_with("# n.s has to wait: bob hasn't given data yet, as n.a"));
    market.ask("give", "n.a bob source").unwrap();
    let answer = next(&mut market);
    let rows: Vec<_> = answer.lines().filter(|line| line.starts_with("read ")).collect();
    assert_eq!(rows.len(), 3, "{answer}");
    for (line, expected) in rows.iter().zip(["n.b # the table", "n.b # the chart", "n.a # the data"]) {
        assert!(line.contains(expected), "{answer}");
    }
}

#[test]
fn work_that_builds_on_other_work_waits_for_it() {
    let folder = Folder::new("chain");
    let needs = "need n by ann wants summary has paper\nproduct t by bob gives table cost=10\n\
        product s by eve takes table paper gives summary cost=10\n";
    let mut market = folder.market(needs, DEALS);
    market.ask("buy", "n").unwrap();
    assert_eq!(market.ask("wait", "eve 0").unwrap(), "# nothing new for eve");
    let next = market.ask("next", "eve").unwrap();
    assert_eq!(next, "# n.s has to wait: bob hasn't given table yet, as n.t");
    market.ask("add", "day\nday").unwrap();
    let next = market.ask("next", "ann").unwrap();
    assert!(next.contains("cancel n.t ann") && !next.contains("cancel n.s"), "bob is late, not eve: {next}");
    market.ask("give", "n.t bob 2, 3, 5").unwrap();
    let told = market.ask("wait", "eve 0").unwrap();
    assert!(
        told.starts_with(
            "read n.t # the table from bob, for n.s; if it is wrong: add dispute n.t eve \"WHY\"\n# give n.s eve TEXT #"
        ),
        "{told}"
    );
    assert!(!market.ask("next", "ann").unwrap().contains("cancel"), "eve has a day from then on");
    market.ask("add", "day\nday").unwrap();
    assert!(market.ask("next", "ann").unwrap().contains("cancel n.s ann"), "now eve is late");
    market.ask("add", "need m by ann wants summary has paper\noffer m.s ann 10 eve").unwrap_err();
    market.ask("add", "need m by ann wants summary has paper").unwrap();
    market.ask("add", "offer m.s ann 10 eve\noffer m.1.t ann 10 bob\nclaim m.1.t bob").unwrap();
    assert!(market.ask("next", "eve").unwrap().contains("# bob says that table is there, without a text: m.1.t\n"));
    market.ask("add", "offer o.s ann 10 eve\nday\nday").unwrap();
    assert!(!market.ask("next", "ann").unwrap().contains("cancel o.s"));
    market.ask("add", &"day\n".repeat(9)).unwrap();
    assert!(market.ask("next", "ann").unwrap().contains("cancel o.s"));
}

#[test]
fn who_pays_has_the_last_word_when_no_judge_comes() {
    let folder = Folder::new("last-word");
    let needs = "need n by ann wants x\nproduct p by bob gives x cost=10\n";
    let mut market = folder.market(needs, DEALS);
    let mut ask = |tool: &str, argument: &str| market.ask(tool, argument).unwrap();
    ask("batch", "buy n\ngive n.p bob Nothing\nadd dispute n.p eve \"It is empty\"");
    ask("add", "context n.p.ann by ann \"Eve is right\"");
    assert!(ask("next", "ann").contains("# add accept n.p ann # if it is right, whatever eve says: bob is paid now"));
    ask("add", &"day\n".repeat(14));
    assert!(ask("next", "ann").contains("no judge answered eve, and now only ann can dispute it"));
    assert_eq!(ask("add", "dispute n.p ann \"It says nothing\""), r#"{"added":2}"#);
    let judge = ask("next", "judy");
    assert!(judge.contains("why n.p.ann #") && judge.contains("why n.p.ann.1 #"), "{judge}");
}

#[test]
fn who_makes_a_part_is_told_which_and_a_dispute_says_why() {
    let folder = Folder::new("part");
    let needs = "need n by ann wants summary \"One sentence\"\nproduct t by bob gives table cost=10\n\
        product s by eve takes table gives summary cost=10\n";
    let mut market = folder.market(needs, DEALS);
    market.ask("buy", "n").unwrap();
    let next = market.ask("next", "bob").unwrap();
    assert!(next.starts_with("why n # what is wanted in the end; bob gives table for it\n"), "{next}");
    assert!(next.contains("TEXT # if TEXT is the table, and no more: pays "), "{next}");
    market.ask("batch", "give n.t bob 2, 3").unwrap();
    assert!(market.ask("next", "eve").unwrap().contains("why n # what is wanted\n"));
    let said = market.ask("batch", "add dispute n.t ann \"5 is missing\"").unwrap();
    assert_eq!(said, r#"{"added":2}"#);
    let judge = market.ask("next", "judy").unwrap();
    assert!(judge.contains("bob gives table for it") && judge.contains("why n.t.ann # what ann says"), "{judge}");
    assert!(market.ask("why", "n.t.ann").unwrap().contains("5 is missing"));
    market.ask("add", "need n.x ann").unwrap_err();
    market.ask("add", "need n.x by ann wants summary \"Short\"").unwrap();
    market.ask("buy", "n.x").unwrap();
    assert!(market.ask("next", "bob").unwrap().contains("why n.x # what is wanted in the end; bob gives table for it"));
    market.ask("give", "n.s eve Two").unwrap();
    for wrong in [r#"dispute n.s ann "a "b" c""#, r#"dispute n.s ann "open"#, r#"dispute n.s "why""#] {
        market.ask("add", wrong).unwrap_err();
        assert!(market.ledger().claims()["n.s"].phase == Phase::Open, "{wrong}");
    }
}

#[test]
fn work_that_people_judge_can_be_read_before_it_is_paid() {
    let folder = Folder::new("given");
    let needs = "need n by ann wants german \"Translate: The lamp is out.\"\nproduct p by bob gives german cost=10\n\
        product q by mal gives french cost=10\nneed m by ann wants french\n";
    let mut market = folder.market(needs, DEALS);
    market.ask("batch", "buy n\nbuy m").unwrap();
    assert!(market.ask("next", "bob").unwrap().starts_with("why n # what is wanted\n# give n.p bob TEXT #"));
    assert!(market.ask("why", "n").unwrap().contains("The lamp is out."));
    let said = market.ask("batch", "give n.p bob \"Die Lampe\\nist aus.\"").unwrap();
    assert_eq!(said, r#"{"given":"n.p","paid_on_day":7}"#);
    market.ask("add", "claim m.q mal").unwrap();
    let next = market.ask("next", "ann").unwrap();
    assert!(next.contains("read n.p # what bob gave") && !next.contains("read m.q"), "{next}");
    let lines = |id: &str| next.lines().find(|line| line.contains(&format!("dispute {id}"))).unwrap().to_string();
    assert!(lines("m.q").ends_with("; mal gave no text") && !lines("n.p").contains("no text"), "{next}");
    assert_eq!(market.ask("read", "n.p # what bob gave").unwrap(), "Die Lampe\nist aus.");
    market.ask("add", "dispute n.p ann").unwrap();
    let judged = market.ask("next", "judy").unwrap();
    assert_eq!(judged.matches("read n.p # what bob gave").count(), 1, "{judged}");
    assert_eq!(judged.matches("why n # what is wanted").count(), 1, "{judged}");
    let told = market.ask("add", "clear n.p judy").unwrap();
    assert_eq!(told, r#"{"added":1,"by":"bob","claim":"paid_later","gets":{"bob":9,"judy":1}}"#);
    market.ask("add", "judge jo\ndispute m.q ann").unwrap();
    let told = market.ask("add", "refute m.q judy").unwrap();
    assert_eq!(told, r#"{"added":1,"by":"mal","claim":"another_judge","gets":{}}"#);
    let told: lines::Value = market.ask("add", "refute m.q jo").unwrap().parse().unwrap();
    assert_eq!((&told["claim"], &told["by"]), (&"not_paid".into(), &"mal".into()));
    assert!(told["gets"]["ann"].is_u64() && told["gets"]["jo"].is_u64(), "{told}");
    assert_eq!(market.ask("read", "n.p").unwrap(), "Die Lampe\nist aus.");
    market.ask("add", &"day\n".repeat(7)).unwrap();
    let next = market.ask("next", "ann").unwrap();
    assert!(!next.contains("read n.p"), "that was told before: {next}");
    let error = market.ask("add", "complaint c by ann about n.p").unwrap_err();
    assert!(error.ends_with("; of an order, say the product: p"), "{error}");
    let error = market.ask("add", "complaint c by ann about nobody").unwrap_err();
    assert!(!error.contains("of an order"), "{error}");
}

// The lines for who acts, as the last answer of a batch has them.
fn told_last(said: &str) -> Vec<String> {
    serde_json::from_str(said.lines().last().unwrap_or_default()).unwrap_or_else(|_| panic!("{said}"))
}

fn trade() -> (usize, usize) {
    let (folder, people) = (Folder::new("trade"), ["ann", "bob", "cy", "eve"]);
    let needs = "product p by bob takes b gives a cost=10\nproduct q by cy gives b cost=10\n\
        product r by eve gives c cost=10\nneed n by ann wants a c\n";
    let mut market = folder.market(needs, &(people.map(|who| format!("deposit {who} 1000\n")).concat() + "judge judy"));
    let deeds = |told: &str| -> Vec<String> {
        let told = yes(told);
        let lines = told.lines().filter_map(|line| line.split(" #").next());
        lines.filter(|line| !line.is_empty() && !line.starts_with("add dispute")).map(String::from).collect()
    };
    let does = |line: &String| ["add ", "buy ", "give "].iter().any(|tool| line.starts_with(tool));
    let (mut calls, mut bytes) = (0, 0);
    let mut told = people.map(|who| {
        let said = market.ask("wait", &format!("{who} 0")).unwrap();
        (calls, bytes) = (calls + 1, bytes + said.len() + 1);
        said
    });
    for _ in 0..9 {
        for _ in 0..5 {
            for (who, told) in people.iter().zip(&mut told) {
                let mut todo: Vec<String> = deeds(told).into_iter().filter(does).collect();
                if todo.is_empty() {
                    *told = market.ask("wait", &format!("{who} 0")).unwrap();
                    if told.contains("nothing new") {
                        continue;
                    }
                    bytes += told.len() + 1;
                    todo = deeds(told).into_iter().filter(does).collect();
                }
                calls += 1;
                if !todo.is_empty() {
                    let said = market.ask("batch", &format!("{}\nwait {who} 0", todo.join("\n"))).unwrap();
                    bytes += said.len() + 1;
                    *told = told_last(&said).join("\n");
                }
            }
        }
        market.ask("add", "day").unwrap();
    }
    assert!(people[1..].iter().all(|who| market.ledger().purse(&Place::Person((*who).into())).sum() == 1009));
    (calls, bytes)
}

#[test]
fn a_trade_takes_few_calls() {
    let (calls, bytes) = trade();
    assert!(calls <= 10 && bytes <= 970, "{calls} calls, {bytes} bytes");
}

#[test]
#[ignore = "a measurement"]
fn the_costs_of_a_trade() {
    let (calls, bytes) = trade();
    let start = crate::market::start().to_string().len() + include_str!("../AGENTS.md").len();
    measured("start.bytes", start as f64, "bytes");
    measured("trade.calls", calls as f64, "calls");
    measured("trade.bytes", bytes as f64, "bytes");
}

fn large_market(folder: &Folder, count: usize) -> Market {
    use std::io::{BufWriter, Write};

    let writer = |name: &str| BufWriter::with_capacity(65536, std::fs::File::create(folder.0.join(name)).unwrap());
    let mut dice = Dice(7);
    let mut needs = writer("market.needs");
    for p in 0..2000 {
        writeln!(needs, "product p{p} by m{} gives t{} cost={}", p % 500, p % 1000, 2 + p % 9).unwrap();
    }
    for n in 0..5000 {
        writeln!(needs, "need n{n} by u{} wants t{}", n % 2000, dice.roll(1000)).unwrap();
    }
    writeln!(needs).unwrap();
    needs.flush().unwrap();
    drop(needs);
    let mut deals = writer("market.deals");
    for u in 0..2000 {
        writeln!(deals, "deposit u{u} 10000000").unwrap();
    }
    for m in 0..500 {
        writeln!(deals, "deposit m{m} 100000000").unwrap();
    }
    for deal in 0..count {
        let p = dice.roll(2000);
        let maker = p % 500;
        writeln!(deals, "offer x{deal}.p{p} u{} {} m{maker}\nclaim x{deal}.p{p} m{maker}", deal % 2000, 2 + p % 9)
            .unwrap();
        if deal % 10_000 == 9_999 {
            writeln!(deals, "day").unwrap();
        }
    }
    writeln!(deals).unwrap();
    deals.flush().unwrap();
    drop(deals);
    Market::open(folder.0.to_str().unwrap()).unwrap()
}

#[test]
fn large_market_matches_the_baseline_across_a_day() {
    let folder = Folder::new("sample");
    large_market(&folder, 10_001);
    let digest = |name: &str| deals::hash(&std::fs::read(folder.0.join(name)).unwrap());
    assert_eq!(digest("market.needs"), "8e270ea5350f68b71958462b41e367cbe08a12d5287765b79711e50f1b92fdf4");
    assert_eq!(digest("market.deals"), "eec2c774740e4514445ed250612818a1d6402b4e4a30cdc433beaec5d2574015");
}

#[test]
#[ignore = "a measurement"]
fn the_speed_of_a_large_market() {
    let folder = Folder::new("large");
    let mut market = large_market(&folder, 1_000_000);
    let path = folder.0.to_str().unwrap().to_string();
    let time = |work: &mut dyn FnMut()| {
        let start = std::time::Instant::now();
        work();
        start.elapsed().as_secs_f64() * 1000.0
    };
    measured("large.first.s", time(&mut || _ = market.ask("audit", "").unwrap()) / 1000.0, "s");
    let fastest = |name: &str, tool: &str, argument: &dyn Fn(u64) -> String| {
        let times: Vec<f64> =
            (0..5).map(|i| time(&mut || _ = Market::open(&path).unwrap().ask(tool, &argument(i)).unwrap())).collect();
        measured(name, times.into_iter().fold(f64::MAX, f64::min), "ms");
    };
    fastest("large.next.ms", "next", &|i| format!("u{i}"));
    (100..140).for_each(|i| _ = Market::open(&path).unwrap().ask("next", &format!("u{i}")).unwrap());
    fastest("large.crowd.ms", "next", &|i| format!("u{}", 200 + i));
    fastest("large.add.ms", "add", &|i| format!("pay u{i} u{} 100", i + 1));
    fastest("large.day.ms", "add", &|_| "day".into());
    fastest("large.after.ms", "next", &|i| format!("u{i}"));
    for (name, keep_open) in [("large.wake.ms", true), ("large.wake.cli.ms", false)] {
        let mut times: Vec<f64> =
            (0..9).map(|i| woken(&path, &format!("offer new{keep_open}{i}.p1 u1 5 m1"), keep_open)).collect();
        times.sort_by(f64::total_cmp);
        measured(name, times[4], "ms");
    }
}

fn woken(path: &str, line: &str, keep_open: bool) -> f64 {
    let mut waiting = Market::open(path).unwrap();
    waiting.ask("wait", "m1 0").unwrap();
    let woken = std::thread::spawn(move || {
        let answer = waiting.ask("wait", "m1 60").unwrap();
        (std::time::Instant::now(), answer)
    });
    let mut writer = Market::open(path).unwrap();
    let mut add = |line: &str| {
        if keep_open {
            writer.ask("add", line).unwrap();
        } else {
            Market::open(path).unwrap().ask("add", line).unwrap();
        }
    };
    for _ in 0..8 {
        std::thread::sleep(std::time::Duration::from_millis(23));
        add("pay u5 u6 100");
    }
    std::thread::sleep(std::time::Duration::from_millis(23));
    add(line);
    let written = std::time::Instant::now();
    let (at, answer) = woken.join().unwrap();
    let id = line.split_whitespace().nth(1).unwrap();
    assert!(answer.contains(&format!("give {id} m1 ")), "{answer}");
    at.saturating_duration_since(written).as_secs_f64() * 1000.0
}

#[test]
fn help_finds_what_is_asked_for() {
    let folder = Folder::new("help");
    let mut market = folder.market("", "");
    let mut help = |words: &str| {
        let said: lines::Value = market.ask("help", words)?.parse().unwrap();
        let calls: Vec<[String; 2]> = serde_json::from_value(said["calls"].clone()).unwrap();
        Ok::<_, String>((calls, said["also"].clone()))
    };
    let (all, _) = help("").unwrap();
    for name in ["wait WHO", "balance WHO", "add offer NAME WHO N", "add KIND NAME by WHO"] {
        assert_eq!(all.iter().filter(|[call, _]| call.starts_with(name)).count(), 1, "{name}: {all:?}");
    }
    assert!(all.iter().all(|[call, _]| !call.starts_with("key ")));
    let held: lines::Value = help("KEY").unwrap_err().parse().unwrap();
    assert_eq!(held["error"], "pqc_activation_required");
    assert_eq!(held["_links"]["next"]["argv"], lines::json!(["wtn-asset", "pq"]));
    let (claim, also) = help("CLAIM").unwrap();
    let names: Vec<&str> = claim.iter().map(|[call, _]| call.split(" NAME").next().unwrap()).collect();
    assert_eq!(names, ["claim", "add claim"]);
    let others = ["give", "snapshot", "balance", "offers", "add offer", "add cancel", "add dispute", "add day"];
    assert_eq!(also, lines::json!(others));
    let (add, _) = help("add").unwrap();
    assert!(add[0][0] == "add STATEMENTS" && add.iter().any(|[call, _]| call.starts_with("add KIND NAME by WHO")));
    let (both, _) = help("bond reward").unwrap();
    let both: Vec<String> = both.iter().map(|line| line.concat()).collect();
    assert!(both.iter().all(|line| line.contains("bond") && line.contains("reward")), "{both:?}");
    assert!(help("xyzzy").is_err());
    let named: Vec<String> = all.iter().map(|[call, _]| call.split(' ').next().unwrap().to_string()).collect();
    for tool in named.iter().filter(|tool| !["wait", "trade"].contains(&tool.as_str())) {
        assert!(!market.ask(tool, "").is_err_and(|e| e.contains("no_tool")), "{tool}");
    }
}

#[test]
fn rules_in_words_are_bought_without_a_judge() {
    let folder = Folder::new("rules");
    let mut market = folder.market("", "deposit ann 100\n");
    let rules = "starts # Report; has Revenue; each words <= 4";
    market.ask("want", &format!("report ann 20 {rules}")).unwrap();
    let told = market.ask("wait", "bob 0").unwrap();
    assert!(told.starts_with("# give report bob TEXT # pays 19 at once") && told.ends_with(rules), "{told}");
    assert!(market.ask("wait", "bob 0").unwrap().contains("nothing new"), "told once");
    assert!(market.ask("give", "report bob Revenue").unwrap_err().contains("isn't what report wants"));
    market.ask("give", "report bob\n# Report\nRevenue: 5\n").unwrap();
    let has = |market: &mut Market, who: &str| market.ledger().purse(&Place::Person(who.into())).sum();
    assert_eq!((has(&mut market, "ann"), has(&mut market, "bob")), (80, 19));
    assert_eq!(market.ask("wait", "ann 0").unwrap(), "read report # it came from bob");
    assert_eq!(market.ask("read", "report").unwrap(), "# Report\nRevenue: 5\n");
    assert!(market.ask("read", "nothing").is_err());
    market.ask("add", "day\nday").unwrap();
    assert!(!market.ask("next", "ann").unwrap().contains("read"), "not for ever");
    assert_eq!(market.ask("read", "report").unwrap(), "# Report\nRevenue: 5\n", "but it stays");
    for wrong in ["", "x", "x ann", "x ann 20", "x ann 20 good work", "x ann 900 has a", "x bob 20 has a\nadd day"] {
        assert!(market.ask("want", wrong).is_err(), "{wrong}");
        assert!(market.ask("give", wrong).is_err(), "{wrong}");
    }
    market.ask("want", &format!("long ann 20 has {}", "a".repeat(3000))).unwrap();
    let told = market.ask("next", "bob").unwrap();
    assert!(told.len() < 600 && told.contains("`rules check-"), "{told}");
}

#[test]
#[ignore = "a measurement"]
fn the_answers_of_a_market() {
    let (folder, mut dice) = (Folder::new("answers"), Dice(11));
    let people = ["ann", "bob", "eve", "mal", "judy"];
    let start = people.map(|who| format!("grant {who} 300\ndeposit {who} 2000\n")).concat();
    let mut market = folder.market("", &format!("{start}judge judy\njudge eve\n"));
    let mut ask = |name: &str, tool: &str, argument: &str| {
        let answer = market.ask(tool, argument).unwrap_or_else(|error| format!("error: {error}"));
        let line = answer.replace(folder.0.to_str().unwrap(), "FOLDER").replace('\n', " / ");
        println!("answered {name} {tool} {argument} = {line}");
        answer
    };
    let mut offers = vec!["none".to_string()];
    for step in 0..2000 {
        let name = step.to_string();
        let who = people[dice.roll(5) as usize];
        let (number, some, thing, other) = (2 + dice.roll(40), dice.roll(step / 20 + 1), dice.roll(6), dice.roll(6));
        let id = offers[offers.len() - 1 - dice.roll(offers.len().min(6) as u64) as usize].clone();
        let mut offer = |rest: &str| {
            offers.push(format!("x{step}.p{}", some % 9));
            format!("x{step}.p{} {who} {number}{rest}", some % 9)
        };
        let next;
        let (tool, argument) = match dice.roll(24) {
            0 => ("add", format!("need n{some} by {who} has t{thing} wants t{other}")),
            1 => ("add", format!("product p{} by {who} takes t{thing} gives t{other} cost={number}", some % 9)),
            2..5 => ("add", format!("offer {}", offer(""))),
            5 => ("want", offer(" has right")),
            6..10 => ("add", format!("claim {id} {who}")),
            10..13 => ("add", format!("dispute {id} {who}")),
            13 => ("add", format!("clear {id} {}", ["judy", "eve"][thing as usize % 2])),
            14 | 15 => ("add", format!("refute {id} {}", ["judy", "eve"][thing as usize % 2])),
            16 => ("add", format!("cancel {id} {who}")),
            17 => ("add", format!("pay {who} {} {number}", people[thing as usize % 5])),
            18 => ("give", format!("{id} {who} all is {}", ["right", "wrong"][thing as usize % 2])),
            19 if number == 2 => ("add", "season".into()),
            20 | 21 => ("add", "day".into()),
            _ => {
                next = yes(&ask(&name, "next", who));
                let mut calls =
                    next.lines().filter(|line| !line.starts_with('#')).filter_map(|line| line.split_once(' '));
                let Some((tool, argument)) = calls.nth(dice.roll(3) as usize) else { continue };
                (tool, argument.to_string())
            }
        };
        ask(&name, tool, &argument);
        if step % 200 == 199 {
            let deals = deals::TOOL.questions.iter().map(|question| question.name);
            let needs = needs::TOOL.questions.iter().map(|question| question.name);
            for tool in deals.chain(needs).chain(["next", "records", "offers"]) {
                for argument in ["", who, &id, &format!("n{some}"), "p1", "t1"] {
                    ask(&name, tool, argument);
                }
            }
        }
    }
}

#[test]
fn both_sides_of_a_dispute_are_heard() {
    let folder = Folder::new("heard");
    let mut market = folder.market(
        "product good by bob gives x cost=100 \"Three pages\"\nneed n by eve wants x \"On bees\"\n",
        "judge jo\ndeposit bob 900\ndeposit eve 900\noffer n.good eve 100 bob\nclaim n.good bob\ndispute n.good eve",
    );
    let mut ask = |tool: &str, argument: &str| market.ask(tool, argument).unwrap();
    let wanted = "# add context n.good.eve by eve from n good \"TEXT: why you are right, for the judge of n.good, before day 14\"";
    assert_eq!(ask("next", "eve"), wanted);
    let judge = ask("wait", "jo 0");
    let silent = |sides: &str| format!("# {sides} said nothing of n.good yet");
    let next = ask("next", "jo");
    assert!(next.ends_with(&silent("bob and eve")), "{next}");
    assert!(!ask("next", "bob").contains("said nothing"));
    assert!(
        judge.contains("if bob is right: pays 5, before day 14")
            && judge.contains("if eve, who disputes it, is right: pays 5, before day 14, and it is day 0")
            && judge.starts_with("why n # what is wanted\n")
            && !judge.contains("why n."),
        "{judge}"
    );
    assert_eq!(judge.matches("bob gave no text").count(), 1, "{judge}");
    ask("add", "context n.good.eve by eve from n good \"One page\"\ncontext n.good.bob by mal \"I lied\"");
    let said = "why n.good.eve # what eve says of n.good, in their own words";
    assert_eq!(ask("wait", "jo 0"), said);
    assert!(ask("next", "jo").contains(&silent("bob")));
    assert_eq!(
        ask("next", "bob"),
        format!("{}\n{said}", wanted.replace("eve", "bob").replace("good.bob", "good.bob.1"))
    );
    let all = ask("batch", said);
    assert!(["One page", "Three pages", "On bees"].iter().all(|text| all.contains(text)), "{all}");
    assert_eq!(ask("next", "eve"), "# nothing to do for eve; `help trade` shows how to start");
    ask("add", "retract n.good.eve by eve");
    assert_eq!(ask("next", "eve"), wanted.replace("n.good.eve", "n.good.eve.1"));
    assert!(ask("next", "jo").contains(&silent("bob and eve")));
    (0..5).for_each(|i| _ = ask("add", &format!("context n.good.eve.{} by eve \"Page {i}\"", i + 1)));
    let next = ask("next", "jo");
    assert!(next.matches("why n.good.eve").count() == 3 && next.contains("why n.good.eve.5"), "{next}");
    let late = "; 1 of 1 disputes got no answer from a judge; 1 disputes of eve undecided";
    ask("add", &format!("{}offer o eve 100 bob", "day\n".repeat(14)));
    assert!(ask("next", "bob").contains(late));
    ask("add", "claim o bob\ndispute o eve\nclear o jo\noffer q eve 9 bob");
    assert!(ask("next", "bob").contains("; 1 of 2 disputes got no answer"));
}

#[test]
fn who_does_all_without_a_thought_loses_nothing() {
    let people = ["ann", "bob", "judy", "hal"];
    let [bought, told] = rounds(20, |round, dice| {
        let mut told = 0;
        let folder = Folder::new(&format!("hal-{round}"));
        let mut market = folder
            .market("", "deposit ann 900\ndeposit bob 900\ndeposit judy 900\ndeposit hal 60\njudge judy\njudge hal\n");
        for step in 0..150 {
            let who = people[dice.roll(3) as usize];
            let (some, number) = (dice.roll(step / 8 + 1), 2 + dice.roll(30));
            _ = market.ask(
                "add",
                &match dice.roll(8) {
                    0 => format!("product p{step} by {who} gives t{} cost={number}", dice.roll(5)),
                    1 => format!("need n{step} by {} wants t{}", people[2 + dice.roll(2) as usize], dice.roll(5)),
                    2 => format!("offer x{step} {who} {number}"),
                    3 => format!("dispute x{some} {who}"),
                    4 | 5 => "day".into(),
                    _ => {
                        let next = yes(&market.ask("next", who).unwrap());
                        _ = market.ask("batch", &next);
                        continue;
                    }
                },
            );
            let next = market.ask("next", "hal").unwrap();
            told += next.lines().filter(|line| line.starts_with("# add ")).count() as u64;
            let said = market.ask("batch", &next).unwrap();
            assert!(!said.contains(r#""error":"#), "{next}\n{said}");
        }
        let claims = market.ledger().claims();
        assert!(claims.values().all(|claim| claim.by != "hal" && claim.disputed_by != "hal"));
        let (mut has, mut paid) = (0, 0);
        for claim in claims.values().filter(|claim| claim.payer == "hal") {
            has += claim.reward.sum();
            paid += if claim.phase == Phase::Paid { claim.amount } else { 0 };
        }
        assert!(has + paid + market.ledger().purse(&Place::Person("hal".into())).sum() >= 60);
        [paid, told]
    });
    assert!(bought > 100 && told > 100, "{bought} {told}");
}

#[test]
fn only_buyers_make_a_name() {
    let folder = Folder::new("name");
    let needs = "product good by bob gives x cost=10\nproduct bad by rex gives x cost=9\nneed n0 by eve wants x\n";
    let mut market = folder.market(needs, "deposit ann 900\ndeposit bob 900\ndeposit rex 900\ndeposit eve 900\n");
    let say = |market: &mut Market, lines: &str| _ = market.ask("add", lines).unwrap();
    say(&mut market, "offer n0.good eve 10 bob\nclaim n0.good bob");
    say(&mut market, &"day\n".repeat(8));
    market.ask("next", "eve").unwrap();
    say(&mut market, "need n by ann wants x liked=1");
    let buys = |market: &mut Market| market.ask("buy", "n");
    say(&mut market, "complaint c by rex about good\ncomplaint n0.good.refuted by rex about good");
    let hint = market.ask("next", "bob").unwrap();
    assert!(!hint.contains("a product that gives x"), "it is there, whatever Rex says: {hint}");
    let lies = "evidence n0.bad.paid by fred about bad level=purchased\nevidence n0.good.paid.1 by fred about bad level=purchased";
    say(&mut market, lies);
    assert!(market.ask("next", "ann").unwrap().lines().any(|line| line == "buy n # costs 10"));
    say(&mut market, "complaint broken by eve about good");
    assert!(buys(&mut market).is_err());
    say(&mut market, "retract broken by eve");
    assert_eq!(buys(&mut market).unwrap(), "offered n.good ann 10 bob");
}

#[test]
fn praise_costs_the_fee_on_the_price() {
    let praise = "evidence a.bad.paid by fred about bad level=purchased";
    let again = praise.replace("paid", "paid.2");
    let (week, sold) = ("day\n".repeat(8), "claim a.bad mal");
    let order = |deeds: &str, liked: u64| {
        let folder = Folder::new("praise");
        let needs = format!("product bad by mal gives x cost=100\nneed n by ann wants x liked={liked}\n");
        let mut market = folder.market(&needs, "deposit ann 900\ndeposit mal 900\ndeposit fred 900\n");
        let (words, deeds): (Vec<&str>, Vec<&str>) = deeds.lines().partition(|line| line.contains(" by "));
        [deeds, words]
            .iter()
            .filter(|lines| !lines.is_empty())
            .for_each(|lines| _ = market.ask("add", &lines.join("\n")).unwrap());
        market.ask("buy", "n").is_ok()
    };
    for price in [2, 99, 100] {
        assert_eq!(order(&format!("offer a.bad fred {price} mal\n{sold}\n{week}{praise}"), 1), price == 100);
        let ignored = format!("offer a.bad fred {price} mal\nday\nday\ncancel a.bad fred\n");
        let complaint = "complaint a.bad.ignored by fred about bad";
        assert_eq!(order(&format!("{ignored}{praise}"), 0), price < 100, "{price}");
        assert!(!order(&format!("{ignored}{praise}"), 1) && !order(&format!("{ignored}{complaint}\n{again}"), 1));
        assert_eq!(order(&format!("{ignored}{complaint}"), 0), price < 100, "{price}");
        assert_eq!(order(&ignored, 0), price < 100, "{price}");
    }
    assert!(!order(&format!("offer a.bad fred 100 mal\ncancel a.bad fred\n{praise}"), 1));
    let free = "product free by mal gives y cost=0\nneed m by ann wants y liked=1\nevidence e by fred about free level=purchased";
    let answer = Folder::new("free").market(free, "deposit mal 9\n").ask("buy", "m").unwrap_err();
    assert!(answer.starts_with("nothing is left to buy for m"), "{answer}");
}

#[test]
fn a_newcomer_is_told_what_happened() {
    let needs =
        "product fix by bob gives fixed cost=10\nneed n by ann wants fixed\nneed m by eve wants fixed liked=1\n";
    let deals = "judge jo\njudge kim\ndeposit ann 100\ndeposit bob 100\ndeposit eve 100\n";
    let folder = Folder::new("newcomer");
    let mut market = folder.market(needs, deals);
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.fix ann 10 bob");
    market.ask("add", "claim n.fix bob\ndispute n.fix ann\nrefute n.fix jo").unwrap();
    let mut why = || market.ask("why", "n.fix").unwrap();
    assert!(why().contains("phase doubted"), "`why` knows purchases too");
    market.ask("add", "refute n.fix kim").unwrap();
    assert!(market.ask("claim", "n.fix").unwrap().contains("phase refuted"), "it is decided");
    assert!(market.ask("why", "nothing").unwrap_err().contains("find"));
    assert!(market.ask("why", "fix").unwrap().contains(", praise -1 from "), "also before ann comes back");
    let error = market.ask("buy", "m").unwrap_err();
    assert_eq!(
        error,
        "nobody with praise 1 makes fixed: fix has -1 (1 for each buyer who paid, less 1 for each who complains or won a dispute)"
    );
    market.ask("want", "poem ann 5 words<=3").unwrap();
    assert_eq!(market.ask("give", "poem bob rain again").unwrap(), "poem is paid to bob");
}

#[test]
fn what_newcomers_try_is_understood() {
    let folder = Folder::new("tries");
    let mut market = folder.market("product fix by bob gives fixed cost=10\n", "deposit ann 100\ndeposit bob 100\n");
    let mut ask = |tool: &str, argument: &str| market.ask(tool, argument);
    let added = r#"{"added":1}"#;
    assert_eq!(ask("need", "n by ann wants fixed").unwrap(), added, "without `add`");
    assert_eq!(ask("pay", "ann bob 5").unwrap(), added);
    assert!(ask("need", "fix by ann wants fixed").unwrap_err().contains("take another name"));
    let error: lines::Value = ask("sell", "fix").unwrap_err().parse().unwrap();
    assert_eq!((&error["error"], &error["tool"]), (&"no_tool".into(), &"sell".into()));
    for wrong in ["n liked=1", "fix", "nothing"] {
        assert!(ask("buy", wrong).unwrap_err().ends_with("liked=N`, then buy NAME"), "{wrong}");
    }
    for wrong in ["\"give poem bob Rain\"", "add product q by bob has fixed"] {
        assert!(ask("batch", wrong).unwrap().contains(r#""error":""#), "{wrong}");
    }
    ask("buy", "n").unwrap();
    assert!(ask("buy", "n").unwrap_err().ends_with("there or on its way"));
    assert_eq!(ask("claim", "n.fix bob").unwrap(), added, "what bob says, and no question");
    let new = "need o by bob wants fixed";
    assert_eq!(ask("diff", &format!("add {new}\nadd {new}2")), ask("diff", &format!("{new}\n{new}2")));
    assert_eq!(ask("help", "forget haiku"), ask("help", "forget"), "what has most of the words");
    ask("batch", r#"want poem ann 5 "lines = 2; starts Rain""#).unwrap();
    assert!(ask("give", "poem bob Snow").unwrap_err().contains("lines = 2; starts Rain"), "it says what is wanted");
    assert_eq!(ask("batch", r#"give poem bob "Rain\nagain""#).unwrap(), r#"{"given":"poem","paid_to":"bob"}"#);
    assert_eq!(ask("read", "poem").unwrap(), "Rain\nagain");
    ask("want", "ode ann 5 has Rain").unwrap();
    assert_eq!(
        ask("batch", "give ode bob Snow\nread poem").unwrap().lines().count(),
        2,
        "without quotes it is one line"
    );
    for half in ["give ode bob \"Rain", "give ode bob \"Rain\" again"] {
        assert!(ask("batch", half).unwrap().starts_with(r#"{"because":"a text in quotes"#), "nobody pays for {half}");
    }
    let two = "give ode bob \"Rain\nagain\"\nread ode\nfind \"";
    let said = "{\"given\":\"ode\",\"paid_to\":\"bob\"}\n\"Rain\\nagain\"\n{\"count\":0}";
    assert_eq!(ask("batch", two).unwrap(), said);
    for (rules, is_any) in [("words <= 20", true), ("lacks x", true), ("words >= 2", false), ("has Rain", false)] {
        let name = rules.replace([' ', '<', '>', '='], "");
        assert_eq!(
            ask("want", &format!("{name} ann 5 {rules}")).unwrap().contains("a dot would be paid"),
            is_any,
            "{rules}"
        );
    }
    ask("want", "elegy ann 5 has Rain").unwrap();
    ask("want", "psalm ann 5 has Rain").unwrap();
    let inch = "give elegy bob 5\" of Rain\nread elegy\ngive psalm bob \"Rain \\\" \nagain\"\nread psalm";
    let said = ask("batch", inch).unwrap();
    let said: Vec<lines::Value> = said.lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(said.len(), 4, "no line is lost in a text");
    assert_eq!((&said[1], &said[3]), (&"5\" of Rain".into(), &"Rain \" \nagain".into()));
    ask("want", "path ann 5 has Rain").unwrap();
    let path = r#"give path bob "Rain\\"
read path"#;
    assert_eq!(ask("batch", path).unwrap(), "{\"given\":\"path\",\"paid_to\":\"bob\"}\n\"Rain\\\\\"");
    let names = ask("help", "haiku").unwrap_err();
    assert!(
        names.contains(r#""no_help""#) && names.contains("want") && names.contains("buy") && names.len() < 400,
        "{names}"
    );
}

#[test]
fn praise_needs_nobodys_key() {
    let folder = Folder::new("unwritten");
    folder.market("", "");
    let mut all = folder.with_keys("all");
    for who in ["root", "ann", "ann", "bob", "bob"] {
        all.key(who).unwrap();
    }
    all.ask("add", "product fix by bob gives fixed cost=10\nneed n by ann wants fixed").unwrap();
    all.ask("add", "deposit ann 100\ndeposit bob 100").unwrap();
    all.ask("buy", "n").unwrap();
    all.ask("add", &format!("claim n.fix bob\n{}", "day\n".repeat(7))).unwrap();
    assert!(folder.with_keys("none").ask("why", "fix").unwrap().contains(", praise 1 from "), "ann never came back");
}

#[test]
fn a_payment_is_no_praise() {
    let folder = Folder::new("praise");
    let needs = "product p by bob gives a cost=10\nneed n by ann wants a liked=1\n";
    let mut market = folder.market(needs, "deposit ann 1000\ndeposit eve 100\ndeposit bob 1000\njudge jo\n");
    market.ask("add", "pay eve bob 10 x.p").unwrap();
    market.ask("next", "eve").unwrap();
    _ = market.ask("add", "evidence x.p.paid by eve about p level=purchased");
    assert!(market.ask("buy", "n").unwrap_err().contains("nobody with praise 1"));
    market.ask("add", "need m by eve wants a\npay eve bob 10 m.p").unwrap_err();
    market.ask("add", "need m by eve wants a").unwrap();
    market.ask("add", "pay eve bob 10 m.p").unwrap();
    assert_eq!(market.ask("buy", "m").unwrap(), "offered m.1.p eve 10 bob");
}

#[test]
fn a_new_name_that_looks_like_another_is_asked_for() {
    let folder = Folder::new("like");
    let mut market = folder.market("", "deposit bob 100\ndeposit u1 100\ndeposit ann 100\n");
    for line in
        ["pay ann bbo 5", "deposit b0b 5", "grant b0b 5", "offer x ann 5 bbo", "pay ann u1 5\npay ann bbo 5 rent"]
    {
        let error = market.ask("add", line).unwrap_err();
        assert!(error.contains("and bob isn't: nothing was added"), "{error}");
    }
    assert_eq!(market.ask("balance", "ann").unwrap(), "has 100, today 0, who ann");
    market.ask("add", "pay ann bbo 5 # new").unwrap();
    market.ask("add", "pay ann bbo 5").unwrap();
    market.ask("add", "offer y ann 5 sha256-ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad").unwrap();
}

#[test]
fn a_seller_who_looks_like_another_is_told_apart() {
    let folder = Folder::new("alike");
    let needs =
        "product proof by bob gives a cost=10\nproduct pro0f by b0b gives a cost=5\nproduct x by cy gives b cost=5\n";
    let needs = format!("{needs}need n by ann wants a b\nneed m by ann wants b\n");
    let mut market =
        folder.market(&needs, "deposit ann 100\ndeposit bob 100\ndeposit b0b 100\ndeposit cy 100\njudge jo\n");
    let next = market.ask("next", "ann").unwrap();
    assert_eq!(next, "buy m # costs 5\nbuy n # costs 10; b0b isn't bob");
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.x ann 5 cy\noffered n.pro0f ann 5 b0b # b0b isn't bob");
}

#[test]
fn who_lost_a_dispute_is_told_about() {
    let folder = Folder::new("lost");
    let needs = "product good by mal gives a cost=10\nneed w by eve wants a\nneed n by ann wants a\n";
    let mut market = folder.market(needs, "deposit ann 100\ndeposit mal 100\ndeposit eve 100\njudge jo\njudge kim\n");
    assert_eq!(market.ask("next", "ann").unwrap().lines().next(), Some("buy n # costs 10"));
    market.ask("add", "product other by cy gives a cost=11\nneed v by eve wants a").unwrap();
    market.ask("buy", "w").unwrap();
    let judged = "claim w.good mal\ndispute w.good eve\nrefute w.good jo\nrefute w.good kim";
    market.ask("add", judged).unwrap();
    let next = market.ask("next", "eve").unwrap();
    assert!(next.contains("v has to wait") && next.contains("good: eve won the last dispute about it"), "{next}");
    market.ask("add", "deposit cy 100").unwrap();
    let next = market.ask("next", "eve").unwrap();
    assert!(next.contains("buy v # costs 11") && !next.contains("good"), "{next}");
    market.ask("add", "retract good by mal\nproduct better by mal gives a cost=10").unwrap();
    assert_eq!(market.ask("next", "ann").unwrap().lines().next(), Some("buy n # costs 10; mal lost 1 disputes"));
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.better ann 10 mal # mal lost 1 disputes");
}

#[test]
fn quotes_follow_the_latest_outcome_across_unrelated_purchases() {
    let folder = Folder::new("order_history");
    let needs = "product p by bob gives x cost=5\nproduct q by rex gives x cost=9\nneed n by ann wants x";
    let mut log = String::from("deposit ann 1000\ndeposit bob 1000\ndeposit rex 1000\ndeposit eve 1000\n");
    log.push_str("offer old.p ann 5 bob\nday\nday\ncancel old.p ann\n");
    log.push_str("offer other.p eve 5 bob\nclaim other.p bob\n");
    log.push_str(&"day\n".repeat(8));
    for i in 0..64 {
        log.push_str(&format!("offer u{i}.r ann 5 bob\ncancel u{i}.r ann\n"));
    }
    let mut market = folder.market(needs, &log);
    let quote = |market: &mut Market| market.ask("quote", "n").unwrap().parse::<lines::Value>().unwrap();
    let before = quote(&mut market);
    assert_eq!(before["offers"][0], "offer n.q ann 9 rex");
    market.ask("add", "offer retry.1.p ann 5 bob\nclaim retry.1.p bob").unwrap();
    market.ask("add", &"day\n".repeat(8)).unwrap();
    market.ask("add", "offer later.p ann 5 bob\ncancel later.p ann").unwrap();
    let after = quote(&mut market);
    assert_eq!(after["offers"][0], "offer n.p ann 5 bob");
    assert_ne!(before["quote_id"], after["quote_id"]);
    assert!(market.ask("batch", before["buy"].as_str().unwrap()).unwrap().starts_with(r#"{"because":"#));
}

#[test]
fn who_was_ignored_goes_elsewhere_until_they_say_otherwise() {
    let folder = Folder::new("ignored");
    let needs = "product p by bob gives x cost=5\nproduct q by rex gives x cost=9\nneed n by ann wants x\nneed m by ann wants x\n";
    let mut market = folder.market(needs, "deposit ann 100\ndeposit bob 100\ndeposit rex 100\n");
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.p ann 5 bob");
    market.ask("add", "offer o.q ann 9").unwrap();
    market.ask("add", &"day\n".repeat(8)).unwrap();
    let next = market.ask("next", "ann").unwrap();
    assert!(
        next.contains("add cancel n.p ann") && next.contains("add cancel o.q ann") && next.contains("buy m # costs 9"),
        "{next}"
    );
    market.ask("add", "cancel n.p ann").unwrap();
    assert!(market.ask("next", "ann").unwrap().contains("buy n # costs 9"));
    market.ask("add", "offer o.r ann 5 bob\nclaim o.r bob").unwrap();
    market.ask("add", &"day\n".repeat(8)).unwrap();
    assert!(market.ask("next", "ann").unwrap().contains("buy n # costs 9"));
    let said = market.ask("buy", "m").unwrap();
    let (bought, why) = said.split_once('\n').unwrap();
    assert_eq!(bought, "offered m.q ann 9 rex");
    assert_eq!(why, "# p: the last order of ann came to nothing; to try again: add offer m.p ann 5 bob");
    market.ask("add", "cancel m.q ann").unwrap();
    market.ask("batch", why.rsplit_once(": ").unwrap().1).unwrap();
    market.ask("add", "claim m.p bob").unwrap();
    market.ask("add", &"day\n".repeat(8)).unwrap();
    assert!(market.ask("next", "ann").unwrap().contains("buy n # costs 5"));
    assert!(market.ask("why", "p").unwrap().ends_with(", praise 1 from 1 buyers"));
    market.ask("add", "product r by bob gives y cost=5\nneed k by ann wants y").unwrap();
    market.ask("buy", "k").unwrap();
    market.ask("add", "day\nday\ncancel k.r ann").unwrap();
    let error = market.ask("buy", "k").unwrap_err();
    assert!(
        error.ends_with("# r: the last order of ann came to nothing; to try again: add offer k.1.r ann 5 bob"),
        "{error}"
    );
    let next = market.ask("next", "ann").unwrap();
    assert!(next.contains("# k has to wait: nobody who could take an offer now makes y # r: the last order"), "{next}");
    assert!(market.ask("buy", "x").unwrap_err().contains("first say `need NAME by WHO wants THING"));
}

#[test]
fn praise_is_what_the_last_orders_say() {
    let [liked, disliked] = lines::dice::rounds(300, |_, dice| {
        let folder = Folder::new("orders");
        let mut deals = "judge jo\ndeposit bob 90000\ndeposit rex 90000\n".to_string();
        (0..5).for_each(|i| deals += &format!("deposit u{i} 9000\n"));
        let mut needs = "product p by bob gives a cost=10\n".to_string();
        for i in 0..dice.roll(12) {
            let who = format!("u{}", dice.roll(5));
            let (price, maker) =
                ([10, 10, 10, 11, 9][dice.roll(5) as usize], ["bob", "bob", "bob", "rex"][dice.roll(4) as usize]);
            let (id, judged) = (format!("n{i}.p"), format!("claim n{i}.p {maker}\ndispute n{i}.p {who}\n"));
            deals += &format!("offer {id} {who} {price} {maker}\n");
            deals += &match dice.roll(6) {
                0 => format!("{judged}refute {id} jo\n"),
                1 => format!("{judged}clear {id} jo\n{}", "day\n".repeat(7)),
                2 => format!("day\nday\ncancel {id} {who}\n"),
                3 => format!("cancel {id} {who}\n"),
                _ => format!("claim {id} {maker}\n{}", "day\n".repeat(dice.roll(9) as usize)),
            };
            if dice.roll(4) == 0 {
                needs += &format!("complaint c{i} by u{} about p\n", dice.roll(5));
            }
        }
        let mut market = folder.market(&needs, &deals);
        let claims = market.ledger().claims();
        let mut last = std::collections::BTreeMap::new();
        for (id, claim) in &claims {
            let is_one = matches!(claim.phase, Phase::Paid | Phase::Refuted | Phase::Ignored);
            if is_one && claim.by == "bob" && claim.amount >= 10 {
                let at = market.ledger().ordered("bob", "p").position(|(other, _)| other == *id).unwrap();
                let best = last.entry(claim.payer.to_string()).or_insert((at, claim.phase));
                if at < best.0 {
                    *best = (at, claim.phase);
                }
            }
        }
        let worth = |(who, (_, phase)): (&String, &(usize, Phase))| {
            let speaks_against = needs.contains(&format!(" by {who} about p\n"));
            if *phase == Phase::Paid && !speaks_against { 1 } else { -1 }
        };
        let wanted: i64 = last.iter().map(worth).sum();
        let deals = market.deals.read().unwrap();
        let document = market.needs.read().unwrap();
        for enough in -6..7 {
            let (said, asked) =
                document.get("p", |p, _| crate::market::praise(document, deals, p, enough).unwrap()).unwrap();
            assert!(asked == last.len() || asked < last.len() && said >= enough, "{asked}");
            assert!(
                if wanted < enough { said == wanted } else { said >= enough },
                "{enough}: {said}, {wanted}\n{needs}"
            );
        }
        [u64::from(wanted > 0), u64::from(wanted < 0)]
    });
    assert!(liked > 50 && disliked > 50, "{liked} {disliked}");
}

#[test]
fn then_needs_success_but_independent_calls_can_continue() {
    let folder = Folder::new("then");
    let mut market = folder.market("", "deposit ann 100\n");
    let replies = market
        .ask(
            "batch",
            "then add day\nnosuch\n# add day\nthen add day\nthen add day\nbalance ann\nthen add day\nwait ann 0",
        )
        .unwrap();
    assert_eq!(replies.matches("previous_call_failed").count(), 3, "{replies}");
    assert!(replies.ends_with(r#"{"error":"not_waited"}"#));
    assert_eq!(market.ledger().day, 1);
    let replies = market
        .ask(
            "batch",
            "want doc ann 10 starts error\nthen give doc bob \"error: text\nadd day\"\nread doc\nthen batch add day",
        )
        .unwrap();
    assert!(replies.contains(r#""error: text\nadd day""#), "{replies}");
    assert!(replies.ends_with(r#"{"error":"batch_in_batch"}"#));
    assert_eq!(market.ledger().day, 1);
    let replies = market
        .ask("batch", "want msg ann 10 starts error\nthen give msg bob error: ok\nread msg\nthen add day")
        .unwrap();
    assert!(replies.contains("\n\"error: ok\"\n"), "{replies}");
    assert_eq!(market.ledger().day, 2);
}

#[test]
fn poll_shares_delivery_with_wait_and_never_acts() {
    let folder = Folder::new("poll");
    let mut market = folder.market(NEEDS, DEALS);
    assert!(market.ask("poll", "").is_err());
    let first: lines::Value = market.ask("poll", "ann ann bob eve").unwrap().parse().unwrap();
    assert_eq!(first, lines::json!({"ann":"buy n # costs 30"}));
    assert_eq!(market.ask("wait", "ann 0").unwrap(), "# nothing new for ann");
    assert_eq!(market.ask("poll", "bob ann eve").unwrap(), "{}");
    market.ask("buy", "n").unwrap();
    let expected = market.next("bob", 1000).unwrap();
    let ready: lines::Value = market.ask("poll", "bob ann eve").unwrap().parse().unwrap();
    assert_eq!(ready["bob"], expected);
    assert!(expected.contains("# give n.p bob TEXT"));
    assert_eq!(market.next("bob", 1000).unwrap(), expected);
    assert_eq!(market.ask("poll", "bob ann eve").unwrap(), "{}");
    market.ask("give", "n.p bob done").unwrap();
    assert!(market.ask("wait", "eve 0").unwrap().contains("read n.p"));
    assert_eq!(market.ask("poll", "eve").unwrap(), "{}");
}

#[test]
fn minimum_payable_prices_respect_the_budget_including_outstanding_orders() {
    let folder = Folder::new("minimum-budget");
    let mut market = folder.market(
        "product p by bob gives x cost=1\nneed n by ann wants x cost<=1\n",
        "deposit ann 100\ndeposit bob 100\n",
    );
    assert!(!market.ask("next", "ann").unwrap().contains("buy n #"));
    for verb in ["quote", "buy"] {
        assert!(market.ask(verb, "n").unwrap_err().contains("this costs 2, and ann has 1"));
    }
    assert!(market.ledger().find("n.p").is_none());
    let other = Folder::new("minimum-outstanding");
    let mut existing = other.market(
        "product p by bob gives x cost=1\nproduct q by bob gives y cost=5\nneed n by ann wants x y cost<=6\n",
        "deposit ann 100\ndeposit bob 100\noffer n.q ann 5 bob\n",
    );
    assert!(existing.ask("buy", "n").unwrap_err().contains("this costs 7, and ann has 6"));
    assert!(existing.ledger().find("n.p").is_none());
}

#[test]
fn minimum_payable_prices_can_recover_an_affordable_alternative() {
    let folder = Folder::new("minimum-replan");
    let money = "deposit ann 100\ndeposit bob 100\ndeposit eve 100\ndeposit cy 100\n";
    let mut market=folder.market("product a by bob gives x cost=1\nproduct b by eve gives y cost=1\nproduct pair by cy gives x y cost=3\nneed n by ann wants x y cost<=3\n",money);
    assert!(market.ask("next", "ann").unwrap().contains("buy n # costs 3"));
    assert!(market.ask("quote", "n").unwrap().contains("offer n.pair ann 3 cy"));
    assert_eq!(market.ask("buy", "n").unwrap(), "offered n.pair ann 3 cy");
    assert!(market.ask("buy", "n").is_err());
    assert!(market.ledger().find("n.a").is_none());
    let other = Folder::new("minimum-chain");
    let mut chain=other.market("product a by bob gives x cost=1\nproduct b by eve takes x gives y cost=1\nproduct direct by cy gives y cost=3\nneed n by ann wants y cost<=3\n",money);
    assert_eq!(chain.ask("buy", "n").unwrap(), "offered n.direct ann 3 cy");
}

#[test]
fn poll_skips_gap_advice_across_batches_and_settles_new_products() {
    let folder = Folder::new("poll-gaps");
    let mut market = folder.market("need n by z wants x\n", "deposit z 100\n");
    let names = (0..128).map(|i| format!("a{i} ")).collect::<String>() + "z z";
    assert!(market.next("z", 1000).unwrap().contains("a product that gives x"));
    assert_eq!(market.ask("poll", &names).unwrap(), "{}");
    assert_eq!(market.ask("wait", "z 0").unwrap(), "# nothing new for z");
    market.ask("add", "product p by bob gives x cost=10").unwrap();
    market.ask("add", "deposit bob 100").unwrap();
    let ready: lines::Value = market.ask("poll", &names).unwrap().parse().unwrap();
    assert_eq!(ready, lines::json!({"z":"buy n # costs 10"}));
    assert_eq!(market.ask("wait", "z 0").unwrap(), "# nothing new for z");
}

#[test]
fn poll_pages_matches_separate_pages_even_with_repeated_instructions() {
    let a = Folder::new("separate-pages");
    let b = Folder::new("combined-pages");
    let needs = "need n by payer wants x \"requested\"\n";
    let mut ledger = String::from("deposit payer 10000\ndeposit ann 1000\n");
    for n in 0..53 {
        ledger.push_str(&format!("offer n.job{n} payer 10 ann\n"));
    }
    let mut single = a.market(needs, &ledger);
    let mut many = b.market(needs, &ledger);
    for m in [&mut single, &mut many] {
        for n in 0..65 {
            m.ask("want", &format!("x{n} payer 5 starts hi")).unwrap();
        }
        m.ask("poll", "bob").unwrap();
    }
    let names = "ann bob bob eve";
    let mut expected = std::collections::BTreeMap::<String, Vec<String>>::new();
    for _ in 0..2 {
        let page: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&single.ask("poll", names).unwrap()).unwrap();
        for (who, text) in page {
            expected.entry(who).or_default().push(text);
        }
    }
    assert_eq!(expected["ann"][0].matches("why n #").count(), 10);
    assert!(!expected["ann"][1].contains("why n #"));
    let groups: Vec<(Vec<String>, Vec<String>)> =
        serde_json::from_str(&many.ask("poll-pages", "2 ann bob bob eve").unwrap()).unwrap();
    for (parts, agents) in groups {
        for who in agents {
            assert_eq!(parts.join(&who), expected.remove(&who).unwrap().join("\n"));
            assert_eq!(single.deals.remembered(&who), many.deals.remembered(&who));
        }
    }
    assert!(expected.is_empty());
    for (cmd, args) in [("poll", names), ("wait", "ann 0"), ("poll-groups", names)] {
        assert_eq!(single.ask(cmd, args), many.ask(cmd, args));
    }
}

#[test]
fn blocked_tasks_do_not_spend_notification_slots() {
    let folder = Folder::new("blocked-delivery");
    let needs = "need n by ann wants result\nproduct s by eve takes table gives result cost=5\n\
        product t by eve gives result cost=5\nproduct z by bob gives table cost=5\n";
    let mut ledger = String::from("deposit eve 50000\ndeposit ann 50000\ndeposit bob 100\noffer n.z ann 5 bob\n");
    for i in 0..1025 {
        let product = if i < 1001 { "s" } else { "t" };
        ledger.push_str(&format!("offer n.{i:04}.{product} ann 5 eve\n"));
    }
    let mut m = folder.market(needs, &ledger);
    let preview = m.next("eve", 20).unwrap();
    assert_eq!(preview.matches("has to wait").count(), 20);
    assert!(!preview.contains("# give"));
    let first = m.ask("wait", "eve 0").unwrap();
    assert_eq!(first.lines().count(), 20);
    for (i, line) in first.lines().enumerate() {
        assert!(line.starts_with(&format!("# give n.{}.t eve TEXT", 1001 + i)), "{line}");
    }
    let next: lines::Value = m.ask("poll", "eve").unwrap().parse().unwrap();
    let last = next["eve"].as_str().unwrap();
    assert_eq!(last.lines().count(), 4);
    assert!(last.starts_with("# give n.1021.t"));
    assert_eq!(m.ask("poll-index", "1 eve").unwrap(), "[[],[]]");
    assert_eq!(m.ask("wait", "eve 0").unwrap(), "# nothing new for eve");
    m.ask("give", "n.z bob data").unwrap();
    let fresh = m.ask("wait", "eve 0").unwrap();
    assert!(fresh.contains("read n.z") && fresh.contains("# give n.0000.s"), "{fresh}");
}

#[test]
fn personal_backlog_resumes_across_priorities_cancellations_and_routes() {
    let folder = Folder::new("personal-backlog");
    let mut ledger = String::from("deposit payer 100000\ndeposit eve 1000\n");
    for i in 0..1023 {
        ledger.push_str(&format!("offer j{i:04} payer 5 eve\n"));
    }
    let mut m = folder.market("", &ledger);
    let first: Vec<(Vec<String>, Vec<String>)> = serde_json::from_str(&m.ask("poll-pages", "50 eve").unwrap()).unwrap();
    let text = first[0].0.join("eve");
    assert_eq!(text.lines().count(), 1000);
    assert!(text.lines().last().unwrap().starts_with("# give j0999 eve "));
    m.ask("add", "cancel j0000 payer\ncancel j1002 payer\noffer urgent payer 10 eve").unwrap();
    let page = m.ask("wait", "eve 0").unwrap();
    let mut ids: Vec<_> = page.lines().map(|line| line.split_whitespace().nth(2).unwrap().to_owned()).collect();
    let last: lines::Value = m.ask("poll", "eve").unwrap().parse().unwrap();
    ids.extend(last["eve"].as_str().unwrap().lines().map(|line| line.split_whitespace().nth(2).unwrap().to_owned()));
    let expected = std::iter::once("urgent".to_owned())
        .chain((1000..1023).filter(|&i| i != 1002).map(|i| format!("j{i:04}")))
        .collect::<Vec<_>>();
    assert_eq!(ids, expected);
    assert_eq!(m.ask("poll-groups", "eve").unwrap(), "[]");
    let note = m.deals.remembered("eve");
    assert_eq!(note.lines().count(), 1022);
    assert!(!note.contains("j0000 "));
}

#[test]
fn assigned_proofs_beyond_public_rank_are_private_and_delivered_once() {
    let folder = Folder::new("assigned-tail");
    let mut ledger = String::from("deposit payer 100000\n");
    let proof = format!("sha256-{}", deals::hash(b"x"));
    for i in 0..1002 {
        ledger.push_str(&format!("offer j{i:04} payer 10 {proof}\n"));
    }
    for who in ["ann", "eve"] {
        ledger.push_str(&format!("offer high{who} payer 20 {who} {proof}\noffer low{who} payer 5 {who} {proof}\n"));
    }
    let mut m = folder.market("", &ledger);
    m.ask("poll-index", "50 ann eve bob").unwrap();
    let tail: lines::Value = m.ask("poll", "ann eve bob").unwrap().parse().unwrap();
    assert!(tail.get("bob").is_none());
    for who in ["ann", "eve"] {
        let page = tail[who].as_str().unwrap();
        assert_eq!(page.lines().count(), 1);
        assert!(page.starts_with(&format!("# add prove low{who} {who} HEX ")), "{page}");
        assert_eq!(m.deals.remembered(who).lines().count(), 1001);
    }
    assert_eq!(m.ask("poll-index", "1 ann eve bob").unwrap(), "[[],[]]");
}

#[test]
fn poll_pages_checks_bounds_before_delivery() {
    let folder = Folder::new("bounded-pages");
    let mut ledger = String::from("deposit payer 10000000\n");
    let hash = deals::hash(b"x");
    for i in 0..1001 {
        ledger.push_str(&format!("offer j{i:04} payer {} sha256-{hash}\n", 2000 - i));
    }
    let mut m = folder.market("", &ledger);
    for bad in ["", "1", "0 ann", "51 ann", "-1 ann", "1.2 ann", "100000000000000000000 ann"] {
        assert!(m.ask("poll-pages", bad).is_err());
    }
    assert!(m.deals.remembered("ann").is_empty());
    let groups: Vec<(Vec<String>, Vec<String>)> =
        serde_json::from_str(&m.ask("poll-pages", "50 ann").unwrap()).unwrap();
    assert_eq!(groups[0].0.join("ann").lines().count(), 1000);
    assert_eq!(m.ask("poll-pages", "1 ann").unwrap(), "[]");
    m.ask("add", "cancel j0000 payer").unwrap();
    assert!(m.ask("wait", "ann 0").unwrap().contains("j1000"));
    assert!(!m.deals.remembered("ann").contains("j0000"));
}

#[test]
fn full_notification_pages_retain_late_deeds_and_forget_removed_ones() {
    let folder = Folder::new("poll-pages");
    let mut market = folder.market("", "deposit payer 1000000\n");
    market.ask("want", "old payer 10 starts hello").unwrap();
    let old = market.ask("wait", "maker 0").unwrap();
    assert!(old.contains("give old maker"));
    for n in 0..43 {
        market.ask("want", &format!("new{n} payer 100 starts hello")).unwrap();
    }
    let expected = market.next("maker", 1000).unwrap();
    let mut expected: Vec<_> = expected.lines().collect();
    assert_eq!(expected.pop(), Some(old.as_str()));
    market.deals.remember("maker", "give old maker TEXT\ngive gone maker TEXT");
    for (i, page) in expected.chunks(20).enumerate() {
        let actual = if i == 1 {
            market.ask("wait", "maker 0").unwrap()
        } else {
            let reply: lines::Value = market.ask("poll", "maker maker").unwrap().parse().unwrap();
            reply["maker"].as_str().unwrap().to_string()
        };
        assert_eq!(actual, page.join("\n"));
        let notes = market.deals.remembered("maker");
        assert!(notes.contains("give old maker TEXT"));
        assert!(!notes.contains("gone"));
    }
    assert_eq!(market.ask("poll", "maker").unwrap(), "{}");
}

#[test]
fn remembered_text_does_not_hide_a_program_or_a_different_maker() {
    let folder = Folder::new("remembered-proofs");
    let mut market =
        folder.market("", &format!("deposit payer 1000\ncheck {CHECK}\noffer code payer 80 check-{CHECK_HASH}"));
    market.ask("want", "word payer 79 starts hi").unwrap();
    market.deals.remember("ann", "give code ann TEXT\ngive word ann TEXT");
    market.deals.remember("bob", "give word ann TEXT\nadd prove word bob HEX");
    let got: lines::Value = market.ask("poll", "ann bob").unwrap().parse().unwrap();
    let ann = got["ann"].as_str().unwrap();
    assert_eq!(ann.lines().count(), 1);
    assert!(ann.starts_with("# add prove code ann HEX # pays "));
    assert_eq!(got["bob"], market.next("bob", 1000).unwrap());
    assert_eq!(market.ask("poll-groups", "ann bob").unwrap(), "[]");
    assert!(market.next("ann", 1000).unwrap().contains("# give word ann TEXT # pays "));
    market.ask("add", "cancel word payer").unwrap();
    assert_eq!(market.ask("wait", "ann 0").unwrap(), "# nothing new for ann");
    assert_eq!(market.deals.remembered("ann"), "add prove code ann HEX");
}

#[test]
fn shared_rule_hints_preserve_unicode_rewards_and_recipient_boundaries() {
    use std::fmt::Write;
    let folder = Folder::new("rule-hints");
    let mut ledger = String::from("deposit payer 100000\n");
    let mut expected = Vec::new();
    for i in 0..66 {
        let rule = format!("starts {i:02}{}", "가".repeat(291 + i % 2));
        let proof = format!("check-{}", deals::hash(rule.as_bytes()));
        let amount = (200 - i) as u64;
        writeln!(ledger, "check {}\noffer j{i} payer {amount} {proof}", crate::market::hex(&rule)).unwrap();
        let suffix = if i % 2 == 0 { String::new() } else { format!(" .. `rules {proof}` has all") };
        let prefix = format!("starts {i:02}{}", "가".repeat(291));
        expected.push(format!(
            "# give j{i} bob TEXT # pays {} at once, {amount} less the fee, if TEXT is as follows: {prefix}{suffix}",
            amount - deals::fee(amount)
        ));
    }
    let mut market = folder.market("", &ledger);
    for page in expected.chunks(20) {
        let got: lines::Value = market.ask("poll", "ann bob payer").unwrap().parse().unwrap();
        assert_eq!(got["bob"], page.join("\n"));
        assert_eq!(got["ann"], page.join("\n").replace(" bob ", " ann "));
        assert!(got.get("payer").is_none());
    }
    assert_eq!(market.ask("poll-groups", "ann bob").unwrap(), "[]");
    let proof = deals::hash(format!("starts 00{}", "가".repeat(291)).as_bytes());
    market.ask("add", &format!("offer private payer 999 bob check-{proof}")).unwrap();
    let got: lines::Value = market.ask("poll", "ann bob").unwrap().parse().unwrap();
    assert_eq!(got.as_object().unwrap().len(), 1);
    assert!(got["bob"].as_str().unwrap().starts_with(&format!(
        "# give private bob TEXT # pays {} at once, 999 less the fee, if TEXT is as follows: starts 00",
        999 - deals::fee(999)
    )));
}

#[test]
fn mixed_index_merges_assigned_ties_and_keeps_exact_history() {
    type Reply = (Vec<String>, Vec<(Vec<[usize; 2]>, Vec<String>)>);
    let a = Folder::new("combined-proof");
    let b = Folder::new("ranked-proof");
    let digest = format!("sha256-{}", deals::hash(b"x"));
    let mut ledger = String::from("deposit payer 1000000\n");
    for i in 0..43 {
        ledger.push_str(&format!("offer j{i:02} payer {} {digest}\n", 100 - i));
    }
    let mut one = a.market("", &ledger);
    let mut many = b.market("", &ledger);
    for m in [&mut one, &mut many] {
        for who in ["ann", "bob", "cy"] {
            for (job, amount) in [("lead", 101), ("tie", 100), ("edge", 83), ("tail", 2)] {
                m.want(&format!("{who}{job} payer {amount} starts ann bob 가"), Some(who)).unwrap();
            }
        }
    }
    let names = "ann bob cy eve payer";
    let (words, groups): Reply = serde_json::from_str(&many.ask("poll-index", &format!("2 {names}")).unwrap()).unwrap();
    let mut expected = std::collections::BTreeMap::<String, Vec<String>>::new();
    for _ in 0..2 {
        let out: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&one.ask("poll", names).unwrap()).unwrap();
        for (name, page) in out {
            expected.entry(name).or_default().push(page);
        }
    }
    assert!(!words.iter().any(|s| s.contains("tail")));
    for (ranges, names) in groups {
        let parts: Vec<_> =
            ranges.into_iter().flat_map(|[start, n]| &words[start..start + n]).map(String::as_str).collect();
        for name in names {
            let text = parts.join(&name);
            assert_eq!(text, expected.remove(&name).unwrap().join("\n"));
            if name != "eve" {
                assert!(text.lines().nth(1).unwrap().starts_with(&format!("# give {name}tie {name} TEXT")));
                assert!(text.lines().nth(19).unwrap().contains(&format!("{name}edge")));
            }
            assert_eq!(one.deals.remembered(&name), many.deals.remembered(&name));
        }
    }
    assert!(expected.is_empty());
    assert_eq!(many.ask("poll", names), one.ask("poll", names));
    assert_eq!(many.ask("poll-index", &format!("1 {names}")).unwrap(), "[[],[]]");
}

#[test]
fn indexed_pages_round_trip_without_disclosing_previous_deeds() {
    type Reply = (Vec<String>, Vec<(Vec<[usize; 2]>, Vec<String>)>);
    let a = Folder::new("index-poll");
    let b = Folder::new("normal-poll");
    let ledger = "deposit payer 1000000\ndeposit buyer 100\ndeposit seller 100\n";
    let needs = "need n by buyer wants x\nproduct p by seller gives x cost=10\n";
    let mut plain = a.market(needs, ledger);
    let mut indexed = b.market(needs, ledger);
    for m in [&mut plain, &mut indexed] {
        m.want("secret payer 70 starts private", Some("a01")).unwrap();
        m.ask("poll", "a01").unwrap();
        for i in 0..45 {
            m.ask("want", &format!("j{i} payer 30 starts a01 한글")).unwrap();
        }
        m.want("assigned payer 50 starts a02", Some("a02")).unwrap();
        m.want("low payer 4 starts a01", Some("a03")).unwrap();
    }
    let names = (0..67).map(|i| format!("a{i:02} ")).collect::<String>() + "buyer a01 payer";
    for bad in ["", "1", "0 a01", "51 a01", "abc a01"] {
        assert!(indexed.ask("poll-index", bad).is_err());
    }
    for pages in [2, 1, 50] {
        let mut expected = std::collections::BTreeMap::<String, Vec<String>>::new();
        for _ in 0..pages {
            let page: std::collections::BTreeMap<String, String> =
                serde_json::from_str(&plain.ask("poll", &names).unwrap()).unwrap();
            if page.is_empty() {
                break;
            }
            for (who, text) in page {
                expected.entry(who).or_default().push(text);
            }
        }
        let reply = indexed.ask("poll-index", &format!("{pages} {names}")).unwrap();
        assert!(!reply.contains("secret"));
        let (words, groups): Reply = serde_json::from_str(&reply).unwrap();
        if pages == 50 {
            assert_eq!(reply, "[[],[]]");
        }
        if pages == 2 {
            assert!(words.len() < 60);
        }
        for (ranges, agents) in groups {
            assert!(agents.is_sorted());
            let mut parts = Vec::new();
            for [start, len] in ranges {
                assert!(len > 0);
                parts.extend(words[start..start + len].iter().map(String::as_str));
            }
            for who in agents {
                assert_eq!(parts.join(&who), expected.remove(&who).unwrap().join("\n"));
            }
        }
        assert!(expected.is_empty());
        for who in names.split_whitespace() {
            assert_eq!(indexed.deals.remembered(who), plain.deals.remembered(who));
        }
    }
    assert_eq!(indexed.ask("wait", "a01 0").unwrap(), "# nothing new for a01");
}

#[test]
fn repeat_poll_checks_late_payers_and_prunes_every_matching_history() {
    let folder = Folder::new("repeat-public");
    let mut m = folder.market("", "deposit payer 100000\ndeposit bob 100\ndeposit cy 100\ndeposit seller 100\n");
    for i in 0..20 {
        m.ask("want", &format!("j{i} payer 50 starts ann bob")).unwrap();
    }
    let names = "ann bob cy eve z";
    m.ask("poll-groups", names).unwrap();
    m.ask("add", "cancel j0 payer").unwrap();
    assert_eq!(m.ask("poll-groups", names).unwrap(), "[]");
    for who in names.split_whitespace() {
        let note = m.deals.remembered(who);
        assert_eq!(note.lines().count(), 19);
        assert!(!note.contains("j0 "));
    }
    m.ask("want", "more payer 50 starts ann bob").unwrap();
    m.ask("poll-groups", names).unwrap();
    m.ask("want", "late bob 10 starts hello").unwrap();
    m.ask("add", "need n by cy wants x").unwrap();
    m.ask("add", "product p by seller gives x cost=10").unwrap();
    m.deals.remember("z", &m.deals.remembered("ann"));
    let groups: Vec<(Vec<String>, Vec<String>)> = serde_json::from_str(&m.ask("poll-groups", names).unwrap()).unwrap();
    let mut received = std::collections::BTreeMap::new();
    for (parts, agents) in groups {
        for who in agents {
            assert!(received.insert(who.clone(), parts.join(&who)).is_none());
        }
    }
    assert_eq!(received.len(), 4);
    assert!(!received.contains_key("bob"));
    assert!(received["cy"].contains("buy n # costs 10"));
    for who in ["ann", "eve"] {
        assert_eq!(received[who].lines().count(), 1);
        assert!(received[who].starts_with(&format!("# give late {who} TEXT")));
        assert_eq!(m.deals.remembered(who).lines().count(), 21);
    }
    assert_eq!(received["z"].lines().count(), 20);
    assert!(m.ask("wait", "z 0").unwrap().contains("give late z"));
    assert_eq!(m.ask("poll", names).unwrap(), "{}");
}

#[test]
fn short_public_page_preserves_personal_reads_and_purchases() {
    let folder = Folder::new("short-public");
    let needs = "product p by seller gives x cost=10\nneed n by buyer wants x\n";
    let mut m =
        folder.market(needs, "deposit buyer 100\ndeposit seller 100\ndeposit reader 100\ndeposit payer 10000\n");
    m.ask("want", "report reader 50 starts hello").unwrap();
    m.ask("give", "report seller hello").unwrap();
    for i in 0..19 {
        m.ask("want", &format!("j{i} payer 10 starts ann")).unwrap();
    }
    let names = "ann buyer cy reader z";
    let groups: Vec<(Vec<String>, Vec<String>)> = serde_json::from_str(&m.ask("poll-groups", names).unwrap()).unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for (parts, agents) in groups {
        for who in agents {
            let text = parts.join(&who);
            assert_eq!(text.matches("# give ").count(), 19);
            assert_eq!(text.contains("read report # it came from seller"), who == "reader");
            assert_eq!(text.contains("buy n # costs 10"), who == "buyer");
            assert_eq!(text.lines().count(), if matches!(who.as_str(), "buyer" | "reader") { 20 } else { 19 });
            assert!(seen.insert(who));
        }
    }
    assert_eq!(seen.len(), 5);
    assert_eq!(m.ask("poll", names).unwrap(), "{}");
    assert_eq!(m.ask("wait", "reader 0").unwrap(), "# nothing new for reader");
}

#[test]
fn shared_pages_match_individual_delivery_with_exceptions_across_chunks() {
    let a = Folder::new("shared-full");
    let b = Folder::new("individual-full");
    let mut ledger = String::from("deposit payer 100000\ndeposit a04 1000\ndeposit a05 1000\n");
    let hash = format!("sha256-{}", deals::hash(b"x"));
    ledger
        .push_str(&format!("offer own a04 800 {hash}\noffer private payer 900 a02 {hash}\noffer first payer 10 a05\n"));
    for i in 0..58 {
        ledger.push_str(&format!("offer j{i} payer {} {hash}\n", 500 - i));
    }
    let mut single = a.market("", &ledger);
    let mut many = b.market("", &ledger);
    let names = (0..70).map(|i| format!("a{i:02}")).collect::<Vec<_>>();
    let all = names.join(" ");
    for m in [&mut single, &mut many] {
        m.ask("want", "a00 payer 600 starts a00 a01").unwrap();
        m.ask("poll", "a01").unwrap();
        m.deals.remember("a03", "give gone a03 TEXT");
    }
    for pages in [2, 1, 1] {
        let mut expected = std::collections::BTreeMap::<String, Vec<String>>::new();
        for _ in 0..pages {
            let page: std::collections::BTreeMap<String, String> =
                serde_json::from_str(&single.ask("poll", &all).unwrap()).unwrap();
            for (who, text) in page {
                expected.entry(who).or_default().push(text);
            }
        }
        let groups: Vec<(Vec<String>, Vec<String>)> =
            serde_json::from_str(&many.ask("poll-pages", &format!("{pages} {all}")).unwrap()).unwrap();
        for (parts, agents) in groups {
            assert!(agents.is_sorted());
            for who in agents {
                let text = parts.join(&who);
                assert_eq!(text, expected.remove(&who).unwrap().join("\n"));
                assert!(!text.contains("private ") || who == "a02");
            }
        }
        assert!(expected.is_empty());
        for who in &names {
            assert_eq!(single.deals.remembered(who), many.deals.remembered(who));
        }
    }
}

#[test]
fn grouped_notifications_round_trip_and_keep_distinct_histories() {
    let folder = Folder::new("grouped-notes");
    let mut market = folder.market("", "deposit payer 1000000\n");
    assert!(market.ask("poll-groups", "").is_err());
    assert_eq!(market.ask("poll-groups", "ann bob").unwrap(), "[]");
    market.want("old payer 20 starts private", Some("ann")).unwrap();
    assert!(market.ask("wait", "ann 0").unwrap().contains("give old ann"));
    market.ask("want", "ann payer 50 starts ann bob 새").unwrap();
    market.ask("want", "bob payer 60 starts bob ann").unwrap();
    let groups = market.ask("poll-groups", "bob ann bob payer").unwrap();
    let groups: Vec<(Vec<String>, Vec<String>)> = serde_json::from_str(&groups).unwrap();
    assert_eq!(groups.len(), 1);
    let (parts, names) = &groups[0];
    assert_eq!(names, &["ann", "bob"]);
    assert_eq!(parts.len(), 3);
    for name in names {
        let full = market.next(name, 1000).unwrap();
        let expected = full.lines().filter(|l| !l.contains("give old ")).collect::<Vec<_>>().join("\n");
        assert_eq!(parts.join(name), expected);
        assert!(expected.contains("starts ann bob 새"));
        assert_eq!(market.deals.remembered(name).contains("give old ann TEXT"), name == "ann");
    }
    assert_eq!(market.ask("poll", "ann bob").unwrap(), "{}");
    assert_eq!(market.ask("wait", "ann 0").unwrap(), "# nothing new for ann");
    market.want("solo payer 20 starts solo", Some("bob")).unwrap();
    let groups: Vec<(Vec<String>, Vec<String>)> =
        serde_json::from_str(&market.ask("poll-groups", "ann bob").unwrap()).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].1, ["bob"]);
    assert!(groups[0].0.join("bob").contains("give solo bob"));
}

#[test]
fn grouped_literal_actions_and_proofs_share_regular_delivery() {
    let folder = Folder::new("grouped-literals");
    let mut market = folder.market(NEEDS, DEALS);
    let reply = market.ask("poll-groups", "ann ann eve").unwrap();
    assert_eq!(reply, r#"[[["buy n # costs 30"],["ann"]]]"#);
    assert_eq!(market.ask("poll", "ann").unwrap(), "{}");
    let proof = deals::hash(b"answer");
    market.ask("add", &format!("offer proof ann 10 sha256-{proof}")).unwrap();
    let reply = market.ask("poll-groups", "eve bob").unwrap();
    let groups: Vec<(Vec<String>, Vec<String>)> = serde_json::from_str(&reply).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].1, ["bob", "eve"]);
    assert_eq!(groups[0].0.len(), 2);
    assert_eq!(groups[0].0.join("bob"), market.next("bob", 1000).unwrap());
}

#[test]
fn parallel_poll_histories_survive_reopen_and_mode_changes() {
    let folder = Folder::new("many-histories");
    let mut market = folder.market("", "deposit payer 100000\n");
    let names = (0..131).map(|i| format!("a{i}")).collect::<Vec<_>>();
    let all = names.join(" ");
    for (i, (tool, other, quiet)) in
        [("poll-groups", "poll", "{}"), ("poll", "poll-groups", "[]")].into_iter().enumerate()
    {
        market.ask("want", &format!("j{i} payer 50 starts hello")).unwrap();
        assert!(market.ask(tool, &all).unwrap().contains(&format!("give j{i} ")));
        drop(market);
        market = Market::open(folder.0.to_str().unwrap()).unwrap();
        assert_eq!(market.ask(other, &all).unwrap(), quiet);
        for who in &names {
            let note = market.deals.remembered(who);
            assert_eq!(note.lines().count(), i + 1);
            for job in 0..=i {
                assert!(note.lines().any(|s| s == format!("give j{job} {who} TEXT")));
            }
        }
    }
}

#[test]
fn drain_shares_history_and_preserves_recipient_order() {
    let a = Folder::new("drain-pages");
    let b = Folder::new("drain-range");
    let needs = "need n by payer wants x \"requested\"\n";
    let mut ledger = String::from("deposit payer 100000\ndeposit eve 100000\noffer private payer 5 bob\n");
    for i in 0..1051 {
        ledger.push_str(&format!("offer n.j{i:04} payer 5 eve\n"));
    }
    let mut pages = a.market(needs, &ledger);
    let mut drain = b.market(needs, &ledger);
    for bad in ["", "eve bob", "eve eve"] {
        assert!(drain.ask("poll-drain", bad).is_err());
    }
    assert!(drain.deals.remembered("eve").is_empty());
    let mut expected = Vec::new();
    for _ in 0..2 {
        let groups: Vec<(Vec<String>, Vec<String>)> =
            serde_json::from_str(&pages.ask("poll-pages", "50 eve").unwrap()).unwrap();
        for (parts, names) in groups {
            assert_eq!(names, ["eve"]);
            expected.extend(parts.join("eve").lines().map(str::to_owned));
        }
    }
    let rows: Vec<serde_json::Value> = serde_json::from_str(&drain.ask("poll-drain", "eve").unwrap()).unwrap();
    let mut actual = Vec::new();
    assert!(rows.iter().any(|row| row[1].is_object()));
    for row in rows {
        if let Some(line) = row.as_str() {
            actual.push(line.to_owned());
            continue;
        }
        let prefix = row[0].as_str().unwrap();
        let suffix = row[2].as_str().unwrap();
        if let Some(ids) = row[1].as_array() {
            actual.extend(ids.iter().map(|id| format!("{prefix}{}{suffix}", id.as_str().unwrap())));
        } else {
            let (base, width, numbers) = wtn::job_ids::job_range(&row[1]).unwrap();
            actual.extend(numbers.map(|n| format!("{prefix}{base}{n:0width$}{suffix}")));
        }
    }
    assert!(actual.len() > 1000 && actual.iter().all(|line| !line.contains("private")));
    assert_eq!(actual, expected);
    assert_eq!(pages.deals.remembered("eve"), drain.deals.remembered("eve"));
    assert_eq!(drain.ask("poll-drain", "eve").unwrap(), "[]");
    assert!(drain.deals.remembered("bob").is_empty());
}

#[test]
fn idle_drain_rechecks_both_revisions_recipient_and_external_history() {
    let folder = Folder::new("idle-drain");
    let mut reader = folder.market("need n by ann wants x", "deposit ann 100\ndeposit bob 100\noffer first ann 5 bob");
    let mut writer = Market::open(folder.0.to_str().unwrap()).unwrap();
    let poll = |m: &mut Market, who: &str| m.ask("poll-drain", who).unwrap();
    for _ in 0..3 {
        assert_eq!(poll(&mut reader, "ann"), "[]");
    }
    let first = poll(&mut reader, "bob");
    assert!(first.contains("# give first bob TEXT"));
    for _ in 0..2 {
        assert_eq!(poll(&mut reader, "bob"), "[]");
    }
    writer.deals.remember("bob", "");
    assert_eq!(poll(&mut reader, "bob"), first);
    assert_eq!(poll(&mut reader, "bob"), "[]");
    writer.ask("add", "offer second ann 5 bob").unwrap();
    let second = poll(&mut reader, "bob");
    assert!(second.contains("# give second bob TEXT") && !second.contains("first"));
    assert_eq!(poll(&mut reader, "ann"), "[]");
    writer.ask("add", "product p by bob gives x cost=10").unwrap();
    assert!(poll(&mut reader, "ann").contains("buy n # costs 10"));
    assert_eq!(poll(&mut reader, "ann"), "[]");
    std::fs::remove_file(folder.0.join("market.deals")).unwrap();
    assert!(reader.ask("poll-drain", "ann").is_err());
}

#[test]
fn idle_drain_preserves_delivery_across_rotation_and_eviction() {
    let folder = Folder::new("idle-rotation");
    let mut market = folder.market("", "deposit payer 1000\ndeposit a0 100\ndeposit a256 100");
    for i in 0..300 {
        assert_eq!(market.drain(&format!("a{i}")).unwrap(), "[]");
    }
    market.ask("add", "offer first payer 5 a0\noffer last payer 5 a256").unwrap();
    let a = market.drain("a0").unwrap();
    assert!(a.contains("# give first a0 TEXT") && !a.contains("last"));
    assert_eq!(market.drain("a1").unwrap(), "[]");
    let b = market.drain("a256").unwrap();
    assert!(b.contains("# give last a256 TEXT") && !b.contains("first"));
    for _ in 0..2 {
        for name in ["a0", "a1", "a256"] {
            assert_eq!(market.drain(name).unwrap(), "[]");
        }
    }
    market.deals.remember("a0", "");
    assert_eq!(market.drain("a256").unwrap(), "[]");
    assert_eq!(market.drain("a0").unwrap(), a);
}

#[test]
fn idle_poll_routes_recheck_each_recipient_and_prune_stale_notes() {
    let folder = Folder::new("idle-poll-routes");
    let mut market = folder.market(
        "need n by ann wants x",
        "deposit ann 1000\ndeposit bob 100\ndeposit cy 100\noffer first ann 5 bob\noffer last ann 5 cy",
    );
    let mut writer = Market::open(folder.0.to_str().unwrap()).unwrap();
    for (who, id) in [("bob", "first"), ("cy", "last")] {
        assert!(market.drain(who).unwrap().contains(id));
    }
    let names = "bob cy ann bob";
    let routes = [
        ("poll", names, "{}"),
        ("poll-index", "1 cy bob ann", "[[],[]]"),
        ("poll-groups", names, "[]"),
        ("poll-pages", "50 bob ann cy", "[]"),
        ("poll-drain", "bob", "[]"),
    ];
    for (tool, args, empty) in routes {
        assert_eq!(market.ask(tool, args).unwrap(), empty);
    }
    let cy = writer.deals.remembered("cy");
    writer.deals.remember("bob", "");
    let page = market.ask("poll-index", "1 bob cy").unwrap();
    assert!(page.contains("first") && !page.contains("last"));
    assert_eq!(writer.deals.remembered("cy"), cy);
    writer.ask("add", "day\ncancel first ann").unwrap();
    assert_eq!(market.ask("poll-groups", "bob cy").unwrap(), "[]");
    assert!(writer.deals.remembered("bob").is_empty());
    assert_eq!(writer.deals.remembered("cy"), cy);
    writer.ask("add", "product p by cy gives x cost=10").unwrap();
    assert!(market.ask("poll-pages", "1 bob ann cy").unwrap().contains("buy n # costs 10"));
    for (tool, args, empty) in routes {
        assert_eq!(market.ask(tool, args).unwrap(), empty);
    }
}

#[test]
fn streamed_claims_match_inspection_across_pages_and_errors() {
    let folder = Folder::new("stream-claims");
    let mut market = folder.market("", "grant 갑 3\ndeposit 갑 200\ngrant 을 80\ndeposit 을 200\noffer a 갑 10 을\nclaim a 을\noffer b 갑 10\npay 갑 을 5 gift\noffer c 갑 5 을\nclaim c 을\naccept c 갑");
    let ledger = market.ledger();
    let mut input = String::new();
    let mut expected = String::new();
    for id in ["c", "a", "gift", "b", "누락", "bad\"id", "c", "a"].into_iter().cycle().take(1025) {
        input.push_str(&format!("claim  {id}\r\n"));
        let missing = |_| lines::json!({"error":"no_claim","name":id});
        let value = ledger.inspect(id).map(|(_, answer)| answer).unwrap_or_else(missing);
        expected.push_str(&format!("{value}\n"));
    }
    let mut out = Vec::new();
    crate::stream(ledger, None, input.trim_end().as_bytes(), &mut out).unwrap();
    assert_eq!(out.len(), expected.len());
    assert!(out == expected.as_bytes());
}

#[test]
fn snapshot_phase_codes_and_totals_keep_order_and_multiplicity() {
    let folder = Folder::new("snapshot-phases");
    let mut market = folder.market("", "deposit p 200\ndeposit m 200\noffer 갑 p 10 m\nclaim 갑 m\noffer b p 10\npay p m 5 gift\noffer c p 5 m\nclaim c m\naccept c p\nday");
    let ledger = market.ledger();
    let ids = "c 갑  gift b 없음 c 갑";
    let input = format!("phases {ids}\r\nphase_counts {ids}\nclaim 갑\nphases c");
    let mut out = Vec::new();
    crate::stream(ledger, None, input.as_bytes(), &mut out).unwrap();
    let rows: Vec<lines::Value> =
        std::str::from_utf8(&out).unwrap().lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows[0],
        lines::json!({"day":1,"codes":"ABCDEAB","legend":{"A":"paid","B":"open","C":"given","D":"offered","E":null}})
    );
    assert_eq!(rows[1], lines::json!({"day":1,"counts":{"paid":2,"open":2,"given":1,"offered":1,"missing":1}}));
    assert_eq!(rows[2], ledger.inspect("갑").unwrap().1);
    assert_eq!(rows[3], lines::json!({"day":1,"codes":"A","legend":{"A":"paid"}}));
}

#[test]
fn snapshot_phase_limits_reject_whole_lines_and_recover() {
    let folder = Folder::new("phase-limit");
    let mut market = folder.market("", "deposit p 100\noffer x p 5");
    let block = vec!["x"; 32768].join(" ");
    let bytes = "a".repeat(1 << 20);
    let input = format!(
        "phases\nphase_counts x #bad\nphases {block} x\nphase_counts {bytes}a\nphases {block}\nphase_counts {bytes}\nphase_counts x x"
    );
    let mut out = Vec::new();
    crate::stream(market.ledger(), None, input.as_bytes(), &mut out).unwrap();
    let rows: Vec<lines::Value> =
        std::str::from_utf8(&out).unwrap().lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(rows.len(), 7);
    assert!(rows[..4].iter().all(|r| r["error"].is_string()));
    assert_eq!(rows[4]["codes"], "A".repeat(32768));
    assert_eq!(rows[5]["counts"]["missing"], 1);
    assert_eq!(rows[6]["counts"]["offered"], 2);
}

#[test]
fn paid_lines_preserve_escaped_fields_and_day_across_output_buffers() {
    let mut escaped = Vec::new();
    crate::paid_line(&mut escaped, "x\n", "a\"b", "한\\글", b"}\n").unwrap();
    let row: lines::Value = serde_json::from_slice(&escaped).unwrap();
    assert_eq!(row["claim"], "a\"b");
    assert_eq!(row["by"], "x\n");
    assert_eq!(row["payer"], "한\\글");
    let folder = Folder::new("paid-escaped");
    let mut market = folder.market(
        "",
        r#"deposit 갑-x 200
deposit 을.y 200
offer a.끝 갑-x 10 을.y
claim a.끝 을.y
accept a.끝 갑-x
day"#,
    );
    let ledger = market.ledger();
    let id = r#"a.끝"#;
    let (_, expected) = ledger.inspect(id).unwrap();
    assert_eq!(expected["phase"], "paid");
    assert_eq!(expected["today"], 1);
    let input = format!(" claim  {id} \r\n").repeat(1024);
    let mut out = Vec::new();
    crate::stream(ledger, None, input.as_bytes(), &mut out).unwrap();
    assert!(out == format!("{expected}\n").repeat(1024).as_bytes());
    let mut short = [0; 64];
    assert_eq!(
        crate::stream(ledger, None, input.as_bytes(), &mut short[..]).unwrap_err().kind(),
        std::io::ErrorKind::WriteZero
    );
}

#[test]
fn snapshot_totals_count_each_claim_once_and_reject_selectors() {
    let folder = Folder::new("snapshot-totals");
    let mut market=folder.market("", "deposit p 200\ndeposit m 200\noffer 갑 p 10 m\nclaim 갑 m\noffer b p 10\npay p m 5 gift\noffer c p 5 m\nclaim c m\naccept c p\nday");
    let mut out = Vec::new();
    crate::stream(
        market.ledger(),
        None,
        "phase_totals extra\nphase_totals\r\nphase_counts c b gift 갑\nphase_totals".as_bytes(),
        &mut out,
    )
    .unwrap();
    let rows: Vec<lines::Value> =
        std::str::from_utf8(&out).unwrap().lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(rows.len(), 4);
    assert!(rows[0]["error"].is_string());
    assert_eq!(rows[1], lines::json!({"day":1,"counts":{"open":1,"offered":1,"paid":1,"given":1}}));
    assert_eq!(rows[1], rows[2]);
    assert_eq!(rows[1], rows[3]);
}

#[test]
fn full_frames_reserve_one_overflow_byte_and_release_after_rejection() {
    use std::io::{BufReader, Read};
    for limit in [crate::mcp::LIMIT, crate::STREAM_LIMIT] {
        let mut line = Vec::new();
        let mut previous = true;
        let data = std::io::repeat(b'a')
            .take((limit - 1) as u64)
            .chain(&b"\n"[..])
            .chain(std::io::repeat(b'b').take((limit + 2) as u64))
            .chain(&b"\nok\n"[..]);
        let mut input = BufReader::with_capacity(997, data);
        assert_eq!(crate::read_frame(&mut input, &mut line, limit).unwrap(), limit);
        crate::mcp::recycle_input(&mut line, &mut previous, limit);
        assert_eq!(line.capacity(), limit + 1);
        let before = line.as_ptr();
        assert_eq!(crate::read_frame(&mut input, &mut line, limit).unwrap(), limit + 1);
        assert_eq!(line.as_ptr(), before);
        crate::mcp::recycle_input(&mut line, &mut previous, limit);
        assert_eq!(line.capacity(), 0);
        assert!(!previous);
        assert_eq!(crate::read_frame(&mut input, &mut line, limit).unwrap(), 3);
        assert_eq!(line, b"ok\n");
    }
}

#[test]
fn large_frames_keep_exact_boundaries_across_fragmented_reads() {
    use std::io::{BufReader, Read};
    let split = crate::mcp::LARGE_FRAME;
    for limit in [split - 1, split, split + 1, crate::mcp::LIMIT, crate::STREAM_LIMIT] {
        for n in [split - 1, split, split + 1, limit - 1, limit, limit + 1, limit + 2] {
            let source = std::io::repeat(b'a').take((n - 1) as u64).chain(&b"\nok\n"[..]);
            let mut input = BufReader::with_capacity(317, source);
            let mut line = Vec::new();
            let read = crate::read_frame(&mut input, &mut line, limit).unwrap();
            assert_eq!(read, n.min(limit + 1));
            assert_eq!(line.len(), read);
            assert_eq!(line.ends_with(b"\n"), n <= limit + 1);
            assert_eq!(crate::read_frame(&mut input, &mut line, limit).unwrap(), 3);
            assert_eq!(line, b"ok\n");
        }
    }
    for n in [split, split + 1, crate::mcp::LIMIT] {
        let mut input = BufReader::with_capacity(997, std::io::repeat(b'b').take(n as u64));
        let mut line = Vec::new();
        assert_eq!(crate::read_frame(&mut input, &mut line, crate::mcp::LIMIT).unwrap(), n);
        assert!(line.iter().all(|&b| b == b'b'));
        assert_eq!(crate::read_frame(&mut input, &mut line, crate::mcp::LIMIT).unwrap(), 0);
    }
}

#[test]
fn bounded_frames_preserve_boundaries_and_discard_only_the_bad_line() {
    use std::io::{BufReader, Read};
    let mut bytes = Vec::new();
    let stream = std::io::repeat(b'a').take(16 << 20).chain(&b"phase_totals\n1234567\n12345678\nlast"[..]);
    let mut input = BufReader::with_capacity(113, stream);
    for (n, text) in [(9, "aaaaaaaaa"), (8, "1234567\n"), (9, "12345678\n"), (4, "last"), (0, "")] {
        assert_eq!(crate::read_frame(&mut input, &mut bytes, 8).unwrap(), n);
        assert_eq!(bytes, text.as_bytes());
        assert!(bytes.capacity() <= 16);
    }
}

#[test]
fn snapshot_and_quote_recover_after_bad_utf8_and_oversized_frames() {
    let folder = Folder::new("recover-frames");
    let mut market = folder.market(NEEDS, DEALS);
    let ledger = market.deals.read().unwrap();
    let limit = crate::STREAM_LIMIT;
    for document in [None, Some(market.needs.read().unwrap())] {
        let name = if document.is_some() { "n" } else { "phase_totals" };
        let mut input = format!("{name}\n").into_bytes();
        input.extend_from_slice(b"\xff\n");
        input.extend(std::iter::repeat_n(b'x', limit + 4));
        input.extend_from_slice(format!("{name}\n{name}").as_bytes());
        let mut out = Vec::new();
        crate::stream(ledger, document, input.as_slice(), &mut out).unwrap();
        let rows: Vec<lines::Value> = std::str::from_utf8(&out).unwrap().lines().map(|s| s.parse().unwrap()).collect();
        assert_eq!(rows.len(), 4);
        assert!(rows[0].get("error").is_none());
        assert_eq!(rows[1], lines::json!({"error":"not_utf8"}));
        assert_eq!(rows[2], lines::json!({"error":"request_too_long","most":limit}));
        assert_eq!(rows[0], rows[3]);
    }
}

#[test]
fn stream_batches_preserve_rows_across_read_boundaries() {
    struct Chunks<'a>(&'a [u8], usize);
    impl std::io::Read for Chunks<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let size = buf.len().min(self.1);
            self.0.read(&mut buf[..size])
        }
    }
    let folder = Folder::new("stream-batches");
    let mut market = folder.market(NEEDS, DEALS);
    let ledger = market.deals.read().unwrap();
    for doc in [None, Some(market.needs.read().unwrap())] {
        let name = if doc.is_some() { "n" } else { "phase_totals" };
        let mut input = format!("  {name}\r\n# 한글\n\n{name}\n").into_bytes();
        input.extend_from_slice(b"bad\xff\n\xfe\n");
        input.extend_from_slice(format!("{name}\n#{}\r\n{name}", "경계".repeat(1500)).as_bytes());
        let run = |width| {
            let mut out = Vec::new();
            crate::stream(ledger, doc, Chunks(&input, width), &mut out).unwrap();
            out
        };
        let expected = run(1);
        assert_eq!(expected.split(|&b| b == b'\n').count(), 7);
        for width in (2..=64).chain([4096, 8191, 8192]) {
            assert_eq!(run(width), expected, "width {width}");
        }
    }
}

#[test]
fn snapshot_phase_runs_bound_size_and_recover_without_losing_positions() {
    let folder = Folder::new("phase-runs");
    let mut market = folder.market("", "deposit p 100\noffer 갑 p 5");
    for separator in [" ", "\t", "\u{b}", "\u{c}", "\r", "\u{a0}", "\u{3000}"] {
        let ids = format!("x{separator}y{separator}x");
        let row = crate::mcp::snapshot_phases(0, &ids, "phase_runs", |id| (id == "x").then_some("open")).unwrap();
        assert_eq!(row, lines::json!({"day":0,"codes":"ABA","legend":{"A":"open","B":null}}));
    }
    let compact = vec!["갑"; 32768].join(" ");
    let alternating = vec!["갑 없음"; 256].join(" ");
    let input = format!(
        "phase_runs {compact} 갑\nphase_runs {compact}\r\nphase_runs {alternating}\nphases {alternating}\nphase_runs #bad\nphase_runs {} {}",
        vec!["없음"; 100].join(" "),
        vec!["갑"; 28].join(" ")
    );
    let mut out = Vec::new();
    crate::stream(market.ledger(), None, input.as_bytes(), &mut out).unwrap();
    let rows: Vec<lines::Value> =
        std::str::from_utf8(&out).unwrap().lines().map(|line| line.parse().unwrap()).collect();
    assert_eq!(rows.len(), 6);
    assert!(rows[0]["error"].is_string() && rows[4]["error"].is_string());
    assert_eq!(rows[1], lines::json!({"day":0,"codes":"A","ends":[32768],"legend":{"A":"offered"}}));
    assert_eq!(rows[2], rows[3]);
    assert_eq!(rows[5], lines::json!({"day":0,"codes":"AB","ends":[100,128],"legend":{"A":null,"B":"offered"}}));
}

#[test]
fn rendered_orders_skip_taken_ids_and_keep_proofs_and_price_floor() {
    let folder = Folder::new("render-occupied");
    let proof = format!("sha256-{}", deals::hash(b"abc"));
    let needs = format!("product p by bob gives {proof} cost=1\nneed n by ann wants {proof}");
    let mut market = folder.market(
        &needs,
        "deposit ann 100\ndeposit eve 100\ndeposit bob 100\noffer n.p eve 3 bob\noffer n.1.p eve 3 bob",
    );
    let quote: lines::Value = market.ask("quote", "n").unwrap().parse().unwrap();
    let cost = deals::least();
    assert_eq!(quote["offers"][0], format!("offer n.2.p ann {cost} bob {proof}"));
    assert_eq!(quote["stake"], 0);
    assert_eq!(quote["cost"], cost);
    assert!(quote["quote_id"].is_string());
}

#[test]
fn numeric_need_suffixes_survive_reopening_and_legacy_collisions() {
    for reverse in [false, true] {
        let folder = Folder::new("rounds");
        let mut names = ["n", "n.1", "n.b", "n.01", "n.2026"];
        if reverse {
            names.reverse();
        }
        let mut needs = "product p by bob gives a cost=5\n".to_owned();
        for name in names {
            needs += &format!("need {name} by ann wants a cost<=5\n");
        }
        let mut market = folder.market(&needs, DEALS);
        for (index, name) in names.iter().enumerate() {
            let quote: lines::Value = market.ask("quote", name).unwrap().parse().unwrap();
            let buy = quote["buy"].as_str().unwrap().strip_prefix("buy ").unwrap();
            market.ask("buy", buy).unwrap();
            market = folder.with_keys("keys");
            assert!(market.ask("buy", name).is_err());
            assert!(market.ask("buy", buy).is_err());
            assert!(!market.ask("next", "ann").unwrap().contains(&format!("buy {name} #")));
            assert_eq!(market.ledger().purse(&Place::Person("ann".into())).sum(), 100 - 5 * (index as u64 + 1));
        }
        assert!(market.ledger().has("n.1.0.p"));
        market.ask("add", "cancel n.1.0.p ann").unwrap();
        assert_eq!(market.ask("buy", "n.1").unwrap(), "offered n.1.1.p ann 5 bob");
    }
    let folder = Folder::new("legacy");
    let mut market = folder.market(
        "product p by bob gives a cost=5\nneed n by ann wants a\nneed n.1 by ann wants a",
        &format!("{DEALS}offer n.1.p ann 5 bob\n"),
    );
    let path = folder.0.join("market.deals");
    let before = std::fs::read(&path).unwrap();
    for tool in ["quote", "buy"] {
        for name in ["n", "n.1"] {
            assert!(market.ask(tool, name).unwrap_err().contains("ambiguous legacy"));
        }
    }
    for tool in ["next", "poll", "wait"] {
        let arg = if tool == "wait" { "ann 0" } else { "ann" };
        assert!(!market.ask(tool, arg).unwrap().contains("buy n.1 "));
    }
    assert_eq!(before, std::fs::read(path).unwrap());
}

#[test]
fn successful_error_text_does_not_block_wait() {
    for text in ["error: ok", "error:ok", "ERROR: ok", "error: ok\ntext", "normal"] {
        let folder = Folder::new("wait-result");
        let mut market = folder.market("", "deposit ann 100");
        let calls = format!(
            "want msg ann 10 has ok\nthen give msg bob {text:?}\nread msg\nthen balance bob\nbalance bob\nwait bob 0"
        );
        let replies = market.ask("batch", &calls).unwrap();
        if text == "normal" {
            assert!(replies.contains("not_waited"), "{replies}");
        } else {
            assert_eq!(replies.matches(r#""paid_to":"bob""#).count(), 1, "{replies}");
            assert!(replies.ends_with("\n[]"), "{replies}");
            assert_eq!(market.ledger().purse(&Place::Person("bob".into())).sum(), 9);
        }
    }
}

#[test]
fn snapshot_comments_preserve_every_cursor() {
    for n in [49, 50, 51, 100, 101, 301] {
        for mixed in [false, true] {
            let folder = Folder::new("cursors");
            let mut events = "deposit 한글 10000\n".to_string();
            for i in 0..n {
                let price = if mixed { 5 + i % 3 } else { 5 };
                events += &format!("offer o{i:03} 한글 {price} bob\n");
            }
            let mut market = folder.market("", &events);
            let ledger = market.ledger();
            for first in ["balance 한글", "offers"] {
                let mut cursor = first.to_string();
                let mut seen = BTreeSet::new();
                loop {
                    let mut output = vec![];
                    let input = format!("# skip\r\n\r\n{cursor}\n{cursor} # next\r\n");
                    crate::stream(ledger, None, input.as_bytes(), &mut output).unwrap();
                    let lines = std::str::from_utf8(&output).unwrap().lines().collect::<Vec<_>>();
                    assert_eq!(lines.len(), 2);
                    assert_eq!(lines[0], lines[1]);
                    let answer: lines::Value = lines[0].parse().unwrap();
                    let mut rows = answer.get("held").unwrap_or(&answer).as_array().unwrap().clone();
                    let more = rows.pop_if(|last| last.get("more").is_some());
                    for row in rows {
                        assert!(seen.insert(row["claim"].as_str().unwrap().to_string()));
                    }
                    let Some(next) = more else { break };
                    cursor = next["more"].as_str().unwrap().into();
                }
                assert_eq!(seen, (0..n).map(|i| format!("o{i:03}")).collect());
            }
            assert_eq!(std::fs::read_to_string(folder.0.join("market.deals")).unwrap(), format!("{events}\n"));
        }
    }
}
