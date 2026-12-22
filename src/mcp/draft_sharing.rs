use super::*;
use lines::dice::{Dice, rounds};
use std::cmp::Reverse;
use std::collections::BTreeMap;

const RULES: usize = 10;
const PROGRAM: usize = RULES;

#[derive(Clone, Debug)]
struct Order {
    id: String,
    payer: String,
    maker: &'static str,
    reward: u64,
    rule: usize,
}

impl Order {
    fn proof(&self) -> String {
        match self.rule {
            PROGRAM => format!("check-{}", crate::tests::CHECK_HASH),
            rule => format!("check-{}", deals::hash(format!("has {}", letter(rule)).as_bytes())),
        }
    }

    fn earned(&self) -> u64 {
        if self.payer == "gift" { 0 } else { self.reward - deals::fee(self.reward) }
    }
}

fn letter(rule: usize) -> char {
    char::from(b'a' + rule as u8)
}

fn setup(orders: &[Order]) -> String {
    let mut data = format!("check {}\n", crate::tests::CHECK);
    (0..RULES).for_each(|r| data += &format!("check {}\n", market::hex(&format!("has {}", letter(r)))));
    let payers: std::collections::BTreeSet<_> = orders.iter().map(|o| &o.payer).collect();
    for payer in payers {
        data += &format!("{} {payer} 1000000000\n", if payer == "gift" { "grant" } else { "deposit" });
    }
    for o in orders {
        let maker = if o.maker.is_empty() { String::new() } else { format!("{} ", o.maker) };
        data += &format!("offer {} {} {} {maker}{}\n", o.id, o.payer, o.reward, o.proof());
    }
    data
}

fn loaded(orders: &[Order]) -> deals::Ledger {
    let mut ledger = deals::Ledger::default();
    setup(orders).lines().for_each(|line| ledger.add(0, line).unwrap());
    ledger
}

/// The answer from sorting every order again for this draft and for each payer limit.
fn sorted(orders: &[Order], plan: &Value) -> Result<Value, ()> {
    let ids: Vec<_> = plan["ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap()).collect();
    if ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len() {
        return Err(());
    }
    let known: BTreeMap<_, _> = orders.iter().map(|o| (o.id.as_str(), o)).collect();
    let mine = |o: &&Order| o.payer != "m" && o.maker != "n" && o.earned() > 0;
    let open: Vec<_> = ids.iter().filter_map(|id| known.get(id).copied()).filter(mine).collect();
    let text = plan["text"].as_str().unwrap();
    let mut fits: Vec<_> = open.iter().filter(|o| o.rule != PROGRAM && text.contains(letter(o.rule))).collect();
    fits.sort_by_key(|o| (Reverse(o.earned()), &o.id));
    let limit = plan["limit"].as_u64().unwrap() as usize;
    let page = |cap: usize| {
        let mut taken = BTreeMap::new();
        let under = |o: &&&&Order| {
            let n = taken.entry(o.payer.clone()).or_insert(0);
            *n += 1;
            *n <= cap
        };
        fits.iter().filter(under).take(limit).collect::<Vec<_>>()
    };
    let earned = |page: &[&&&Order]| page.iter().map(|o| o.earned()).sum::<u64>();
    let spare = |page: &[&&&Order]| {
        let mut payers = BTreeMap::new();
        page.iter().filter(|o| o.maker == "m").for_each(|o| *payers.entry(&o.payer).or_insert(0) += o.earned());
        payers.values().sum::<u64>() - payers.values().max().unwrap_or(&0)
    };
    let cap = plan["max_per_payer"].as_u64().unwrap_or(64) as usize;
    let pages: Vec<_> = (1..=limit).map(page).collect();
    let least = [plan["min_total_earned"].as_u64(), plan["min_assigned_without_largest"].as_u64()];
    let choose = least.iter().any(Option::is_some);
    let selected = (0..cap.min(limit))
        .filter(|&i| !pages[i].is_empty())
        .filter(|&i| earned(&pages[i]) >= least[0].unwrap_or(0) && spare(&pages[i]) >= least[1].unwrap_or(0))
        .max_by_key(|&i| (earned(&pages[i]), spare(&pages[i]), Reverse(i)));
    let chosen = match selected {
        _ if !choose => page(cap),
        Some(i) => pages[i].clone(),
        None => Vec::new(),
    };
    let cost = plan["cost"].as_i64().unwrap();
    let gross: u64 = chosen.iter().map(|o| o.reward).sum();
    let mut answer = json!({"who":"m","day":0,"scanned":ids.len(),"eligible":fits.len(),
        "skipped_programs":open.iter().filter(|o| o.rule == PROGRAM).count(),"gross":gross,"free":0,
        "fee":gross - earned(&chosen),"earned":earned(&chosen),"cost":cost,"margin":earned(&chosen) as i64 - cost,
        "ids":chosen.iter().map(|o| &o.id).collect::<Vec<_>>()});
    if plan["compare_payers"] == true {
        answer["payer_comparison"] = json!({"counts":pages.iter().map(Vec::len).collect::<Vec<_>>(),
            "earned":pages.iter().map(|p| earned(p)).collect::<Vec<_>>(),
            "assigned_without_largest":pages.iter().map(|p| spare(p)).collect::<Vec<_>>()});
    }
    if choose {
        answer["selected_max_per_payer"] = json!(selected.map(|i| i + 1));
        answer["assigned_without_largest"] = json!(spare(&chosen));
        answer["assigned_margin_without_largest"] = json!(spare(&chosen) as i64 - cost);
    }
    if plan.get("max_per_payer").is_some() {
        answer["max_per_payer"] = json!(cap);
    }
    Ok(answer)
}

struct Folder(std::path::PathBuf);

impl Folder {
    fn new(orders: &[Order]) -> Self {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wtn-sharing-{}-{count}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("market.deals"), setup(orders)).unwrap();
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a batch, its best draft and each draft alone say against the full sort.
fn difference(orders: &[Order], plans: &[Value]) -> Option<String> {
    let folder = Folder::new(orders);
    let mut m = Market::connect(folder.0.to_str().unwrap());
    let mut run = |name: &str, mut args: Value| {
        args["who"] = json!("m");
        let tool = TOOLS.iter().find(|t| t.0 == name).unwrap();
        tool.run(&mut m, None, &mut args, &mut Session::default(), (&[], &[]), &mut RouterCache::default())
    };
    let wanted: Vec<_> = plans.iter().map(|plan| sorted(orders, plan)).collect();
    for (i, (plan, wanted)) in plans.iter().zip(&wanted).enumerate() {
        let alone = run("draft_plan", plan.clone());
        if alone.clone().map_err(drop) != *wanted {
            return Some(format!("plan {i} alone: {alone:?}, not {wanted:?}"));
        }
        if let Err(why) = alone
            && wanted.is_err()
            && wanted_before(&plans[..i], orders)
        {
            let expected = Err(format!("plans[{i}]: {why}"));
            for best in [false, true] {
                let batch = run("draft_plans", json!({"plans":plans,"best_only":best}));
                if batch != expected {
                    return Some(format!("best {best}: {batch:?}, not {expected:?}"));
                }
            }
            return None;
        }
    }
    let items: Vec<_> = wanted.into_iter().map(Result::unwrap).collect();
    let ledger = loaded(orders);
    let same: Vec<_> = plans.iter().take_while(|p| p["ids"] == plans[0]["ids"]).cloned().collect();
    for most in [1, 8, 9] {
        if answered(&ledger, &same, most).items != items[..same.len()] {
            return Some(format!("with {most} rules kept"));
        }
    }
    let margin = |i: &usize| items[*i]["margin"].as_i64().unwrap();
    let best = (0..items.len()).filter(|i| margin(i) > 0).max_by_key(|i| (margin(i), Reverse(*i)));
    let best = json!({"index":best,"item":best.map(|i| &items[i])});
    for (name, wanted, only) in [("batch", json!({"items":items}), false), ("best", best, true)] {
        let batch = run("draft_plans", json!({"plans":plans,"best_only":only}));
        if batch.as_ref() != Ok(&wanted) {
            return Some(format!("{name}: {batch:?}, not {wanted}"));
        }
    }
    None
}

fn wanted_before(plans: &[Value], orders: &[Order]) -> bool {
    plans.iter().all(|plan| sorted(orders, plan).is_ok())
}

/// Leaves out whatever is not needed to fail.
fn least<T: Clone>(mut all: Vec<T>, fails: impl Fn(&[T]) -> bool) -> Vec<T> {
    let mut size = all.len();
    while size > 0 {
        let mut at = 0;
        while at < all.len() {
            let mut fewer = all.clone();
            fewer.drain(at..(at + size).min(all.len()));
            if fails(&fewer) { all = fewer } else { at += size }
        }
        size /= 2;
    }
    all
}

fn pick<T: Copy>(dice: &mut Dice, from: &[T]) -> T {
    from[dice.roll(from.len() as u64) as usize]
}

fn random_orders(dice: &mut Dice, count: usize, rules: usize, payers: usize) -> Vec<Order> {
    let spread = pick(dice, &[1, 3, 90]);
    let order = |i: usize| {
        let payer: String = match dice.roll(24) {
            0 => "m".into(),
            1 => "gift".into(),
            _ => format!("p{}", dice.roll(payers as u64)),
        };
        Order {
            id: format!("j{i:03}"),
            maker: pick(dice, if payer == "m" { &["", "n"][..] } else { &["", "", "m", "m", "n"] }),
            payer,
            reward: 20 + dice.roll(spread),
            rule: if dice.roll(16) == 0 { PROGRAM } else { i % rules },
        }
    };
    (0..count).map(order).collect()
}

fn random_plans(dice: &mut Dice, orders: &[Order]) -> Vec<Value> {
    let mut all: Vec<_> = orders.iter().map(|o| o.id.clone()).collect();
    all.push("unknown".into());
    let part: Vec<_> = all.iter().step_by(2).collect();
    let mut twice = all.clone();
    twice.push(all[0].clone());
    let bad = dice.roll(6) == 0;
    (0..2 + dice.roll(7))
        .map(|_| {
            let ids = match dice.roll(8) {
                0 => json!(part),
                1 if bad => json!(twice),
                _ => json!(all),
            };
            let text: String = (0..RULES).filter(|_| dice.roll(3) > 0).map(letter).collect();
            let mut plan =
                json!({"ids":ids,"text":text + "-","cost":dice.roll(40),"limit":pick(dice, &[1, 10, 63, 64])});
            if dice.roll(2) == 0 {
                plan["max_per_payer"] = json!(pick(dice, &[1, 2, 7, 63, 64]));
            }
            if dice.roll(3) == 0 {
                plan["compare_payers"] = json!(true);
            }
            if dice.roll(4) == 0 {
                plan["min_total_earned"] = json!(dice.roll(900));
            }
            if dice.roll(4) == 0 {
                plan["min_assigned_without_largest"] = json!(dice.roll(200));
            }
            plan
        })
        .collect()
}

fn sharing_round(_: u64, dice: &mut Dice) -> [u64; 5] {
    let count = pick(dice, &[63, 64, 65, 130, 300]);
    let (rules, payers) = (pick(dice, &[1, 2, 8, 9, 10]), pick(dice, &[1, 2, 8, 9, 65]));
    let orders = random_orders(dice, count, rules, payers);
    let plans = random_plans(dice, &orders);
    if difference(&orders, &plans).is_some() {
        let plans = least(plans, |plans| !plans.is_empty() && difference(&orders, plans).is_some());
        let orders = least(orders, |orders| difference(orders, &plans).is_some());
        panic!("{}\n{}{}", difference(&orders, &plans).unwrap(), setup(&orders), json!(plans));
    }
    let bad = !wanted_before(&plans, &orders);
    let mixed = plans.iter().any(|p| p["ids"] != plans[0]["ids"]);
    [bad, mixed, rules == 8, rules == 9, (63..=65).contains(&count)].map(u64::from)
}

#[test]
fn shared_draft_ranks_equal_a_full_sort_for_any_batch() {
    let seen = rounds(160, sharing_round);
    assert!(seen.iter().all(|&n| n > 5), "{seen:?}");
}

#[test]
#[ignore]
fn replay_sharing_round() {
    lines::dice::replay("WTN_SHARING_ROUND", 160, sharing_round);
}

/// Ties at 63, 64 and 65, and 8 or 9 rules, the last one only in the last order.
#[test]
fn sharing_holds_at_each_side_of_its_limits() {
    for count in [63, 64, 65] {
        for rules in [8, 9] {
            for payers in [1, 8, 9] {
                let order = |i: usize| Order {
                    id: format!("j{i:03}"),
                    payer: format!("p{}", i % payers),
                    maker: ["", "m"][i % 2],
                    reward: 20,
                    rule: if i + 1 == count { rules - 1 } else { i % (rules - 1) },
                };
                let orders: Vec<_> = (0..count).map(order).collect();
                let ids: Vec<_> = orders.iter().map(|o| &o.id).collect();
                let plan = |text: &str, limit: usize, cap: usize| json!({"ids":ids,"text":text,"cost":1,"limit":limit,"max_per_payer":cap,"compare_payers":cap == 64});
                let plans = [("abcdefghi", 64, 64), ("hi", 64, 1), ("abc", 63, 64), ("abcdefghi", 63, 7)]
                    .map(|(text, limit, cap)| plan(text, limit, cap));
                assert_eq!(difference(&orders, &plans), None, "{count} {rules} {payers}");
                assert_eq!(difference(&orders, &plans[..1]), None);
            }
        }
    }
}

/// A rank shared under any wrong condition gives another answer than the full sort, so the tests above see it.
#[test]
fn every_broken_sharing_condition_shows() {
    let order = |i: usize| Order {
        id: format!("j{i:03}"),
        payer: format!("p{}", i % 3),
        maker: ["", "m"][i % 2],
        reward: 20 + i as u64 % 7,
        rule: if i == 299 { 8 } else { i % 8 },
    };
    let orders: Vec<_> = (0..300).map(order).collect();
    let ledger = loaded(&orders);
    let ids = |from: usize| orders[from..].iter().map(|o| o.id.clone()).collect::<Vec<_>>();
    let plan = json!({"ids":ids(0),"text":"abc","cost":1,"limit":64,"max_per_payer":40});
    let with = |field: &str, value: Value| {
        let mut other = plan.clone();
        other[field] = value;
        [other.clone(), other]
    };
    let answer = |set: Option<&DraftSet<'_>>| {
        let mut session = Session::default();
        let state = (&mut session, &RouterCache::default());
        draft_above(&ledger, "m", Draft::read(&plan), state, i64::MIN, &mut None, set).unwrap().unwrap()
    };
    let wanted = sorted(&orders, &plan).unwrap();
    let same = with("text", json!("abc"));
    let right = DraftSet::collect_up_to(&ledger, "m", &same, 8).unwrap();
    assert!(!right.complete);
    assert_eq!((answer(None), answer(Some(&right))), (wanted.clone(), wanted.clone()));

    let mut later = orders.clone();
    later.retain(|o| o.id != "j006" && o.id != "j008");
    let later = loaded(&later);
    let mut swapped = DraftSet::collect_up_to(&ledger, "m", &same, 8).unwrap();
    let last = swapped.groups[7].0;
    swapped.groups[7].0 = std::mem::replace(&mut swapped.groups[0].0, last);
    let mut ended = DraftSet::collect(&ledger, "m", &with("ids", json!(ids(0)[..200]))).unwrap();
    ended.complete = true;
    let wrong = [
        ("page limit", DraftSet::collect(&ledger, "m", &with("limit", json!(10))).unwrap()),
        ("payer limit", DraftSet::collect(&ledger, "m", &with("max_per_payer", json!(1))).unwrap()),
        ("maker", DraftSet::collect(&ledger, "n", &same).unwrap()),
        ("ids", DraftSet::collect(&ledger, "m", &with("ids", json!(ids(100)))).unwrap()),
        ("snapshot", DraftSet::collect(&later, "m", &same).unwrap()),
        ("rule", swapped),
        ("end", ended),
    ];
    for (condition, set) in &wrong {
        assert_ne!(answer(Some(set)), wanted, "{condition}");
    }
}

const JOBS: usize = 32_768;

/// `rules` rules over a list; the last one comes early, or only at the end.
fn wide(jobs: usize, rules: usize, payers: usize, skewed: bool, late: bool) -> Vec<Order> {
    let order = |i: usize| {
        let p = i * 7 % payers;
        let even = 20 + (i * 31 % 997) as u64;
        Order {
            id: format!("j{i:05}"),
            payer: format!("p{p}"),
            maker: ["", "m"][i % 2],
            reward: if skewed { 20 + 20_000 / (1 + p as u64) + even / 50 } else { even },
            rule: if !late {
                i % rules
            } else if i + 1 == jobs {
                rules - 1
            } else {
                i % (rules - 1)
            },
        }
    };
    (0..jobs).map(order).collect()
}

fn drafts(ids: &Value, count: usize) -> Vec<Value> {
    let text = |i: usize| (0..RULES).filter(|r| (i * 5 + 3) >> (r % 7) & 1 == 1).map(letter).collect::<String>() + "-";
    (0..count)
        .map(|i| {
            json!({"ids":ids,"text":text(i),"cost":i,"limit":64,"max_per_payer":i % 64 + 1,"compare_payers":i % 2 == 0})
        })
        .collect()
}

struct Answers {
    items: Vec<Value>,
    visits: usize,
    seconds: f64,
    held: usize,
}

/// All drafts answered with at most `most` rules kept, or each by itself for 0.
fn answered(ledger: &deals::Ledger, plans: &[Value], most: usize) -> Answers {
    let start = std::time::Instant::now();
    let ((items, held), visits) = rescan::counted(|| {
        let set = (most > 0).then(|| DraftSet::collect_up_to(ledger, "m", plans, most).unwrap());
        let cache = RouterCache::default();
        let mut session = Session::default();
        let mut answer = |plan| {
            let state = (&mut session, &cache);
            draft_above(ledger, "m", Draft::read(plan), state, i64::MIN, &mut None, set.as_ref()).unwrap().unwrap()
        };
        let rows = set.iter().flat_map(|set| &set.groups).map(|(.., rows)| rows.capacity()).sum::<usize>();
        (plans.iter().map(&mut answer).collect(), rows * size_of::<DraftEntry>())
    });
    let seconds = start.elapsed().as_secs_f64();
    Answers { items, visits, seconds, held }
}

/// 64 rules are read once for all drafts, and a 65th in the last order by each draft again.
#[test]
fn one_rule_above_the_limit_gives_the_same_answers() {
    for rules in [SHARED_RULES, SHARED_RULES + 1] {
        let mut ledger = deals::Ledger::default();
        ledger.add(0, "deposit p 1000000").unwrap();
        for i in 0..200 + rules {
            let rule = if i < 200 { i % SHARED_RULES } else { i - 200 };
            let text = format!("has r{rule:02}");
            if i < SHARED_RULES || i + 1 == 200 + rules {
                let _ = ledger.add(0, &format!("check {}", market::hex(&text)));
            }
            ledger.add(0, &format!("offer j{i:03} p {} check-{}", 20 + i % 7, deals::hash(text.as_bytes()))).unwrap();
        }
        ledger.settle();
        let count = 200 + rules;
        let ids: Vec<_> = (0..count).map(|i| format!("j{i:03}")).collect();
        let plan = |i: usize| json!({"ids":ids,"text":format!("r{:02} r63 r64", i * 9),"cost":1,"limit":64});
        let plans: Vec<_> = (0..7).map(plan).collect();
        let set = DraftSet::collect(&ledger, "m", &plans).unwrap();
        assert_eq!((set.groups.len(), set.complete), (SHARED_RULES, rules == SHARED_RULES));
        let [alone, shared] = [0, SHARED_RULES].map(|most| answered(&ledger, &plans, most));
        assert_eq!(shared.items, alone.items);
        assert!(shared.items.iter().all(|item| item["earned"].as_i64() > Some(0)), "{}", shared.items[0]);
    }
}

#[test]
fn nine_rules_in_parts_answer_like_drafts_alone_at_every_payer_limit() {
    for (payers, skewed, late) in [(9, false, true), (64, true, false), (512, false, false)] {
        let orders = wide(2048, 9, payers, skewed, late);
        let ledger = loaded(&orders);
        let ids = json!(orders.iter().map(|o| &o.id).collect::<Vec<_>>());
        let plans = drafts(&ids, 64);
        let [alone, eight, all] = [0, 8, 64].map(|most| answered(&ledger, &plans, most));
        assert_eq!((&eight.items, &all.items), (&alone.items, &alone.items));
        assert_eq!((alone.visits, all.visits), (64 * 2048, 2048));
        assert_eq!(eight.visits, if late { 2048 + 64 } else { 2048 * 64 + 9 - 8 * 64 });
        for plan in plans.iter().step_by(21) {
            let i = plan["cost"].as_u64().unwrap() as usize;
            assert_eq!(all.items[i], sorted(&orders, plan).unwrap());
        }
    }
}

/// Of the jth best orders of all payers only the best 64/j can be taken under any payer limit.
#[test]
fn a_part_of_64_over_j_orders_per_place_holds_every_winner() {
    for payers in [1, 2, 9, 64, 512] {
        for skewed in [false, true] {
            let mut rows: Vec<DraftEntry> = wide(4096, 1, payers, skewed, false)
                .iter()
                .map(|o| (Reverse((o.earned(), Reverse(o.id.as_str().into()), 1, 0)), o.payer.as_str().into(), false))
                .collect();
            rows.sort_unstable();
            let (mut place, mut taken) = (BTreeMap::new(), [0; 65]);
            let kept: Vec<_> = rows
                .iter()
                .filter(|(_, payer, _)| {
                    let j = place.entry(payer).or_insert(0);
                    *j += 1;
                    *j <= 64 && {
                        taken[*j] += 1;
                        taken[*j] <= 64 / *j
                    }
                })
                .cloned()
                .collect();
            assert!(kept.len() <= (1..=64).map(|j| 64 / j).sum::<usize>());
            let mut exact = rows.clone();
            DraftCutoff::default().reduce(&mut exact, 64);
            assert!(exact.iter().all(|row| kept.contains(row)), "never fewer than the union of all winners");
            for cap in 1..=64 {
                assert_eq!(pick_cap(&kept, cap, 64), pick_cap(&rows, cap, 64), "{payers} {skewed} {cap}");
            }
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn the_price_of_ranks_in_parts() {
    for payers in [9, 64, 512] {
        for skewed in [false, true] {
            for late in [false, true] {
                let orders = wide(JOBS, 9, payers, skewed, late);
                let ledger = loaded(&orders);
                let ids = json!(orders.iter().map(|o| &o.id).collect::<Vec<_>>());
                for count in [2, 16, 128] {
                    let plans = drafts(&ids, count);
                    let shape =
                        [["even", "skewed"][usize::from(skewed)], ["early", "late"][usize::from(late)]].join(".");
                    let mut wanted = None;
                    for (way, most) in [("alone", 0), ("eight", 8), ("all", 64)] {
                        let mut runs: Vec<_> = (0..3).map(|_| answered(&ledger, &plans, most)).collect();
                        runs.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
                        assert_eq!(*wanted.get_or_insert_with(|| runs[0].items.clone()), runs[1].items);
                        let name = format!("parts.{payers}p.{shape}.{count}.{way}");
                        println!("measured {name}.visited {} orders", runs[1].visits);
                        println!("measured {name}.p50.us {:.0} us", runs[1].seconds * 1e6);
                        println!("measured {name}.held {} bytes", runs[1].held);
                    }
                }
            }
        }
    }
}
