//! A market: the document `market.needs` says what is wanted and made, and `market.deals` who pays whom for it.
//!
//! Every answer of `next` is a line that can be asked as it is, so an agent needs no other question to take part. What
//! says something that only they can know, such as that some work is done, has a `#` before it: so whoever does all that
//! they are told, without a thought, loses nothing.

use std::collections::BTreeSet;

use deals::{Ledger, Phase};
use lines::{Document as _, Store};
use needs::{Document, Held, Known, Statement};

/// All that an agent has to know to take part.
pub const START: &str = "\
wtn FOLDER wait WHO: what WHO can do now, as lines to ask here; if that is nothing new, waits until there is something
wtn FOLDER batch -: does the lines in the input, but for those with a #: take it away if it is true; if the last is `wait WHO`, the same call then waits for what is next
wtn FOLDER next WHO: all that WHO can do, also what was told before; for a start after a break
wtn FOLDER help WORDS: the tools and statements that have these words, such as `help want` to order a text";

const HELP: &str = r#"next WHO: all that somebody can do now, also what `wait` has told already
wait WHO: what is new to do for WHO, as soon as there is something; run it in the background, and its end wakes you. `wait WHO SECONDS` gives up then
buy NEED: offers the cheapest products that meet a need to their makers, but for those that are paid or on their way. If the need says `liked=N`, at least N more of the people who bought a product have to praise it than complain
add STATEMENTS: to the needs or the deals, one on a line
want NAME WHO N RULES: WHO offers N for a text that keeps the rules, and the first one who comes to `give` it is paid at once, without a bond, days to wait or a judge. Rules, with `;` between them: RULES. Nothing to see is never paid, but the rules don't say whether a text is any good
give NAME WHO TEXT: delivers the text that an offer wants, for all to read. In quotes it can have many lines, also in a batch
forget TEXT: loses a text that was added as "~TEXT", for personal data
batch LINES: many of these, one on a line; the answers too, several lines as a JSON string, like those of a text to `give`. It doesn't `wait` at the end if something was refused
key NAME: for a person, in an empty market, gives the admin a key, and then others; from then on everybody has to sign"#;

/// The tools and what can be added by these names, and the names of those that only mention them; or else what has most of
/// these words. All, without words: from a short list of names, new agents asked for each name and read more than this.
fn help(words: &str) -> Result<String, String> {
    let events = deals::EVENTS.iter().map(|event| format!("add {}: {}", event.0, event.2));
    let tools =
        [HELP.replace("RULES.", &format!("{}.", deals::RULES)), needs::TOOL.list(), deals::TOOL.list()].join("\n");
    let lines: Vec<String> =
        tools.lines().map(str::to_string).chain(events).chain([format!("add {}", (needs::TOOL.statement)())]).collect();
    let lines: Vec<String> = lines.into_iter().filter(|line| !line.is_empty()).collect();
    // (`add` is also the name of what has no event after it)
    let named = |line: &String| {
        let mut names = line.split([' ', ':']);
        let (tool, event) = (names.next().unwrap_or_default(), names.next().unwrap_or_default());
        let is_event = event.starts_with(|c: char| c.is_lowercase());
        if is_event { (event.to_string(), format!("add {event}")) } else { (tool.to_string(), tool.to_string()) }
    };
    let is_wanted = |line: &&String| words.split_whitespace().any(|word| word.eq_ignore_ascii_case(&named(line).0));
    let words_in = |line: &&String| {
        let line = line.to_lowercase();
        words.split_whitespace().filter(|word| line.contains(&word.to_lowercase())).count()
    };
    let wanted: Vec<&str> = lines.iter().filter(is_wanted).map(String::as_str).collect();
    if !wanted.is_empty() {
        let others = lines.iter().filter(|line| !is_wanted(line) && words_in(line) > 0).map(|line| named(line).1);
        let others = Vec::from_iter(others).join(", ");
        let more = if others.is_empty() { others } else { format!("\nalso in: {others}") };
        return Ok(wanted.join("\n") + &more);
    }
    // (what has most of them; without words that is all)
    let most = lines.iter().map(|line| words_in(&line)).max().unwrap_or(0);
    let is_found = |line: &&String| (most > 0 || words.is_empty()) && words_in(line) == most;
    let found: Vec<String> = lines.iter().filter(is_found).cloned().collect();
    if !found.is_empty() {
        return Ok(found.join("\n"));
    }
    let names: BTreeSet<&str> = lines.iter().filter_map(|line| line.split([' ', ':']).next()).collect();
    Err(format!("nothing about {words}; there is {}", Vec::from_iter(names).join(", ")))
}

/// How many of each kind `next` shows.
pub const SHOWN: usize = 20;
/// For so many days it says that content came.
const ARRIVED: u64 = 2;
/// How much it shows of the rules for an offer. Anybody can write them, and long ones would cost all who read them.
const RULES: usize = 300;
/// How many of the needs that can't be met now it shows.
const WAITING: usize = 5;

pub struct Market {
    pub needs: Store<Document>,
    pub deals: Store<Ledger>,
}

impl Market {
    /// Makes the documents if the folder has none.
    pub fn open(folder: &str) -> Result<Market, String> {
        let path = |name: &str| format!("{folder}/market.{name}");
        for name in ["needs", "deals"] {
            let file = std::fs::OpenOptions::new().append(true).create(true).open(path(name));
            file.map_err(|e| format!("{}: {e}", path(name)))?;
        }
        Ok(Market { needs: Store::new(&path("needs")), deals: Store::new(&path("deals")) })
    }

    /// Gives somebody a key for both documents. The first one that gets one, in an empty market, is the admin, and from
    /// then on everybody signs what they say.
    pub fn key(&mut self, name: &str) -> Result<String, String> {
        let (needs, is_first) = self.needs.key(name)?;
        if !is_first {
            self.needs.add(&needs)?;
        }
        // (if this fails, the same call again does what is missing: a key can be given twice)
        let (deals, is_first) = self.deals.key(name)?;
        if !is_first {
            self.deals.add(&deals)?;
        }
        Ok(format!("{name} has a key here"))
    }

    pub fn ask(&mut self, tool: &str, argument: &str) -> Result<String, String> {
        let one = || argument.split('#').next().unwrap_or_default().trim();
        match tool {
            "next" => {
                let answer = self.next(one(), SHOWN)?;
                self.tell(one(), answer.lines());
                Ok(answer)
            }
            "wait" => self.wait(one()),
            "help" => help(one()),
            "buy" => {
                let offers = self.offers(one())?;
                deals::TOOL.ask(&mut self.deals, "add", &offers.join("\n"))?;
                let deals = self.deals.read()?;
                let said =
                    |offer: &String| format!("{}{}", offer.replacen("offer", "offered", 1), warnings(deals, offer));
                Ok(offers.iter().map(said).collect::<Vec<_>>().join("\n"))
            }
            "add" => self.add(argument),
            "want" => self.want(argument),
            "give" => {
                let wrong = r#"give NAME WHO TEXT; in a batch on one line, as "LINE\nLINE" if it has many"#;
                let (name, rest) = argument.trim_start().split_once([' ', '\n']).ok_or(wrong)?;
                let (who, text) = rest.trim_start().split_once([' ', '\n']).ok_or(wrong)?;
                self.add(&format!("prove {name} {who} {}", hex(text)))?;
                Ok(format!("{name} is paid to {who}"))
            }
            "diff" => {
                let statements: Vec<&str> =
                    argument.lines().map(|line| line.trim_start().trim_start_matches("add ")).collect();
                needs::TOOL.ask(&mut self.needs, tool, &statements.join("\n"))
            }
            "forget" => needs::TOOL.ask(&mut self.needs, tool, argument),
            "batch" => Ok(self.batch(argument)),
            "why" => needs::TOOL
                .ask(&mut self.needs, tool, one())
                .or_else(|error| deals::TOOL.ask(&mut self.deals, "claim", one()).map_err(|_| error)),
            // (the statement and the question have the same name)
            "claim" if one().contains(' ') => self.add(&format!("claim {}", one())),
            _ if deals::TOOL.questions.iter().any(|question| question.name == tool) => {
                deals::TOOL.ask(&mut self.deals, tool, argument)
            }
            _ if needs::TOOL.questions.iter().any(|question| question.name == tool) => {
                needs::TOOL.ask(&mut self.needs, tool, argument)
            }
            // (whoever leaves out the `add` means it)
            _ => self.add(&format!("{tool} {argument}")).map_err(|error| match error.contains("no kind") {
                true => format!("no tool {tool}: ask `help WORDS`"),
                false => error,
            }),
        }
    }

    fn batch(&mut self, calls: &str) -> String {
        let calls = whole(calls);
        let calls: Vec<_> = lines::calls(&calls).filter(|(tool, _)| !tool.starts_with('#')).collect();
        let mut answers: Vec<String> = Vec::new();
        for (at, (tool, argument)) in calls.iter().enumerate() {
            let is_refused = answers.iter().any(|answer| answer.starts_with("error: "));
            answers.push(lines::say(lines::line(match *tool {
                "batch" => Err("no batch in a batch".into()),
                "wait" if at + 1 < calls.len() => Err("wait has to be the last line".into()),
                "wait" if is_refused => Err("didn't wait, since something was refused".into()),
                "want" | "give" => unquoted(argument).and_then(|argument| self.ask(tool, &argument)),
                tool => self.ask(tool, argument),
            })));
        }
        answers.join("\n")
    }

    /// The first word says which document it is. Lines for both at once could be added by halves.
    fn add(&mut self, statements: &str) -> Result<String, String> {
        let first = |line: &str| line.split_whitespace().next().unwrap_or_default().to_string();
        let words: BTreeSet<String> = statements.lines().map(first).filter(|word| !word.is_empty()).collect();
        let event = |word: &String| deals::EVENTS.iter().any(|event| event.is_called(word));
        let events = words.iter().filter(|word| event(word)).count();
        match events {
            0 => needs::TOOL.ask(&mut self.needs, "add", statements),
            all if all == words.len() => {
                // (what is paid is gone, so this is asked before)
                for line in statements.lines().filter(|line| !line.contains('#')) {
                    let (["pay", _, who, ..] | ["deposit" | "grant", who, ..] | ["offer", _, _, _, who, ..]) =
                        line.split_whitespace().collect::<Vec<_>>()[..]
                    else {
                        continue;
                    };
                    let deals = self.deals.read()?;
                    if let Some(other) = deals.like(who).filter(|_| !deals.knows(who)) {
                        return Err(format!(
                            "{who} is new here, and {other} isn't: nothing was added. If you mean {who}, add `# new` at the end of `{line}`"
                        ));
                    }
                }
                let added = deals::TOOL.ask(&mut self.deals, "add", statements)?;
                // What a judge found wrong concerns all who may buy it, also before the payer comes back. (If only the
                // payer's key can write it down, it waits for them.)
                for line in statements.lines().filter(|line| line.starts_with("refute ")) {
                    let claim = self.deals.read()?.find(line.split_whitespace().nth(1).unwrap_or_default());
                    _ = claim.map(|claim| self.sync(&claim.payer));
                }
                Ok(added)
            }
            _ => Err("these belong to both documents: add those for the needs and those for the deals apart".into()),
        }
    }

    /// Offers a reward for text that keeps some rules.
    fn want(&mut self, argument: &str) -> Result<String, String> {
        let words: Vec<&str> = argument.trim().splitn(4, ' ').collect();
        let [name, who, reward, rules] = words[..] else { return Err("want NAME WHO N RULES".into()) };
        let proof = deals::hash(rules.as_bytes());
        self.add(&format!("check {}\noffer {name} {who} {reward} check-{proof}", hex(rules)))?;
        // (who pays for anything may get it)
        let is_any = self.deals.read()?.attempt(name, &hex("."))?;
        let hint = if is_any { " # a dot would be paid: say what it `has`, or how many words at least" } else { "" };
        Ok(format!("offered {name}: {rules}{hint}"))
    }

    /// The offers that are still to be made to meet a need.
    pub fn offers(&mut self, need: &str) -> Result<Vec<String>, String> {
        let deals = self.deals.read()?;
        let hint = |error: String| {
            let is_name = !need.contains(' ') && !error.contains("not a need");
            let more = "; first say `need NAME by WHO wants THING liked=N`, then buy NAME";
            error + if is_name { "" } else { more }
        };
        let offers = open_offers(self.needs.read()?, deals, need, &Known::default()).map_err(hint)?;
        let (offers, free): (Vec<_>, Vec<_>) = offers.into_iter().partition(|line| line.starts_with("offer "));
        let free: String = free.iter().map(|line| format!("; {line}")).collect();
        if offers.is_empty() {
            Err(format!("nothing is left to buy for {need}: what it wants is there or on its way{free}"))
        } else {
            Ok(offers)
        }
    }

    /// What came of somebody's purchases and isn't in the needs yet. It counts only if the maker of the product did the
    /// work: whoever deals with a friend in the name of somebody else's product says nothing about that product.
    pub fn records(&mut self, who: &str) -> Result<Vec<String>, String> {
        let deals = self.deals.read()?;
        let needs = self.needs.read()?;
        let is_made = |(id, _): &(String, String)| {
            let product = id.rsplit('.').next().unwrap_or_default();
            let made = |s: &Statement, _| {
                s.kind == "product" && !s.retracted && deals.find(id).is_some_and(|claim| claim.by == s.by)
            };
            needs.get(product, made) == Some(true)
        };
        // (they are written down all at once, so before one that is there no other is missing)
        let new = |(_, record): (String, String)| {
            let name = record.split(' ').nth(1)?;
            let (free, is_there) = own_name(needs, name, who)?;
            (!is_there).then(|| record.replacen(name, &free, 1))
        };
        Ok(deals::ended(deals, who, 0..deals.day + 1).filter(is_made).map_while(new).collect())
    }

    /// Writes down what came of somebody's purchases.
    pub fn sync(&mut self, who: &str) -> Result<(), String> {
        match self.records(who)? {
            none if none.is_empty() => Ok(()),
            records => needs::TOOL.ask(&mut self.needs, "add", &records.join("\n")).map(|_| ()),
        }
    }

    /// As many of each kind as `shown`.
    pub fn next(&mut self, who: &str, shown: usize) -> Result<String, String> {
        if who.is_empty() {
            return Err("next needs a name".into());
        }
        // What came of their purchases is a fact, and nobody has to be asked to write it down. (If it can't be done here,
        // they are told.)
        let unwritten = self.sync(who).err();
        let deals = self.deals.read()?;
        let todo = deals::todo(deals, who);
        let is_safe = |event: &str| event.starts_with("cancel ");
        let line =
            |(event, why): (String, String)| format!("{}add {event} # {why}", if is_safe(&event) { "" } else { "# " });
        let mut lines: Vec<String> = todo.take(shown).map(line).collect();
        // Who has a part in a dispute says what they know, and a judge reads it with the need and the product.
        let needs = self.needs.read()?;
        let list = if deals.judges.contains(who) { "disputes".to_string() } else { format!("of {who}") };
        let disputes = deals.list(&list, "").filter(|(.., claim)| claim.phase == Phase::Disputed);
        for (_, id, claim) in disputes.take(shown) {
            let sides = BTreeSet::from([&claim.payer, &claim.by, &claim.disputed_by]);
            for side in sides {
                let Some((name, is_there)) = own_name(needs, &format!("{id}.{side}"), side) else { continue };
                if is_there && side != who {
                    lines.push(format!("why {name} # what {side} says of {id}, in their own words"));
                } else if !is_there && side == who {
                    let about = [id.split('.').next(), id.rsplit('.').next()].into_iter().flatten();
                    let about: String = about
                        .filter(|name| needs.get(name, |_, _| ()).is_some())
                        .map(|name| format!(" {name}"))
                        .collect();
                    let from = if about.is_empty() { "" } else { " from" };
                    let due = Ledger::due(&claim);
                    lines.push(format!("# add context {name} by {who}{from}{about} \"TEXT: why you are right, for the judge of {id}, before day {due}\""));
                }
            }
        }
        for (id, claim) in deals.offers(who, true, u64::MAX).take(shown) {
            let (proof, pays) = (&claim.proof, claim.amount - deals::fee(claim.amount));
            if let Some(rules) = deals.rules(proof) {
                let short: String = rules.chars().take(RULES).collect();
                let rest =
                    if short.len() < rules.len() { format!(" .. `rules {proof}` has all") } else { String::new() };
                lines.push(format!(
                    "# give {id} {who} TEXT # pays {pays} at once, {} less the fee, if TEXT is as follows: {short}{rest}",
                    claim.amount
                ));
                continue;
            }
            lines.push(format!(
                "# add prove {id} {who} HEX # pays {pays} at once, if HEX is the content that {proof} wants"
            ));
        }
        let is_new = |claim: &deals::Claim| deals.day < claim.since + ARRIVED;
        let came =
            deals.bought(who).take_while(|(_, claim)| is_new(claim)).filter(|(_, claim)| claim.content.is_some());
        lines.extend(came.take(shown).map(|(id, claim)| format!("read {id} # it came from {}", claim.by)));
        lines.extend(unwritten.map(|why| format!("# what came of your purchases can't be written down: {why}")));

        let mut has = deals.purse(&deals::Place::Person(who.into())).sum();
        let (mut buys, mut waits) = (Vec::new(), Vec::new());
        let (document, known) = (self.needs.ready(["gaps"])?, Known::default());
        for need in document.needs_of(who, true, usize::MAX).chain(document.needs_of(who, false, WAITING)) {
            if buys.len() == shown {
                break;
            }
            let offers = match open_offers(document, deals, &need, &known) {
                Ok(offers) => offers,
                Err(why) => {
                    waits.push(format!("# {need} has to wait: {why}"));
                    continue;
                }
            };
            let (offers, free): (Vec<_>, Vec<_>) = offers.into_iter().partition(|line| line.starts_with("offer "));
            waits.extend(free);
            let cost: u64 = offers.iter().filter_map(|offer| offer.split(' ').nth(3)?.parse::<u64>().ok()).sum();
            let refused = offers.iter().find_map(|offer| deals.check(offer).err());
            match refused.or((cost > has).then(|| format!("it costs {cost}, and {who} has {has}"))) {
                Some(why) => waits.push(format!("# {need} has to wait: {why}")),
                None if offers.is_empty() => {}
                None => {
                    // (all of these can be bought, and not only each of them)
                    has -= cost;
                    let warnings: String = offers.iter().map(|offer| warnings(deals, offer)).collect();
                    buys.push(format!("buy {need} # costs {cost}{}", warnings.replace(" #", ";")));
                }
            }
        }
        waits.truncate(WAITING);
        lines.extend(buys.into_iter().chain(waits));

        for gap in document.gaps(5, 1).missing {
            let (thing, people) = (gap.thing, gap.people);
            lines.push(format!(
                "# a product that gives {thing} would help {people} people; diff STATEMENTS tells what one would change"
            ));
        }
        Ok(if lines.is_empty() { format!("# nothing to do for {who}") } else { lines.join("\n") })
    }
}

/// The calls of a batch, with each text to `give` on one line, also if its quotes go over many. Else its first line alone
/// could be what an offer wants, and is paid.
fn whole(calls: &str) -> String {
    let (mut whole, mut is_open) = (String::new(), false);
    for line in calls.lines() {
        whole += if is_open { "\\n" } else { "\n" };
        whole += line;
        // (a text in quotes starts with one: `5" of rain` is as it is)
        let is_odd = line.replace(r#"\""#, "").matches('"').count() % 2 == 1;
        is_open ^= is_odd && (is_open || line.trim_start().starts_with("give ") && line.contains(" \""));
    }
    whole
}

/// What ends with a text in quotes, with the text as it is meant: in a batch, no shell takes the quotes away.
fn unquoted(argument: &str) -> Result<String, String> {
    let Some((before, text)) = argument.split_once(" \"") else { return Ok(argument.into()) };
    match format!("\"{text}").parse::<lines::Value>().ok().as_ref().and_then(|text| text.as_str()) {
        Some(text) => Ok(format!("{before} {text}")),
        None => Err(r#"a text in quotes is all that follows, as "LINE\nLINE""#.into()),
    }
}

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn name(need: &str, round: usize, product: &str) -> String {
    match round {
        0 => format!("{need}.{product}"),
        _ => format!("{need}.{round}.{product}"),
    }
}

/// What was bought for a need, and is under way or done. If the need comes back, only what was offered since then counts,
/// and what still has to be taken or judged: no one buys more from a maker who doesn't deliver.
fn held(document: &Document, deals: &Ledger, need: &str) -> Held {
    let mut held = Held::default();
    let Some((payer, every)) = document.get(need, |need, _| (need.by.to_string(), need.every)) else { return held };
    let start = format!("{need}.");
    for (id, claim) in deals.called(need).filter(|(id, _)| id.starts_with(&start)) {
        let is_new = every.is_none_or(|days| deals.day < claim.offered + days);
        let counts = match claim.phase {
            Phase::Offered | Phase::Disputed => true,
            Phase::Open | Phase::Paid => is_new,
            _ => false,
        };
        // (`a.b.product` is for the need `a.b`, and not for `a`)
        let (round, product) = id[start.len()..].rsplit_once('.').unwrap_or(("0", &id[start.len()..]));
        if !counts || claim.payer != payer || round.parse::<usize>().is_err() {
            continue;
        }
        // (also if its maker has retracted it)
        document.get(product, |product, _| {
            if product.kind == "product" && product.by == claim.by {
                let names = |things: &[&str]| things.iter().map(|thing| thing.to_string()).collect::<Vec<_>>();
                held.gives.extend(names(&product.gives));
                held.cost += product.cost.unwrap_or(0).max(deals::least());
                if claim.phase != Phase::Paid {
                    held.takes.extend(names(&product.takes));
                }
            }
        });
    }
    held
}

/// What a product gives, if that is one thing with a name like `sha256-HASH` or `check-HASH`. Then the ledger can see
/// whether it came.
fn proof(deals: &Ledger, product: &Statement) -> Option<String> {
    match product.gives[..] {
        [thing] if deals.proof(thing).is_ok() => Some(thing.to_string()),
        _ => None,
    }
}

/// The first name like this one that is free, or theirs already.
fn own_name(needs: &Document, name: &str, who: &str) -> Option<(String, bool)> {
    let by = |name: &str| needs.get(name, |s, _| s.by == who);
    let free = needs::names(name).find(|name| by(name) != Some(false))?;
    let is_there = by(&free).is_some();
    Some((free, is_there))
}

/// Is this the record of a purchase of this product at its price? Else a rival could ruin a name, and a friend make one,
/// with a word. `Some(true)`: whoever paid may say what they like. `Some(false)`: who got nothing can only complain.
fn bought(deals: &Ledger, product: &Statement, said: &Statement) -> Option<bool> {
    let cost = product.cost.unwrap_or(0);
    if cost == 0 {
        // (it can't be bought, so everybody is heard)
        return Some(true);
    }
    let id = deals::ENDS.iter().find_map(|end| Some(said.name.rsplit_once(end)?.0))?;
    let is_it = |claim: &deals::Claim| claim.payer == said.by && claim.by == product.by && claim.amount >= cost;
    let claim = deals.find(id).filter(is_it).filter(|_| id.rsplit('.').next() == Some(product.name))?;
    match claim.phase {
        Phase::Paid => Some(true),
        Phase::Refuted | Phase::Ignored => Some(false),
        _ => None,
    }
}

/// Who sells can have a name like that of somebody better known, or a new name for what was found wrong.
fn warnings(deals: &Ledger, offer: &str) -> String {
    let maker = offer.split(' ').nth(4).unwrap_or_default();
    let alike = deals.like(maker).map_or(String::new(), |other| format!(" # {maker} isn't {other}"));
    match deals.lost(maker) {
        0 => alike,
        n => format!("{alike} # {maker} lost {n} disputes"),
    }
}

/// The offers that are still to be made to meet a need, and what to say if something free isn't what it seems.
///
/// A name can be used once, by anybody. So that nobody can stop an order by taking its names, it gets a number then.
fn open_offers(document: &Document, deals: &Ledger, need: &str, known: &Known) -> Result<Vec<String>, String> {
    // Who can neither prove what they sell nor has the bond for it would keep the buyer waiting for nothing.
    let can_take = |product: &Statement| {
        deals.purse(&deals::Place::Person(product.by.into())).sum()
            >= deals::bond(product.cost.unwrap_or(0).max(deals::least()))
            || proof(deals, product).is_some()
    };
    let is_heard = |product: &Statement, said: &Statement| bought(deals, product, said);
    let order = needs::offers(document, need, &held(document, deals, need), known, can_take, is_heard)?;
    let comes_back = document.get(need, |need, _| need.every.is_some()) == Some(true);
    let open = order.iter().filter_map(|line| {
        if line.starts_with("# add ") {
            return Some(line.clone());
        }
        let [_, id, payer, cost, maker] = line.split(' ').collect::<Vec<_>>()[..] else { return None };
        let product = id.rsplit('.').next()?;
        let cost = cost.parse::<u64>().ok()?.max(deals::least());
        let name = (0..).map(|round| name(need, round, product)).find(|name| !deals.has(name))?;
        let proof = document
            .get(product, |product, _| proof(deals, product))
            .flatten()
            .map(|proof| format!(" {proof}"))
            .unwrap_or_default();
        Some(format!("offer {name} {payer} {cost} {maker}{proof}"))
    });
    let open: Vec<String> = open.collect();
    if comes_back
        && let Some(offer) = open.iter().find(|offer| offer.starts_with("offer ") && offer.split(' ').count() > 5)
    {
        let thing = offer.rsplit(' ').next().unwrap_or_default();
        return Err(format!("what meets {thing} once does so for ever, and everybody can read it then"));
    }
    Ok(open)
}

/// For tests: where all tokens are.
#[cfg(test)]
impl Market {
    pub fn ledger(&mut self) -> &Ledger {
        self.deals.read().unwrap()
    }

    pub fn document(&mut self) -> &Document {
        self.needs.read().unwrap()
    }
}
