// #16: three teams order one regression suite of a public SDK, take it up in their own CI, and order it again
// for the next version. The teams are mock operators; outside teams are a table of their own, empty until seen.
// Three separate orders: that none is paid unless all three join is not guaranteed here (#10).
use super::*;
use crate::sdk::{self, Server, suite, v2_3, v2_4};

const TEAMS: [&str; 3] = ["team1", "team2", "team3"];
const REVIEWER: &str = "reviewer";
const REWARD: u64 = 20;
const INPUTS: [&str; 5] = ["[]", r#"{"a":1}"#, r#"["x","y"]"#, r#"{"한":1}"#, r#""x""#];
// Milli-units of the same cost model as tests/simulations/cost.rs (#8): make a suite, run it once in a CI.
const PRODUCE: u64 = 100_000;
const APPLY: u64 = 100;

struct Release {
    name: &'static str,
    right: Server,
    /// What the SDK did before or after: a suite that can't tell is no regression suite.
    regression: Server,
}
const RELEASES: [Release; 2] = [
    Release { name: "v2.3.0", right: v2_3, regression: v2_4 },
    Release { name: "v2.4.0", right: v2_4, regression: v2_3 },
];

/// The common terms: the version and every input. The expected output isn't in them, only a CI run tells.
fn rules(release: &Release) -> String {
    let inputs: String = INPUTS.iter().map(|input| format!("; has case {input} =>")).collect();
    format!("starts suite {}{inputs}", release.name)
}

/// One CI run of a delivered text by one operator. Only a run that tells right from wrong is adoption, once
/// for an operator and version: a copied file, a payment or a second run adds nothing.
fn ci(adopted: &mut BTreeSet<(String, &'static str)>, operator: &str, release: &Release, text: &str) -> bool {
    let is_right = sdk::passes(text, release.right) && !sdk::passes(text, release.regression);
    if is_right {
        adopted.insert((operator.into(), release.name));
    }
    is_right
}

struct Pilot {
    market: Market,
    adopted: BTreeSet<(String, &'static str)>,
    /// By the reviewer, who orders nothing and so adopts nothing.
    reproduced: BTreeSet<(String, &'static str)>,
    calls: usize,
}

impl Pilot {
    fn new(name: &str) -> Self {
        let deposits: String = TEAMS.iter().map(|team| format!("deposit {team} 100\n")).collect();
        let market = Market::new(&format!("pilot-{name}"), &deposits);
        Self { market, adopted: BTreeSet::new(), reproduced: BTreeSet::new(), calls: 0 }
    }

    fn ask(&mut self, who: Option<&str>, name: &str, args: Value) -> Value {
        self.calls += 1;
        let options = who.map_or(vec![], |who| vec!["--as", who]);
        Agent::new(&self.market.0, &options).ok(name, args)
    }

    /// Demand, common terms, preview, delivery, CI of each team and of the reviewer, and the ledger, in one go.
    fn order(&mut self, release: &Release, teams: &[&str], text: &str) -> usize {
        let id = |team: &str| format!("{team}-{}", release.name);
        let ids: Vec<String> = teams.iter().map(|team| id(team)).collect();
        for team in teams {
            let need = format!("Catch changes of tool text in python-sdk {}", release.name);
            self.ask(Some(team), "complain", json!({"id":format!("need-{}", id(team)),"text":need}));
            self.ask(Some(team), "want", json!({"id":id(team),"reward":REWARD,"rules":rules(release)}));
        }
        let demand = self.ask(None, "demand", json!({"who":"maker","cost":20,"include_ids":true}));
        let group = &demand["items"][0];
        assert_eq!((&group["payers"], &group["rules"]), (&json!(teams.len()), &json!(rules(release))), "{demand}");
        assert_eq!(ids_of(&group["open_ids"]), ids.iter().cloned().collect());
        let previews = self.ask(None, "previews", json!({"who":"maker","ids":ids,"text":text}));
        assert!(previews["items"].as_array().unwrap().iter().all(|row| row["matches"] == true), "{previews}");
        let floor = teams.len() as u64 * (REWARD - deals::fee(REWARD));
        let give = json!({"ids":ids,"text":text,"reuse":true,"min_total_earned":floor});
        assert_eq!(self.ask(Some("maker"), "give_many", give)["earned"], floor);
        let mut runs = 0;
        for who in teams.iter().chain([&REVIEWER]) {
            let read = self.ask(None, "read", json!({"id":ids[runs % ids.len()]}));
            let kept = if *who == REVIEWER { &mut self.reproduced } else { &mut self.adopted };
            ci(kept, who, release, read["value"].as_str().unwrap());
            runs += 1;
        }
        let paid = self.ask(None, "earnings", json!({"who":"maker","ids":ids,"cost":0}));
        assert_eq!((&paid["earned"], ids_of(&paid["ids_by_status"]["paid"]).len()), (&json!(floor), ids.len()));
        assert_eq!(self.ask(None, "audit", json!({}))["adds_up"], true);
        runs
    }

    fn adopters(&self, version: &str) -> usize {
        self.adopted.iter().filter(|(_, name)| *name == version).count()
    }
}

fn right(release: &Release) -> String {
    suite(release.name, &INPUTS, release.right)
}

/// The hypothesis: three operators take it up and two order again. Undecided without a new release or three teams.
fn reordered(release: Option<&str>, teams: usize, again: usize) -> &'static str {
    match (release, teams) {
        (None, _) => "on hold: no new release",
        (_, ..3) => "sample too small",
        _ if again >= 2 => "holds",
        _ => "fails",
    }
}

/// Costs of one adoption and adoptions, shared through a repository and ordered here: 30 % less or 2 more.
fn worth_more(shared: (u64, usize), ordered: (u64, usize)) -> &'static str {
    match (shared, ordered) {
        ((_, 0), _) | (_, (_, 0)) => "sample too small",
        ((a, _), (b, _)) if b * 100 <= a * 70 => "expand",
        ((a, m), (b, n)) if b * n as u64 <= a * m as u64 && n >= m + 2 => "expand",
        _ => "below the line",
    }
}

fn pilot(name: &str) -> (Pilot, usize) {
    let mut pilot = Pilot::new(name);
    let mut runs = pilot.order(&RELEASES[0], &TEAMS, &right(&RELEASES[0]));
    // The third team stays on the old version.
    runs += pilot.order(&RELEASES[1], &TEAMS[..2], &right(&RELEASES[1]));
    (pilot, runs)
}

#[test]
fn three_teams_take_up_a_suite_and_two_order_it_again_for_the_next_release() {
    let (pilot, _) = pilot("whole");
    assert_eq!((pilot.adopters("v2.3.0"), pilot.adopters("v2.4.0"), pilot.reproduced.len()), (3, 2, 2));
    let ledger = file(&pilot.market);
    assert_eq!((events(&ledger, "prove"), events(&ledger, "reuse")), (2, 3), "one body for each release");
    // The old suite doesn't do for the new release, so the second order buys something.
    let (old, new) = (right(&RELEASES[0]), right(&RELEASES[1]));
    assert!(sdk::passes(&old, v2_3) && !sdk::passes(&old, v2_4));
    assert!(sdk::passes(&new, v2_4) && !sdk::passes(&new, v2_3));
}

#[test]
fn paying_or_copying_a_suite_is_no_adoption() {
    let release = &RELEASES[1];
    // It keeps the rules and is paid, and expects what the old release did.
    let useless = suite(release.name, &INPUTS, v2_3);
    let mut pilot = Pilot::new("useless");
    pilot.order(release, &TEAMS, &useless);
    assert_eq!((pilot.adopters(release.name), pilot.reproduced.len()), (0, 0));
    // A suite that passes everywhere can't tell the regression.
    let blind = suite(release.name, &[r#"["x","y"]"#], v2_4);
    assert!(!ci(&mut pilot.adopted, "team1", release, &blind));
    for _ in 0..3 {
        assert!(ci(&mut pilot.adopted, "team1", release, &right(release)));
    }
    assert_eq!(pilot.adopters(release.name), 1);
}

#[test]
fn missing_releases_small_samples_and_missed_lines_are_told_as_such() {
    for (release, teams, again, said) in [
        (None, 3, 3, "on hold: no new release"),
        (Some("v2.4.0"), 0, 0, "sample too small"),
        (Some("v2.4.0"), 3, 1, "fails"),
        (Some("v2.4.0"), 3, 2, "holds"),
    ] {
        assert_eq!(reordered(release, teams, again), said);
    }
    for (shared, ordered, said) in [
        ((100, 3), (70, 3), "expand"),
        ((100, 3), (71, 3), "below the line"),
        ((100, 3), (60, 5), "expand"),
        ((100, 6), (75, 8), "expand"),
        ((100, 6), (75, 7), "below the line"),
        ((100, 6), (76, 8), "below the line"),
        ((100, 0), (1, 9), "sample too small"),
        ((100, 3), (100, 0), "sample too small"),
    ] {
        assert_eq!(worth_more(shared, ordered), said, "{shared:?} {ordered:?}");
    }
}

#[test]
#[ignore = "a measurement"]
fn a_suite_ordered_together() {
    let (pilot, runs) = pilot("measured");
    answered("reorder.command", "cargo test --locked --test contributions reorder");
    answered("reorder.guarantee", "separate orders, no common threshold (#10), test points only");
    let (first, again) = (pilot.adopters("v2.3.0"), pilot.adopters("v2.4.0"));
    for team in TEAMS {
        let has = |version| pilot.adopted.contains(&(team.to_string(), version));
        answered(
            &format!("reorder.mock.{team}"),
            json!({"operator":"mock","adopted":has("v2.3.0"),"ordered_again":has("v2.4.0"),
                "left_because":(!has("v2.4.0")).then_some("stays on v2.3.0")}),
        );
    }
    answered("reorder.mock.hypothesis", reordered(Some("v2.4.0"), first, again));
    answered(
        "reorder.outside",
        json!({"operator":"outside","asked":0,"teams":[],"adopted":null,"ordered_again":null,"left_because":null,
            "first_responder":null,"would_sponsor":null}),
    );
    answered("reorder.outside.hypothesis", reordered(Some("v2.4.0"), 0, 0));
    // Both ways make each suite once and run it in each CI; the order adds calls and moves points.
    let adoptions = first + again;
    let cost = (RELEASES.len() as u64 * PRODUCE + adoptions as u64 * APPLY) / adoptions as u64;
    answered(
        "reorder.model.per_adoption",
        format!("{cost} milli-units, shared or ordered: assumed as in #8, not seen"),
    );
    measured("reorder.ordered.calls", pilot.calls, "calls/pilot");
    measured("reorder.ordered.fees", pilot.market.ledger().fees.sum(), "points/pilot");
    measured("reorder.ci_runs", runs, "runs/pilot");
    answered("reorder.mock.against_sharing", worth_more((cost, adoptions), (cost, adoptions)));
    answered("reorder.outside.against_sharing", worth_more((0, 0), (0, 0)));
    answered("reorder.cause", "the suite is made once either way, so an order pays its maker and saves nothing");
    answered("reorder.smaller_plan", "order only a suite that nobody shares, with the first outside team");
}
