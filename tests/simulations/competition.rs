// #24: what is lost when suppliers misjudge who else delivers. Three suppliers, four open orders, at most two
// per supplier. Costs, success chances and durations are a model (not the first-price auction of the paper);
// `draft_plan`, deliveries, refusals, payments and audit are the real ledger's. Test points only.
use super::*;

const SUPPLIERS: usize = 3;
const ORDERS: usize = 4;
const CAPACITY: usize = 2;
const DEADLINE: u64 = 10;
const SCALE: i64 = 100 * 100 * 100;

#[derive(Clone, Copy, Default)]
struct Offer {
    cost: u64,
    chance: u64, // percent
    takes: u64,
}

struct Market {
    reward: [u64; ORDERS],
    offers: [[Offer; ORDERS]; SUPPLIERS],
}

// Which suppliers work on which order: bit i of `at[k]`.
type Choice = [u8; ORDERS];

fn random(seed: u64) -> Market {
    let mut dice = dice(&[seed, 24]);
    let reward = [(); ORDERS].map(|_| 40 + dice.roll(61));
    let offers = [(); SUPPLIERS].map(|_| {
        [(); ORDERS].map(|_| Offer { cost: 10 + dice.roll(51), chance: 50 + dice.roll(51), takes: 1 + dice.roll(12) })
    });
    Market { reward, offers }
}

impl Market {
    fn chance(&self, i: usize, k: usize) -> u64 {
        let offer = self.offers[i][k];
        if offer.takes <= DEADLINE { offer.chance } else { 0 }
    }
    // Expected value of what is delivered less all that is spent on making it, in millionths.
    fn welfare(&self, choice: &Choice) -> i64 {
        (0..ORDERS)
            .map(|k| {
                let workers = (0..SUPPLIERS).filter(|i| choice[k] >> i & 1 == 1);
                let none: i64 = workers.clone().map(|i| 100 - self.chance(i, k) as i64).product::<i64>()
                    * 100i64.pow((SUPPLIERS - workers.clone().count()) as u32);
                let cost: u64 = workers.map(|i| self.offers[i][k].cost).sum();
                self.reward[k] as i64 * (SCALE - none) - cost as i64 * SCALE
            })
            .sum()
    }
    fn optimum(&self) -> (i64, Choice) {
        let mut best = (0, [0; ORDERS]);
        for code in 0..1u32 << (SUPPLIERS * ORDERS) {
            let choice: Choice = std::array::from_fn(|k| (code >> (k * SUPPLIERS)) as u8 & 7);
            if (0..SUPPLIERS).any(|i| choice.iter().filter(|&&c| c >> i & 1 == 1).count() > CAPACITY) {
                continue;
            }
            let welfare = self.welfare(&choice);
            if welfare > best.0 {
                best = (welfare, choice);
            }
        }
        best
    }
    // Expected profit of each order for a supplier who knows of the rivals in `seen`: a rival that is faster
    // (lower number on a tie) and would deliver when alone takes the order when it succeeds.
    fn hopes(&self, i: usize, seen: impl Fn(usize, usize) -> bool) -> [i64; ORDERS] {
        std::array::from_fn(|k| {
            let earned = (self.reward[k] - deals::fee(self.reward[k])) as i64;
            let mut win = self.chance(i, k) as i64 * 100 * 100;
            for j in (0..SUPPLIERS).filter(|&j| j != i && seen(j, k)) {
                let rival = self.offers[j][k];
                let is_first = (rival.takes, j) < (self.offers[i][k].takes, i);
                if is_first && self.chance(j, k) * earned as u64 > rival.cost * 100 {
                    win = win * (100 - self.chance(j, k) as i64) / 100;
                }
            }
            earned * win - self.offers[i][k].cost as i64 * SCALE
        })
    }
}

// The best two of a supplier's positive scores, the first order on a tie.
fn take(choice: &mut Choice, i: usize, scores: [i64; ORDERS]) {
    let mut ranked: Vec<usize> = (0..ORDERS).filter(|&k| scores[k] > 0).collect();
    ranked.sort_by_key(|&k| (-scores[k], k));
    for &k in ranked.iter().take(CAPACITY) {
        choice[k] |= 1 << i;
    }
}

// `missed` percent of rival offers are not observed.
fn informed(market: &Market, seed: u64, missed: u64) -> Choice {
    let mut choice = [0; ORDERS];
    for i in 0..SUPPLIERS {
        let seen = |j: usize, k: usize| dice(&[seed, 25, i as u64, j as u64, k as u64]).roll(100) >= missed;
        take(&mut choice, i, market.hopes(i, seen));
    }
    choice
}

struct Run {
    choice: Choice,
    report: Value,
}

// `rule` None is what a supplier can ask today: `draft_plan` margin of reward and cost, nothing of rivals.
fn run(name: &str, market: &Market, seed: u64, missed: Option<u64>) -> Run {
    let dir = Dir::new(&format!("competition-{name}-{seed}-{}", missed.unwrap_or(101)));
    let mut ledger = format!("deposit buyer {}\n", market.reward.iter().sum::<u64>());
    for i in 0..SUPPLIERS {
        ledger += &format!("deposit s{i} 1\n");
    }
    for (k, reward) in market.reward.iter().enumerate() {
        let (check, proof) = rules(&format!("starts j{k}"));
        ledger += &format!("{check}\noffer j{k} buyer {reward} {proof}\n");
    }
    dir.write(&ledger);
    let mut makers: Vec<Mcp> = (0..SUPPLIERS).map(|i| Mcp::open(&dir, Some(&format!("s{i}")))).collect();
    let choice = match missed {
        Some(missed) => informed(market, seed, missed),
        None => {
            let mut choice = [0; ORDERS];
            for (i, maker) in makers.iter_mut().enumerate() {
                let scores = std::array::from_fn(|k| {
                    let ask = json!({"who":format!("s{i}"),"ids":[format!("j{k}")],"text":format!("j{k}"),
                        "cost":market.offers[i][k].cost,"limit":1});
                    maker.call("draft_plan", ask).unwrap()["margin"].as_i64().unwrap()
                });
                take(&mut choice, i, scores);
            }
            choice
        }
    };
    let mut spent = [0; SUPPLIERS];
    let (mut duplicate_cost, mut undelivered, mut refused) = (0, 0, 0);
    for (k, chosen) in choice.iter().enumerate() {
        let mut workers: Vec<usize> = (0..SUPPLIERS).filter(|i| chosen >> i & 1 == 1).collect();
        for &i in &workers {
            spent[i] += market.offers[i][k].cost;
        }
        workers.sort_by_key(|&i| (market.offers[i][k].takes, i));
        // All but the costliest of the same order's runs is duplicated effort.
        let costs = workers.iter().map(|&i| market.offers[i][k].cost);
        duplicate_cost += costs.clone().sum::<u64>() - costs.max().unwrap_or(0);
        workers.retain(|&i| dice(&[seed, 26, i as u64, k as u64]).roll(100) < market.chance(i, k));
        undelivered += u64::from(workers.is_empty());
        for i in workers {
            let give = makers[i].call("give", json!({"id":format!("j{k}"),"text":format!("j{k}")}));
            refused += u64::from(give.is_err());
        }
    }
    let net: Vec<i64> = (0..SUPPLIERS).map(|i| dir.holds(&format!("s{i}")) as i64 - 1 - spent[i] as i64).collect();
    dir.audit();
    let (best, _) = market.optimum();
    let welfare = market.welfare(&choice);
    let efficiency = (best > 0).then(|| (welfare as f64 / best as f64 * 1000.0).round() / 1000.0);
    let report = json!({"undelivered":undelivered,"duplicate_cost":duplicate_cost,"refused":refused,"net":net,
        "welfare":welfare as f64 / SCALE as f64,"optimum":best as f64 / SCALE as f64,"efficiency":efficiency});
    Run { choice, report }
}

// Every supplier alike: reward, cost, chance and duration of each order.
fn alike(reward: u64, cost: u64) -> Market {
    Market { reward: [reward; ORDERS], offers: [[Offer { cost, chance: 100, takes: 5 }; ORDERS]; SUPPLIERS] }
}

// The first supplier is cheapest and fastest everywhere.
fn one_favoured() -> Market {
    let mut market = alike(100, 60);
    market.offers[0] = [Offer { cost: 10, chance: 100, takes: 1 }; ORDERS];
    market
}

#[test]
fn ties_refusals_and_one_favoured_supplier_replay_with_points_conserved() {
    let tie = run("tie", &alike(100, 20), 1, None);
    // Every supplier takes the first two orders, so two go undelivered and four runs are wasted.
    assert_eq!(tie.choice, [7, 7, 0, 0]);
    assert_eq!((tie.report["undelivered"].as_u64(), tie.report["duplicate_cost"].as_u64()), (Some(2), Some(80)));
    assert_eq!(tie.report["refused"], 4);
    assert_eq!(tie.report["net"], json!([150, -40, -40]));
    assert_eq!(run("tie", &alike(100, 20), 1, None).report, tie.report);
    let none = run("none", &alike(10, 50), 1, None);
    assert_eq!((none.choice, &none.report["efficiency"]), ([0; 4], &Value::Null));
    assert_eq!(none.report["undelivered"], 4);
    let favoured = run("one", &one_favoured(), 1, Some(0));
    // The others see the favoured one everywhere and stay away, also from the orders it cannot take.
    assert_eq!(favoured.choice, [1, 1, 0, 0]);
    assert_eq!(favoured.report["net"], json!([170, 0, 0]));
}

#[test]
fn the_optimum_is_never_below_a_choice() {
    for seed in 0..4 {
        let market = random(seed);
        let (best, choice) = market.optimum();
        assert_eq!(market.welfare(&choice), best);
        for missed in [0, 50, 100] {
            assert!(market.welfare(&informed(&market, seed, missed)) <= best);
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn the_loss_of_delivery_choice_under_missing_observations() {
    answered("competition.model", "synthetic costs, chances, durations; not the paper's auction; no cash");
    for (name, market) in [("tie", alike(100, 20)), ("all_refuse", alike(10, 50)), ("one_favoured", one_favoured())] {
        for missed in [None, Some(0), Some(100)] {
            let kind = missed.map_or("current".into(), |m| format!("missed{m}"));
            answered(&format!("competition.{name}.{kind}"), run(name, &market, 1, missed).report);
        }
    }
    for missed in [None, Some(0), Some(50), Some(100)] {
        let kind = missed.map_or("current".into(), |m| format!("missed{m}"));
        let all: Vec<Value> = (1..=20).map(|seed| run("random", &random(seed), seed, missed).report).collect();
        let sum = |field: &str| all.iter().map(|r| r[field].as_u64().unwrap()).sum::<u64>();
        let ratios: Vec<u64> =
            all.iter().filter_map(|r| r["efficiency"].as_f64()).map(|e| (1000.0 * e.max(0.0)) as u64).collect();
        let negative = all.iter().filter(|r| r["efficiency"].as_f64().is_some_and(|e| e < 0.0)).count();
        let net: [i64; SUPPLIERS] = std::array::from_fn(|i| all.iter().map(|r| r["net"][i].as_i64().unwrap()).sum());
        let total = |field: &str| all.iter().map(|r| r[field].as_f64().unwrap()).sum::<f64>();
        let key = format!("competition.random20.{kind}");
        measured(&format!("{key}.undelivered"), sum("undelivered"), "orders");
        measured(&format!("{key}.duplicate_cost"), sum("duplicate_cost"), "points");
        answered(&format!("{key}.net_per_supplier"), format!("{net:?}"));
        answered(&format!("{key}.efficiency_of_total"), format!("{:.3}", total("welfare") / total("optimum")));
        answered(&format!("{key}.efficiency_median_floor0"), percentile(&ratios, 50) as f64 / 1000.0);
        answered(&format!("{key}.below_zero_of_20"), negative);
    }
}
