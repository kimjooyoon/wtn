// #18: rewards for contributions, decided by running what was handed in against one right version and fixed
// wrong ones, and paid from a capped budget on a signed ledger. Reports and reviews only ever hold a payment.
use super::*;
use crate::sdk::{self, Server, suite, v2_3, v2_4};
use agent::{check, proof};
use deals::{Ledger, Place};
use lines::Store;
use needs::Document;
use std::collections::BTreeMap;

const BUDGET: u64 = 1500;
const REVIEWERS: [&str; 2] = ["rita", "raj"];
/// Accounts of the same operator. Declared before the start; keys alone don't prove independence.
const OPERATORS: [(&str, &str); 2] = [("ann2", "ann"), ("buyer2", "scout")];
const ONE: &str = r#"{"a":1}"#;
const TWO: &str = r#"["x","y"]"#;
const KOREAN: &str = r#"{"한":1}"#;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Policy {
    /// The first suite that catches a defect gets the whole reward for it.
    NewDefect,
    /// Every suite that catches anything gets the same.
    EachCheck,
    /// All who catch a defect share its reward.
    Shared,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Find,
    Verify,
    Repro,
    Counter,
    Make(Server),
    Optimize,
}

impl Kind {
    fn reward(self) -> u64 {
        match self {
            Kind::Find | Kind::Repro => 40,
            Kind::Verify => 100,
            Kind::Counter => 80,
            Kind::Make(_) => 200,
            Kind::Optimize => 60,
        }
    }
}
const REVIEW: u64 = 20;

#[derive(Clone, Debug)]
struct Item {
    id: String,
    by: &'static str,
    kind: Kind,
    body: String,
}

fn item(id: &str, by: &'static str, kind: Kind, body: String) -> Item {
    Item { id: id.into(), by, kind, body }
}

/// Everything that decides a payment, fixed before the first item.
fn terms(policy: Policy) -> String {
    let rewards = [Kind::Find, Kind::Verify, Kind::Repro, Kind::Counter, Kind::Make(v2_4), Kind::Optimize];
    let rewards = rewards.map(Kind::reward);
    deals::hash(format!("{policy:?} {BUDGET} {REVIEW} {rewards:?} {REVIEWERS:?} {OPERATORS:?}").as_bytes()).to_string()
}

fn operator(who: &str) -> &str {
    OPERATORS.iter().find(|(account, _)| *account == who).map_or(who, |(_, operator)| *operator)
}

#[derive(Default, Debug)]
struct Outcome {
    pays: Vec<(String, String, u64)>,
    held: BTreeMap<String, String>,
    declined: BTreeSet<String>,
    found: BTreeSet<&'static str>,
    runs: usize,
}

struct Round {
    market: Market,
    policy: Policy,
}

impl Round {
    fn start(name: &str, policy: Policy, items: &[Item]) -> Self {
        let round = Self { market: Market::new(&format!("reward-{name}"), ""), policy };
        round.funds("pool").key("pool").unwrap();
        round.said("pool").key("pool").unwrap();
        let people: BTreeSet<&str> =
            items.iter().map(|i| i.by).chain(REVIEWERS).chain(["buyer", "maker", "ann2", "buyer2"]).collect();
        for who in people {
            let (key, _) = round.said(who).key(who).unwrap();
            round.funds("pool").add(&key).unwrap();
            round.said("pool").add(&key).unwrap();
        }
        let start = format!("deposit pool {BUDGET}\ndeposit buyer 100\ndeposit buyer2 100\n{}", check("starts suite"));
        round.funds("pool").add(&start).unwrap();
        round.said("pool").add(&format!("goal round by pool \"{}\"", terms(policy))).unwrap();
        for item in items {
            let hash = deals::hash(item.body.as_bytes());
            let said = format!("product {} by {} about round gives result \"{hash}\"", item.id, item.by);
            round.said(item.by).add(&said).unwrap();
        }
        round
    }

    fn funds(&self, who: &str) -> Store<Ledger> {
        let file = self.market.0.join("market.deals");
        Store::with_fixture_keys(file.to_str().unwrap(), self.market.0.join("keys").join(who))
    }

    fn said(&self, who: &str) -> Store<Document> {
        let file = self.market.0.join("market.needs");
        Store::with_fixture_keys(file.to_str().unwrap(), self.market.0.join("keys").join(who))
    }

    fn review(&self, item: &Item, n: usize, who: &str, verdict: &str) {
        let hash = deals::hash(item.body.as_bytes());
        let said =
            format!("evidence rev-{}-{n} by {who} about {} level=executed \"{verdict} {hash}\"", item.id, item.id);
        self.said(who).add(&said).unwrap();
    }

    /// Both reviewers say of every item what running it says.
    fn review_all(&self, items: &[Item]) {
        for item in items {
            let verdict = if is_right(items, item) { "accept" } else { "decline" };
            (1..).zip(REVIEWERS).for_each(|(n, who)| self.review(item, n, who, verdict));
        }
    }

    /// An order for a found demand, paid on the real ledger.
    fn adopt(&self, id: &str, buyer: &str) {
        self.funds(buyer).add(&format!("offer adopt-{id} {buyer} 20 maker {}", proof("starts suite"))).unwrap();
        self.funds("maker").add(&format!("prove adopt-{id} maker {}", lines::to_hex(b"suite v2.4.0"))).unwrap();
    }

    fn reviews(&self, said: &Document, item: &Item, right: bool) -> Result<(), String> {
        let mut operators = BTreeSet::from([operator(item.by).to_string()]);
        for n in 1..=2 {
            let name = format!("rev-{}-{n}", item.id);
            let hash = deals::hash(item.body.as_bytes());
            let read = said.get(&name, |s, _| (s.by.to_string(), s.level >= 4 && !s.retracted, s.text.to_string()));
            let (by, is_valid, text) = read.ok_or("a review is missing")?;
            let verdict = text.strip_suffix(hash.as_str()).map(str::trim).filter(|_| is_valid);
            if !operators.insert(operator(&by).into()) {
                return Err("reviewed by its own operator".into());
            }
            if by != REVIEWERS[n - 1] {
                return Err("not a chosen reviewer".into());
            }
            match verdict {
                Some("accept") if right => {}
                Some("decline") if !right => {}
                Some("accept" | "decline") => return Err("a review and the replay disagree".into()),
                _ => return Err("a review has no evidence".into()),
            }
        }
        Ok(())
    }

    /// What the items bring under the fixed terms: the same for the same statements, however often it is asked.
    fn decide(&self, items: &[Item]) -> Result<Outcome, String> {
        let (mut said, mut funds) = (self.said("pool"), self.funds("pool"));
        let (said, ledger) = (said.read()?, funds.read()?);
        if said.get("round", |s, _| s.text == terms(self.policy)) != Some(true) {
            return Err("the terms changed after the start".into());
        }
        let mut out = Outcome::default();
        let mut finders = BTreeMap::<&str, &str>::new();
        let mut inputs = BTreeSet::new();
        for item in items {
            let hash = deals::hash(item.body.as_bytes());
            if said.get(&item.id, |s, _| s.by == item.by && s.text == hash.as_str()) != Some(true) {
                return Err(format!("{} isn't what {} signed", item.id, item.by));
            }
            let right = is_right(items, item);
            let (_, caught) = sdk::verdicts(&item.body);
            out.runs += sdk::cases(&item.body).len() * (1 + sdk::DEFECTS.len());
            let new: Vec<_> = caught.iter().copied().filter(|d| !out.found.contains(d)).collect();
            let brings_input = sdk::cases(&item.body).iter().any(|(input, _)| !inputs.contains(&input.to_string()));
            let reward = item.kind.reward();
            let mut pays: Vec<(String, u64)> = match item.kind {
                Kind::Find => {
                    let order = ledger.find(&format!("adopt-{}", item.id));
                    let adopted = order.is_some_and(|c| {
                        c.phase == deals::Phase::Paid
                            && ![item.by, "pool", &*c.by].iter().any(|who| operator(who) == operator(&c.payer))
                    });
                    if !adopted {
                        out.held.insert(item.id.clone(), "no independent buyer adopted it".into());
                        continue;
                    }
                    vec![(format!("found-{}", item.id), reward)]
                }
                Kind::Verify if !right => vec![],
                Kind::Verify => match self.policy {
                    Policy::NewDefect => new.iter().map(|defect| (format!("defect-{defect}"), reward)).collect(),
                    Policy::EachCheck if caught.is_empty() => vec![],
                    Policy::EachCheck => vec![(format!("check-{}", item.id), reward)],
                    Policy::Shared => {
                        let share = |defect: &&str| {
                            let all = items.iter().filter(|i| {
                                matches!(i.kind, Kind::Verify)
                                    && is_right(items, i)
                                    && sdk::verdicts(&i.body).1.contains(defect)
                            });
                            reward / all.map(|i| operator(i.by)).collect::<BTreeSet<_>>().len() as u64
                        };
                        let id = |defect: &&str| format!("defect-{defect}-{}", operator(item.by));
                        caught.iter().map(|defect| (id(defect), share(defect))).collect()
                    }
                },
                // Another finder, another input, and a defect that somebody else has shown before.
                Kind::Repro if right && brings_input => caught
                    .iter()
                    .filter(|d| finders.get(**d).is_some_and(|first| operator(first) != operator(item.by)))
                    .map(|defect| (format!("repro-{defect}"), reward))
                    .collect(),
                Kind::Counter if right => vec![(format!("counter-{}", hash_of_inputs(&item.body)), reward)],
                Kind::Make(_) if right => vec![("made".into(), reward)],
                Kind::Optimize if right => vec![("optimized".into(), reward)],
                _ => vec![],
            };
            pays.retain(|(id, _)| !out.pays.iter().any(|(paid, ..)| paid == id));
            let is_empty = pays.is_empty();
            if is_empty {
                out.declined.insert(item.id.clone());
            }
            let is_reviewed = !matches!(item.kind, Kind::Find);
            if is_reviewed {
                // What repeats known results is told by running it, and costs no review.
                if is_empty && right {
                    continue;
                }
                if let Err(why) = self.reviews(said, item, right) {
                    out.declined.remove(&item.id);
                    out.held.insert(item.id.clone(), why);
                    continue;
                }
            }
            let mut pays: Vec<_> = pays.into_iter().map(|(id, n)| (id, item.by.to_string(), n)).collect();
            if is_reviewed {
                pays.extend(
                    (1..).zip(REVIEWERS).map(|(n, who)| (format!("review-{}-{n}", item.id), who.into(), REVIEW)),
                );
            }
            let sum = |pays: &[(String, String, u64)]| pays.iter().map(|pay| pay.2).sum::<u64>();
            if sum(&out.pays) + sum(&pays) > BUDGET {
                out.held.insert(item.id.clone(), "the budget is spent".into());
                continue;
            }
            out.pays.extend(pays);
            if right && !is_empty && is_reviewed {
                inputs.extend(sdk::cases(&item.body).iter().map(|(input, _)| input.to_string()));
                new.iter().for_each(|defect| _ = finders.insert(defect, item.by));
                out.found.extend(new);
            }
        }
        Ok(out)
    }

    /// Pays what isn't paid yet, all or none. The receipt names say what a payment is for, so none is made twice.
    fn settle(&self, items: &[Item]) -> Result<usize, String> {
        let out = self.decide(items)?;
        let mut funds = self.funds("pool");
        let ledger = funds.read()?;
        let open: Vec<_> = out.pays.iter().filter(|(id, ..)| !ledger.has(id)).collect();
        let lines: String = open.iter().map(|(id, who, n)| format!("pay pool {who} {n} {id}\n")).collect();
        if !open.is_empty() {
            funds.add(&lines)?;
        }
        Ok(open.len())
    }

    fn has(&self, who: &str) -> u64 {
        self.funds("pool").read().unwrap().purse(&Place::Person(who.into())).sum()
    }

    fn fees(&self) -> u64 {
        self.funds("pool").read().unwrap().fees.sum()
    }
}

fn hash_of_inputs(body: &str) -> String {
    let inputs: BTreeSet<String> = sdk::cases(body).iter().map(|(input, _)| input.to_string()).collect();
    deals::hash(format!("{inputs:?}").as_bytes())[..16].to_string()
}

/// The verdict of running an item: nothing that it or a reviewer says goes into it.
fn is_right(items: &[Item], item: &Item) -> bool {
    let (passes_right, caught) = sdk::verdicts(&item.body);
    let suites = || {
        let is_suite = |i: &&Item| matches!(i.kind, Kind::Verify | Kind::Repro | Kind::Counter);
        items.iter().filter(is_suite).filter(|i| sdk::passes(&i.body, v2_4))
    };
    match item.kind {
        Kind::Find => true,
        Kind::Verify | Kind::Repro => passes_right,
        // It passes on the right version and fails on a version that was handed in.
        Kind::Counter => {
            passes_right
                && items.iter().any(|i| matches!(i.kind, Kind::Make(server) if !sdk::passes(&item.body, server)))
        }
        Kind::Make(server) => suites().all(|i| sdk::passes(&i.body, server)),
        // The same defects for fewer runs than the different inputs so far. Runs are counted, three times.
        Kind::Optimize => {
            let all: BTreeSet<_> = suites().flat_map(|i| sdk::verdicts(&i.body).1).collect();
            let inputs = suites().flat_map(|i| sdk::cases(&i.body)).map(|(input, _)| input.to_string());
            let before = inputs.collect::<BTreeSet<_>>().len();
            let costs = [(); 3].map(|()| sdk::cases(&item.body).iter().filter(|(i, out)| v2_4(i) == *out).count());
            passes_right
                && caught.into_iter().collect::<BTreeSet<_>>() == all
                && costs.iter().all(|cost| *cost < before)
        }
    }
}

fn wrong(name: &str) -> Server {
    sdk::DEFECTS.iter().find(|(defect, _)| *defect == name).unwrap().1
}

fn right_suite(inputs: &[&str]) -> String {
    suite("v2.4.0", inputs, v2_4)
}

/// One round of all kinds; the ten copies differ in remarks and order only.
fn everything() -> Vec<Item> {
    let mut all = vec![
        item("demand", "scout", Kind::Find, String::new()),
        item("first", "ann", Kind::Verify, right_suite(&["[]", ONE])),
    ];
    for i in 0..10 {
        let inputs = if i % 2 == 0 { [ONE, "[]"] } else { ["[]", ONE] };
        let body = right_suite(&inputs) + &format!("\nthis is check number {i}");
        all.push(item(&format!("copy{i}"), "dup", Kind::Verify, body));
    }
    all.extend([
        item("false-alarm", "eve", Kind::Verify, suite("v2.4.0", &["[]", ONE], v2_3)),
        item("second", "bob", Kind::Verify, right_suite(&[TWO])),
        item("again", "cat", Kind::Repro, right_suite(&[r#""x""#])),
        item("again2", "dup", Kind::Repro, right_suite(&[r#""y""#])),
        item("bad-patch", "mal", Kind::Make(wrong("escaped")), "escaped".into()),
        item("counter", "fin", Kind::Counter, right_suite(&[KOREAN])),
        item("patch", "maker", Kind::Make(v2_4), "v2.4.0".into()),
        item("smaller", "opt", Kind::Optimize, right_suite(&["[]", KOREAN, TWO])),
    ]);
    all
}

/// Pays a whole round and checks where every point of the budget is.
fn paid(name: &str, policy: Policy) -> (Round, Vec<Item>, Outcome, BTreeMap<String, u64>) {
    let items = everything();
    let round = Round::start(name, policy, &items);
    round.review_all(&items);
    round.adopt("demand", "buyer");
    let people: BTreeSet<&str> = items.iter().map(|item| item.by).chain(REVIEWERS).collect();
    let before: BTreeMap<&str, u64> = people.iter().map(|who| (*who, round.has(who))).collect();
    let fees = round.fees();
    round.settle(&items).unwrap();
    let out = round.decide(&items).unwrap();
    let net: BTreeMap<String, u64> = people.iter().map(|who| (who.to_string(), round.has(who) - before[who])).collect();
    assert_eq!(net.values().sum::<u64>() + (round.fees() - fees) + round.has("pool"), BUDGET, "{policy:?}");
    (round, items, out, net)
}

#[test]
fn ten_copies_and_a_false_alarm_earn_nothing_and_a_defect_is_paid_once() {
    let (round, _, out, net) = paid("copies", Policy::NewDefect);
    assert_eq!((net["dup"], net["eve"], net["mal"]), (0, 0, 0));
    assert!((0..10).all(|i| out.declined.contains(&format!("copy{i}"))) && out.declined.contains("false-alarm"));
    let after = |n: u64| n - deals::fee(n);
    assert_eq!((net["ann"], net["bob"], net["cat"]), (3 * after(100), after(100), after(40)));
    assert_eq!((net["fin"], net["maker"], net["opt"], net["scout"]), (after(80), after(200), after(60), after(40)));
    assert_eq!(out.found.len(), sdk::DEFECTS.len());
    assert!(out.held.is_empty(), "{:?}", out.held);
    let ledger = file(&round.market);
    for (name, _) in sdk::DEFECTS {
        assert!(ledger.matches(&format!(" defect-{name}")).count() <= 1);
    }
    assert_eq!(ledger.matches(" repro-joined").count(), 1);
}

#[test]
fn both_verdicts_pay_a_review_the_same_and_incomplete_ones_hold_the_payment() {
    let good = || item("good", "ann", Kind::Verify, right_suite(&[ONE]));
    let bad = || item("bad", "ann", Kind::Verify, suite("v2.4.0", &[ONE], v2_3));
    let fee_of = |item: Item| {
        let round = Round::start(&format!("fee-{}", item.id), Policy::NewDefect, std::slice::from_ref(&item));
        round.review_all(std::slice::from_ref(&item));
        round.settle(&[item]).unwrap();
        REVIEWERS.map(|who| round.has(who))
    };
    assert_eq!(fee_of(good()), [19, 19]);
    assert_eq!(fee_of(good()), fee_of(bad()));
    for (name, reviews, why) in [
        ("none", &[][..], "a review is missing"),
        ("one", &[("rita", "accept")], "a review is missing"),
        ("split", &[("rita", "accept"), ("raj", "decline")], "a review and the replay disagree"),
        ("both-wrong", &[("rita", "decline"), ("raj", "decline")], "a review and the replay disagree"),
        ("empty", &[("rita", "accept"), ("raj", "")], "a review has no evidence"),
        ("same", &[("rita", "accept"), ("rita", "accept")], "reviewed by its own operator"),
        ("self", &[("rita", "accept"), ("ann", "accept")], "reviewed by its own operator"),
        ("stranger", &[("rita", "accept"), ("buyer", "accept")], "not a chosen reviewer"),
        ("own-account", &[("rita", "accept"), ("ann2", "accept")], "reviewed by its own operator"),
    ] {
        let items = [good()];
        let round = Round::start(&format!("held-{name}"), Policy::NewDefect, &items);
        (1..).zip(reviews).for_each(|(n, (who, verdict))| round.review(&items[0], n, who, verdict));
        assert_eq!(round.settle(&items), Ok(0), "{name}");
        assert_eq!(round.decide(&items).unwrap().held["good"], why, "{name}");
        assert_eq!(round.has("pool"), BUDGET);
    }
}

#[test]
fn retries_restarts_and_a_cut_ledger_pay_nothing_twice() {
    let (round, items, _, net) = paid("retry", Policy::NewDefect);
    let whole = file(&round.market);
    // Every settle opens the files anew, as a restarted process does.
    for _ in 0..3 {
        assert_eq!(round.settle(&items), Ok(0));
    }
    assert_eq!(file(&round.market), whole);
    let first = whole.find("pay pool ").unwrap();
    let ends: Vec<usize> = whole[first..].match_indices('\n').map(|(at, _)| first + at + 1).collect();
    for end in [first, ends[0], ends[ends.len() / 2], ends[ends.len() - 1]] {
        fs::write(round.market.0.join("market.deals"), &whole[..end]).unwrap();
        round.settle(&items).unwrap();
        for (who, n) in &net {
            let adopted = if who == "maker" { 20 - deals::fee(20) } else { 0 };
            assert_eq!(round.has(who), n + adopted, "{who} after {end}");
        }
    }
}

#[test]
fn terms_authors_and_adoption_are_fixed_by_others_than_who_is_paid() {
    let items = [item("demand", "scout", Kind::Find, String::new())];
    let round = Round::start("terms", Policy::NewDefect, &items);
    assert_eq!(round.decide(&items).unwrap().held["demand"], "no independent buyer adopted it");
    // An order of the finder's own second account is no adoption.
    round.adopt("demand", "buyer2");
    assert_eq!(round.decide(&items).unwrap().held["demand"], "no independent buyer adopted it");
    let other = Round { market: Market::new("reward-other-terms", ""), policy: Policy::Shared };
    for name in ["market.deals", "market.needs"] {
        fs::copy(round.market.0.join(name), other.market.0.join(name)).unwrap();
    }
    assert_eq!(other.decide(&items).unwrap_err(), "the terms changed after the start");
    // Another key can't sign for an author or a reviewer.
    let forged = "evidence rev-demand-1 by rita about demand level=executed \"accept x\"";
    assert!(round.said("scout").add(forged).is_err());
    let stolen = [item("demand", "dup", Kind::Find, String::new())];
    assert_eq!(round.decide(&stolen).unwrap_err(), "demand isn't what dup signed");
}

#[test]
fn paying_each_check_spends_the_same_budget_on_fewer_defects() {
    let found = |policy| paid(&format!("policy-{policy:?}"), policy).2.found.len();
    assert_eq!(found(Policy::NewDefect), sdk::DEFECTS.len());
    assert!(found(Policy::EachCheck) < sdk::DEFECTS.len());
}

#[test]
#[ignore = "a measurement"]
fn contribution_policies() {
    for policy in [Policy::NewDefect, Policy::EachCheck, Policy::Shared] {
        let (round, _, out, mut net) = paid(&format!("measure-{policy:?}"), policy);
        let name = format!("rewards.{policy:?}");
        let fees: u64 = out.pays.iter().map(|pay| deals::fee(pay.2)).sum();
        answered(&format!("{name}.new_defects"), format!("{} of {}", out.found.len(), sdk::DEFECTS.len()));
        measured(&format!("{name}.verification"), out.runs, "case_runs/round");
        let reviews: u64 = REVIEWERS.iter().filter_map(|who| net.remove(*who)).sum();
        let all: u64 = net.values().sum();
        let largest = net.values().max().unwrap();
        measured(&format!("{name}.largest_share"), format!("{:.1}", 100.0 * *largest as f64 / all as f64), "%");
        let squares: f64 = net.values().map(|n| (*n as f64 / all as f64).powi(2)).sum();
        measured(&format!("{name}.concentration"), format!("{squares:.3}"), "hhi");
        answered(&format!("{name}.paid_to_copies"), net["dup"]);
        answered(&format!("{name}.net_reviews_fees_unspent"), format!("{all}+{reviews}+{fees}+{}", round.has("pool")));
        answered(&format!("{name}.held"), json!(out.held));
    }
}
