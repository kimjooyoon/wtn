#[cfg(test)]
thread_local!(static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

#[inline]
pub(super) fn visited() {
    #[cfg(test)]
    VISITED.set(VISITED.get() + 1);
}

#[cfg(test)]
pub(super) fn counted<T>(work: impl FnOnce() -> T) -> (T, usize) {
    VISITED.set(0);
    let result = work();
    (result, VISITED.get())
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::counted;
    use std::cmp::Reverse;
    use std::collections::{BTreeMap, HashMap};
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::time::Instant;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str, data: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("wtn-rescan-{name}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("market.deals"), data).unwrap();
            Self(dir)
        }

        fn market(&self) -> Market {
            Market::connect(self.0.to_str().unwrap())
        }

        fn append(&self, lines: &str) {
            let path = self.0.join("market.deals");
            write!(std::fs::OpenOptions::new().append(true).open(path).unwrap(), "{lines}").unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn proof(rule: &str) -> String {
        format!("check-{}", deals::hash(rule.as_bytes()))
    }

    fn read(m: &mut Market, cache: &mut RouterCache, who: &str) -> (Value, usize) {
        let (ledger, version) = m.deals.read_versioned().unwrap();
        let args = json!({"cost":5});
        counted(|| {
            let demand = cache.demand_rank(ledger, who, false, false, Some(&version), 10).unwrap();
            demand.page(ledger, who, &args, 10).unwrap()
        })
    }

    fn fresh(m: &mut Market, who: &str) -> Value {
        read(m, &mut RouterCache::default(), who).0
    }

    fn orders(count: usize, payers: usize, groups: usize) -> String {
        use std::fmt::Write as _;
        let mut data = String::with_capacity(count * 100);
        for p in 0..payers {
            writeln!(data, "deposit p{p} 1000000000").unwrap();
        }
        let proofs: Vec<_> = (0..groups).map(|g| proof(&format!("has g{g}"))).collect();
        for g in 0..groups {
            writeln!(data, "check {}", market::hex(&format!("has g{g}"))).unwrap();
        }
        for i in 0..count {
            let maker = ["m ", "n ", "", ""][i / groups % 4];
            writeln!(data, "offer j{i} p{} {} {maker}{}", i * 7 % payers, 10 + i % 89, proofs[i % groups]).unwrap();
        }
        data
    }

    #[test]
    fn repeated_demand_visits_no_order_and_programs_do_not_force_rescans() {
        let judge = format!("check-{}", crate::tests::CHECK_HASH);
        let mut data = orders(600, 5, 4);
        data += &format!("check {}\noffer prog p0 50 {judge}\n", crate::tests::CHECK);
        let folder = Folder::new("programs", &data);
        let mut m = folder.market();
        let mut cache = RouterCache::default();
        let (page, first) = read(&mut m, &mut cache, "m");
        assert!(first >= 400, "{first}");
        assert_eq!(
            page["programs"],
            json!({"groups":1,"orders":1,"undeclared":["input","environment","verdict_version"]})
        );
        assert_eq!(read(&mut m, &mut cache, "m"), (page, 0));
        for (change, programs) in [
            ("offer a p1 90 m PROOF\n", 1),
            ("offer prog2 p1 20 m JUDGE\n", 2),
            ("offer hidden p1 20 n JUDGE\noffer rival p1 20 n PROOF\n", 2),
            ("cancel prog p0\ncancel a p1\n", 1),
            ("cancel prog2 p1\n", 0),
            ("offer again p2 20 JUDGE\n", 1),
        ] {
            folder.append(&change.replace("PROOF", &proof("has g1")).replace("JUDGE", &judge));
            let (page, visits) = read(&mut m, &mut cache, "m");
            assert_eq!(visits, 0, "{change}");
            assert_eq!(page["programs"]["orders"].as_u64().unwrap_or(0), programs, "{change}");
            assert_eq!(page, fresh(&mut m, "m"), "{change}");
        }
    }

    #[test]
    fn a_subscription_applies_changes_without_visiting_orders() {
        let folder = Folder::new("subscribe", &orders(600, 5, 4));
        let (mut m, mut session) = (folder.market(), Session::default());
        let mut args = json!({"who":"m","cost":0,"min_margin":100_000,"since":"start"});
        let mut ask =
            |m: &mut Market, args: &Value| counted(|| subscribe::subscribe(m, args, &mut session, true, None).unwrap());
        let (page, visits) = ask(&mut m, &args);
        assert!(page["changes"] == json!([]) && visits >= 400);
        args["since"] = page["poll"].clone();
        folder.append(&format!("offer big p1 200000 m {}\n", proof("has g2")));
        let (page, visits) = ask(&mut m, &args);
        assert_eq!((&page["changes"][0]["reason"], visits), (&json!("enter"), 0));
    }

    #[test]
    #[ignore = "a measurement"]
    fn the_price_of_reading_a_million_orders() {
        const ORDERS: usize = 1_000_000;
        for (name, payers) in [("few", 8), ("many", 2000)] {
            let folder = Folder::new(name, &orders(ORDERS, payers, 64));
            let mut m = folder.market();
            m.deals.read().unwrap();
            let mut cache = RouterCache::default();
            let show = |what: &str, visits: usize, mut times: Vec<f64>| {
                times.sort_by(f64::total_cmp);
                let time = times[times.len() / 2];
                println!("measured demand.{name}.{what}.visited {visits} orders");
                println!("measured demand.{name}.{what}.us {:.1} us", time * 1e6);
            };
            let timed = |m: &mut Market, cache: &mut RouterCache, who: &str| {
                let start = Instant::now();
                let (page, visits) = read(m, cache, who);
                (page, visits, start.elapsed().as_secs_f64())
            };
            let first: Vec<_> = (0..5).map(|_| timed(&mut m, &mut RouterCache::default(), "m")).collect();
            show("first", first[0].1, first.iter().map(|r| r.2).collect());
            let page = timed(&mut m, &mut cache, "m").0;
            let same: Vec<_> = (0..101).map(|_| timed(&mut m, &mut cache, "m")).collect();
            assert!(same.iter().all(|r| r.0 == page));
            show("same", same.iter().map(|r| r.1).sum(), same.iter().map(|r| r.2).collect());
            let mut visits = 0;
            let mut times = Vec::new();
            for i in 0..9 {
                folder.append(&format!("offer new{i} p1 {} m {}\n", 20 + i, proof("has g3")));
                m.deals.read().unwrap();
                let (page, n, time) = timed(&mut m, &mut cache, "m");
                assert_eq!(page, fresh(&mut m, "m"));
                visits = visits.max(n);
                times.push(time);
            }
            show("change", visits, times);
            let other = timed(&mut m, &mut cache, "n");
            show("other_maker", other.1, vec![other.2]);
        }
    }

    /// The live orders of one group, ranked by sorting all of them.
    struct Sorted(BTreeMap<String, (String, u64)>);

    impl Sorted {
        fn market(name: &str, payers: usize, count: usize) -> (Folder, Self) {
            use std::fmt::Write as _;
            let mut data = check("has x");
            (0..payers).for_each(|p| writeln!(data, "deposit p{p} 1000000000").unwrap());
            let mut live = BTreeMap::new();
            for i in 0..count {
                let order = Self::order(i, payers, 10 + (i * 31 % 997) as u64);
                data += &order.0;
                live.insert(order.1, order.2);
            }
            (Folder::new(name, &data), Self(live))
        }

        fn order(i: usize, payers: usize, reward: u64) -> (String, String, (String, u64)) {
            let (id, payer) = (format!("j{i}"), format!("p{}", i * 7 % payers));
            let line = format!("offer {id} {payer} {reward} {}{}\n", ["m ", ""][i % 2], proof("has x"));
            (line, id, (payer, reward - deals::fee(reward)))
        }

        fn page(&self, cap: usize) -> (Vec<&str>, u64) {
            let mut all: Vec<_> = self.0.iter().map(|(id, (payer, earned))| (Reverse(earned), id, payer)).collect();
            all.sort();
            let mut taken = HashMap::<&str, usize>::new();
            all.retain(|(.., payer)| {
                let n = taken.entry(payer).or_default();
                *n += 1;
                *n <= cap
            });
            all.truncate(64);
            (all.iter().map(|row| row.1.as_str()).collect(), all.iter().map(|row| row.0.0).sum())
        }

        fn agrees(&self, page: &Value, cap: usize) {
            let (ids, earned) = self.page(cap);
            assert_eq!((&page["ids"], &page["earned"]), (&json!(ids), &json!(earned)));
            assert_eq!(page["eligible"], self.0.len());
        }

        /// One change of the kind, and the payer cap to ask with afterwards.
        fn step(&mut self, folder: &Folder, kind: &str, i: usize, payers: usize) -> usize {
            if kind == "limit" {
                return [1, 64, 7, 2, 33][i % 5];
            }
            if kind == "payer" {
                let (id, payer) = (format!("q{i}"), format!("late{}", i / 2));
                let reward = [12, 1100][i % 2];
                folder.append(&format!("deposit {payer} 5000\noffer {id} {payer} {reward} {}\n", proof("has x")));
                self.0.insert(id, (payer, reward - deals::fee(reward)));
                return [1, 2, 40][i % 3];
            }
            if kind == "new" {
                let (line, id, order) = Self::order(1_000_000 + i, payers, 900 + (i * 13 % 200) as u64);
                folder.append(&line);
                self.0.insert(id, order);
            } else {
                let id = self.page(64).0[i * 5 % 64].to_owned();
                let (payer, _) = self.0.remove(&id).unwrap();
                folder.append(&format!("cancel {id} {payer}\n"));
            }
            64
        }
    }

    fn check(rule: &str) -> String {
        format!("check {}\n", market::hex(rule))
    }

    fn draft(m: &mut Market, session: &mut Session, group: &str, cap: usize) -> (Value, usize) {
        let ledger = m.deals.read().unwrap();
        let args = json!({"text":group,"cost":5,"limit":64,"max_per_payer":cap,
            "ids":{"proof":proof(&format!("has {group}")),"scope":"both"}});
        counted(|| draft_plan(ledger, "m", &args, session, &RouterCache::default()).unwrap())
    }

    #[test]
    fn added_orders_join_the_kept_candidates_without_a_rescan() {
        for payers in [2, 17, 257] {
            for kind in ["limit", "new", "cancel", "payer"] {
                let (folder, mut sorted) = Sorted::market(&format!("{kind}{payers}"), payers, 1024);
                let (mut m, mut session) = (folder.market(), Session::default());
                let (page, visits) = draft(&mut m, &mut session, "x", 64);
                sorted.agrees(&page, 64);
                assert_eq!(visits, 1024);
                for i in 0..40 {
                    let cap = sorted.step(&folder, kind, i, payers);
                    let (page, visits) = draft(&mut m, &mut session, "x", cap);
                    sorted.agrees(&page, cap);
                    assert!(kind != "new" || visits == 0, "{payers} payers, order {i}: {visits}");
                    assert_eq!(draft(&mut m, &mut session, "x", cap), (page, 0));
                }
            }
        }
    }

    #[test]
    #[ignore = "a measurement"]
    fn the_orders_visited_after_each_change() {
        for payers in [2, 17, 257] {
            for count in [4096, 32768, 131_072] {
                for kind in ["limit", "new", "cancel"] {
                    let (folder, mut sorted) = Sorted::market(&format!("{kind}{payers}-{count}"), payers, count);
                    let (mut m, mut session) = (folder.market(), Session::default());
                    draft(&mut m, &mut session, "x", 64);
                    let mut total = 0;
                    for i in 0..32 {
                        let cap = sorted.step(&folder, kind, i, payers);
                        let (page, visits) = draft(&mut m, &mut session, "x", cap);
                        sorted.agrees(&page, cap);
                        total += visits;
                    }
                    println!("measured draft.{kind}.{payers}p.{count}.visited {total} orders/32_changes");
                }
            }
        }
    }

    #[test]
    fn drafts_rescan_once_when_the_history_of_changes_is_too_short() {
        let (folder, mut sorted) = Sorted::market("gap", 17, 4096);
        let (mut m, mut session) = (folder.market(), Session::default());
        draft(&mut m, &mut session, "x", 64);
        for (edits, rescans) in [(64, false), (65, true), (1, false), (300, true)] {
            for i in 0..edits {
                sorted.step(&folder, ["new", "cancel"][i % 2], 1000 * edits + i, 17);
            }
            let (page, visits) = draft(&mut m, &mut session, "x", 64);
            sorted.agrees(&page, 64);
            assert_eq!(visits >= sorted.0.len(), rescans, "{edits} edits: {visits}");
            assert_eq!(draft(&mut m, &mut session, "x", 64), (page, 0));
        }
    }

    #[derive(Default)]
    struct Cost {
        visits: usize,
        times: Vec<f64>,
        bytes: usize,
        recovery: Vec<f64>,
    }

    /// Every group is asked four times between changes; every fourth change loses the history.
    fn alternate(count: usize, groups: usize, windows: usize, policy: &str) -> Cost {
        let folder = Folder::new(&format!("{policy}{groups}"), &orders(count, 17, groups));
        let (mut m, mut session, mut cost) = (folder.market(), Session::default(), Cost::default());
        let mut requests: Vec<_> = (0..4 * groups).map(|i| (i % groups, [64, 3][i / groups % 2])).collect();
        if policy == "sorted" {
            requests.sort_by_key(|r| r.0);
        }
        for window in 0..windows {
            let burst = window % 4 == 3;
            for i in 0..if burst { 200 } else { 1 } {
                let rule = proof(&format!("has g{}", (window + i) % groups));
                folder.append(&format!(
                    "offer w{window}-{i} p1 99 m {rule}\ncancel j{} p{}\n",
                    window * 200 + i,
                    (window * 200 + i) * 7 % 17
                ));
            }
            m.deals.read().unwrap();
            let mut recovery = 0.0;
            for &(group, cap) in &requests {
                if policy == "single" {
                    session.drafts().recent.clear();
                }
                let group = format!("g{group}");
                let start = Instant::now();
                let (page, visits) = draft(&mut m, &mut session, &group, cap);
                let time = start.elapsed().as_secs_f64() * 1e6;
                assert_eq!(page, draft(&mut m, &mut Session::default(), &group, cap).0, "{policy} {group}");
                cost.visits += visits;
                cost.times.push(time);
                recovery += if visits > 0 { time } else { 0.0 };
                if policy == "sorted" {
                    session.drafts().recent.clear();
                }
                cost.bytes = cost.bytes.max(session.drafts().recent.iter().map(|g| g.0).sum());
            }
            if burst {
                cost.recovery.push(recovery);
            }
        }
        cost.bytes += session.drafts().active.as_mut().unwrap().park();
        cost.times.sort_by(f64::total_cmp);
        cost.recovery.sort_by(f64::total_cmp);
        cost
    }

    #[test]
    fn alternating_groups_are_as_cheap_as_sorted_requests() {
        for groups in [2, 8, 64] {
            let [kept, single, sorted] = ["kept", "single", "sorted"].map(|policy| alternate(4096, groups, 4, policy));
            assert!(kept.visits <= sorted.visits, "{groups} groups: {} {}", kept.visits, sorted.visits);
            assert!(kept.visits * 3 < single.visits, "{groups} groups: {} {}", kept.visits, single.visits);
            assert!(kept.bytes <= LIMIT + single.bytes, "{groups} groups: {}", kept.bytes);
        }
    }

    #[test]
    #[ignore = "a measurement"]
    fn the_price_of_alternating_groups() {
        for groups in [2, 8, 64] {
            for policy in ["kept", "single", "sorted"] {
                let cost = alternate(65_536, groups, 16, policy);
                let name = format!("alternate.{groups}.{policy}");
                println!("measured {name}.visited {} orders", cost.visits);
                println!("measured {name}.p95.us {:.1} us", cost.times[cost.times.len() * 95 / 100]);
                println!("measured {name}.bytes {} bytes", cost.bytes);
                println!("measured {name}.recovery.us {:.1} us", cost.recovery[cost.recovery.len() / 2]);
            }
        }
    }
}
