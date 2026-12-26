use super::*;

// #33: finding the few offered jobs of a watch: walk the watch, visit the index of offers, or join two sorted lists.

#[derive(Clone, Copy, Debug)]
enum Layout {
    Dense,
    Holes,
    // 9000, 9001, .. 10000: the order by name is not the order by number.
    Grow,
}

struct Sparse {
    ledger: deals::Ledger,
    ids: RetainedIds,
}

impl Sparse {
    fn new(layout: Layout, count: usize, percent: usize) -> Self {
        let mut dice = Dice(count as u64 + percent as u64);
        let mut ledger = deals::Ledger::default();
        base(1).lines().for_each(|line| ledger.add(0, line).unwrap());
        let (first, step) = match layout {
            Layout::Dense => ("100000", 1),
            Layout::Holes => ("100000", 3),
            Layout::Grow => ("9000", 1),
        };
        let start: usize = first.parse().unwrap();
        // Holes leave out numbers without a pattern.
        let ranks: Vec<usize> = if matches!(layout, Layout::Holes) {
            let gap = |next: &mut usize, _| {
                let rank = *next;
                *next += 1 + dice.roll(3) as usize;
                Some(rank)
            };
            (0..count).scan(0, gap).collect()
        } else {
            (0..count).collect()
        };
        for rank in &ranks {
            if dice.roll(100) >= percent as u64 {
                continue;
            }
            let id = format!("j{}", start + rank * step);
            ledger.add(0, &format!("offer {id} p {} {}", 20 + dice.roll(300), proof(0))).unwrap();
            if dice.roll(20) == 0 {
                ledger.add(0, &format!("cancel {id} p")).unwrap();
            }
        }
        // As many offers that nobody watches as a tenth of the watch.
        for i in 0..count / 10 {
            ledger.add(0, &format!("offer other{i} p 25 {}", proof(0))).unwrap();
        }
        ledger.settle();
        Self { ledger, ids: RetainedIds::numbers(first, step as i64, ranks) }
    }
    fn offered(&self, id: &str) -> bool {
        available_offer(&self.ledger, id, "m").is_some()
    }
    fn walk(&self) -> (Vec<usize>, usize) {
        let mut buffer = lines::Name::default();
        let found = (0..self.ids.len()).filter(|&i| self.offered(self.ids.get("j", i).resolve(&mut buffer)));
        (found.collect(), self.ids.len())
    }
    fn index(&self) -> (Vec<usize>, usize) {
        let (mut found, mut looked) = (Vec::new(), 0);
        let done = self.ledger.visit_proof_ids_below("m", usize::MAX, |id| {
            looked += 1;
            if let Some(i) = id.strip_prefix('j').and_then(|s| self.ids.position(s))
                && self.offered(id)
            {
                found.push(i);
            }
        });
        done.unwrap();
        found.sort_unstable();
        (found, looked)
    }
    // What a range search needs first: the offers sorted by name. The index of the ledger is sorted by reward.
    fn sorted(&self) -> Vec<lines::Name> {
        let mut names = Vec::new();
        self.ledger.visit_proof_ids_below("m", usize::MAX, |id| names.push(id.into())).unwrap();
        names.sort_unstable();
        names
    }
    // Skips along the longer list in doubling steps.
    fn join(&self, names: &[lines::Name]) -> (Vec<usize>, usize) {
        let (mut found, mut looked, mut from) = (Vec::new(), 0, 0);
        let mut buffer = lines::Name::default();
        for name in names {
            let mut below = |i: usize| {
                looked += 1;
                self.ids.get("j", i).resolve(&mut buffer) < name
            };
            let mut step = 1;
            while from + step <= self.ids.len() && below(from + step - 1) {
                from += step;
                step *= 2;
            }
            let (mut low, mut high) = (from, (from + step).min(self.ids.len()));
            while low < high {
                let middle = (low + high) / 2;
                if below(middle) { low = middle + 1 } else { high = middle }
            }
            from = low;
            if from == self.ids.len() {
                break;
            }
            if self.ids.get("j", from).resolve(&mut buffer) == name && self.offered(name) {
                found.push(from);
            }
        }
        (found, looked)
    }
}

const LAYOUTS: [(&str, Layout); 3] = [("dense", Layout::Dense), ("holes", Layout::Holes), ("grow", Layout::Grow)];

#[test]
fn three_ways_to_find_offered_jobs_agree() {
    for (_, layout) in LAYOUTS {
        for percent in [1, 10, 50, 100] {
            let sparse = Sparse::new(layout, 3000, percent);
            let walked = sparse.walk().0;
            assert!(!walked.is_empty());
            assert_eq!(sparse.index().0, walked, "{layout:?} {percent}");
            assert_eq!(sparse.join(&sparse.sorted()).0, walked, "{layout:?} {percent}");
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn the_price_of_finding_offered_jobs() {
    println!("under mode=alone processes=1 sessions=1 at_once=1 span=search");
    for (name, layout) in LAYOUTS {
        for percent in [1, 10, 50, 100] {
            let sparse = Sparse::new(layout, 32768, percent);
            let name = format!("sparse.{name}.{percent}");
            let mut times = [const { Vec::new() }; 4];
            let (mut looked, mut bytes) = ([0; 3], 0);
            for _ in 0..21 {
                let start = Instant::now();
                let walk = sparse.walk();
                times[0].push(start.elapsed().as_secs_f64() * 1e6);
                let start = Instant::now();
                let index = sparse.index();
                times[1].push(start.elapsed().as_secs_f64() * 1e6);
                let start = Instant::now();
                let names = sparse.sorted();
                times[3].push(start.elapsed().as_secs_f64() * 1e6);
                let start = Instant::now();
                let join = sparse.join(&names);
                times[2].push(start.elapsed().as_secs_f64() * 1e6);
                assert!(walk.0 == index.0 && walk.0 == join.0);
                looked = [walk.1, index.1, join.1];
                bytes = names.capacity() * size_of::<lines::Name>();
            }
            for (i, way) in ["walk", "index", "join", "join_build"].into_iter().enumerate() {
                println!("measured {name}.{way}.p50 {:.0} us", middle(&mut times[i], 50));
                println!("measured {name}.{way}.p95 {:.0} us", middle(&mut times[i], 95));
                if let Some(looked) = looked.get(i) {
                    println!("measured {name}.{way}.looked {looked} jobs");
                }
            }
            println!("measured {name}.join_build.held {bytes} bytes");
        }
    }
}
