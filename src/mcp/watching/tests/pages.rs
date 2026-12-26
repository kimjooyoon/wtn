use super::*;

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
            (1, "offer_changes", json!({"since":offers}), "removed", Some(json!(["j000"])), "offer_watch_expired: "),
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
            let next = if slot == 1 { json!({"since":answer["revision"]}) } else { json!({"watch":answer["watch"]}) };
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
