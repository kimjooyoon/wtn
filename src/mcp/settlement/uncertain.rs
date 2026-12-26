use super::*;

const UNCERTAIN_ROUNDS: u64 = 160;

// Kinds: every ticket written, others write after it, the end of the write is lost, and another maker takes that end.
fn uncertain_round(round: u64, dice: &mut Dice) -> [u64; 8] {
    let slots = 2 + dice.roll(5) as usize;
    let sizes: Vec<usize> =
        (0..slots).map(|_| 1 + dice.roll(if round.is_multiple_of(8) { 40 } else { 4 }) as usize).collect();
    let jobs: usize = sizes.iter().sum();
    let hash = proof();
    let mut ledger =
        format!("deposit p 100000\noffer src p 10 {hash}\nprove src m 78\noffer other p 10 {hash}\nprove other z 78\n");
    for i in 0..jobs {
        ledger += &format!("offer j{i:03} p 20 {hash}\noffer k{i:03} p 20 {hash}\n");
    }
    let mut router = Router::new(&format!("uncertain-{round}"), slots, &ledger, false);
    let mut from = 0;
    let plans: Vec<_> = (0..slots)
        .map(|slot| {
            let ids: Vec<_> = (from..from + sizes[slot]).map(|i| format!("j{i:03}")).collect();
            from += sizes[slot];
            json!({"slot":slot,"candidates":ids,"unit_cost":1 + slot,"min_margin":1,"limit":64})
        })
        .collect();
    let ranged = dice.roll(2) == 1;
    let plan = router.data(0, "prepare_group", json!({"plans":plans,"group_ticket":true,"range_ids":ranged}));
    let (kind, status) = (dice.roll(4), ["durability", "revision"][dice.roll(2) as usize]);
    let left = if kind < 2 { jobs } else { dice.roll(jobs as u64) as usize };
    let takes = if kind == 3 { 1 + dice.roll((jobs - left) as u64) as usize } else { 0 };
    let path = router.path();
    let start = ledger.len();
    FAULT.set(Some(Box::new(move || {
        let mut now = std::fs::read_to_string(&path).unwrap();
        let end = now[start..].split_inclusive('\n').take(left).map(str::len).sum::<usize>();
        now.truncate(start + end);
        match kind {
            1 => now += "deposit q 5\nreuse k000 z other\ncancel k001 p\n",
            3 => (left..left + takes).for_each(|i| now += &format!("reuse j{i:03} z other\nreuse k{i:03} m src\n")),
            _ => {}
        }
        std::fs::write(&path, now).unwrap();
        format!("written but {status} uncertain: injected")
    })));
    let observe = dice.roll(4) != 0;
    let pay = json!({"tickets":plan["group_ticket"],"range_ids":ranged,"observe_on_error":observe});
    let answer = router.ask(0, "commit_group", pay.clone());
    assert!(FAULT.take().is_none(), "the group was not written: {answer}");
    let result = &answer["structuredContent"];
    assert_eq!((&answer["isError"], &result["retry"]), (&json!(true), &json!(false)));
    assert_eq!(result["status"], format!("{status}_uncertain"));
    assert!(result.get("next_revision").is_none());
    let ids = expand(&result["verify_ids"]);
    assert_eq!(ids, (0..jobs).map(|i| format!("j{i:03}")).collect::<Vec<_>>());
    let after = router.ledger();
    let mut fresh = Market::connect(router.dir.to_str().unwrap());
    fresh.deals = fresh.deals.with_cache(router.dir.join("fresh"));
    let truth = fresh.deals.read().unwrap();
    let mut from = 0;
    let open: Vec<Vec<String>> = sizes
        .iter()
        .filter_map(|n| {
            let part = ids[from..from + n].to_vec();
            from += n;
            part.iter().any(|id| !paid_to(truth, id, "m")).then_some(part)
        })
        .collect();
    let reward = |n: usize| 9 + 19 * n as u64;
    let same_total = truth.purse(&deals::Place::Person("m".into())).sum() == reward(jobs) && !open.is_empty();
    let observed = if observe {
        result["observed"].clone()
    } else {
        assert!(result.get("observed").is_none());
        let query = json!({"who":"m","ids":result["verify_ids"],"cost":result["verify_costs"],"summary":true});
        let full = router.data(0, "earnings", query);
        let again = observe_uncertain(&mut router.m, result).unwrap();
        assert_eq!(full["rows"], again["rows"]);
        again
    };
    let recheck = &observed["recheck"];
    let asked = if recheck.is_null() { Vec::new() } else { expand(&recheck["ids"]) };
    assert_eq!(asked, open.concat(), "{result}");
    assert_eq!(router.ask(0, "commit_group", pay)["isError"], true);
    assert_eq!(router.ledger(), after, "an uncertain group is never paid again by itself");
    if !asked.is_empty() {
        let mut query = recheck.clone();
        query["summary"] = true.into();
        let rows = router.data(0, "earnings", query)["rows"].take();
        assert!(rows.as_array().unwrap().iter().all(|row| row[8]["paid"] != row[7]), "{rows}");
        let rest = json!({"candidates":asked,"unit_cost":0,"min_margin":0,"limit":256,"prepare":true});
        let next = router.data(0, "reuse_exact", rest);
        if next["ticket"].is_string() {
            router.data(0, "commit_exact", json!({"ticket":next["ticket"]}));
        }
    }
    let end = router.ledger();
    let truth = router.m.deals.read().unwrap();
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(end.matches(&format!("reuse {id} ")).count(), 1, "{id} is paid once");
        assert!(paid_to(truth, id, if (left..left + takes).contains(&i) { "z" } else { "m" }));
    }
    let mut counts = [0; 8];
    counts[kind as usize] = 1;
    counts[4] = u64::from(same_total);
    counts[5] = slots as u64;
    counts[6] = open.len() as u64;
    counts[7] = u64::from(observe);
    counts
}

#[test]
fn uncertain_group_writes_recheck_only_unproven_tickets_and_never_pay_twice() {
    let counts = rounds(UNCERTAIN_ROUNDS, uncertain_round);
    assert!(counts[..5].iter().all(|n| *n > 10) && counts[6] > 50 && counts[5] > 2 * counts[6], "{counts:?}");
}

#[test]
#[ignore = "replays WTN_UNCERTAIN_ROUND"]
fn replay_uncertain_round() {
    replay("WTN_UNCERTAIN_ROUND", UNCERTAIN_ROUNDS, uncertain_round);
}

#[test]
#[ignore = "a measurement"]
fn uncertain_group_cost() {
    const ROUNDS: usize = 40;
    for (slots, each) in [(8, 1), (8, 64), (64, 64)] {
        for lost in [0, 1, 4] {
            // 0: the reply is observed and rechecked, 1: all of verify_ids is read again.
            let mut times = [Vec::new(), Vec::new()];
            let mut looks = Vec::new();
            let mut seen = [[0; 4]; 2];
            for _ in 0..ROUNDS {
                for full in [false, true] {
                    let mut router = Router::new("uncertain-cost", slots, &offers(slots * each), false);
                    let plans = json!({"plans":ranges(&vec![each; slots]),"group_ticket":true,"range_ids":true});
                    let plan = router.data(0, "prepare_group", plans);
                    let (path, keep) = (router.path(), (slots - lost) * each);
                    let start = router.ledger().len();
                    FAULT.set(Some(Box::new(move || {
                        let mut now = std::fs::read_to_string(&path).unwrap();
                        let end = now[start..].split_inclusive('\n').take(keep).map(str::len).sum::<usize>();
                        now.truncate(start + end);
                        std::fs::write(&path, now).unwrap();
                        "written but durability uncertain: injected".into()
                    })));
                    let pay = json!({"tickets":plan["group_ticket"],"range_ids":true,"observe_on_error":!full});
                    let result = router.ask(0, "commit_group", pay)["structuredContent"].take();
                    router.wire = [0; 2];
                    if !full {
                        let clock = Instant::now();
                        observe_uncertain(&mut router.m, &result).unwrap();
                        looks.push(clock.elapsed().as_nanos() as f64 / 1000.0);
                    }
                    let clock = Instant::now();
                    let (calls, reads, held) = if full {
                        let query =
                            json!({"who":"m","ids":result["verify_ids"],"cost":result["verify_costs"],"summary":true});
                        let rows = router.data(0, "earnings", query)["rows"].take();
                        let open = rows.as_array().unwrap().iter().filter(|row| row[8]["paid"] != row[7]).count();
                        (1, slots * each, open)
                    } else if let Some(recheck) = result["observed"].get("recheck") {
                        let mut query = recheck.clone();
                        query["summary"] = true.into();
                        let rows = router.data(0, "earnings", query)["rows"].take();
                        (1, expand(&recheck["ids"]).len(), rows.as_array().unwrap().len())
                    } else {
                        (0, 0, 0)
                    };
                    times[usize::from(full)].push(clock.elapsed().as_nanos() as f64 / 1000.0);
                    assert_eq!(held, lost);
                    let all = &mut seen[usize::from(full)];
                    [calls, reads, held, router.wire[0]].into_iter().zip(all).for_each(|(n, all)| *all += n);
                }
            }
            say_time(&format!("uncertain.{slots}x{each}.lost{lost}.observe_in_reply"), looks);
            for ((name, times), [calls, reads, held, bytes]) in ["partial", "full"].into_iter().zip(times).zip(seen) {
                let name = format!("uncertain.{slots}x{each}.lost{lost}.{name}");
                println!("measured {name}.extra_calls {} calls", calls / ROUNDS);
                println!("measured {name}.extra_ids {} ids", reads / ROUNDS);
                println!("measured {name}.request {} bytes", bytes / ROUNDS);
                println!("measured {name}.withheld {} %", 100 * held / (ROUNDS * slots));
                say_time(&name, times);
            }
        }
    }
}
