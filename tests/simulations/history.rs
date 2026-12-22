// #43: ranking open orders by reward, or by what past payments and cancels of each payer let one expect after
// the cost of a run. Replayed day by day on one ledger per policy: a choice reads only what has happened.
// Payers, rewards and cancels are a model; `draft_plan`, deliveries, refusals, cancels, fees are real.
use super::*;
use std::collections::BTreeMap;

const PICKS: usize = 3; // runs a day: the budget of both rankings
const RUN_COST: u64 = 15;
const ENOUGH: u64 = 5; // ended orders of a payer, and own runs of a seller, before history counts
const PAYERS: u64 = 5;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Rank {
    Reward,
    Expected,
}

struct Order {
    id: String,
    payer: u64,
    earned: u64,
    day: u64,
    cancel_on: Option<u64>,
}

#[derive(Clone, Copy)]
struct Case {
    rank: Rank,
    // Whether some payers cancel more, and offer more.
    uneven: bool,
    days: u64,
    seed: u64,
    // Orders placed from this day on meet other luck.
    change: u64,
}

#[derive(Default, PartialEq, Debug)]
struct Outcome {
    offered: u64,
    selected: u64,
    paid: u64,
    seller: i64,
    operator: u64,
    picks: Vec<Vec<String>>,
}

impl Outcome {
    fn success(&self) -> f64 {
        self.paid as f64 / self.selected.max(1) as f64
    }
    fn unfilled(&self) -> f64 {
        1.0 - self.paid as f64 / self.offered.max(1) as f64
    }
}

// Paid and ended orders by payer.
type Past = BTreeMap<u64, (u64, u64)>;

// Expected points after the cost, in hundredths. A payer with few ended orders is taken at its word.
fn expected(past: &Past, order: &Order) -> i64 {
    let (paid, ended) = past.get(&order.payer).copied().unwrap_or_default();
    let percent = if ended < ENOUGH { 100 } else { paid * 100 / ended };
    (order.earned * percent) as i64 - (RUN_COST * 100) as i64
}

fn pick<'a>(past: &Past, open: &[&'a Order]) -> Vec<&'a Order> {
    let mut ranked: Vec<&Order> = open.iter().copied().filter(|order| expected(past, order) > 0).collect();
    ranked.sort_by_key(|order| (-expected(past, order), order.id.clone()));
    ranked.truncate(PICKS);
    ranked
}

fn run(case: Case) -> Outcome {
    let Case { rank, uneven, days, seed, change } = case;
    let dir = Dir::new(&format!("history-{rank:?}-{uneven}-{days}-{seed}-{change}"));
    let (check, proof) = rules("starts done");
    let mut ledger = format!("{check}\ndeposit m 1\n");
    for p in 0..PAYERS {
        ledger += &format!("deposit p{p} 100000\n");
    }
    dir.write(&ledger);
    let mut maker = Mcp::open(&dir, Some("m"));
    let mut orders: Vec<Order> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut past = Past::new();
    let mut out = Outcome::default();
    for day in 0..days {
        let mut lines = Vec::new();
        for n in 0..5 {
            let luck = if day < change { seed } else { seed + 1000 };
            let mut dice = dice(&[luck, 43, day, n]);
            let payer = dice.roll(PAYERS);
            // In an uneven market payer 0 offers the most and cancels the most.
            let (more, percent) = match uneven {
                true => ((PAYERS - 1 - payer) * 15, [75, 55, 30, 10, 5][payer as usize]),
                false => (0, 35),
            };
            let reward = 20 + more + dice.roll(30);
            let cancel_on = (dice.roll(100) < percent).then(|| day + dice.roll(3));
            let id = format!("d{day}n{n}");
            lines.push(format!("offer {id} p{payer} {reward} {proof}"));
            open.push(orders.len());
            orders.push(Order { id, payer, earned: reward - deals::fee(reward), day, cancel_on });
        }
        dir.add(&lines.join("\n"));
        // The choice, before today's cancels.
        let visible: Vec<&Order> = open.iter().map(|&at| &orders[at]).collect();
        let chosen: Vec<String> = if rank == Rank::Expected && out.selected >= ENOUGH {
            pick(&past, &visible).iter().map(|order| order.id.clone()).collect()
        } else {
            let ids: Vec<&str> = visible.iter().map(|order| order.id.as_str()).collect();
            let ask = json!({"who":"m","text":"done","ids":ids,"cost":0,"limit":PICKS});
            let told = maker.call("draft_plan", ask).unwrap();
            told["ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_string()).collect()
        };
        let cancels: Vec<usize> =
            open.iter().copied().filter(|&at| orders[at].cancel_on.is_some_and(|on| on <= day)).collect();
        if !cancels.is_empty() {
            let lines: Vec<String> =
                cancels.iter().map(|&at| format!("cancel {} p{}", orders[at].id, orders[at].payer)).collect();
            dir.add(&lines.join("\n"));
        }
        for id in &chosen {
            out.selected += 1;
            out.paid += u64::from(maker.call("give", json!({"id":id,"text":"done"})).is_ok());
        }
        // What ended today, as the ledger tells it.
        let ids: Vec<&str> = open.iter().map(|&at| orders[at].id.as_str()).collect();
        let told = dir.ask(&format!("phases {}", ids.join(" ")));
        let codes: Vec<char> = told["codes"].as_str().unwrap().chars().collect();
        let mut still = Vec::new();
        for (&at, code) in open.iter().zip(codes) {
            let phase = &told["legend"][code.to_string()];
            if phase == "offered" {
                still.push(at);
            } else {
                let ended = past.entry(orders[at].payer).or_default();
                ended.0 += u64::from(phase == "paid");
                ended.1 += 1;
            }
        }
        debug_assert!(still.iter().all(|&at| orders[at].day <= day));
        open = still;
        out.picks.push(chosen);
    }
    out.offered = orders.len() as u64;
    out.seller = dir.holds("m") as i64 - 1 - (out.selected * RUN_COST) as i64;
    out.operator = dir.audit()["places"]["fees"].as_u64().unwrap();
    out
}

#[test]
fn a_choice_sees_no_later_day_and_new_sellers_and_payers_keep_the_reward_rank() {
    let case = Case { rank: Rank::Expected, uneven: true, days: 6, seed: 1, change: u64::MAX };
    let (all, changed) = (run(case), run(Case { change: 4, ..case }));
    assert_eq!(all.picks[..4], changed.picks[..4]);
    let plain = run(Case { rank: Rank::Reward, ..case });
    // The first days have no own runs to go by.
    assert_eq!(all.picks[..2], plain.picks[..2]);
    let order = |payer, earned| Order { id: format!("{payer}-{earned}"), payer, earned, day: 0, cancel_on: None };
    let past = Past::from([(0, (0, ENOUGH - 1)), (1, (1, ENOUGH))]);
    assert_eq!(expected(&past, &order(0, 40)), 2500);
    assert_eq!(expected(&past, &order(1, 40)), -700);
}

#[test]
#[ignore = "a measurement"]
fn the_effect_of_choosing_by_past_orders() {
    answered("history.model", "synthetic payers and cancels; real draft_plan rank, give, cancel, fees, audit");
    answered("history.cash_revenue", "null (no outside payment proof; test points)");
    for uneven in [true, false] {
        let market = if uneven { "uneven" } else { "even" };
        for rank in [Rank::Reward, Rank::Expected] {
            let all: Vec<Outcome> =
                (1..=5).map(|seed| run(Case { rank, uneven, days: 30, seed, change: u64::MAX })).collect();
            let sum = |of: fn(&Outcome) -> u64| all.iter().map(of).sum::<u64>();
            let key = format!("history.{market}.{rank:?}").to_lowercase();
            let (offered, selected, paid) = (sum(|o| o.offered), sum(|o| o.selected), sum(|o| o.paid));
            answered(&format!("{key}.offered_selected_paid"), format!("{offered}/{selected}/{paid}"));
            let success: Vec<String> = all.iter().map(|o| format!("{:.3}", o.success())).collect();
            answered(&format!("{key}.success_by_seed"), format!("{success:?}"));
            let unfilled: Vec<String> = all.iter().map(|o| format!("{:.3}", o.unfilled())).collect();
            answered(&format!("{key}.unfilled_by_seed"), format!("{unfilled:?}"));
            let seller: Vec<i64> = all.iter().map(|o| o.seller).collect();
            answered(&format!("{key}.seller_net_by_seed"), format!("{seller:?}"));
            answered(&format!("{key}.operator_points"), sum(|o| o.operator));
        }
    }
}
