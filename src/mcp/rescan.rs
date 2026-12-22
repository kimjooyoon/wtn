#[cfg(test)]
thread_local!(static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

#[inline]
pub(super) fn visited() {
    #[cfg(test)]
    VISITED.set(VISITED.get() + 1);
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::VISITED;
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

    fn counted<T>(work: impl FnOnce() -> T) -> (T, usize) {
        VISITED.set(0);
        let result = work();
        (result, VISITED.get())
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
}
