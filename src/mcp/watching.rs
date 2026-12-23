#[derive(Clone, Copy)]
pub(super) enum Search {
    // All orders of the market.
    Market,
    // All orders of a watch.
    Watched,
    // One order looked at for a watch.
    Job,
}

#[cfg(test)]
thread_local!(static SEARCHES: std::cell::Cell<[usize; 3]> = const { std::cell::Cell::new([0; 3]) });

#[inline]
pub(super) fn searched(_kind: Search) {
    #[cfg(test)]
    {
        let mut all = SEARCHES.get();
        all[_kind as usize] += 1;
        SEARCHES.set(all);
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{SEARCHES, Search};
    use lines::dice::Dice;
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    // One router (or one session) on a ledger of its own.
    struct Desk {
        dir: PathBuf,
        market: Market,
        sessions: Vec<Session>,
        cache: RouterCache,
    }

    impl Desk {
        fn new(name: &str, slots: usize, ledger: &str) -> Self {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/watching");
            std::fs::create_dir_all(&root).unwrap();
            let dir = root.join(format!("{name}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("market.deals"), ledger).unwrap();
            let mut market = Market::connect(dir.to_str().unwrap());
            // Saving a snapshot tidies its cache folder, drafts of other tests included.
            market.deals = market.deals.with_cache(dir.join("cache"));
            market.needs = market.needs.with_cache(dir.join("cache"));
            let sessions = (0..slots)
                .map(|i| Session { ready: true, slot: (slots > 1).then_some(i as u8), ..Session::default() })
                .collect();
            Self { dir, market, sessions, cache: RouterCache::default() }
        }
        fn ledger(&self) -> String {
            std::fs::read_to_string(self.dir.join("market.deals")).unwrap()
        }
        fn append(&self, text: &str) {
            use std::io::Write as _;
            let path = self.dir.join("market.deals");
            std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
        }
        fn request(&mut self, slot: usize, method: &str, mut params: Value) -> Result<Value, String> {
            params["_meta"]["io.github.kimjooyoon/session"] = slot.into();
            let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
            let mut reply =
                reply(&mut self.market, Some("m"), false, &mut self.sessions, &mut self.cache, request).unwrap();
            if reply["error"].is_object() {
                return Err(reply["error"].to_string());
            }
            if reply["result"]["isError"] == true {
                return Err(reply["result"]["content"][0]["text"].as_str().unwrap().into());
            }
            Ok(reply["result"].take())
        }
        fn call(&mut self, slot: usize, name: &str, args: Value) -> Result<Value, String> {
            Ok(self.request(slot, "tools/call", json!({"name":name,"arguments":args}))?["structuredContent"].take())
        }
    }

    impl Drop for Desk {
        fn drop(&mut self) {
            _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn proof(source: usize) -> String {
        format!("sha256-{}", deals::hash(format!("x{source}").as_bytes()))
    }

    fn base(sources: usize) -> String {
        let mut text = String::from("deposit p 1000000000\n");
        for k in 0..sources {
            writeln!(text, "offer src{k} p 10 {}\nprove src{k} m {}", proof(k), market::hex(&format!("x{k}"))).unwrap();
        }
        text
    }

    fn since(before: [usize; 3], kind: Search) -> usize {
        SEARCHES.get()[kind as usize] - before[kind as usize]
    }

    fn middle(values: &mut [f64], percent: usize) -> f64 {
        values.sort_by(f64::total_cmp);
        values[(values.len() * percent).div_ceil(100) - 1]
    }

    // #36: slots that share the text of long groups, against a session of its own for every preview.

    #[derive(Clone, Copy, Debug)]
    enum Step {
        Prepare { slot: usize, limit: usize, range: bool },
        Commit(usize),
        // Another slot tries the ticket.
        Steal(usize, usize),
        Reset(usize),
        Deposit,
        High,
        Mixed,
        // Orders keep their name for good: the same terms come back under a new one.
        Relist(usize),
    }

    const SLOTS: usize = 8;
    const ORDERS: usize = 1200;
    // "reuse j0000 m src0\n" is 19 bytes: 862 of them stay below a block of 16 KiB, 863 don't.
    const LIMITS: [usize; SLOTS] = [1200, 1000, 863, 862, 512, 257, 32, 1];

    #[derive(Clone, Copy, Debug)]
    enum Book {
        Flat,
        Blocks,
        // More runs than the 256 that are kept.
        Steep,
    }

    fn book(kind: Book) -> String {
        let mut text = base(1);
        for i in 0..ORDERS {
            let reward = match kind {
                Book::Flat => 30,
                Book::Blocks => 90 - i / 100,
                Book::Steep => 3000 - i,
            };
            writeln!(text, "offer j{i:04} p {reward} {}", proof(0)).unwrap();
        }
        text
    }

    #[derive(Default)]
    struct Played {
        previews: usize,
        searches: usize,
        paid: usize,
        refused: usize,
        times: Vec<f64>,
    }

    struct Ticket {
        args: Value,
        ticket: Value,
        ledger: String,
        events: String,
    }

    fn plain(mut answer: Value) -> Value {
        answer.as_object_mut().unwrap().remove("ticket");
        answer
    }

    // Plays the steps on one router. Every preview and payment has to equal that of a session of its own.
    fn play(name: &str, kind: Book, steps: &[Step]) -> Result<Played, String> {
        let mut desk = Desk::new(name, SLOTS, &book(kind));
        let mut tickets: [Option<Ticket>; SLOTS] = Default::default();
        let mut seen = Played::default();
        for (at, &step) in steps.iter().enumerate() {
            let wrong = |what: &str| Err(format!("step {at} {step:?}: {what}"));
            let before = desk.ledger();
            match step {
                Step::Prepare { slot, limit, range } => {
                    let mut args = json!({"prepare":true,"unit_cost":1,"min_margin":1,"limit":limit});
                    args[if range { "range_ids" } else { "summary" }] = true.into();
                    let (searches, start) = (SEARCHES.get(), Instant::now());
                    let shared = desk.call(slot, "reuse_exact", args.clone())?;
                    seen.times.push(start.elapsed().as_secs_f64() * 1e6);
                    seen.previews += 1;
                    seen.searches += since(searches, Search::Market).min(1);
                    let mut single = Desk::new(&format!("{name}-{at}"), 1, &before);
                    let own = single.call(0, "reuse_exact", args.clone())?;
                    if plain(shared.clone()) != plain(own.clone()) {
                        return wrong("another preview than alone");
                    }
                    if desk.ledger() != before {
                        return wrong("a preview wrote");
                    }
                    tickets[slot] = None;
                    if own["eligible"] == true {
                        single.call(0, "commit_exact", json!({"ticket":own["ticket"],"summary":true}))?;
                        let events = single.ledger()[before.len()..].to_string();
                        if events.lines().count() as u64
                            != own["count"].as_u64().unwrap_or(events.lines().count() as u64)
                        {
                            return wrong("alone paid another number than it showed");
                        }
                        tickets[slot] = Some(Ticket { args, ticket: shared["ticket"].clone(), ledger: before, events });
                    }
                }
                Step::Commit(slot) => {
                    let Some(Ticket { args, ticket, ledger, events }) = tickets[slot].take() else { continue };
                    let answer = desk.call(slot, "commit_exact", json!({"ticket":ticket,"summary":true}));
                    let after = desk.ledger();
                    if ledger != before {
                        if answer.is_ok() || after != before {
                            return wrong("an old ticket was taken");
                        }
                        seen.refused += 1;
                        continue;
                    }
                    let answer = answer.map_err(|e| format!("step {at} {step:?} {args}: {e}"))?;
                    if after.strip_prefix(before.as_str()) != Some(events.as_str()) {
                        return wrong("paid otherwise than alone");
                    }
                    if answer["earnings"]["counts"] != json!({"paid":events.lines().count()}) {
                        return wrong("another receipt");
                    }
                    seen.paid += events.lines().count();
                    if desk.call(slot, "commit_exact", json!({"ticket":ticket})).is_ok() || desk.ledger() != after {
                        return wrong("paid twice");
                    }
                }
                Step::Steal(from, to) => {
                    let Some(Ticket { ticket, .. }) = tickets[from].as_ref().filter(|_| from != to) else { continue };
                    if desk.call(to, "commit_exact", json!({"ticket":ticket})).is_ok() || desk.ledger() != before {
                        return wrong("another slot used the ticket");
                    }
                    seen.refused += 1;
                }
                Step::Reset(slot) => {
                    desk.request(slot, "initialize", json!({}))?;
                    if let Some(Ticket { ticket, .. }) = tickets[slot].take()
                        && (desk.call(slot, "commit_exact", json!({"ticket":ticket})).is_ok()
                            || desk.ledger() != before)
                    {
                        return wrong("a ticket outlived its session");
                    }
                }
                Step::Deposit => desk.append("deposit q 1\n"),
                Step::High => desk.append(&format!("offer h{at} p 5000 {}\n", proof(0))),
                Step::Mixed => desk.append(&format!("grant p 40\noffer x{at} p 95 {}\n", proof(0))),
                Step::Relist(nth) => {
                    let ledger = desk.market.deals.read()?;
                    let open = (0..ORDERS).map(|i| format!("j{i:04}"));
                    let open: Vec<_> = open.filter(|id| available_offer(ledger, id, "m").is_some()).collect();
                    let Some(id) = open.get(nth % open.len().max(1)) else { continue };
                    let amount = ledger.active_claim(id).unwrap().amount;
                    desk.append(&format!("cancel {id} p\noffer r{at} p {amount} {}\n", proof(0)));
                }
            }
        }
        let ledger = desk.ledger();
        let mut jobs = std::collections::BTreeSet::new();
        for id in ledger.lines().filter_map(|l| l.strip_prefix("reuse ")?.split(' ').next()) {
            if !jobs.insert(id) {
                return Err(format!("{id} was paid twice"));
            }
        }
        Ok(seen)
    }

    // Leaves out steps as long as it still fails: what is left is the shortest way to repeat it.
    fn shortest(mut steps: Vec<Step>, fails: impl Fn(&[Step]) -> bool) -> Vec<Step> {
        let mut at = 0;
        while at < steps.len() {
            let mut fewer = steps.clone();
            fewer.remove(at);
            if fails(&fewer) {
                steps = fewer;
                at = 0;
            } else {
                at += 1;
            }
        }
        steps
    }

    fn played(name: &str, kind: Book, steps: Vec<Step>) -> Played {
        play(name, kind, &steps).unwrap_or_else(|error| {
            let least = shortest(steps, |steps| play(&format!("{name}-less"), kind, steps).is_err());
            panic!("{error}\n{kind:?} {least:?}")
        })
    }

    fn previews(range: bool) -> impl Iterator<Item = Step> {
        LIMITS.into_iter().enumerate().map(move |(slot, limit)| Step::Prepare { slot, limit, range })
    }

    // Old tickets first, then new ones, then one payment after the other until the short ones are through.
    fn fixed(change: Step, range: bool) -> Vec<Step> {
        let mut steps: Vec<Step> = previews(range).chain([Step::Steal(0, 1), change]).collect();
        steps.extend((0..SLOTS).map(Step::Commit));
        steps.extend(previews(range));
        steps.push(Step::Commit(7));
        steps.extend([Step::Commit(0), Step::Reset(3)]);
        for (slot, limit) in [(6, 32), (3, 862), (4, 512)] {
            steps.extend([Step::Prepare { slot, limit, range }, Step::Commit(slot)]);
        }
        steps
    }

    fn random(dice: &mut Dice, length: usize) -> Vec<Step> {
        let mut steps: Vec<Step> = previews(dice.roll(2) == 0).collect();
        for _ in 0..length {
            let slot = dice.roll(SLOTS as u64) as usize;
            steps.push(match dice.roll(12) {
                0 => Step::Deposit,
                1 => Step::High,
                2 => Step::Mixed,
                3 => Step::Relist(dice.roll(ORDERS as u64) as usize),
                4 => Step::Reset(slot),
                5 => Step::Steal(slot, dice.roll(SLOTS as u64) as usize),
                6..8 => Step::Commit(slot),
                _ => {
                    let limit = LIMITS[dice.roll(SLOTS as u64) as usize];
                    Step::Prepare { slot, limit, range: dice.roll(3) == 0 }
                }
            });
        }
        steps
    }

    const CHANGES: [Step; 4] = [Step::Deposit, Step::High, Step::Mixed, Step::Relist(3)];

    #[test]
    fn long_groups_shared_by_slots_pay_as_alone_after_every_change() {
        let (mut paid, mut refused) = (0, 0);
        for (i, change) in CHANGES.into_iter().enumerate() {
            let kind = [Book::Flat, Book::Blocks, Book::Steep][i % 3];
            let seen = played(&format!("fixed{i}"), kind, fixed(change, i % 2 == 1));
            paid += seen.paid;
            refused += seen.refused;
        }
        for seed in 0..3 {
            let kind = [Book::Flat, Book::Blocks, Book::Steep][seed as usize % 3];
            let seen = played(&format!("random{seed}"), kind, random(&mut Dice(seed), 30));
            paid += seen.paid;
            refused += seen.refused;
        }
        assert!(paid > 0 && refused >= CHANGES.len() * SLOTS, "{paid} {refused}");
    }

    #[test]
    fn a_failing_order_of_steps_is_cut_to_what_repeats_it() {
        let steps = random(&mut Dice(1), 40);
        let fails = |steps: &[Step]| {
            let reset = steps.iter().position(|s| matches!(s, Step::Reset(_)));
            reset.is_some_and(|at| steps[at..].iter().any(|s| matches!(s, Step::Deposit)))
        };
        assert!(fails(&steps));
        assert!(matches!(shortest(steps, fails)[..], [Step::Reset(_), Step::Deposit]));
    }

    #[test]
    #[ignore = "a measurement"]
    fn the_price_of_shared_groups_after_changes() {
        println!("under mode=shared processes=1 sessions={SLOTS} at_once=1 span=preview");
        for (name, kind) in [("flat", Book::Flat), ("blocks", Book::Blocks), ("steep", Book::Steep)] {
            let mut all = Played::default();
            let mut take = |seen: Played| {
                all.previews += seen.previews;
                all.searches += seen.searches;
                all.paid += seen.paid;
                all.refused += seen.refused;
                all.times.extend(seen.times);
            };
            for (i, change) in CHANGES.into_iter().enumerate() {
                for range in [false, true] {
                    take(played(&format!("m-{name}{i}{range}"), kind, fixed(change, range)));
                }
            }
            for seed in 0..12 {
                take(played(&format!("m-{name}-r{seed}"), kind, random(&mut Dice(seed), 60)));
            }
            println!("measured bundle.{name}.searched {} percent", 100 * all.searches / all.previews);
            println!("measured bundle.{name}.preview.p50 {:.1} us", middle(&mut all.times, 50));
            println!("measured bundle.{name}.preview.p95 {:.1} us", middle(&mut all.times, 95));
            println!("answered bundle.{name}.previews_equal_alone = {}", all.previews);
            println!("answered bundle.{name}.paid_equal_alone = {}", all.paid);
            println!("answered bundle.{name}.refused = {}", all.refused);
        }
    }

    // #32: from the first read of a watch to the payment of its last page.

    const REWARDS: [u64; 6] = [20, 35, 35, 50, 20, 1000];
    const SOURCES: usize = 4;

    // All jobs sorted at once, as 2ebf8d0 did: net reward, gross reward, position.
    fn full_sort(count: usize, gone: Option<usize>) -> Vec<usize> {
        let key = |i: &usize| {
            let reward = REWARDS[i % REWARDS.len()];
            (std::cmp::Reverse(reward - deals::fee(reward)), std::cmp::Reverse(reward), *i)
        };
        let mut all: Vec<usize> = (0..count).filter(|i| Some(*i) != gone).collect();
        all.sort_by_key(key);
        all
    }

    #[derive(Default)]
    struct Phases {
        first: f64,
        reprice: f64,
        commit: f64,
        resume: f64,
        all: f64,
        pages: usize,
        searches: usize,
        jobs: usize,
    }

    // `gone`: this job is cancelled after the first payment, and only then the watch has to be searched again.
    fn settle(name: &str, count: usize, gone: Option<usize>) -> Phases {
        let base = base(SOURCES);
        let mut desk = Desk::new(name, 1, &base);
        let ids = json!({"prefix":"j","first":"10000","count":count});
        let watch = desk.call(0, "watch_phases", json!({"ids":ids,"counts_only":true})).unwrap()["watch"].take();
        let mut offers = String::new();
        for i in 0..count {
            writeln!(offers, "offer j{} p {} {}", 10000 + i, REWARDS[i % REWARDS.len()], proof(i % SOURCES)).unwrap();
        }
        desk.append(&offers);
        desk.market.deals.read().unwrap();
        let mut expected = base + &offers;
        let pay = |jobs: &[usize], expected: &mut String| {
            for i in jobs {
                writeln!(expected, "reuse j{} m src{}", 10000 + i, i % SOURCES).unwrap();
            }
        };
        let terms = |key: &str, token: &Value, unit: u64, limit: usize| {
            json!({key:token,"unit_cost":unit,"min_margin":1,"limit":limit,"max_event_bytes":1 << 20,
                "prepare":true,"range_ids":true})
        };
        let before = SEARCHES.get();
        let mut seen = Phases::default();
        let timed = |desk: &mut Desk, name: &str, args: Value| {
            let start = Instant::now();
            let reply = desk.call(0, name, args).unwrap();
            (reply, start.elapsed().as_secs_f64() * 1e6)
        };
        let whole = Instant::now();
        let (first, time) = timed(&mut desk, "reuse_exact", terms("watch", &watch, 1, 32));
        seen.first = time;
        let resume = &first["resume"];
        let (repriced, time) = timed(&mut desk, "reuse_exact", terms("resume", resume, 2, 32));
        seen.reprice = time;
        assert_eq!((&repriced["ids"], &repriced["sources"]), (&first["ids"], &first["sources"]));
        let (_, time) = timed(&mut desk, "commit_exact", json!({"ticket":repriced["ticket"],"summary":true}));
        seen.commit = time;
        let order = full_sort(count, None);
        pay(&order[..32], &mut expected);
        assert!(desk.ledger() == expected, "the first page was paid otherwise");
        let mut rest = order[32..].to_vec();
        if let Some(gone) = gone {
            let line = format!("cancel j{} p\n", 10000 + gone);
            desk.append(&line);
            expected += &line;
            rest = full_sort(count, Some(gone)).into_iter().filter(|i| !order[..32].contains(i)).collect();
        }
        for (at, page) in rest.chunks(512).enumerate() {
            let (plan, time) = timed(&mut desk, "reuse_exact", terms("resume", resume, 2, 512));
            if at == 0 {
                seen.resume = time;
            }
            desk.call(0, "commit_exact", json!({"ticket":plan["ticket"],"summary":true})).unwrap();
            pay(page, &mut expected);
            seen.pages += 1;
        }
        seen.all = whole.elapsed().as_secs_f64() * 1e6;
        assert!(desk.ledger() == expected, "the ledger differs from paying the full sort");
        let end = desk.call(0, "reuse_exact", terms("resume", resume, 2, 512)).unwrap();
        assert_eq!(end["eligible"], false);
        seen.searches = since(before, Search::Watched);
        seen.jobs = since(before, Search::Job);
        assert_eq!(since(before, Search::Market), 0);
        seen
    }

    // Tools try every statement before they write, so only here does the ledger itself refuse a later one.
    #[test]
    fn a_batch_refused_by_the_ledger_ends_watches_only_if_another_process_wrote_before_it_was_read_again() {
        // Not moved away, the ledger is read again at once. Otherwise only after what others wrote.
        for (moved, others) in [(false, ""), (true, ""), (true, "deposit p 1\n")] {
            let ids = json!({"prefix":"j","first":"000","count":256});
            let mut ledger = base(1);
            (0..256).for_each(|i| writeln!(ledger, "offer j{i:03} p 30 {}", proof(0)).unwrap());
            let mut desk = Desk::new(&format!("refused-{moved}-{}", others.len()), 6, &ledger);
            let phases = desk.call(0, "watch_phases", json!({"ids":ids})).unwrap()["watch"].take();
            let offers = desk.call(1, "offer_changes", json!({})).unwrap()["revision"].take();
            let activity = desk.call(2, "watch_activity", json!({"payers":["p"]})).unwrap()["watch"].take();
            let earnings = json!({"who":"m","ids":ids,"cost":[{"count":256,"cost":1}],"summary":true,
                "revision":"latest","watch":true});
            let earnings = desk.call(3, "earnings", earnings).unwrap()["watch"].take();
            let news = |since: &Value| json!({"who":"m","cost":0,"since":since});
            let poll = desk.call(4, "subscribe", news(&json!("start"))).unwrap()["poll"].take();
            let exact = json!({"candidates":["j000"],"unit_cost":1,"min_margin":1,"prepare":true});
            let ticket = desk.call(5, "reuse_exact", exact).unwrap()["ticket"].take();
            let revision = desk.market.deals.read_versioned().unwrap().1;
            let (path, aside) = (desk.dir.join("market.deals"), desk.dir.join("aside"));
            let sample = |_: &deals::Ledger| {
                if moved {
                    _ = std::fs::rename(&path, &aside);
                }
            };
            let parts = ["reuse j001 m src0\noffer j900 p 5\ncancel j002 p", "nonsense"];
            let refused = desk.market.deals.add_parts_observed(&parts, &revision, sample, |_, _| ());
            assert!(refused.unwrap_err().starts_with("statement 4: "));
            if moved {
                assert!(desk.market.deals.read().is_err());
                std::fs::rename(&aside, &path).unwrap();
            }
            assert_eq!(desk.ledger(), ledger);
            desk.append(others);
            let news = desk.call(4, "subscribe", news(&poll)).unwrap();
            assert_eq!(news["unchanged"], true, "{news}");
            let paid = desk.call(5, "commit_exact", json!({"ticket":ticket}));
            assert_eq!(paid.is_ok(), others.is_empty(), "the ticket is for one revision");
            if paid.is_err() {
                desk.append("reuse j000 m src0\n");
            }
            for (slot, tool, args, field, told, code) in [
                (0, "phase_changes", json!({"watch":phases}), "changes", None, "watch_expired: "),
                (
                    1,
                    "offer_changes",
                    json!({"since":offers}),
                    "removed",
                    Some(json!(["j000"])),
                    "offer_watch_expired: ",
                ),
                (2, "activity_changes", json!({"watch":activity}), "changes", None, "activity_watch_expired: "),
                (3, "earnings_changes", json!({"watch":earnings}), "changes", None, "earnings_watch_expired: "),
            ] {
                let answer = desk.call(slot, tool, args);
                if !others.is_empty() {
                    assert!(answer.as_ref().is_err_and(|error| error.starts_with(code)), "{tool} {answer:?}");
                    continue;
                }
                let answer = answer.unwrap();
                let is_empty = |news: &Value| *news == json!([]) || *news == json!({});
                assert!(told.map_or(!is_empty(&answer[field]), |told| answer[field] == told), "{tool} {answer}");
                let next =
                    if slot == 1 { json!({"since":answer["revision"]}) } else { json!({"watch":answer["watch"]}) };
                let again = desk.call(slot, tool, next).unwrap();
                assert!(is_empty(&again[field]), "{tool} told twice: {again}");
            }
        }
    }

    #[test]
    fn a_watch_is_searched_once_for_all_its_pages() {
        for count in [600, 5000] {
            let seen = settle(&format!("pages{count}"), count, None);
            assert_eq!((seen.searches, seen.jobs), (1, count));
            assert_eq!(seen.pages, (count - 32).div_ceil(512));
            // A cancelled job costs one more search, and its pages again none.
            assert_eq!(settle(&format!("pages-gone{count}"), count, Some(count - 7)).searches, 2);
        }
    }

    #[test]
    #[ignore = "a measurement"]
    fn the_price_of_64_pages() {
        println!("under mode=alone processes=1 sessions=1 at_once=1 span=first-read-to-last-payment");
        for (name, gone) in [("steady", None), ("cancelled", Some(32000))] {
            let all: Vec<Phases> = (0..9).map(|i| settle(&format!("m-{name}{i}"), 32768, gone)).collect();
            for (what, value) in [
                ("first", (|p| p.first) as fn(&Phases) -> f64),
                ("reprice", |p| p.reprice),
                ("commit32", |p| p.commit),
                ("resume512", |p| p.resume),
                ("all", |p| p.all),
            ] {
                let mut times: Vec<f64> = all.iter().map(value).collect();
                println!("measured pages.{name}.{what}.p50 {:.0} us", middle(&mut times, 50));
                println!("measured pages.{name}.{what}.p95 {:.0} us", middle(&mut times, 95));
            }
            println!("measured pages.{name}.searches {} searches/watch", all[0].searches);
            println!("measured pages.{name}.jobs {} jobs/watch", all[0].jobs);
            println!("answered pages.{name}.pages = {}", all[0].pages);
        }
    }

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
}
