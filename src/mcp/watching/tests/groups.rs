use super::*;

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
                    if events.lines().count() as u64 != own["count"].as_u64().unwrap_or(events.lines().count() as u64) {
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
                    && (desk.call(slot, "commit_exact", json!({"ticket":ticket})).is_ok() || desk.ledger() != before)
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
