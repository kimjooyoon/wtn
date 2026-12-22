// #55: how many quote options a set of reports needs. Offline: no order is changed and nothing is paid for a
// sale. The reports to sell are those a real ledger shows as paid to the seller; buyers are a model, with
// unit demand over options and no random delivery, so the paper's revenue guarantee does not apply.
use super::*;

const GRID: [u64; 6] = [10, 20, 40, 60, 80, 120];
const RUN_COST: u64 = 2; // per report handed over
const TRAIN: u64 = 60;
const EVAL: u64 = 300;

// An option: the reports it holds, as bits, and its price.
type Menu = Vec<(u16, u64)>;

#[derive(Clone)]
struct Buyer {
    worth: Vec<u64>, // of each set of reports
    budget: u64,
}

// With `same_source`, reports 2i and 2i+1 tell the same, and holding both is worth no more than one.
fn buyers(n: usize, same_source: bool, seed: u64, sample: u64, count: u64) -> Vec<Buyer> {
    (0..count)
        .map(|b| {
            let mut dice = dice(&[seed, 55, sample, b]);
            let mut values: Vec<u64> = (0..n).map(|_| dice.roll(41)).collect();
            if same_source {
                for i in (1..n).step_by(2) {
                    values[i] = values[i - 1];
                }
            }
            let group = if same_source { 2 } else { 1 };
            let worth = (0..1u16 << n)
                .map(|set| {
                    let held = |i: usize| if set >> i & 1 == 1 { values[i] } else { 0 };
                    (0..n).step_by(group).map(|i| (i..n.min(i + group)).map(held).max().unwrap_or(0)).sum()
                })
                .collect();
            Buyer { worth, budget: 20 + dice.roll(141) }
        })
        .collect()
}

// The most surplus within the budget; on a tie the lower price, then the smaller set. No surplus below zero.
fn choice(menu: &[(u16, u64)], buyer: &Buyer) -> Option<(u16, u64)> {
    let surplus = |(set, price): (u16, u64)| buyer.worth[set as usize].checked_sub(price);
    (menu.iter().copied())
        .filter(|&(set, price)| price <= buyer.budget && surplus((set, price)).is_some())
        .max_by_key(|&(set, price)| (surplus((set, price)), std::cmp::Reverse((price, set))))
}

fn gain((set, price): (u16, u64)) -> i64 {
    (price - deals::fee(price)) as i64 - (RUN_COST * u64::from(set.count_ones())) as i64
}

fn revenue(menu: &[(u16, u64)], buyers: &[Buyer]) -> i64 {
    buyers.iter().filter_map(|buyer| choice(menu, buyer)).map(gain).sum()
}

// Separate sales: a buyer takes any set at the sum of its prices.
fn singles(prices: &[u64]) -> Menu {
    let price = |set: u16| (0..prices.len()).filter(|i| set >> i & 1 == 1).map(|i| prices[i]).sum();
    (1..1u16 << prices.len()).map(|set| (set, price(set))).collect()
}

// Changes one price at a time while the training sample pays more.
fn climb(prices: &mut [u64], train: &[Buyer], menu: impl Fn(&[u64]) -> Menu) {
    let mut best = revenue(&menu(prices), train);
    for _ in 0..3 {
        let before = best;
        for at in 0..prices.len() {
            let mut kept = prices[at];
            for price in GRID {
                prices[at] = price;
                let now = revenue(&menu(prices), train);
                if now > best {
                    (best, kept) = (now, price);
                }
            }
            prices[at] = kept;
        }
        if best == before {
            break;
        }
    }
}

fn individual(n: usize, train: &[Buyer]) -> (Vec<u64>, Menu) {
    let even = GRID.into_iter().max_by_key(|&p| revenue(&singles(&vec![p; n]), train)).unwrap();
    let mut prices = vec![even; n];
    climb(&mut prices, train, singles);
    let menu = singles(&prices);
    (prices, menu)
}

fn at_most(m: usize, n: usize, train: &[Buyer]) -> Menu {
    let mut menu = Menu::new();
    // Grows to `m` options, then tries to replace each.
    for at in (0..m).chain(0..m) {
        let at = at.min(menu.len());
        let mut best = (revenue(&menu, train), None);
        let mut with = menu.clone();
        if at == with.len() {
            with.push((0, 0));
        }
        for set in 1..1u16 << n {
            for price in GRID {
                with[at] = (set, price);
                let now = revenue(&with, train);
                if now > best.0 {
                    best = (now, Some((set, price)));
                }
            }
        }
        if let Some(option) = best.1 {
            with[at] = option;
            menu = with;
        }
    }
    menu
}

// Every set has its own price: found by climbing from separate sales, so not proven to be the best.
fn every_set(n: usize, train: &[Buyer]) -> Menu {
    let (_, start) = individual(n, train);
    let snap = |price: u64| GRID.into_iter().min_by_key(|g| g.abs_diff(price)).unwrap();
    let mut prices: Vec<u64> = start.iter().map(|&(_, price)| snap(price)).collect();
    let menu = |prices: &[u64]| (1..1u16 << n).zip(prices.iter().copied()).collect();
    climb(&mut prices, train, menu);
    menu(&prices)
}

// Every menu on the grid, each set sold at one price or not at all. Only for up to three reports.
fn exhaustive(n: usize, train: &[Buyer]) -> Menu {
    assert!(n <= 3);
    let sets = (1usize << n) - 1;
    let base = GRID.len() as u64 + 1;
    let mut menu = Menu::with_capacity(sets);
    let mut best = (0, Menu::new());
    for mut code in 0..base.pow(sets as u32) {
        menu.clear();
        for set in 1..=sets as u16 {
            if let Some(&price) = GRID.get((code % base) as usize) {
                menu.push((set, price));
            }
            code /= base;
        }
        let now = revenue(&menu, train);
        if now > best.0 {
            best = (now, menu.clone());
        }
    }
    best.1
}

// The reports that the ledger shows as delivered and paid to the seller.
fn catalog(n: usize) -> usize {
    let dir = Dir::new(&format!("menus-{n}"));
    let (check, proof) = rules("starts report");
    let mut ledger = format!("{check}\ndeposit buyer 1000\n");
    for i in 0..=n {
        ledger += &format!("offer r{i} buyer 10 {proof}\n");
    }
    dir.write(&ledger);
    let mut seller = Mcp::open(&dir, Some("seller"));
    for i in 0..n {
        seller.call("give", json!({"id":format!("r{i}"),"text":format!("report {i}")})).unwrap();
    }
    assert!(seller.call("give", json!({"id":format!("r{n}"),"text":"draft"})).is_err());
    let ids: Vec<String> = (0..=n).map(|i| format!("r{i}")).collect();
    let told = dir.ask(&format!("phases {}", ids.join(" ")));
    dir.audit();
    let codes = told["codes"].as_str().unwrap().chars();
    codes.filter(|c| told["legend"][c.to_string()] == "paid").count()
}

fn bytes(menu: &[(u16, u64)]) -> usize {
    let options: Vec<Value> = menu
        .iter()
        .map(|&(set, price)| {
            let ids: Vec<String> = (0..16).filter(|i| set >> i & 1 == 1).map(|i| format!("r{i}")).collect();
            json!([ids, price])
        })
        .collect();
    json!(options).to_string().len()
}

struct Seen {
    net: i64,
    unfilled: u64,
    bytes: usize,
    p95_ns: u64,
}

fn evaluate(menu: &[(u16, u64)], shown: usize, eval: &[Buyer]) -> Seen {
    let (mut net, mut unfilled, mut took) = (0, 0, Vec::new());
    for buyer in eval {
        let started = std::time::Instant::now();
        let chosen = std::hint::black_box(choice(menu, buyer));
        took.push(started.elapsed().as_nanos() as u64);
        match chosen {
            Some(option) => net += gain(option),
            None => unfilled += 1,
        }
    }
    Seen { net, unfilled, bytes: shown, p95_ns: percentile(&took, 95) }
}

// The strategies, each priced on one sample and judged on another.
fn compare(n: usize, same_source: bool, seed: u64, full: bool) -> Vec<(&'static str, Menu, Seen)> {
    let train = buyers(n, same_source, seed, 0, TRAIN);
    let eval = buyers(n, same_source, seed, 1, EVAL);
    let (prices, apart) = individual(n, &train);
    let all = (1u16 << n) - 1;
    let bundle = GRID.into_iter().map(|p| vec![(all, p)]).max_by_key(|menu| revenue(menu, &train)).unwrap();
    // Separate sales are quoted as one price per report.
    let apart_bytes = bytes(&prices.iter().enumerate().map(|(i, &p)| (1 << i, p)).collect::<Menu>());
    let mut menus = vec![("individual", apart, apart_bytes)];
    for (name, menu) in [
        ("bundle", bundle),
        ("at_most_2", at_most(2, n, &train)),
        ("at_most_4", at_most(4, n, &train)),
        ("every_set", every_set(n, &train)),
    ] {
        let shown = bytes(&menu);
        menus.push((name, menu, shown));
    }
    if full {
        let menu = exhaustive(n, &train);
        let shown = bytes(&menu);
        menus.push(("exhaustive", menu, shown));
    }
    let judged = |(name, menu, shown): (&'static str, Menu, usize)| {
        let seen = evaluate(&menu, shown, &eval);
        (name, menu, seen)
    };
    menus.into_iter().map(judged).collect()
}

#[test]
fn only_paid_reports_are_sold_and_refusals_and_ties_are_fixed() {
    assert_eq!(catalog(3), 3);
    let buyer = Buyer { worth: vec![0, 30, 30, 50], budget: 40 };
    assert_eq!(choice(&[(1, 30), (2, 20), (3, 40)], &buyer), Some((2, 20)));
    assert_eq!(choice(&[(1, 10), (2, 10)], &buyer), Some((1, 10)));
    assert_eq!(choice(&[(3, 60), (1, 40)], &buyer), None);
    let doubled = buyers(2, true, 1, 0, 8);
    assert!(doubled.iter().all(|b| b.worth[3] == b.worth[1] && b.worth[1] == b.worth[2]));
    let apart = buyers(2, false, 1, 0, 8);
    assert!(apart.iter().all(|b| b.worth[3] == b.worth[1] + b.worth[2]));
    assert_ne!(buyers(2, false, 1, 0, 8)[0].worth, buyers(2, false, 1, 1, 8)[0].worth);
}

#[test]
fn the_full_search_is_the_best_on_its_sample_and_prices_stay_on_the_grid() {
    let train = buyers(2, false, 7, 0, TRAIN);
    let full = revenue(&exhaustive(2, &train), &train);
    for menu in [individual(2, &train).1, at_most(2, 2, &train)] {
        // Separate sales add prices, so their sum of two may lie off the grid.
        assert!(menu.iter().filter(|(set, _)| set.count_ones() == 1).all(|(_, price)| GRID.contains(price)));
    }
    assert!(revenue(&at_most(2, 2, &train), &train) <= full);
    assert!(revenue(&every_set(2, &train), &train) <= full);
}

// The largest loss to the full search that the measurement found: one bundle of three same-source reports.
#[test]
fn the_worst_counterexample_of_the_bundle_is_kept() {
    let eval = buyers(3, true, 2, 1, EVAL);
    let full = [(1, 40), (2, 40), (3, 40), (4, 20), (5, 40), (6, 40), (7, 40)];
    assert_eq!((revenue(&[(7, 40)], &eval), revenue(&full, &eval)), (4032, 4709));
}

#[test]
#[ignore = "a measurement"]
fn the_options_and_the_net_of_report_sets() {
    answered("menus.model", "offline; synthetic buyers; catalog from a real ledger; no order or payment changed");
    answered("menus.ceiling_of_reuse_costs_used_as_price", "false (prices are from the grid only)");
    answered("menus.full_search", "every grid menu for n<=3; above that every_set is a climb, not a proof");
    let mut worst: (f64, String) = (0.0, "none".into());
    let mut gains = Vec::new();
    for same_source in [false, true] {
        let kind = if same_source { "same_source" } else { "independent" };
        for n in 2..=8 {
            assert_eq!(catalog(n), n);
            let runs: Vec<_> = (1..=3).map(|seed| compare(n, same_source, seed, n <= 3)).collect();
            for at in 0..runs[0].len() {
                let name = runs[0][at].0;
                let key = format!("menus.{kind}.n{n}.{name}");
                let net: Vec<i64> = runs.iter().map(|run| run[at].2.net).collect();
                answered(&format!("{key}.net_by_seed"), format!("{net:?}"));
                let unfilled = runs.iter().map(|run| run[at].2.unfilled).sum::<u64>();
                measured(&format!("{key}.unfilled_of_900"), unfilled, "buyers");
                measured(&format!("{key}.bytes"), runs.iter().map(|run| run[at].2.bytes).max().unwrap(), "bytes");
                measured(&format!("{key}.p95"), runs.iter().map(|run| run[at].2.p95_ns).max().unwrap(), "ns");
                if name != "individual" && runs.iter().all(|run| run[at].2.net > run[0].2.net) {
                    gains.push(format!("{kind}.n{n}.{name}"));
                }
            }
            for (seed, run) in (1..).zip(&runs) {
                let full = run.iter().find(|(name, ..)| *name == "exhaustive");
                let Some((.., full)) = full else { continue };
                for (name, _, seen) in run.iter().filter(|(name, ..)| *name != "exhaustive") {
                    let loss = (full.net - seen.net) as f64 / full.net.max(1) as f64;
                    if loss > worst.0 {
                        worst = (loss, format!("{kind} n={n} seed={seed} {name} {} of {}", seen.net, full.net));
                    }
                }
            }
        }
    }
    answered("menus.worst_loss_to_full_search", format!("{:.3} at {}", worst.0, worst.1));
    let next = if gains.is_empty() { "none".into() } else { gains.join(" ") };
    answered("menus.next_experiment_where_all_seeds_beat_individual", next);
}
