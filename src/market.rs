//! A market: the document `market.needs` says what is wanted and made, and `market.deals` who pays whom for it.
//!
//! Every answer of `next` is a line that can be asked as it is, so an agent needs no other question to take part. What
//! says something that only they can know, such as that some work is done, has a `#` before it: so whoever does all that
//! they are told, without a thought, loses nothing.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use deals::{Claim, Ledger, Phase};
use lines::{Document as _, Store};
use needs::{Document, Held, Known, Statement};

/// All that an agent has to know to take part.
pub const START: &str = "\
wtn FOLDER wait WHO: what WHO can do now, as lines to ask here; if that is nothing new, waits until there is something
wtn FOLDER batch -: does the lines in the input, but for those with a #: take it away if it is true; if the last is `wait WHO`, the same call then waits for what is next
wtn FOLDER next WHO: all that WHO can do, also what was told before; for a start after a break
wtn FOLDER help WORDS: the tools and statements that have these words";

/// A whole trade, so that nobody has to ask for each word of it. A test does what it says.
pub const TRADE: &str = "\
trade: one from start to end. Bob sells, and needs 4 times the price as a bond: `add deposit bob 100`, `add product p by bob gives x cost=5`. Ann buys: `add deposit ann 100`, `add need n by ann wants x`, `buy n`. Bob delivers it: `give n.p bob The work`, and all can `read n.p`; if he never does, `next ann` tells in a few days how to take it back. He is paid 7 times `add day` later, unless Ann objects: `add dispute n.p ann \"It is empty\"`. Then a judge, whom `add judge jo` made one, says `add clear n.p jo` or `add refute n.p jo`. What Ann says of it counts for others who buy: `add complaint c by ann about p`, until `add retract c by ann`. A text that keeps rules is paid at once: `want t ann 5 words <= 9; has blue`, `give t bob The blue sky`. If all have to sign, each starts with `key NAME`";

const HELP: &str = r#"next WHO: all that somebody can do now, also what `wait` has told already
wait WHO: what is new to do for WHO, as soon as there is something; run it in the background, and its end wakes you. `wait WHO SECONDS` gives up then
buy NEED: offers the cheapest products that meet a need to their makers, but for those that are paid or on their way. It takes twice the price, as what is left is for a dispute. If the need says `liked=N`, a product needs praise of at least N: 1 for each buyer who paid, less 1 for each who complained, won a dispute or got no answer. `why PRODUCT` tells the praise
add STATEMENTS: to the needs or the deals, one on a line
want NAME WHO N RULES: WHO offers N for a text that keeps the rules, and the first one who comes to `give` it is paid at once, without a bond, days to wait or a judge. Rules, with `;` between them: RULES. Nothing to see is never paid, but the rules don't say whether a text is any good
give NAME WHO TEXT: delivers the text that an offer wants, for all to read. If people judge it, that also says that it is done, and sets the bond aside; `add claim NAME WHO` does that without a text. In quotes it can have many lines, also in a batch
forget TEXT: loses a private text, such as personal data, that was added as "~TEXT" in a statement
batch LINES: many of these, one on a line; the answers too, several lines as a JSON string, like those of a text to `give`. It doesn't `wait` at the end if something was refused
key NAME [KEY]: makes a key on this computer. In an empty market NAME is the admin then, and from then on everybody has to sign. Others do it where they are, and are told what the admin has to do to let them in"#;

/// The tools and what can be added by these names, and the names of those that only mention them; or else what has most of
/// these words. All, without words: from a short list of names, new agents asked for each name and read more than this.
fn help(words: &str) -> Result<String, String> {
    let events = deals::EVENTS.iter().map(|event| format!("add {}: {}", event.0, event.2));
    let tools =
        [TRADE.into(), HELP.replace("RULES.", &format!("{}.", deals::RULES)), needs::TOOL.list(), deals::TOOL.list()]
            .join("\n");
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
/// How many makers without the bond it names, if nobody else makes what is wanted.
const POOR: usize = 3;
/// How much it shows of the rules for an offer. Anybody can write them, and long ones would cost all who read them.
const RULES: usize = 300;
/// How many of the needs that can't be met now it shows.
const WAITING: usize = 5;

/// `why` counts the praise of a product only so far.
const COUNTED: i64 = 100;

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
    /// then on everybody signs what they say. Others make theirs where they are, so that nobody else ever has it, and the
    /// admin lets it in.
    pub fn key(&mut self, about: &str) -> Result<String, String> {
        // (an empty document takes any key as its first, and nobody may become the admin of half a market;
        // a line break alone is nothing)
        if self.needs.stamp()?.0 <= 1 {
            let_in(&mut self.deals, about)?;
            let_in(&mut self.needs, about)?;
        } else {
            let_in(&mut self.needs, about)?;
            let_in(&mut self.deals, about)?;
        }
        Ok(format!("{} has a key here", about.split(' ').next().unwrap_or_default()))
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
            "read" => deals::TOOL.ask(&mut self.deals, tool, one()),
            "help" => help(one()),
            "buy" => {
                let offers = self.offers(one())?;
                let payer = offers.iter().find_map(|offer| offer.strip_prefix("offer ")?.split(' ').nth(1));
                let payer = payer.unwrap_or_default();
                let has = self.deals.read()?.purse(&deals::Place::Person(payer.into())).sum();
                if let Some(why) = too_dear(&offers, payer, has) {
                    return Err(why);
                }
                deals::TOOL.ask(&mut self.deals, "add", &offers.join("\n"))?;
                let deals = self.deals.read()?;
                let said = |line: &String| match line.starts_with("offer ") {
                    true => format!("{}{}", line.replacen("offer", "offered", 1), warnings(deals, line)),
                    false => line.clone(),
                };
                Ok(offers.iter().map(said).collect::<Vec<_>>().join("\n"))
            }
            "add" => self.add(argument),
            "want" => self.want(argument),
            "give" => {
                let wrong = r#"give NAME WHO TEXT; in a batch on one line, as "LINE\nLINE" if it has many"#;
                let (name, rest) = argument.trim_start().split_once([' ', '\n']).ok_or(wrong)?;
                let (who, text) = rest.trim_start().split_once([' ', '\n']).ok_or(wrong)?;
                // (people judge what has no rules)
                let is_judged = self.deals.read()?.find(name).is_some_and(|claim| claim.proof.is_empty());
                self.add(&format!("{} {name} {who} {}", if is_judged { "claim" } else { "prove" }, hex(text)))?;
                Ok(match self.deals.read()?.find(name).filter(|_| is_judged) {
                    Some(claim) => format!("given; paid on day {}, unless disputed", Ledger::due(&claim)),
                    None => format!("{name} is paid to {who}"),
                })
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
                .and_then(|answer| {
                    let (document, deals) = (self.needs.read()?, self.deals.read()?);
                    let count = |s: &Statement, _| praise(document, deals, s, COUNTED);
                    let praise = document.get(one(), count).flatten();
                    Ok(answer
                        + &praise.map_or(String::new(), |(n, buyers)| match n < COUNTED {
                            true => format!(", praise {n} from {buyers} buyers"),
                            false => format!(", praise {n} or more"),
                        }))
                })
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
        // (who objects says why in the same line)
        if let Some((event, why)) = statements.trim().split_once(" \"")
            && let ["dispute", id, who] = event.split_whitespace().collect::<Vec<_>>()[..]
        {
            let needs = self.needs.read()?;
            let (name, _) = own_name(needs, &format!("{id}.{who}"), who).ok_or("no name is free for the reason")?;
            let context = format!("context {name} by {who}{} \"{why}", sources(needs, id));
            needs::TOOL.ask(&mut self.needs, "diff", &context)?;
            self.add(event)?;
            self.add(&context)?;
            return Ok("added 2".into());
        }
        let first = |line: &str| line.split_whitespace().next().unwrap_or_default().to_string();
        let words: BTreeSet<String> = statements.lines().map(first).filter(|word| !word.is_empty()).collect();
        let event = |word: &String| deals::EVENTS.iter().any(|event| event.is_called(word));
        let events = words.iter().filter(|word| event(word)).count();
        match events {
            0 => {
                let document = self.needs.read()?;
                let misnamed = statements.lines().take(SHOWN).flat_map(|line| document.misnamed(line));
                let hints: String = misnamed
                    .map(|(thing, others)| {
                        format!("; others say {}, not {thing}, and only the same word meets a need", others.join(", "))
                    })
                    .collect();
                needs::TOOL.ask(&mut self.needs, "add", statements).map(|added| added + &hints).map_err(|error| {
                    let order = error
                        .split(' ')
                        .find(|word| word.contains('.') && error.contains(&format!("{word} isn't defined")));
                    let product = order.and_then(|order| order.rsplit('.').next());
                    product.map_or(error.clone(), |product| format!("{error}; of an order, say the product: {product}"))
                })
            }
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
                // Who judges is told what came of it.
                let judged = match statements.split_whitespace().collect::<Vec<_>>()[..] {
                    ["clear" | "refute", id, who] => self.deals.read()?.find(id).map(|claim| (id, who, claim)),
                    _ => None,
                };
                let Some((id, who, claim)) = judged else { return deals::TOOL.ask(&mut self.deals, "add", statements) };
                let people = BTreeSet::from([who, &claim.by, &claim.payer, &claim.disputed_by]);
                let has = |deals: &Ledger| -> Vec<u64> {
                    people.iter().map(|who| deals.purse(&deals::Place::Person((*who).into())).sum()).collect()
                };
                let before = has(self.deals.read()?);
                let added = deals::TOOL.ask(&mut self.deals, "add", statements)?;
                let deals = self.deals.read()?;
                let gets = people.iter().zip(has(deals)).zip(before).filter(|((_, now), before)| now > before);
                let gets: String = gets.map(|((who, now), before)| format!(", {who} gets {}", now - before)).collect();
                Ok(match deals.find(id).map(|claim| claim.phase) {
                    Some(Phase::Disputed) => format!("{added}; another judge has to find it wrong too"),
                    Some(Phase::Refuted) => format!("{added}; {} isn't paid{gets}", claim.by),
                    _ => format!("{added}; {} is paid in some days{gets}", claim.by),
                })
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
            let is_need =
                !need.contains(' ') && !["not a need", "nothing is called"].iter().any(|why| error.contains(why));
            let more = "; first say `need NAME by WHO wants THING liked=N`, then buy NAME";
            error + if is_need { "" } else { more }
        };
        let offers = open_offers(self.needs.read()?, deals, need, &Known::default(), &HashSet::new()).map_err(hint)?;
        if !offers.iter().any(|line| line.starts_with("offer ")) {
            let free: String = offers.iter().map(|line| format!("; {line}")).collect();
            Err(format!("nothing is left to buy for {need}: what it wants is there or on its way{free}"))
        } else {
            Ok(offers)
        }
    }

    /// As many of each kind as `shown`.
    pub fn next(&mut self, who: &str, shown: usize) -> Result<String, String> {
        if who.is_empty() {
            return Err("next needs a name".into());
        }
        let deals = self.deals.read()?;
        let todo = deals::todo(deals, who);
        let is_safe = |event: &str| event.starts_with("cancel ");
        let needs = self.needs.read()?;
        let line = |(event, why): (String, String)| -> Vec<String> {
            let id = event.split(' ').nth(1).unwrap_or_default();
            let need = first(id);
            // (who wrote what is wanted knows it)
            let says = needs.get(need, |s, _| s.by != who && !s.text.is_empty()).unwrap_or_default();
            let claim = deals.find(id).unwrap_or_default();
            let wanted = (says && !event.starts_with("refute "))
                .then(|| format!("why {need} # what is wanted{}", part(needs, need, id, &claim.by)));
            let inputs = if claim.phase == Phase::Offered { inputs(needs, deals, id, &claim) } else { Vec::new() };
            let missing = |(thing, input): &(String, Option<(String, Claim)>)| match input {
                Some((from, input)) if input.phase == Phase::Offered => {
                    Some(format!("# {id} has to wait: {} hasn't given {thing} yet, as {from}", input.by))
                }
                _ => None,
            };
            if let Some(done) = event.strip_prefix("claim ") {
                if let Some(missing) = inputs.iter().find_map(missing) {
                    return vec![missing];
                }
                // (who works with it sees first what is wrong with it)
                let wrong = |from: &str, input: &Claim| match input.phase {
                    Phase::Open => format!("; if it is wrong: add dispute {from} {who} \"WHY\""),
                    _ => String::new(),
                };
                let inputs = inputs.iter().filter_map(|(thing, input)| input.as_ref().map(|input| (thing, input)));
                let inputs = inputs.map(|(thing, (from, input))| match input.content {
                    Some(_) => format!("read {from} # the {thing} from {}, for {id}{}", input.by, wrong(from, input)),
                    None => format!("# {} says that {thing} is there, without a text: {from}", input.by),
                });
                return wanted.into_iter().chain(inputs).chain([format!("# give {done} TEXT # {why}")]).collect();
            }
            // (who waits for another isn't late, nor on the day when it comes)
            let is_late = |(_, input): &(_, Option<(String, Claim)>)| {
                input.as_ref().is_some_and(|(_, input)| input.phase != Phase::Offered && deals.day > input.since)
            };
            if who == claim.payer && deals.day < Ledger::due(&claim) && !inputs.iter().all(is_late) {
                return Vec::new();
            }
            let given = Some(&claim).filter(|claim| claim.content.is_some() && !event.starts_with("refute "));
            let given = given.map(|claim| format!("read {id} # what {} gave", claim.by));
            let line = format!("{}add {event} # {why}", if is_safe(&event) { "" } else { "# " });
            wanted.into_iter().chain(given).chain([line]).collect()
        };
        let mut lines: Vec<String> = todo.take(shown).flat_map(line).collect();
        // Who has a part in a dispute says what they know, and a judge reads it with the need and the product.
        let list = if deals.judges.contains(who) { "disputes".to_string() } else { format!("in {who}") };
        let disputes = deals.list(&list, "");
        for (_, id, claim) in disputes.take(shown) {
            let sides = BTreeSet::from([&claim.payer, &claim.by, &claim.disputed_by]);
            let mut silent = Vec::new();
            for side in sides {
                let Some((name, is_there)) = own_name(needs, &format!("{id}.{side}"), side) else { continue };
                if is_there && side != who {
                    lines.push(format!("why {name} # what {side} says of {id}, in their own words"));
                } else if !is_there && side == who {
                    let due = Ledger::due(&claim);
                    lines.push(format!("# add context {name} by {who}{} \"TEXT: why you are right, for the judge of {id}, before day {due}\"", sources(needs, &id)));
                } else if !is_there {
                    silent.push(side.as_str());
                }
            }
            if !silent.is_empty() && deals.judges.contains(who) {
                let (today, since) = (deals.day, claim.since);
                lines.push(format!(
                    "# {} said nothing of {id} yet; it is day {today}, and disputed since day {since}",
                    silent.join(" and ")
                ));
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
        let is_new = |claim: &Claim| deals.day < claim.since + ARRIVED;
        // (what people judge was told when it came)
        let came = deals
            .bought(who)
            .take_while(|(_, claim)| is_new(claim))
            .filter(|(_, claim)| claim.content.is_some() && !claim.proof.is_empty());
        lines.extend(came.take(shown).map(|(id, claim)| format!("read {id} # it came from {}", claim.by)));

        let mut has = deals.purse(&deals::Place::Person(who.into())).sum();
        let (mut buys, mut waits) = (Vec::new(), Vec::new());
        let (document, known) = (self.needs.ready(["gaps"])?, Known::default());
        // (who does these lines in turn doesn't buy again what they cancel first)
        let cancelled = |line: &String| {
            let id = line.strip_prefix("add cancel ")?.split(' ').next()?;
            Some((deals.find(id)?.by.to_string(), id.rsplit_once('.')?.1.to_string()))
        };
        let cancelled: HashSet<(String, String)> = lines.iter().filter_map(cancelled).collect();
        for need in document.needs_of(who, true, usize::MAX).chain(document.needs_of(who, false, WAITING)) {
            if buys.len() == shown {
                break;
            }
            let offers = match open_offers(document, deals, &need, &known, &cancelled) {
                Ok(offers) => offers,
                Err(why) => {
                    waits.push(format!("# {need} has to wait: {why}"));
                    continue;
                }
            };
            let (offers, free): (Vec<_>, Vec<_>) = offers.into_iter().partition(|line| line.starts_with("offer "));
            waits.extend(free);
            let cost = cost(&offers);
            let refused = offers.iter().find_map(|offer| deals.check(offer).err());
            match refused.or(too_dear(&offers, who, has)) {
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
        Ok(if lines.is_empty() {
            format!("# nothing to do for {who}; `help trade` shows how to start")
        } else {
            lines.join("\n")
        })
    }
}

fn let_in<D: lines::Document>(store: &mut lines::Store<D>, about: &str) -> Result<(), String> {
    let (statement, is_there) = store.key(about)?;
    if is_there {
        return Ok(());
    }
    let why = |error: String| match statement.split(' ').collect::<Vec<_>>()[..] {
        [_, name, key, _] if about == name && error.contains("has to sign this") => {
            format!("{error}. {name} has a key on this computer now; this lets it in, on the admin's: key {name} {key}")
        }
        _ => error,
    };
    store.add(&statement).map(|_| ()).map_err(why)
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

/// What these offers cost.
fn cost<'a>(offers: impl IntoIterator<Item = &'a String>) -> u64 {
    let offers = offers.into_iter().filter_map(|offer| offer.strip_prefix("offer "));
    offers.filter_map(|offer| offer.split(' ').nth(2)?.parse::<u64>().ok()).sum()
}

/// Why somebody shouldn't make these offers with what they have. Who has nothing left for the stake can't dispute what isn't
/// done, and a maker who sees that is paid for nothing.
fn too_dear(offers: &[String], who: &str, has: u64) -> Option<String> {
    let judged = offers.iter().filter(|offer| !offer.split(' ').next_back().is_some_and(deals::is_proof));
    let (cost, stake) = (cost(offers), cost(judged));
    let more = if stake > 0 { format!(", and to dispute it takes {stake} more") } else { String::new() };
    (cost + stake > has).then(|| format!("it costs {cost}{more}, and {who} has {has}"))
}

/// The need that an order is for.
fn first(id: &str) -> &str {
    id.split('.').next().unwrap_or(id)
}

/// What the next order of a product for a need is called.
fn free_name(deals: &Ledger, need: &str, product: &str) -> String {
    let again = (1..).map(|round| format!("{need}.{round}.{product}"));
    let mut names = std::iter::once(format!("{need}.{product}")).chain(again);
    names.find(|name| !deals.has(name)).unwrap_or_default()
}

/// What an order builds on: each thing that its product takes and the need doesn't have, and the last order for the same
/// need that brings it, if there is one.
fn inputs(document: &Document, deals: &Ledger, id: &str, claim: &Claim) -> Vec<(String, Option<(String, Claim)>)> {
    let (rest, name) = id.rsplit_once('.').unwrap_or_default();
    let need = rest.rsplit_once('.').filter(|(_, round)| round.parse::<usize>().is_ok()).map_or(rest, |(need, _)| need);
    let names = |things: &[&str]| things.iter().map(|thing| thing.to_string()).collect::<Vec<_>>();
    let takes =
        document.get(name, |product, _| if product.by == claim.by { names(&product.takes) } else { Vec::new() });
    let has = document.get(need, |need, _| names(&need.has)).unwrap_or_default();
    let brings = |thing: &str, (id, other): &(String, Claim)| {
        let product = id.rsplit('.').next().unwrap_or_default();
        other.payer == claim.payer
            && matches!(other.phase, Phase::Offered | Phase::Open | Phase::Disputed | Phase::Paid)
            && document.get(product, |product, _| product.by == other.by && product.gives.contains(&thing))
                == Some(true)
    };
    let takes = takes.unwrap_or_default().into_iter().filter(|thing| !has.contains(thing));
    takes.map(|thing| (deals.called(need).find(|order| brings(&thing, order)), thing)).map(|(a, b)| (b, a)).collect()
}

/// What a maker gives for a need, if it isn't what is wanted in the end.
fn part(document: &Document, need: &str, id: &str, maker: &str) -> String {
    let wants = document.get(need, |need, _| need.wants.iter().map(|thing| thing.to_string()).collect::<Vec<_>>());
    let part = |product: &Statement, _| {
        let is_part =
            product.by == maker && !product.gives.iter().any(|thing| wants.iter().flatten().any(|w| w == thing));
        is_part.then(|| format!(" in the end; {maker} gives {} for it", product.gives.join(" ")))
    };
    document.get(id.rsplit('.').next().unwrap_or_default(), part).flatten().unwrap_or_default()
}

/// What somebody says of an order is from its need and its product, as far as they are there.
fn sources(needs: &Document, id: &str) -> String {
    let names = [id.split('.').next(), id.rsplit('.').next()].into_iter().flatten();
    let names: String =
        names.filter(|name| needs.get(name, |_, _| ()).is_some()).map(|name| format!(" {name}")).collect();
    if names.is_empty() { names } else { format!(" from{names}") }
}

/// What was bought for a need, and is under way or done. If the need comes back, only what was offered since then counts,
/// and what still has to be taken or judged: no one buys more from a maker who doesn't deliver.
/// Also the products whose last order for it was taken back.
fn held(document: &Document, deals: &Ledger, need: &str) -> (Held, HashSet<String>) {
    let (mut held, mut last) = (Held::default(), HashMap::new());
    let Some((payer, every)) = document.get(need, |need, _| (need.by.to_string(), need.every)) else {
        return Default::default();
    };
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
        if claim.payer != payer || round.parse::<usize>().is_err() {
            continue;
        }
        // (the last one comes first)
        last.entry(product.to_string()).or_insert(claim.phase);
        if !counts {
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
    last.retain(|_, phase| *phase == Phase::Cancelled);
    (held, last.into_keys().collect())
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

/// How many more of its buyers speak for a product than against it, or at least `enough`. Also how many were asked. Only who paid its price to its
/// maker is heard, or who ordered it and got nothing, and only the last order of each. Else a rival could ruin a name, and a
/// friend make one, with a word. What is free can't be bought, so there everybody is heard.
pub(crate) fn praise(document: &Document, deals: &Ledger, product: &Statement, enough: i64) -> Option<(i64, usize)> {
    let cost = product.cost.filter(|cost| *cost > 0)?;
    // (that many can still speak against it)
    let mut against = deals.failed(product.by, product.name) as i64 + i64::from(document.against(product.name));
    let (mut heard, mut score) = (HashSet::new(), 0);
    // (an offer can be called like an order of the product, and be for something else, or for what nobody can make)
    let proof = proof(deals, product).unwrap_or_default();
    let is_order = |claim: &Claim| claim.amount >= cost && *claim.proof == *proof;
    let mut orders = deals.ordered(product.by, product.name).filter(|(_, claim)| is_order(claim));
    while score - against < enough
        && let Some((_, claim)) = orders.next()
    {
        let is_good = claim.phase == Phase::Paid && document.says(&claim.payer, product.name) != Some(false);
        if heard.insert(claim.payer) {
            score += if is_good { 1 } else { -1 };
            against -= i64::from(!is_good);
        }
    }
    Some((score, heard.len()))
}

/// What the last order of this product by this buyer came to, if it was nothing. Then they have to order it themselves to
/// try it again.
fn has_failed(deals: &Ledger, product: &Statement, buyer: &str) -> Option<Phase> {
    let is_it = |(id, claim): &(String, Claim)| {
        claim.by == product.by
            && id.rsplit_once('.').is_some_and(|(_, name)| name == product.name)
            && matches!(claim.phase, Phase::Paid | Phase::Refuted | Phase::Ignored)
    };
    let is_known = deals.failed(product.by, product.name) > 0;
    let last = is_known.then(|| deals.bought(buyer).find(is_it)).flatten()?.1.phase;
    (last != Phase::Paid).then_some(last)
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
fn open_offers(
    document: &Document,
    deals: &Ledger,
    need: &str,
    known: &Known,
    cancelled: &HashSet<(String, String)>,
) -> Result<Vec<String>, String> {
    let buyer = document.get(need, |need, _| need.by.to_string()).unwrap_or_default();
    let offer = |product: &Statement| {
        let cost = product.cost.unwrap_or(0).max(deals::least());
        let proof = proof(deals, product).map(|proof| format!(" {proof}")).unwrap_or_default();
        format!("offer {} {buyer} {cost} {}{proof}", free_name(deals, need, product.name), product.by)
    };
    let praise = |product: &Statement, enough| praise(document, deals, product, enough).map(|(score, _)| score);
    let plan = |held: &Held, gone: &HashSet<String>| {
        let (failed, poor) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        let can_take = |product: &Statement| {
            // Who can neither prove what they sell nor has the bond for it would keep the buyer waiting for nothing.
            let bond = deals::bond(product.cost.unwrap_or(0).max(deals::least()));
            let has = deals.purse(&deals::Place::Person(product.by.into())).sum();
            if has < bond && proof(deals, product).is_none() {
                poor.borrow_mut()
                    .push(format!("# {}: {} needs {bond} for the bond, and has {has}", product.name, product.by));
                return false;
            }
            if gone.contains(product.name) || cancelled.contains(&(product.by.into(), product.name.into())) {
                return false;
            }
            let has_failed = has_failed(deals, product, &buyer);
            if let Some(phase) = has_failed {
                failed.borrow_mut().push(match phase {
                    Phase::Refuted => format!("# {}: {buyer} won the last dispute about it", product.name),
                    _ => format!(
                        "# {}: the last order of {buyer} came to nothing; to try again: add {}",
                        product.name,
                        offer(product)
                    ),
                });
            }
            has_failed.is_none()
        };
        // (what is known of a product is for all needs, but not which orders were taken back)
        let own = Known::default();
        let order = needs::offers(document, need, held, if gone.is_empty() { known } else { &own }, can_take, praise);
        let failed = failed.into_inner();
        let poor = poor.into_inner().into_iter().take(POOR);
        let order = order
            .map_err(|error| [error].into_iter().chain(failed.clone()).chain(poor).collect::<Vec<_>>().join(" "))?;
        Ok::<_, String>((order, failed))
    };
    let (held, gone) = held(document, deals, need);
    // Who took back an order gets another product, if there is one: else the cheapest could be one that never comes.
    let plan = |held: &Held| {
        plan(held, &gone).or_else(|error| if gone.is_empty() { Err(error) } else { plan(held, &HashSet::new()) })
    };
    let mut best = plan(&held);
    // What is ordered already may take something that costs more now than to begin again.
    if !held.takes.is_empty()
        && let Ok(anew) = plan(&Held { cost: held.cost, ..Held::default() })
        && best.as_ref().map_or(true, |best| cost(&anew.0) < cost(&best.0))
    {
        best = Ok(anew);
    }
    let (order, failed) = best?;
    let comes_back = document.get(need, |need, _| need.every.is_some()) == Some(true);
    let open = order.into_iter().filter_map(|line| match line.strip_prefix("offer ") {
        Some(rest) => document.get(rest.split(' ').next()?.rsplit('.').next()?, |product, _| offer(product)),
        None => Some(line).filter(|line| line.starts_with("# add ")),
    });
    // (who won a dispute isn't told how to buy from the same maker again)
    let open: Vec<String> = open.chain(failed.into_iter().filter(|why| why.contains(": add "))).collect();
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
