//! A market: the document `market.needs` says what is wanted and made, and `market.deals` who pays whom for it.
//!
//! Every answer of `next` is a line that can be asked as it is, so an agent needs no other question to take part.

use std::collections::BTreeSet;

use deals::{Claim, Ledger, Phase};
use lines::{Document as _, Store};
use needs::{Document, Statement};

pub const HELP: &str = r#"next WHO: what somebody can do now, as lines to ask here, with the reason after `#`
buy NEED: offers the cheapest products that meet a need to their makers, but for those that are paid or on their way
sync WHO: takes what came of WHO's purchases into the needs, as evidence and complaints
add STATEMENTS: to the needs or the deals, one on a line
forget TEXT: loses a text that was added as "~TEXT", for personal data
batch LINES: many of these, one on a line"#;

/// How many of each kind `next` shows.
const SHOWN: usize = 20;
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
            "next" => self.next(one()),
            "buy" => {
                let offers = self.offers(one())?;
                deals::TOOL.ask(&mut self.deals, "add", &offers.join("\n"))?;
                Ok(offers.join("\n"))
            }
            "sync" => match self.records(one())? {
                none if none.is_empty() => Err(format!("nothing new came of what {} bought", one())),
                records => needs::TOOL.ask(&mut self.needs, "add", &records.join("\n")),
            },
            "add" => self.add(argument),
            "forget" => needs::TOOL.ask(&mut self.needs, tool, argument),
            "batch" => Ok(self.batch(argument)),
            _ if deals::TOOL.questions.iter().any(|question| question.name == tool) => {
                deals::TOOL.ask(&mut self.deals, tool, argument)
            }
            _ if needs::TOOL.questions.iter().any(|question| question.name == tool) => {
                needs::TOOL.ask(&mut self.needs, tool, argument)
            }
            _ => Err(format!("no tool {tool}; without one, all are listed")),
        }
    }

    fn batch(&mut self, calls: &str) -> String {
        let calls = calls.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#'));
        let answers = calls.map(|call| {
            let (tool, argument) = call.split_once(' ').unwrap_or((call, ""));
            match if tool == "batch" { Err("no batch in a batch".into()) } else { self.ask(tool, argument) } {
                Ok(answer) => answer,
                Err(error) => format!("error: {}", error.replace('\n', " ")),
            }
        });
        answers.collect::<Vec<_>>().join("\n")
    }

    /// The first word says which document it is. Lines for both at once could be added by halves.
    fn add(&mut self, statements: &str) -> Result<String, String> {
        let first = |line: &str| line.split_whitespace().next().unwrap_or_default().to_string();
        let words: BTreeSet<String> = statements.lines().map(first).filter(|word| !word.is_empty()).collect();
        let event = |word: &String| deals::EVENTS.split(", ").any(|event| event.split(' ').next() == Some(word));
        let events = words.iter().filter(|word| event(word)).count();
        match events {
            0 => needs::TOOL.ask(&mut self.needs, "add", statements),
            all if all == words.len() => deals::TOOL.ask(&mut self.deals, "add", statements),
            _ => Err("these belong to both documents: add those for the needs and those for the deals apart".into()),
        }
    }

    /// The offers that are still to be made to meet a need.
    fn offers(&mut self, need: &str) -> Result<Vec<String>, String> {
        let deals = self.deals.read()?;
        let order = {
            let document = self.needs.read()?;
            needs::offers(document, need, can_take(document, deals, need))?
        };
        let offers = open_offers(self.needs.read()?, deals, need, &order);
        if offers.is_empty() { Err(format!("nothing is left to buy for {need}")) } else { Ok(offers) }
    }

    /// What came of somebody's purchases and isn't in the needs yet. It counts only if the maker of the product did the
    /// work: whoever deals with a friend in the name of somebody else's product says nothing about that product.
    fn records(&mut self, who: &str) -> Result<Vec<String>, String> {
        let deals = self.deals.read()?;
        let records = deals::ended(deals, who, 0..deals.day + 1);
        let needs = self.needs.read()?;
        let is_new = |(id, record): &(String, String)| {
            let name = record.split_whitespace().nth(1).unwrap_or_default();
            let product = id.rsplit('.').next().unwrap_or_default();
            let made = |s: &Statement, _| s.kind == "product" && !s.retracted && s.by == deals.claims[id].by;
            needs.get(name, |_, _| ()).is_none() && needs.get(product, made) == Some(true)
        };
        Ok(records.into_iter().filter(is_new).map(|(_, record)| record).collect())
    }

    fn next(&mut self, who: &str) -> Result<String, String> {
        if who.is_empty() {
            return Err("next needs a name".into());
        }
        let records = self.records(who)?.len();
        let deals = self.deals.read()?;
        let todo = deals::todo(deals, who);
        let mut lines: Vec<String> =
            todo.iter().take(SHOWN).map(|(event, why)| format!("add {event} # {why}")).collect();
        let provable = |claim: &Claim| {
            let is_for = claim.by == who || claim.by.is_empty() && claim.payer != who;
            claim.phase == Phase::Offered && !claim.proof.is_empty() && is_for
        };
        for (id, claim) in deals.claims.iter().filter(|(_, claim)| provable(claim)).take(SHOWN) {
            let (proof, pays) = (&claim.proof, claim.amount - deals::fee(claim.amount));
            lines.push(format!(
                "# add prove {id} {who} HEX # pays {pays} at once, if HEX is the content that {proof} wants; `try {id} HEX` tells"
            ));
        }
        if records > 0 {
            lines.push(format!("sync {who} # {records} purchases have ended"));
        }

        let has = deals.purse(&deals::Place::Person(who.into())).sum();
        let (mut buys, mut waits) = (Vec::new(), Vec::new());
        let document = self.needs.ready(["gaps"])?;
        for need in document.needs_of(who, true, usize::MAX).chain(document.needs_of(who, false, WAITING)) {
            if buys.len() == SHOWN {
                break;
            }
            let order = match needs::offers(document, &need, can_take(document, deals, &need)) {
                Ok(order) => order,
                Err(why) => {
                    waits.push(format!("# {need} has to wait: {why}"));
                    continue;
                }
            };
            let offers = open_offers(document, deals, &need, &order);
            let cost: u64 = offers.iter().filter_map(|offer| offer.split(' ').nth(3)?.parse::<u64>().ok()).sum();
            let refused = offers.iter().find_map(|offer| deals.check(offer).err());
            match refused.or((cost > has).then(|| format!("it costs {cost}, and {who} has {has}"))) {
                Some(why) => waits.push(format!("# {need} has to wait: {why}")),
                None if offers.is_empty() => {}
                None => buys.push(format!("buy {need} # costs {cost}")),
            }
        }
        waits.truncate(WAITING);
        lines.extend(buys.into_iter().chain(waits));

        for gap in document.gaps(5, 1).missing {
            let (thing, waiting) = (gap.thing, gap.waiting);
            lines.push(format!(
                "# a product that gives {thing} would help {waiting} needs; diff STATEMENTS tells what one would change"
            ));
        }
        Ok(if lines.is_empty() { format!("# nothing to do for {who}") } else { lines.join("\n") })
    }
}

fn rounds<'a>(deals: &'a Ledger, need: &'a str, product: &'a str) -> impl Iterator<Item = &'a Claim> {
    (0..).map_while(move |round| deals.claims.get(&name(need, round, product)))
}

fn name(need: &str, round: usize, product: &str) -> String {
    match round {
        0 => format!("{need}.{product}"),
        _ => format!("{need}.{round}.{product}"),
    }
}

/// Is the work offered, under way or done?
fn holds(claim: &Claim) -> bool {
    matches!(claim.phase, Phase::Offered | Phase::Open | Phase::Disputed | Phase::Paid)
}

/// What a product gives, if that is one thing with a name like `sha256-HASH` or `check-HASH`. Then the ledger can see
/// whether it came.
fn proof(document: &Document, deals: &Ledger, product: &str) -> Option<String> {
    let only = |s: &Statement, _| match s.gives[..] {
        [thing] if deals.proof(thing).is_ok() => Some(thing.to_string()),
        _ => None,
    };
    document.get(product, only)?
}

/// Whether a maker can prove what they sell, has the bond for it, or took the work for this need already. Who can't take an offer
/// would keep the buyer waiting for nothing.
fn can_take(document: &Document, deals: &Ledger, need: &str) -> impl Fn(&str, &str, u64) -> bool {
    move |product, maker, cost| {
        deals.purse(&deals::Place::Person(maker.into())).sum() >= deals::bond(cost.max(deals::least()))
            || proof(document, deals, product).is_some()
            || rounds(deals, need, product).any(|claim| claim.by == maker && holds(claim))
    }
}

/// The offers of an order that their payer hasn't made yet, or whose work wasn't done.
///
/// A name can be used once, by anybody. So that nobody can stop an order by taking its names, it gets a number then.
fn open_offers(document: &Document, deals: &Ledger, need: &str, order: &[String]) -> Vec<String> {
    let offers: Vec<Vec<&str>> =
        order.iter().filter(|line| line.starts_with("offer ")).map(|line| line.split(' ').collect()).collect();
    let open = offers.iter().filter_map(|words| {
        let [_, id, payer, cost, maker] = words[..] else { return None };
        let product = id.rsplit('.').next()?;
        let has = |claim: &Claim| claim.payer == payer && claim.by == maker && holds(claim);
        if rounds(deals, need, product).any(has) {
            return None;
        }
        let cost = cost.parse::<u64>().ok()?.max(deals::least());
        let name = name(need, rounds(deals, need, product).count(), product);
        let proof = proof(document, deals, product).map(|proof| format!(" {proof}")).unwrap_or_default();
        Some(format!("offer {name} {payer} {cost} {maker}{proof}"))
    });
    open.collect()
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
