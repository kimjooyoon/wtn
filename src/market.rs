use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;

use deals::{Claim, Ledger, Phase};
use lines::{Document as _, Store};
use needs::{Document, Held, Known, Statement};

pub(crate) mod grants;
pub(crate) mod pin;

const START: [(&str, &str); 5] = [
    ("wait WHO", "blocks until WHO has new lines to ask here"),
    (
        "batch -",
        "stdin lines in order, one answer on a line; `# ` before a line = do it only if its condition holds, without the `# `; a last `wait WHO` blocks for what is next",
    ),
    ("next WHO", "all that WHO can do now, also what was told before"),
    (
        "mcp",
        "MCP over stdio, read-only without --as WHO, --sponsor WHO, --buyer WHO POINTS or --ledger-buyer WHO POINTS",
    ),
    ("help WORDS", "tools and statements with these words"),
];

/// When, and the calls for it.
pub const TRADE: [(&str, &[&str]); 8] = [
    ("seller, bond 4x price", &["add deposit bob 100", "add product p by bob gives x cost=5"]),
    ("buyer", &["add deposit ann 100", "add need n by ann wants x", "buy n"]),
    ("deliver", &["give n.p bob The work", "read n.p"]),
    ("late: has the refund line", &["next ann"]),
    ("paid after 7", &["add day"]),
    (
        "or judged, clear or refute",
        &["add dispute n.p ann \"It is empty\"", "add judge jo", "add clear n.p jo", "add refute n.p jo"],
    ),
    ("rating", &["add complaint c by ann about p", "add retract c by ann"]),
    ("paid at once by rules", &["want t ann 5 words <= 9; has blue", "give t bob The blue sky"]),
];

/// What `wtn` says without words.
pub fn start() -> lines::Value {
    lines::json!({"argv":["wtn", "FOLDER", "TOOL", "ARGUMENT"],"calls":START,"trade":TRADE,
        "signed":{"first":"key NAME","then":"the admin adds the tokens"}})
}

const HELP: &str = r#"next WHO: all lines WHO can do now, also what `wait` told
poll WHO ...: new lines per agent as a JSON object, quiet agents omitted. Shares delivery history with wait. Check # conditions
recover WHO ...: after a lost poll reply, all each can do now, as poll. Delivery history stays as it was
poll-index COUNT WHO ...: [words,groups] for overlapping pages. For each [ranges,names], concatenate words.slice(start,start+count) for each [start,count], then join with each name. Route only its own message
poll-pages COUNT WHO ...: poll-groups, combining 1 to 50 pages of up to 20 new lines each per agent
poll-drain WHO: literal lines or [prefix,ids,suffix]. Expand each ID in order and preserve # conditions. Repeat until []
poll-groups WHO ...: [[parts,names],...]. For each name join parts with that name. Keep # conditions
wait WHO [SECONDS]: blocks until WHO has new lines, or SECONDS
quote NEED: cost, free and earned spend, dispute stake and offers as JSON. Its `buy NEED if=...` refuses changed offers or spending split. `quote -`: one need per line, fixed inputs
buy NEED: offers the cheapest products that meet it, less those paid or on their way. Keep the price of judged work for disputes. `liked=N` in the need: praise of at least N = paying buyers - complaints, lost disputes and unanswered; `why PRODUCT` shows it
add STATEMENTS: needs or deals, one per line
want NAME WHO N RULES: WHO offers N to the first `give` whose text keeps the rules, paid at once: no bond, wait or judge. `;` between rules: RULES. Empty text is never paid. Rules do not judge quality
give NAME WHO TEXT: delivers a text, public. Judged work: also claims and sets the bond aside; `add claim NAME WHO` claims without text. Quoted text can have many lines, also in a batch
forget TEXT: loses a private text added as "~TEXT"
then COMMAND: batch only, runs if the previous call succeeded. To decide on its content, read it in a separate call first. No rollback
batch LINES: one call per line, one answer per line, several lines as a JSON string. No final `wait` after a refusal
snapshot -: CLI only. Fixed ledger, JSONL. Ask balance, claim, offers, audit, rules, usage or read. phases IDS returns day,codes,legend in order (null=missing). phase_totals returns day,counts for all recorded IDs once. phase_counts IDS returns day,counts including missing. 1..32768 space-separated IDs, <=1 MiB, duplicates count. Restart to refresh.
key NAME [KEY]: makes a key here. First in an empty market = admin, then all sign. Others: run it where they are; it returns the line the admin has to add"#;

// Calls with what they are for, as "CALL: WHAT".
fn help(words: &str) -> Result<lines::Value, String> {
    let events = deals::EVENTS.iter().map(|event| format!("add {}: {}", event.0, event.2));
    let trade = TRADE.iter().map(|(when, calls)| format!("{when}: `{}`", calls.join("`, `")));
    let trade = format!("trade: {}", Vec::from_iter(trade).join("; "));
    let tools = HELP.replace("RULES.", &format!("{}.", deals::RULES));
    let questions = needs::TOOL.list().chain(deals::TOOL.list()).map(|(call, what)| format!("{call}: {what}"));
    let lines = [trade].into_iter().chain(tools.lines().map(str::to_string)).chain(questions).chain(events);
    let lines: Vec<String> = lines.chain([format!("add {}", (needs::TOOL.statement)())]).collect();
    let shown =
        |line: &String| line.split_once(": ").map_or([&**line, ""], |(call, what)| [call, what]).map(String::from);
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
    let wanted: Vec<_> = lines.iter().filter(is_wanted).map(shown).collect();
    if !wanted.is_empty() {
        let others = lines.iter().filter(|line| !is_wanted(line) && words_in(line) > 0).map(|line| named(line).1);
        return Ok(lines::json!({"calls":wanted,"also":Vec::from_iter(others)}));
    }
    let most = lines.iter().map(|line| words_in(&line)).max().unwrap_or(0);
    let is_found = |line: &&String| (most > 0 || words.is_empty()) && words_in(line) == most;
    let found: Vec<_> = lines.iter().filter(is_found).map(shown).collect();
    if !found.is_empty() {
        return Ok(lines::json!({"calls":found}));
    }
    let names: BTreeSet<&str> = lines.iter().filter_map(|line| line.split([' ', ':']).next()).collect();
    Err(lines::json!({"error":"no_help","words":words,"names":names}).to_string())
}

// With the call that comes next.
fn linked(error: &str, mut facts: lines::Value, [tool, argument]: [&str; 2]) -> String {
    facts["error"] = error.into();
    facts["_links"] = lines::json!({"next":{"argv":["wtn", "FOLDER", tool, argument]}});
    facts.to_string()
}

fn code(error: &str) -> String {
    lines::json!({"error":error}).to_string()
}

pub const SHOWN: usize = 20;
const ARRIVED: u64 = 2;
const SAID: usize = 3;
const POOR: usize = 3;
const RULES: usize = 300;
const WAITING: usize = 5;
// How many orders of its own a payer is reminded of.
const OWN: usize = 256;

const COUNTED: i64 = 100;

pub struct Market {
    pub needs: Store<Document>,
    pub deals: Store<Ledger>,
    pub(crate) idle: crate::wait::Idle,
    /// What the state of `deals` forgets of its file.
    pub(crate) named: grants::Named,
    /// The ledger as it is now, while `deals` stays at a revision that a session reads page by page.
    pub(crate) latest: Option<Store<Ledger>>,
}

impl Market {
    pub fn open(folder: &str) -> Result<Market, String> {
        let path = |name: &str| format!("{folder}/market.{name}");
        for name in ["needs", "deals"] {
            let file = std::fs::OpenOptions::new().append(true).create(true).open(path(name));
            file.map_err(|e| format!("{}: {e}", path(name)))?;
        }
        Ok(Self::connect(folder))
    }

    pub fn connect(folder: &str) -> Market {
        Market {
            idle: crate::wait::Idle::at(folder),
            needs: Store::new(&format!("{folder}/market.needs")),
            deals: Store::new(&format!("{folder}/market.deals")),
            named: grants::Named::new(&format!("{folder}/market.deals")),
            latest: None,
        }
    }

    pub fn key(&mut self, about: &str) -> Result<String, String> {
        if self.needs.stamp()?.0 <= 1 {
            let_in(&mut self.deals, about)?;
            let_in(&mut self.needs, about)?;
        } else {
            let_in(&mut self.needs, about)?;
            let_in(&mut self.deals, about)?;
        }
        Ok(lines::json!({"key":about.split(' ').next()}).to_string())
    }

    /// As the server says it.
    pub(crate) fn give(&mut self, name: &str, who: &str, text: &str, judged_only: bool) -> Result<String, String> {
        Ok(match self.given(name, who, text, judged_only)? {
            Some(day) => format!("given; paid on day {day}, unless disputed"),
            None => format!("{name} is paid to {who}"),
        })
    }

    // The day on which it is paid unless disputed, or none if it is paid.
    fn given(&mut self, name: &str, who: &str, text: &str, judged_only: bool) -> Result<Option<u64>, String> {
        let is_judged = self.deals.read()?.find(name).is_some_and(|claim| claim.proof.is_empty());
        if judged_only && !is_judged {
            return Err("zlib delivery requires a judged offer".into());
        }
        self.add(&format!("{} {name} {who} {}", if is_judged { "claim" } else { "prove" }, hex(text)))?;
        Ok(self.deals.read()?.find(name).filter(|_| is_judged).map(|claim| Ledger::due(&claim)))
    }

    /// As text: `find`, `why` and `gaps` as the server says them, and lines for who acts on them in this process.
    pub fn ask(&mut self, tool: &str, argument: &str) -> Result<String, String> {
        self.answer(tool, argument, true)
    }

    /// As the program prints it: JSON on one line, or for a batch one such line for each call.
    pub fn data(&mut self, tool: &str, argument: &str) -> Result<String, String> {
        self.answer(tool, argument, false)
    }

    fn answer(&mut self, tool: &str, argument: &str, is_text: bool) -> Result<String, String> {
        let one = || query_argument(argument);
        let lines = |text: String| {
            let lines = || text.lines().filter(|line| !line.starts_with("# nothing ")).collect::<Vec<_>>();
            if is_text { text } else { lines::json!(lines()).to_string() }
        };
        match tool {
            "next" => {
                let answer = self.next(one(), SHOWN)?;
                self.tell(one(), answer.lines());
                Ok(lines(answer))
            }
            "wait" => self.wait(one()).map(lines),
            "recover" => self.recover(one()),
            "poll-drain" => self.drain(one()),
            "poll" | "poll-groups" | "poll-pages" | "poll-index" => self.poll(tool, one()),
            "help" => help(one()).map(|value| value.to_string()),
            "snapshot" => Err(linked("questions_on_stdin", lines::json!({}), ["snapshot", "-"])),
            "quote" => {
                let reply = quote_with(self.needs.read()?, &mut SellerChecks::new(self.deals.read()?), one())?;
                serde_json::to_string(&reply).map_err(|e| e.to_string())
            }
            "buy" => {
                let argument = one();
                let (need, expected) = argument.split_once(" if=").map_or((argument, None), |(n, id)| (n, Some(id)));
                self.buy(need, expected, None, None, None).map(lines)
            }
            "add" => self.add(argument),
            "want" if is_text => self.want(argument, None),
            "want" => {
                let (name, rules, is_any) = self.wanted(argument, None)?;
                let mut said = lines::json!({"offered":name,"rules":rules});
                if is_any {
                    // Say what it `has`, or how many words at least.
                    said["warning"] = "a_dot_would_be_paid".into();
                }
                Ok(said.to_string())
            }
            "give" => {
                let wrong = || {
                    lines::json!({"error":"no_argument","call":r#"give NAME WHO TEXT, in a batch "LINE\nLINE""#})
                        .to_string()
                };
                let (name, rest) = argument.trim_start().split_once([' ', '\n']).ok_or_else(wrong)?;
                let (who, text) = rest.trim_start().split_once([' ', '\n']).ok_or_else(wrong)?;
                if is_text {
                    return self.give(name, who, text, false);
                }
                let day = self.given(name, who, text, false)?;
                Ok(match day {
                    Some(day) => lines::json!({"given":name,"paid_on_day":day}),
                    None => lines::json!({"given":name,"paid_to":who}),
                }
                .to_string())
            }
            "diff" => {
                let statements: Vec<&str> =
                    argument.lines().map(|line| line.trim_start().trim_start_matches("add ")).collect();
                asked(&needs::TOOL, is_text)(&mut self.needs, tool, &statements.join("\n"))
            }
            "forget" => needs::TOOL.data(&mut self.needs, tool, argument),
            "batch" => Ok(self.batch(argument)),
            "then" => Err(code("then_outside_batch")),
            "why" => asked(&needs::TOOL, is_text)(&mut self.needs, tool, one())
                .and_then(|answer| {
                    let (document, deals) = (self.needs.read()?, self.deals.read()?);
                    let count = |s: &Statement, _| praise(document, deals, s, COUNTED);
                    let Some((n, buyers)) = document.get(one(), count).flatten() else { return Ok(answer) };
                    if !is_text {
                        let mut answer: lines::Value = answer.parse().map_err(|_| "no answer")?;
                        answer["praise"] = lines::json!({"count":n,"buyers":buyers,"or_more":n >= COUNTED});
                        return Ok(answer.to_string());
                    }
                    Ok(answer
                        + &match n < COUNTED {
                            true => format!(", praise {n} from {buyers} buyers"),
                            false => format!(", praise {n} or more"),
                        })
                })
                .or_else(|error| asked(&deals::TOOL, is_text)(&mut self.deals, "claim", one()).map_err(|_| error)),
            "claim" if one().contains(' ') => self.add(&format!("claim {}", one())),
            _ if deals::TOOL.questions.iter().any(|question| question.name == tool) => {
                asked(&deals::TOOL, is_text)(&mut self.deals, tool, one())
            }
            _ if needs::TOOL.questions.iter().any(|question| question.name == tool) => {
                asked(&needs::TOOL, is_text)(&mut self.needs, tool, argument)
            }
            _ => self.add(&format!("{tool} {argument}")).map_err(|error| match error.contains("no kind") {
                true => linked("no_tool", lines::json!({"tool":tool}), ["help", "WORDS"]),
                false => error,
            }),
        }
    }

    pub fn buy(
        &mut self,
        need: &str,
        expected: Option<&str>,
        actor: Option<&str>,
        guard: Option<BuyGuard>,
        budget: Option<(&mut u64, Option<u64>)>,
    ) -> Result<String, String> {
        let allowance = budget.as_ref().map(|(left, limit)| (**left, *limit));
        let (order, snapshot) = if let Some(g) = guard.as_ref().filter(|g| g.approved.is_some()) {
            let (document, needs) = self.needs.read_versioned()?;
            let (ledger, deals) = self.deals.read_versioned()?;
            let funding = g.approved.as_ref().map(|approved| Funding {
                approved,
                reserve: g.reserve,
                allowance: allowance.map(|(left, _)| left),
            });
            let order = Order::plan(document, ledger, need, funding)?;
            let payer = actor.ok_or("buyer required")?;
            let binding = g.binding(need, payer, allowance, &needs, &deals, self.named.pin.is_some());
            (order, Some((ledger, needs, deals, binding)))
        } else {
            (Order::plan(self.needs.read()?, self.deals.read()?, need, None)?, None)
        };
        if actor.is_some_and(|who| who != order.payer) {
            return Err("the need belongs to a different payer".into());
        }
        let statements = order.offers.join("\n");
        let mut remaining = None;
        let mut validate = |ledger: &Ledger, scoped: Option<&str>| {
            let purse = ledger.purse(&deals::Place::Person(order.payer.as_str().into()));
            let changed = if let Some(binding) = scoped {
                expected.is_none_or(|id| id != scoped_id(binding, &order.price.id(&statements, purse.free)))
            } else {
                expected.is_some_and(|id| id != order.price.id(&statements, purse.free))
            };
            if changed {
                if scoped.is_some() {
                    return Err("approval changed, repeat quotes with search_approved".into());
                }
                return Err(format!("offers changed, spending changed or invalid quote: ask `quote {need}` again"));
            }
            if let Some(guard) = &guard {
                let price = &order.price;
                if price.cost != guard.cost
                    || price.stake != guard.stake
                    || guard.approved.as_ref().is_some_and(|a| price.cost > a.max_cost || price.stake > a.max_stake)
                    || purse
                        .sum()
                        .checked_sub(price.cost)
                        .and_then(|n| n.checked_sub(price.stake))
                        .is_none_or(|left| left < guard.reserve)
                {
                    return Err("purchase violates cost, stake or reserve guard".into());
                }
                let mut sellers = SellerChecks::new(ledger);
                for offer in order.offers.iter().filter(|line| line.starts_with("offer ")) {
                    let seller = offer.split(' ').nth(4).ok_or("missing seller")?;
                    if seller == order.payer
                        || !guard.sellers.iter().any(|s| s == seller)
                        || !sellers.warning(seller).is_empty()
                    {
                        return Err("seller not approved or newly flagged".into());
                    }
                }
            }
            if let Some(reason) = order.price.refused(ledger, &order.offers, &order.payer, purse.sum()) {
                return Err(reason);
            }
            if let Some((left, limit)) = allowance {
                let available = limit.map_or(left, |cap| cap.saturating_sub(ledger.committed(&order.payer)));
                remaining = Some(
                    available
                        .checked_sub(order.price.cost)
                        .and_then(|n| n.checked_sub(order.price.stake))
                        .ok_or("buyer budget exceeded")?,
                );
            }
            Ok::<_, String>(())
        };
        if let Some((ledger, needs, deals, binding)) = snapshot {
            validate(ledger, Some(&binding))?;
            if self.needs.read_versioned()?.1 != needs {
                return Err("catalog changed, review approved sellers again".into());
            }
            self.deals.add_at(&statements, &deals)?;
        } else {
            self.deals.add_if(&statements, |ledger| validate(ledger, None))?;
        }
        if let (Some((left, _)), Some(after)) = (budget, remaining) {
            *left = after;
        }
        let deals = self.deals.read()?;
        let mut sellers = SellerChecks::new(deals);
        let said = |line: &String| match line.starts_with("offer ") {
            true => format!("{}{}", line.replacen("offer", "offered", 1), sellers.for_offer(line)),
            false => line.clone(),
        };
        Ok(order.offers.iter().map(said).collect::<Vec<_>>().join("\n"))
    }

    fn batch(&mut self, calls: &str) -> String {
        let calls = whole(calls);
        let mut calls = lines::calls(&calls).filter(|(tool, _)| !tool.starts_with('#')).peekable();
        let mut is_refused = false;
        let mut succeeded = false;
        lines::answers(std::iter::from_fn(|| {
            let (tool, argument) = calls.next()?;
            let conditional = tool == "then";
            let (tool, argument) = if conditional { command(argument) } else { (tool, argument) };
            let result = match tool {
                _ if conditional && !succeeded => Err(code("previous_call_failed")),
                "" | "then" if conditional => Err(code("then_without_command")),
                "batch" => Err(code("batch_in_batch")),
                "wait" if calls.peek().is_some() => Err(code("wait_not_last")),
                // Something was refused.
                "wait" if is_refused => Err(code("not_waited")),
                "want" | "give" => unquoted(argument).and_then(|argument| self.data(tool, &argument)),
                tool => self.data(tool, argument),
            };
            succeeded = result.is_ok();
            is_refused |= !succeeded;
            Some(lines::line(result))
        }))
    }

    // Refuses a name nobody used before that is almost one that somebody did.
    fn is_known(&mut self, statements: &str) -> Result<(), String> {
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
        Ok(())
    }

    fn add(&mut self, statements: &str) -> Result<String, String> {
        if let Some((event, why)) = statements.trim().split_once(" \"")
            && let ["dispute", id, who] = event.split_whitespace().collect::<Vec<_>>()[..]
        {
            let needs = self.needs.read()?;
            let (_, name) = said(needs, id, who);
            let context = format!("context {name} by {who}{} \"{why}", sources(needs, id));
            needs::TOOL.ask(&mut self.needs, "diff", &context)?;
            self.add(event)?;
            self.add(&context)?;
            return Ok(lines::json!({"added":2}).to_string());
        }
        let first = |line: &str| line.split_whitespace().next().unwrap_or_default().to_string();
        let words: BTreeSet<String> = statements.lines().map(first).filter(|word| !word.is_empty()).collect();
        let event = |word: &String| deals::EVENTS.iter().any(|event| event.is_called(word));
        let events = words.iter().filter(|word| event(word)).count();
        match events {
            0 => {
                let document = self.needs.read()?;
                let misnamed = statements.lines().take(SHOWN).flat_map(|line| document.misnamed(line));
                // Only the same word meets a need.
                let hints: Vec<_> =
                    misnamed.map(|(thing, others)| lines::json!({"word":thing,"others_say":others})).collect();
                self.needs.add(statements).map(|added| receipt(added, hints)).map_err(|error| {
                    let order = error
                        .split(' ')
                        .find(|word| word.contains('.') && error.contains(&format!("{word} isn't defined")));
                    order.map_or(error.clone(), |order| {
                        format!("{error}; of an order, say the product: {}", parts(order).1)
                    })
                })
            }
            all if all == words.len() => {
                self.is_known(statements)?;
                let judged = match statements.split_whitespace().collect::<Vec<_>>()[..] {
                    ["clear" | "refute", id, who] => self.deals.read()?.find(id).map(|claim| (id, who, claim)),
                    _ => None,
                };
                let Some((id, who, claim)) = judged else {
                    return self.deals.add(statements).map(|added| receipt(added, Vec::new()));
                };
                let people = BTreeSet::from([who, &claim.by, &claim.payer, &claim.disputed_by]);
                let all = |deals: &Ledger| -> Vec<u64> { people.iter().map(|who| has(deals, who)).collect() };
                let before = all(self.deals.read()?);
                let added = self.deals.add(statements)?;
                let deals = self.deals.read()?;
                let gets = people.iter().zip(all(deals)).zip(before).filter(|((_, now), before)| now > before);
                let gets: lines::Value =
                    gets.map(|((who, now), before)| (who.to_string(), lines::Value::from(now - before))).collect();
                let next = match deals.find(id).map(|claim| claim.phase) {
                    // Another one has to find it wrong too.
                    Some(Phase::Disputed) => "another_judge",
                    Some(Phase::Refuted) => "not_paid",
                    _ => "paid_later",
                };
                Ok(lines::json!({"added":added,"by":claim.by,"claim":next,"gets":gets}).to_string())
            }
            _ => Err("these belong to both documents: add those for the needs and those for the deals apart".into()),
        }
    }

    /// As the server says it.
    pub fn want(&mut self, argument: &str, maker: Option<&str>) -> Result<String, String> {
        let (name, rules, is_any) = self.wanted(argument, maker)?;
        let hint = if is_any { " # a dot would be paid: say what it `has`, or how many words at least" } else { "" };
        Ok(format!("offered {name}: {rules}{hint}"))
    }

    // Its name and rules, and if any text keeps them.
    fn wanted<'a>(&mut self, argument: &'a str, maker: Option<&str>) -> Result<(&'a str, &'a str, bool), String> {
        let words: Vec<&str> = argument.trim().splitn(4, ' ').collect();
        let [name, who, reward, rules] = words[..] else { return Err("want NAME WHO N RULES".into()) };
        // Text rules only, as for `want_many`: a program enters a ledger by a `check` statement of its own.
        let is_any = deals::rules_accept_dot(rules)?;
        let proof = deals::hash(rules.as_bytes());
        let maker = maker.map(|by| format!(" {by}")).unwrap_or_default();
        let offer = format!("offer {name} {who} {reward}{maker}");
        let statements = format!("check {}\n{offer} check-{proof}", hex(rules));
        self.is_known(&statements)?;
        // A write refused after its first statement has the whole ledger read again, so the second is tried
        // before, under the lock of the write: nobody else writes in between. The check isn't there yet.
        self.deals.add_if(&statements, |deals| {
            deals.check(&offer).map_err(|error| format!("statement 2: {error}; nothing was added"))
        })?;
        Ok((name, rules, is_any))
    }

    pub fn next(&mut self, who: &str, shown: usize) -> Result<String, String> {
        self.next_for(who, shown, false)
    }

    /// As `next`, for one who reads through MCP only: nothing that `read` refuses there is suggested.
    pub(crate) fn next_guarded(&mut self, who: &str, shown: usize) -> Result<String, String> {
        self.next_for(who, shown, true)
    }

    fn next_for(&mut self, who: &str, shown: usize, is_guarded: bool) -> Result<String, String> {
        if who.is_empty() {
            return Err("next needs a name".into());
        }
        let deals = self.deals.read()?;
        let document = self.needs.ready(["gaps"])?;
        let mut lines = Vec::new();
        let guard = is_guarded.then_some(&self.named);
        let _ = Actions { guard, ..Actions::new(deals, document) }.for_agent(who, shown, None, |line| {
            lines.push(line);
            ControlFlow::Continue(())
        });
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

pub(crate) struct Actions<'a> {
    deals: &'a Ledger,
    needs: &'a Document,
    hints: HashMap<lines::Name, Option<String>>,
    /// Set if a text is shown only to those who may read it.
    guard: Option<&'a grants::Named>,
}

impl<'a> Actions<'a> {
    pub(crate) fn new(deals: &'a Ledger, needs: &'a Document) -> Self {
        Self { deals, needs, hints: HashMap::new(), guard: None }
    }

    /// The orders of `who` that name no maker, though a product that takes something they have is meant.
    fn unnamed(&self, who: &str) -> Vec<String> {
        let mut lines = Vec::new();
        for (_, id, claim) in self.deals.list(&format!("mine {who}"), "").take(OWN) {
            let (need, product) = parts(&id);
            if claim.phase != Phase::Offered || !claim.by.is_empty() || product.is_empty() {
                continue;
            }
            let Some(by) = self.needs.get(product, |product, _| lines::Name::from(product.by)) else { continue };
            let named = Claim { by, ..claim };
            let mut inputs = Inputs::default();
            let inputs = inputs.resolve(self.needs, self.deals, &id, &named).iter();
            let given = inputs.filter_map(|(thing, input)| Some((thing, input.as_ref()?)));
            for (thing, (from, _)) in given.filter(|(_, (_, input))| input.content.is_some()) {
                let is_free = |round: &u64| !self.deals.has(&format!("{need}.{round}.{product}"));
                let round = (1..).find(is_free).unwrap_or_default();
                lines.push(format!(
                    "# {id} names no maker, so {} isn't shown {from}, the {thing}; to show it: cancel_want {id}, then want {need}.{round}.{product} with maker {}",
                    named.by, named.by
                ));
            }
        }
        lines
    }

    fn personal_needs<'b>(&'b self, who: &'b str) -> impl Iterator<Item = String> + 'b {
        self.needs.needs_of(who, true, usize::MAX).chain(self.needs.needs_of(who, false, WAITING))
    }

    pub(crate) fn shared_page<'n>(
        &self,
        names: impl Iterator<Item = &'n str> + Clone,
        limit: usize,
        fresh: bool,
    ) -> (Vec<&'n str>, Vec<&'n str>) {
        if names.clone().nth(1).is_none() {
            return Default::default();
        }
        let deals = self.deals;
        let mut payers = HashSet::new();
        let mut count = 0;
        for (_, claim) in deals.proof_offers("", false, u64::MAX).take(limit) {
            payers.insert(claim.payer);
            count += 1;
        }
        if count == 0 {
            return Default::default();
        }
        names
            .filter(|&who| {
                !payers.contains(who)
                    && !deals.judges.contains(who)
                    && deals.list(&format!("in {who}"), "").next().is_none()
                    && deals::todo(deals, who).next().is_none()
                    && ((fresh && count == limit)
                        || (deals.bought(who).next().is_none() && self.personal_needs(who).next().is_none()))
            })
            .partition(|&who| deals.proof_offers(who, true, u64::MAX).next().is_none())
    }

    pub(crate) fn proof_templates(&mut self, who: &str, assigned: bool, limit: usize) -> Vec<(u64, String)> {
        self.deals
            .proof_offers(who, assigned, u64::MAX)
            .take(limit)
            .map(|(id, c)| (c.amount, self.proof_line(&id, "", &c, &[])))
            .collect()
    }

    fn proof_line(&mut self, id: &str, who: &str, claim: &deals::ClaimView<'_>, told: &[&str]) -> String {
        let deals = self.deals;
        let proof = claim.proof;
        if !told.is_empty() && proof.starts_with("check-") {
            let deed = format!("# give {id} {who} TEXT");
            if told.binary_search(&&deed[2..]).is_ok() && deals.has_text_rules(proof) {
                return deed;
            }
        }
        let pays = claim.amount - deals::fee(claim.amount);
        let one;
        let hint = if !proof.starts_with("check-") {
            &None
        } else if let Some(hint) = self.hints.get(proof) {
            hint
        } else {
            let hint = deals.rules(proof).map(|rules| match rules.char_indices().nth(RULES) {
                Some((end, _)) => format!("{} .. `rules {proof}` has all", &rules[..end]),
                None => rules,
            });
            if self.hints.len() < 64 {
                self.hints.entry(proof.into()).or_insert(hint)
            } else {
                one = hint;
                &one
            }
        };
        let Some(hint) = hint else {
            return format!(
                "# add prove {id} {who} HEX # pays {pays} at once, if HEX is the content that {proof} wants"
            );
        };
        format!(
            "# give {id} {who} TEXT # pays {pays} at once, {} less the fee, if TEXT is as follows: {hint}",
            claim.amount
        )
    }

    pub(crate) fn for_agent(
        &mut self,
        who: &str,
        shown: usize,
        notifications: Option<&[&str]>,
        mut emit: impl FnMut(String) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let (deals, needs) = (self.deals, self.needs);
        let personal = if notifications.is_some() { usize::MAX } else { shown };
        let todo = deals::todo(deals, who);
        let told = notifications.unwrap_or_default();
        let mut prior = Inputs::default();
        let mut granted = self.guard.map(|named| grants::Granted::new(who, deals, needs, named));
        let line = |(event, why): (String, String)| -> Vec<String> {
            let id = event.split(' ').nth(1).unwrap_or_default();
            let need = parts(id).0;
            let claim = deals.find(id).unwrap_or_default();
            let wanted = || {
                let says = needs.get(need, |s, _| s.by != who && !s.text.is_empty()).unwrap_or_default();
                (says && !event.starts_with("refute ")).then(|| match part(needs, id, &claim.by) {
                    Some(part) => format!("why {need} # what is wanted in the end; {} gives {part} for it", claim.by),
                    None => format!("why {need} # what is wanted"),
                })
            };
            let done = event.strip_prefix("claim ");
            let early = who == claim.payer && deals.day < Ledger::due(&claim);
            let is_unnamed = granted.is_some() && done.is_some() && claim.by.is_empty();
            let taken = if is_unnamed { Claim { by: who.into(), ..claim.clone() } } else { Claim::default() };
            let inputs = if claim.phase == Phase::Offered && (done.is_some() || early) {
                prior.resolve(needs, deals, id, if is_unnamed { &taken } else { &claim })
            } else {
                &[]
            };
            if let Some(done) = done {
                let inputs = inputs.iter().filter_map(|(thing, input)| Some((thing, input.as_ref()?)));
                if let Some((thing, (from, input))) =
                    inputs.clone().find(|(_, (_, input))| input.phase == Phase::Offered)
                {
                    if notifications.is_some() {
                        return Vec::new();
                    }
                    return vec![format!("# {id} has to wait: {} hasn't given {thing} yet, as {from}", input.by)];
                }
                let asked = |why: String| match part(needs, id, &claim.by) {
                    Some(part) => why.replacen("it is done", &format!("TEXT is the {part}, and no more"), 1),
                    None => why,
                };
                let wrong = |from: &str, input: &Source| {
                    if input.phase == Phase::Open {
                        format!("; if it is wrong: add dispute {from} {who} \"WHY\"")
                    } else {
                        String::new()
                    }
                };
                let mut may_read = |from: &str| granted.as_mut().is_none_or(|granted| granted.has(from) == Ok(true));
                let inputs = inputs.map(|(thing, (from, input))| match input.content {
                    Some(_) if input.by != who && !may_read(from) => {
                        withheld((thing, from, input), who, id, &claim.payer)
                    }
                    Some(_) => format!("read {from} # the {thing} from {}, for {id}{}", input.by, wrong(from, input)),
                    None => format!("# {} says that {thing} is there, without a text: {from}", input.by),
                });
                return wanted()
                    .into_iter()
                    .chain(inputs)
                    .chain([format!("# give {done} TEXT # {}", asked(why))])
                    .collect();
            }
            let is_late = |(_, input): &Input| {
                input.as_ref().is_some_and(|(_, input)| input.phase != Phase::Offered && deals.day > input.since)
            };
            if early && !inputs.iter().all(is_late) {
                return Vec::new();
            }
            let given = Some(&claim).filter(|claim| claim.content.is_some() && !event.starts_with("refute "));
            let is_shown = granted.is_none() || claim.payer == who || claim.by == who;
            let given = given.map(|claim| match is_shown {
                true => format!("read {id} # what {} gave", claim.by),
                false => format!("# only {} and {} are shown what {id} brought: ask them", claim.payer, claim.by),
            });
            let line = format!("{}add {event} # {why}", if event.starts_with("cancel ") { "" } else { "# " });
            wanted().into_iter().chain(given).chain([line]).collect()
        };
        let mut cancelled = HashSet::new();
        for action in todo.take(personal).flat_map(line) {
            if let Some(id) = action.strip_prefix("add cancel ").and_then(|s| s.split(' ').next())
                && let Some(claim) = deals.find(id)
            {
                cancelled.insert((claim.by.to_string(), parts(id).1.to_string()));
            }
            emit(action)?;
        }
        let list = if deals.judges.contains(who) { "disputes".to_string() } else { format!("in {who}") };
        let disputes = deals.list(&list, "");
        for (_, id, claim) in disputes.take(personal) {
            let sides = BTreeSet::from([&claim.payer, &claim.by, &claim.disputed_by]);
            let mut silent = Vec::new();
            for side in sides {
                let (said, name) = said(needs, &id, side);
                if side != who {
                    for name in said.iter().rev().take(SAID) {
                        emit(format!("why {name} # what {side} says of {id}, in their own words"))?;
                    }
                }
                if said.is_empty() && side == who {
                    let due = Ledger::due(&claim);
                    emit(format!(
                        "# add context {name} by {who}{} \"TEXT: why you are right, for the judge of {id}, before day {due}\"",
                        sources(needs, &id)
                    ))?;
                } else if said.is_empty() {
                    silent.push(side.as_str());
                }
            }
            if !silent.is_empty() && deals.judges.contains(who) {
                emit(format!("# {} said nothing of {id} yet", silent.join(" and ")))?;
            }
        }
        let mut ranked = 0;
        let mut assigned = 0;
        let mut parts_shown = self.guard.map(|named| grants::Granted::new(who, deals, needs, named));
        for (id, claim) in deals.ranked_proof_offers(who).take(shown) {
            ranked += 1;
            assigned += usize::from(claim.by == who);
            if let Some(granted) = &mut parts_shown
                && id.contains('.')
            {
                let taken = Claim { by: who.into(), ..deals.find(&id).unwrap_or_default() };
                for (thing, input) in Inputs::default().resolve(needs, deals, &id, &taken) {
                    let Some((from, input)) = input else { continue };
                    if input.content.is_some() {
                        emit(match input.by == who || granted.has(from) == Ok(true) {
                            true => format!("read {from} # the {thing} from {}, for {id}", input.by),
                            false => withheld((thing, from, input), who, &id, claim.payer),
                        })?;
                    }
                }
            }
            emit(self.proof_line(&id, who, &claim, told))?;
        }
        if notifications.is_some() && ranked == shown {
            for (id, claim) in deals.proof_offers(who, true, u64::MAX).skip(assigned) {
                emit(self.proof_line(&id, who, &claim, told))?;
            }
        }
        let is_new = |claim: &Claim| deals.day < claim.since + ARRIVED;
        let came = deals
            .bought(who)
            .take_while(|(_, claim)| is_new(claim))
            .filter(|(_, claim)| claim.content.is_some() && !claim.proof.is_empty());
        for (id, claim) in came.take(personal) {
            emit(format!("read {id} # it came from {}", claim.by))?;
        }
        if self.guard.is_some() {
            self.unnamed(who).into_iter().take(personal).try_for_each(&mut emit)?;
        }

        let mut has = has(deals, who);
        let (mut buys, mut waits) = (0, Vec::new());
        let known = Known::default();
        let mut sellers = SellerChecks::new(deals);
        for need in self.personal_needs(who) {
            if buys == personal {
                break;
            }
            let waiting = |waits: &mut Vec<String>, why: String| {
                if waits.len() < WAITING {
                    waits.push(format!("# {need} has to wait: {why}"));
                }
            };
            let offers = match open_offers(needs, deals, &need, &known, &cancelled) {
                Ok(offers) => offers,
                Err(why) => {
                    waiting(&mut waits, why);
                    continue;
                }
            };
            let (offers, free): (Vec<_>, Vec<_>) = offers.into_iter().partition(|line| line.starts_with("offer "));
            waits.extend(free.into_iter().take(WAITING - waits.len()));
            let price = Price::of(&offers);
            match price.refused(deals, &offers, who, has) {
                Some(why) => waiting(&mut waits, why),
                None if offers.is_empty() => {}
                None => {
                    let cost = price.cost;
                    has -= cost;
                    let warnings: String = offers.iter().map(|offer| sellers.for_offer(offer)).collect();
                    buys += 1;
                    emit(format!("buy {need} # costs {cost}{}", warnings.replace(" #", ";")))?;
                }
            }
        }
        for wait in waits {
            emit(wait)?;
        }
        ControlFlow::Continue(())
    }
}

fn let_in<D: lines::Document>(store: &mut lines::Store<D>, about: &str) -> Result<(), String> {
    let (statement, is_there) = store.key(about)?;
    if is_there {
        return Ok(());
    }
    let why = |error: String| match statement.split(' ').collect::<Vec<_>>()[..] {
        [_, name, key, _] if about == name && error.contains("has to sign this") => {
            // It has a key on this computer now; the admin lets it in.
            linked("admin_has_to_add", lines::json!({"because":error}), ["key", &format!("{name} {key}")])
        }
        _ => error,
    };
    store.add(&statement).map(|_| ()).map_err(why)
}

fn receipt(added: usize, hints: Vec<lines::Value>) -> String {
    let mut said = lines::json!({"added":added});
    if !hints.is_empty() {
        said["hints"] = hints.into();
    }
    said.to_string()
}

type Asked<D> = fn(&lines::Tool<D>, &mut Store<D>, &str, &str) -> Result<String, String>;

fn asked<D: lines::Document>(
    tool: &'static lines::Tool<D>,
    is_text: bool,
) -> impl Fn(&mut Store<D>, &str, &str) -> Result<String, String> {
    let asked: Asked<D> = if is_text { lines::Tool::ask } else { lines::Tool::data };
    move |store, name, argument| asked(tool, store, name, argument)
}

pub(crate) fn query_argument(argument: &str) -> &str {
    argument.split_once('#').map_or(argument, |(args, _)| args).trim()
}

fn command(line: &str) -> (&str, &str) {
    let line = line.trim_start();
    line.split_once(' ').unwrap_or((line, ""))
}

fn whole(calls: &str) -> std::borrow::Cow<'_, str> {
    if !calls.contains('"') {
        return calls.into();
    }
    let (mut whole, mut is_open) = (String::new(), false);
    for line in calls.lines() {
        whole += if is_open { "\\n" } else { "\n" };
        whole += line;
        let is_odd = line.replace(r#"\\"#, "").replace(r#"\""#, "").matches('"').count() % 2 == 1;
        let (tool, argument) = command(line);
        let gives = tool == "give" || tool == "then" && command(argument).0 == "give";
        is_open ^= is_odd && (is_open || gives && line.contains(" \""));
    }
    whole.into()
}

fn unquoted(argument: &str) -> Result<String, String> {
    let Some((before, text)) = argument.split_once(" \"") else { return Ok(argument.into()) };
    match format!("\"{text}").parse::<lines::Value>().ok().as_ref().and_then(|text| text.as_str()) {
        Some(text) => Ok(format!("{before} {text}")),
        None => Err(r#"a text in quotes is all that follows, as "LINE\nLINE""#.into()),
    }
}

pub(crate) fn hex(text: &str) -> String {
    lines::to_hex(text.as_bytes())
}

#[derive(Default)]
struct Price {
    cost: u64,
    stake: u64,
}

pub(crate) fn reviewed_id<'a>(offers: impl IntoIterator<Item = &'a str>, spent: u64) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new()
        .chain_update(b"wtn quote v2\n")
        .chain_update(itoa::Buffer::new().format(spent))
        .chain_update(b"\n");
    for (i, line) in offers.into_iter().enumerate() {
        if i != 0 {
            digest.update(b"\n");
        }
        digest.update(line);
    }
    lines::to_hex(&digest.finalize())
}

impl Price {
    fn id(&self, offers: &str, free: u64) -> String {
        reviewed_id([offers], free.min(self.cost))
    }
    fn of(offers: &[String]) -> Self {
        let mut price = Self::default();
        for offer in offers.iter().filter_map(|s| s.strip_prefix("offer ")) {
            let amount: u64 = offer.split(' ').nth(2).and_then(|n| n.parse().ok()).expect("generated offer amount");
            price.cost += amount;
            if !offer.split(' ').next_back().is_some_and(deals::is_proof) {
                price.stake += amount;
            }
        }
        price
    }

    fn refused(&self, deals: &Ledger, offers: &[String], who: &str, has: u64) -> Option<String> {
        let Self { cost, stake } = *self;
        if cost + stake > has {
            let more = if stake > 0 { format!(", and to dispute it takes {stake} more") } else { String::new() };
            return Some(format!("it costs {cost}{more}, and {who} has {has}"));
        }
        for offer in offers.iter().filter(|s| s.starts_with("offer ")) {
            if let Some(maker) = offer.split(' ').nth(4).filter(|maker| deals::is_proof(maker))
                && offer.split(' ').count() == 5
            {
                return Some(format!("the ledger would read maker {maker} as a proof"));
            }
            if let Err(error) = deals.check(offer) {
                return Some(error);
            }
        }
        None
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approved {
    pub max_cost: u64,
    pub max_stake: u64,
    pub sellers: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BuyGuard {
    pub cost: u64,
    pub stake: u64,
    pub reserve: u64,
    pub sellers: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved: Option<Approved>,
}

impl BuyGuard {
    pub(crate) fn binding(
        &self,
        need: &str,
        payer: &str,
        allowance: Option<(u64, Option<u64>)>,
        needs: &str,
        deals: &str,
        pinned: bool,
    ) -> String {
        let connection = pinned.then(crate::mcp::pinned_review);
        deals::hash(
            &serde_json::to_vec(&("wtn-approved-v1", need, payer, allowance, needs, deals, connection, self)).unwrap(),
        )
    }
}

pub(crate) fn scoped_id(binding: &str, terms: &str) -> String {
    deals::hash(&serde_json::to_vec(&("wtn-route-v1", binding, terms)).unwrap())
}

pub(crate) const INCOMPLETE: &str = "approved_search_incomplete";

#[derive(Clone, Copy)]
pub(crate) struct Funding<'a> {
    pub approved: &'a Approved,
    pub reserve: u64,
    pub allowance: Option<u64>,
}

struct Search<'a> {
    approved: &'a Approved,
    products: HashMap<Box<str>, u64>,
    excluded: u64,
    checked: RefCell<SellerChecks<'a>>,
    visits: std::cell::Cell<usize>,
}

impl Search<'_> {
    const MAX: usize = 8192;
    const ALTERNATIVES: usize = u64::BITS as usize;

    fn branches(&mut self, order: &Order, pending: &mut Vec<u64>) -> Result<(), String> {
        let stake_only = order.price.stake > self.approved.max_stake;
        for line in order.offers.iter().filter_map(|s| s.strip_prefix("offer ")) {
            if stake_only && line.split(' ').next_back().is_some_and(deals::is_proof) {
                continue;
            }
            let product = parts(line.split(' ').next().unwrap()).1;
            let bit = if let Some(bit) = self.products.get(product) {
                *bit
            } else {
                let bit = 1u64.checked_shl(self.products.len() as u32).ok_or(INCOMPLETE)?;
                self.products.insert(product.into(), bit);
                bit
            };
            let excluded = self.excluded | bit;
            if !pending.contains(&excluded) {
                if pending.len() == Self::ALTERNATIVES {
                    return Err(INCOMPLETE.into());
                }
                pending.push(excluded);
            }
        }
        Ok(())
    }

    fn allows(&self, seller: &str, product: &str) -> bool {
        let tried = self.visits.get();
        self.visits.set(tried + 1);
        tried < Self::MAX
            && (self.excluded == 0 || self.products.get(product).is_none_or(|bit| self.excluded & bit == 0))
            && self.approved.sellers.binary_search_by(|name| name.as_str().cmp(seller)).is_ok()
            && self.checked.borrow_mut().warning(seller).is_empty()
    }
}

struct Order {
    offers: Vec<String>,
    payer: String,
    price: Price,
    stable_from: Option<u64>,
}

impl Order {
    fn plan(document: &Document, deals: &Ledger, need: &str, funding: Option<Funding<'_>>) -> Result<Self, String> {
        let Some(funding) = funding else { return Self::route(document, deals, need, None) };
        let mut search = Search {
            approved: funding.approved,
            products: HashMap::new(),
            excluded: 0,
            checked: RefCell::new(SellerChecks::new(deals)),
            visits: Default::default(),
        };
        let mut first = Self::route(document, deals, need, Some(&search))?;
        let available =
            has(deals, &first.payer).saturating_sub(funding.reserve).min(funding.allowance.unwrap_or(u64::MAX));
        let fits = |price: &Price| {
            price.cost <= funding.approved.max_cost
                && price.stake <= funding.approved.max_stake
                && available.checked_sub(price.cost).is_some_and(|left| price.stake <= left)
        };
        if fits(&first.price) {
            return Ok(first);
        }
        first.stable_from = None;
        let mut pending = Vec::new();
        search.branches(&first, &mut pending)?;
        let mut best = None;
        let rank = |order: &Self| (order.price.cost, order.price.stake);
        for i in 0..Search::ALTERNATIVES {
            let Some(excluded) = pending.get(i) else { break };
            search.excluded = *excluded;
            let mut order = match Self::route(document, deals, need, Some(&search)) {
                Ok(order) => order,
                Err(e) if e == INCOMPLETE => return Err(e),
                Err(_) => continue,
            };
            if !fits(&order.price) {
                search.branches(&order, &mut pending)?;
            } else if best.as_ref().is_none_or(|other| rank(&order) < rank(other)) {
                order.stable_from = None;
                best = Some(order);
            }
        }
        Ok(best.unwrap_or(first))
    }

    fn route(document: &Document, deals: &Ledger, need: &str, search: Option<&Search<'_>>) -> Result<Self, String> {
        let hint = |error: String| {
            let is_need =
                !need.contains(' ') && !["not a need", "nothing is called"].iter().any(|why| error.contains(why));
            let more = "; first say `need NAME by WHO wants THING liked=N`, then buy NAME";
            error + if is_need { "" } else { more }
        };
        let planned = open_offers_at(document, deals, need, &Known::default(), &HashSet::new(), 0, search);
        if search.is_some_and(|s| s.visits.get() > Search::MAX) {
            return Err(INCOMPLETE.into());
        }
        let (offers, stable_from) = planned.map_err(hint)?;
        let Some(payer) = offers.iter().find_map(|s| s.strip_prefix("offer ")?.split(' ').nth(1)) else {
            let free: String = offers.iter().map(|line| format!("; {line}")).collect();
            return Err(format!("nothing is left to buy for {need}: what it wants is there or on its way{free}"));
        };
        let price = Price::of(&offers);
        Ok(Self { payer: payer.into(), offers, price, stable_from })
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Quote {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "t")]
    stable_from: Option<u64>,
    #[serde(rename = "p")]
    payer: String,
    #[serde(rename = "o")]
    offers: Vec<String>,
    #[serde(rename = "c")]
    cost: u64,
    #[serde(rename = "s")]
    stake: u64,
    #[serde(rename = "b")]
    balance: u64,
    #[serde(rename = "f")]
    free: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[serde(rename = "w")]
    warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "r")]
    refused: Option<String>,
}

pub(crate) struct QuoteTemplate {
    quote: Quote,
    offers: std::rc::Rc<Vec<String>>,
    bytes: usize,
    suffix: usize,
}

impl QuoteTemplate {
    pub(crate) fn accepts(&self, doc: &Document, ledger: &Ledger, old: &str, next: &Statement) -> bool {
        self.quote.refused.is_none()
            && round_prefix(next.name).is_none()
            && lines::events::name(next.name, lines::events::LONG_NAME.saturating_sub(self.suffix)).is_ok()
            && self.quote.matches(doc, ledger, old, next)
    }

    pub(crate) fn in_page(&self) -> bool {
        std::rc::Rc::strong_count(&self.offers) > 1
    }

    pub(crate) fn render(
        &self,
        need: &str,
        cached: Option<&str>,
        joined: &mut String,
    ) -> (lines::Value, std::rc::Rc<Vec<String>>) {
        if let Some(id) = cached {
            return (self.quote.clone().render_lines(need, None, Some(id.to_owned())), self.offers.clone());
        }
        joined.clear();
        joined.reserve(self.bytes + need.len() * self.offers.len());
        for line in self.offers.iter() {
            if !joined.is_empty() {
                joined.push('\n');
            }
            joined.push_str("offer ");
            joined.push_str(need);
            joined.push_str(&line["offer ".len()..]);
        }
        (self.quote.clone().render_lines(need, None, self.quote.quote_id(joined)), self.offers.clone())
    }
}

impl Quote {
    fn matches(&self, document: &Document, deals: &Ledger, old: &str, next: &Statement) -> bool {
        document.get(old, |previous, _| {
            let mut candidate = next.clone();
            candidate.name = previous.name;
            candidate.budget = previous.budget;
            candidate == *previous
                && (next.budget == previous.budget
                    || self
                        .stable_from
                        .is_some_and(|threshold| next.budget.unwrap_or(u64::MAX) >= threshold.max(self.cost)))
        }) == Some(true)
            && deals.called(old).next().is_none()
            && deals.called(next.name).next().is_none()
    }

    pub(crate) fn rebind(
        document: &Document,
        deals: &Ledger,
        old: &str,
        next: &Statement,
        packed: &str,
    ) -> Option<Self> {
        let need = next.name;
        let quote = Self::renamed(old, need, packed)?;
        if !quote.matches(document, deals, old, next) {
            return None;
        }
        for line in &quote.offers {
            if deals.has(line.split_whitespace().nth(1)?) {
                return None;
            }
        }
        let price = Price { cost: quote.cost, stake: quote.stake };
        (price.refused(deals, &quote.offers, &quote.payer, quote.balance) == quote.refused).then_some(quote)
    }

    pub(crate) fn renamed(old: &str, need: &str, packed: &str) -> Option<Self> {
        if round_prefix(need).is_some() {
            return None;
        }
        let mut quote: Self = serde_json::from_str(packed).ok()?;
        for line in &mut quote.offers {
            let (product, _) = line.strip_prefix("offer ")?.strip_prefix(old)?.strip_prefix('.')?.split_once(' ')?;
            if product.contains('.') {
                return None;
            }
            let start = "offer ".len();
            line.replace_range(start..start + old.len(), need);
        }
        Some(quote)
    }

    #[cfg(test)]
    pub(crate) fn plan(document: &Document, deals: &Ledger, need: &str) -> Result<Self, String> {
        Self::plan_with(document, &mut SellerChecks::new(deals), need, None)
    }

    pub(crate) fn plan_with(
        document: &Document,
        sellers: &mut SellerChecks<'_>,
        need: &str,
        funding: Option<Funding<'_>>,
    ) -> Result<Self, String> {
        let deals = sellers.ledger;
        let Order { offers, payer, price, stable_from } = Order::plan(document, deals, need, funding)?;
        let purse = deals.purse(&deals::Place::Person(payer.as_str().into()));
        let balance = purse.sum();
        let refused = price.refused(deals, &offers, &payer, balance);
        let warnings: Vec<_> = offers
            .iter()
            .filter(|s| s.starts_with("offer "))
            .map(|s| sellers.for_offer(s))
            .filter(|s| !s.is_empty())
            .chain(short_bonds(&offers, deals))
            .collect();
        Ok(Self {
            stable_from,
            payer,
            offers,
            cost: price.cost,
            stake: price.stake,
            balance,
            free: purse.free,
            warnings,
            refused,
        })
    }

    #[cfg(test)]
    pub(crate) fn response(self, need: &str) -> lines::Value {
        self.render(need, false)
    }
    pub(crate) fn render(self, need: &str, batch: bool) -> lines::Value {
        let packed = batch && self.offers.len() > 1 && self.offers.iter().all(|s| !s.contains('\n'));
        let joined = if packed || self.refused.is_none() { self.offers.join("\n") } else { String::new() };
        let id = self.quote_id(&joined);
        self.render_lines(need, packed.then_some(joined), id)
    }

    pub(crate) fn template(mut self, old: &str) -> Result<QuoteTemplate, Box<Self>> {
        let prefix = format!("offer {old}.");
        let suffix = self.offers.iter().try_fold(0, |max, line| {
            let (product, _) = line.strip_prefix(&prefix)?.split_once(' ')?;
            (!product.contains('.') && !line.contains('\n')).then(|| max.max(product.len() + 1))
        });
        let Some(suffix) = suffix.filter(|&n| n > 0) else { return Err(Box::new(self)) };
        let mut offers = std::mem::take(&mut self.offers);
        let mut bytes = 0;
        for line in &mut offers {
            line.replace_range("offer ".len().."offer ".len() + old.len(), "");
            bytes += line.len() + 1;
        }
        Ok(QuoteTemplate { quote: self, offers: std::rc::Rc::new(offers), bytes, suffix })
    }

    fn quote_id(&self, lines: &str) -> Option<String> {
        self.refused.is_none().then(|| Price { cost: self.cost, stake: self.stake }.id(lines, self.free))
    }

    fn payment(&self) -> (u64, Option<Spend>) {
        let spend = (self.cost <= self.balance).then(|| {
            let free = self.free.min(self.cost);
            Spend { earned: self.cost - free, free }
        });
        ((self.cost + self.stake).saturating_sub(self.balance), spend)
    }

    fn render_lines(self, need: &str, packed: Option<String>, quote_id: Option<String>) -> lines::Value {
        let (shortfall, spend) = self.payment();
        let Self { payer, offers, cost, stake, balance, warnings, refused, .. } = self;
        let mut result = lines::json!({"need":need,"cost":cost,"stake":stake,"balance":balance,
            "shortfall":shortfall,"spend":spend});
        result["payer"] = payer.into();
        result["offers"] = if let Some(lines) = packed { lines.into() } else { offers.into() };
        result["warnings"] = warnings.into();
        result["quote_id"] = quote_id.into();
        result["refused"] = refused.into();
        result
    }
}

#[derive(serde::Serialize)]
struct Spend {
    earned: u64,
    free: u64,
}

#[derive(serde::Serialize)]
pub(crate) struct QuoteAnswer<'a> {
    balance: u64,
    buy: Option<String>,
    cost: u64,
    need: &'a str,
    offers: Vec<String>,
    payer: String,
    quote_id: Option<String>,
    refused: Option<String>,
    shortfall: u64,
    spend: Option<Spend>,
    stake: u64,
    warnings: Vec<String>,
}

pub(crate) fn quote_with<'a>(
    document: &Document,
    sellers: &mut SellerChecks<'_>,
    need: &'a str,
) -> Result<QuoteAnswer<'a>, String> {
    let quote = Quote::plan_with(document, sellers, need, None)?;
    let quote_id = match quote.offers.as_slice() {
        _ if quote.refused.is_some() => None,
        [line] => quote.quote_id(line),
        lines => quote.quote_id(&lines.join("\n")),
    };
    let buy = quote_id.as_ref().map(|id| format!("buy {need} if={id}"));
    let (shortfall, spend) = quote.payment();
    let Quote { payer, offers, cost, stake, balance, warnings, refused, .. } = quote;
    Ok(QuoteAnswer { balance, buy, cost, need, offers, payer, quote_id, refused, shortfall, spend, stake, warnings })
}

fn has(deals: &Ledger, who: &str) -> u64 {
    deals.purse(&deals::Place::Person(who.into())).sum()
}

fn round_prefix(name: &str) -> Option<&str> {
    let (prefix, round) = name.rsplit_once('.')?;
    round.parse::<u64>().ok().map(|_| prefix)
}

fn parts(id: &str) -> (&str, &str) {
    let (need, product) = id.rsplit_once('.').unwrap_or((id, ""));
    (round_prefix(need).unwrap_or(need), product)
}

fn owned(things: &[&str]) -> Vec<String> {
    things.iter().map(|thing| thing.to_string()).collect()
}

struct Source {
    by: lines::Name,
    phase: Phase,
    content: Option<u64>,
    since: u64,
}

impl Source {
    fn of(other: &Claim) -> Self {
        Self { by: other.by.clone(), phase: other.phase, content: other.content, since: other.since }
    }
}

type Input = (String, Option<(lines::Name, Source)>);
const INDEXED_INPUTS: usize = 12 * 1024;

#[derive(Default)]
struct Suppliers {
    keys: lines::Table,
    offsets: Vec<[u32; 2]>,
    text: String,
}

impl Suppliers {
    fn len(&self) -> usize {
        self.offsets.len()
    }

    fn full(&self) -> bool {
        self.len() >= INDEXED_INPUTS || self.text.len() >= 256 * 1024
    }

    fn suffix(&self, thing: &str) -> Option<&str> {
        let i = self.keys.find(thing, |i| {
            let [start, split] = self.offsets[i as usize];
            &self.text[start as usize..split as usize] == thing
        })? as usize;
        let end = self.offsets.get(i + 1).map_or(self.text.len(), |next| next[0] as usize);
        Some(&self.text[self.offsets[i][1] as usize..end])
    }

    fn record(&mut self, thing: &str, suffix: &str) {
        if self.full() || self.suffix(thing).is_some() {
            return;
        }
        self.keys.push(thing);
        let capacity = self.text.capacity();
        if capacity >= 4096 && capacity - self.text.len() < thing.len() + suffix.len() {
            self.text.reserve_exact(capacity / 4);
        }
        let start = self.text.len() as u32;
        self.text.push_str(thing);
        self.offsets.push([start, self.text.len() as u32]);
        self.text.push_str(suffix);
    }
}

#[derive(Default)]
struct Inputs {
    need: lines::Name,
    payer: lines::Name,
    rows: Vec<Input>,
    sources: Suppliers,
    complete: bool,
}

impl Inputs {
    fn resolve(&mut self, document: &Document, deals: &Ledger, id: &str, claim: &Claim) -> &[Input] {
        let (need, name) = parts(id);
        document
            .get(name, |product, _| -> &[Input] {
                if product.by != claim.by || product.takes.is_empty() {
                    return &[];
                }
                let has = document.get(need, |need, _| owned(&need.has)).unwrap_or_default();
                let required = product.takes.iter().copied().filter(|thing| !has.iter().any(|s| s == *thing));
                let same = self.need == need && self.payer == claim.payer;
                if !same {
                    self.sources = Suppliers::default();
                    self.complete = false;
                    self.need = need.into();
                    self.payer.clone_from(&claim.payer);
                } else if self.rows.iter().map(|row| row.0.as_str()).eq(required.clone()) {
                    return &self.rows;
                }
                let result = &mut self.rows;
                result.clear();
                let mut pending = HashMap::new();
                for thing in required {
                    let source = self.sources.suffix(thing).and_then(|suffix| {
                        let from = lines::name!("{need}{suffix}");
                        deals.find(&from).map(|other| (from, Source::of(&other)))
                    });
                    if source.is_none() && product.takes.len() > 1 {
                        pending.insert(thing, result.len());
                    }
                    result.push((thing.to_owned(), source));
                }
                if self.complete || result.iter().all(|row| row.1.is_some()) {
                    return result;
                }
                let mut extra = self.sources.len().min(1024);
                for (from, other) in deals.called(need) {
                    if pending.is_empty() && result[0].1.is_some() {
                        if extra == 0 || self.sources.full() {
                            return result;
                        }
                        extra -= 1;
                    }
                    if other.payer != claim.payer
                        || !matches!(other.phase, Phase::Offered | Phase::Open | Phase::Disputed | Phase::Paid)
                    {
                        continue;
                    }
                    document.get(parts(&from).1, |provider, _| {
                        if provider.by == other.by {
                            for &thing in &provider.gives {
                                let index = if product.takes.len() == 1 {
                                    (result[0].1.is_none() && result[0].0 == thing).then_some(0)
                                } else {
                                    pending.remove(thing)
                                };
                                if same {
                                    self.sources.record(thing, &from[need.len()..]);
                                }
                                if let Some(i) = index {
                                    result[i].1 = Some((from.as_str().into(), Source::of(&other)));
                                }
                            }
                        }
                    });
                }
                self.complete = same && !self.sources.full();
                result
            })
            .unwrap_or_default()
    }
}

fn withheld((thing, from, input): (&str, &str, &Source), who: &str, id: &str, payer: &str) -> String {
    format!(
        "# {from}, the {thing} from {}, is withheld from {who}: {id} names no maker. {payer} can show it by an order that names {who}",
        input.by
    )
}

fn part(document: &Document, id: &str, maker: &str) -> Option<String> {
    let (need, product) = parts(id);
    let wants = document.get(need, |need, _| owned(&need.wants)).unwrap_or_default();
    let part = |product: &Statement, _| {
        let is_part = product.by == maker && !wants.iter().any(|thing| product.gives.contains(&thing.as_str()));
        is_part.then(|| product.gives.join(" "))
    };
    document.get(product, part).flatten()
}

fn sources(needs: &Document, id: &str) -> String {
    let names: String = <[_; 2]>::from(parts(id))
        .into_iter()
        .filter(|name| needs.get(name, |_, _| ()).is_some())
        .map(|name| format!(" {name}"))
        .collect();
    if names.is_empty() { names } else { format!(" from{names}") }
}

struct Dependency {
    takes: std::ops::Range<usize>,
    gives: std::ops::Range<usize>,
}

#[derive(Default)]
struct Supply {
    all: Held,
    dependent: Vec<Dependency>,
}

impl Supply {
    fn supported(&self, has: &[&str]) -> Held {
        let held = &self.all;
        let mut live = vec![true; held.gives.len()];
        let mut waiting = HashMap::<&str, Vec<usize>>::new();
        let mut remaining = Vec::with_capacity(self.dependent.len());
        for (i, dep) in self.dependent.iter().enumerate() {
            live[dep.gives.clone()].fill(false);
            remaining.push(dep.takes.len());
            for item in &held.takes[dep.takes.clone()] {
                waiting.entry(item).or_default().push(i);
            }
        }
        let mut ready = has.to_vec();
        for (item, &available) in held.gives.iter().zip(&live) {
            if available {
                ready.push(item);
            }
        }
        while let Some(item) = ready.pop() {
            if let Some(users) = waiting.remove(item) {
                for i in users {
                    remaining[i] -= 1;
                    if remaining[i] == 0 {
                        for j in self.dependent[i].gives.clone() {
                            live[j] = true;
                            ready.push(&held.gives[j]);
                        }
                    }
                }
            }
        }
        let gives = held.gives.iter().zip(live).filter(|(_, keep)| *keep).map(|(item, _)| item.clone()).collect();
        Held { gives, cost: held.cost, ..Held::default() }
    }
}

fn held(document: &Document, deals: &Ledger, need: &str) -> Result<(Supply, HashSet<String>), String> {
    let (mut supply, mut last) = (Supply::default(), HashMap::new());
    let Some((payer, every)) = document.get(need, |need, _| (need.by.to_string(), need.every)) else {
        return Ok(Default::default());
    };
    for (id, claim) in deals.called(need) {
        if claim.payer != payer {
            continue;
        }
        let (wanted, product) = parts(&id);
        if let Some((stem, _)) = id.rsplit_once('.')
            && stem != wanted
            && (stem == need
                || (wanted == need && document.get(stem, |s, _| s.kind == "need" && s.by == payer) == Some(true)))
        {
            return Err(format!("ambiguous legacy order {id} for {stem} or {wanted}"));
        }
        if wanted != need {
            continue;
        }
        let is_new = every.is_none_or(|days| deals.day < claim.offered + days);
        let counts = match claim.phase {
            Phase::Offered | Phase::Funding | Phase::Disputed => true,
            Phase::Open | Phase::Paid => is_new,
            _ => false,
        };
        last.entry(product.to_string()).or_insert(claim.phase);
        if !counts {
            continue;
        }
        document.get(product, |product, _| {
            if product.kind == "product" && product.by == claim.by {
                let held = &mut supply.all;
                let first = held.gives.len();
                held.gives.extend(owned(&product.gives));
                held.cost += product.cost.unwrap_or(0).max(deals::least());
                if claim.phase != Phase::Paid && !product.takes.is_empty() {
                    let start = held.takes.len();
                    held.takes.extend(owned(&product.takes));
                    supply
                        .dependent
                        .push(Dependency { takes: start..held.takes.len(), gives: first..held.gives.len() });
                }
            }
        });
    }
    last.retain(|_, phase| *phase == Phase::Cancelled);
    Ok((supply, last.into_keys().collect()))
}

fn proof<'a>(deals: &Ledger, product: &Statement<'a>) -> Option<&'a str> {
    match product.gives[..] {
        [thing] if deals::is_proof(thing) => deals.proof(thing).ok(),
        _ => None,
    }
}

fn said(needs: &Document, id: &str, who: &str) -> (Vec<String>, String) {
    let mut said = Vec::new();
    for name in needs::names(&format!("{id}.{who}")) {
        match needs.get(&name, |s, _| s.by == who && !s.retracted) {
            None => return (said, name),
            Some(is_theirs) => said.extend(is_theirs.then_some(name)),
        }
    }
    unreachable!("there is always another name")
}

pub(crate) fn praise(document: &Document, deals: &Ledger, product: &Statement, enough: i64) -> Option<(i64, usize)> {
    let cost = product.cost.filter(|cost| *cost > 0)?;
    let mut against = deals.failed(product.by, product.name) as i64 + i64::from(document.against(product.name));
    let (mut heard, mut score) = (HashSet::new(), 0);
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

fn has_failed(deals: &Ledger, product: &Statement, buyer: &str) -> Option<Phase> {
    if deals.failed(product.by, product.name) == 0 {
        return None;
    }
    let last = deals.last_order(buyer, product.by, product.name)?;
    (last != Phase::Paid).then_some(last)
}

const SHORT: &str = "short bonds: ";

pub(crate) fn flags_seller(warning: &lines::Value) -> bool {
    warning.as_str().is_none_or(|text| !text.starts_with(SHORT))
}

fn short_bonds(offers: &[String], deals: &Ledger) -> Vec<String> {
    if offers.len() < 2 {
        return Vec::new();
    }
    let judged = |line| {
        let mut words = str::strip_prefix(line, "offer ")?.split(' ').skip(2);
        let (amount, seller) = (words.next()?.parse().ok()?, words.next()?);
        words.next().is_none().then_some((seller, u128::from(deals::bond(amount))))
    };
    let mut bonds: Vec<(&str, u128)> = offers.iter().map(String::as_str).filter_map(judged).collect();
    bonds.sort_unstable();
    let sellers = bonds.chunk_by(|a, b| a.0 == b.0).filter(|bonds| bonds.len() > 1);
    let short = sellers.filter_map(|bonds| {
        let (who, need) = (bonds[0].0, bonds.iter().map(|bond| bond.1).sum::<u128>());
        let has = has(deals, who);
        let gap = need.checked_sub(has.into()).filter(|gap| *gap > 0)?;
        Some(format!("{SHORT}{who} takes {} at once, needs {need}, has {has}, lacks {gap}", bonds.len()))
    });
    short.collect()
}

pub(crate) struct SellerChecks<'a> {
    ledger: &'a Ledger,
    checked: HashMap<lines::Name, String>,
}

impl<'a> SellerChecks<'a> {
    pub(crate) fn new(ledger: &'a Ledger) -> Self {
        Self { ledger, checked: HashMap::new() }
    }

    fn for_offer(&mut self, offer: &str) -> String {
        self.warning(offer.split(' ').nth(4).unwrap_or_default())
    }

    fn warning(&mut self, maker: &str) -> String {
        if let Some(text) = self.checked.get(maker) {
            return text.clone();
        }
        if self.checked.len() == 256 {
            self.checked.clear();
        }
        let alike = self.ledger.like(maker).map_or(String::new(), |other| format!(" # {maker} isn't {other}"));
        let text = match self.ledger.lost(maker) {
            0 => alike,
            n => format!("{alike} # {maker} lost {n} disputes"),
        };
        self.checked.insert(maker.into(), text.clone());
        text
    }
}

fn open_offers(
    document: &Document,
    deals: &Ledger,
    need: &str,
    known: &Known,
    cancelled: &HashSet<(String, String)>,
) -> Result<Vec<String>, String> {
    open_offers_at(document, deals, need, known, cancelled, 0, None).map(|o| o.0)
}

fn open_offers_at(
    document: &Document,
    deals: &Ledger,
    need: &str,
    known: &Known,
    cancelled: &HashSet<(String, String)>,
    minimum: u32,
    search: Option<&Search<'_>>,
) -> Result<(Vec<String>, Option<u64>), String> {
    let (buyer, budget) = document.get(need, |need, _| (need.by.to_string(), need.budget)).unwrap_or_default();
    let offer = |product: &Statement| {
        let cost = product.cost.unwrap_or(0).max(deals::least());
        let proof = proof(deals, product).unwrap_or_default();
        let mut digits = itoa::Buffer::new();
        let cost = digits.format(cost);
        let mut line = String::with_capacity(
            11 + need.len() + product.name.len() + buyer.len() + cost.len() + product.by.len() + proof.len(),
        );
        line.push_str("offer ");
        line.push_str(need);
        line.push('.');
        let prefix = line.len();
        let explicit = round_prefix(need).is_some();
        for round in 0u64.. {
            line.truncate(prefix);
            if explicit || round != 0 {
                line.push_str(itoa::Buffer::new().format(round));
                if document.get(&line["offer ".len()..], |s, _| s.kind == "need") == Some(true) {
                    continue;
                }
                line.push('.');
            }
            line.push_str(product.name);
            if !deals.has(&line["offer ".len()..]) {
                break;
            }
        }
        for word in [buyer.as_str(), cost, product.by, proof] {
            if !word.is_empty() {
                line.push(' ');
                line.push_str(word);
            }
        }
        line
    };
    let praise = |product: &Statement, enough| praise(document, deals, product, enough).map(|(score, _)| score);
    let plan = |held: &Held, gone: &HashSet<String>| {
        let (failed, poor) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        let can_take = |product: &Statement| {
            if search.is_some_and(|s| !s.allows(product.by, product.name)) {
                return false;
            }
            let bond = deals::bond(product.cost.unwrap_or(0).max(deals::least()));
            let has = has(deals, product.by);
            if has < bond && proof(deals, product).is_none() {
                let mut poor = poor.borrow_mut();
                if poor.len() < POOR {
                    poor.push(format!("# {}: {} needs {bond} for the bond, and has {has}", product.name, product.by));
                }
                return false;
            }
            if gone.contains(product.name)
                || (!cancelled.is_empty() && cancelled.contains(&(product.by.into(), product.name.into())))
            {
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
        let own = Known::default();
        let mut raw_cost = 0u64;
        let order = needs::priced_offers_scoped(
            document,
            need,
            (held, if gone.is_empty() { known } else { &own }),
            can_take,
            praise,
            (minimum, deals::is_proof),
            |product, _, cost| {
                raw_cost += cost;
                offer(product)
            },
        );
        let failed = failed.into_inner();
        let poor = poor.into_inner();
        let order = order
            .map_err(|error| [error].into_iter().chain(failed.clone()).chain(poor).collect::<Vec<_>>().join(" "))?;
        Ok::<_, String>((order.lines, failed, order.stable_from, raw_cost))
    };
    let (supply, gone) = held(document, deals, need)?;
    let held = &supply.all;
    let plan = |held: &Held| {
        plan(held, &gone).or_else(|error| if gone.is_empty() { Err(error) } else { plan(held, &HashSet::new()) })
    };
    let mut best = plan(held);
    if !held.takes.is_empty()
        && !best.as_ref().is_ok_and(|best| best.3 == 0)
        && let Some(supported) = document.get(need, |need, _| supply.supported(&need.has))
        && let Ok(anew) = plan(&supported)
        && best.as_ref().map_or(true, |best| anew.3 < best.3)
    {
        best = Ok(anew);
    }
    let (mut open, failed, stable_from, _) = best?;
    let comes_back = document.get(need, |need, _| need.every.is_some()) == Some(true);
    open.retain(|line| line.starts_with("offer ") || line.starts_with("# add "));
    open.extend(failed.into_iter().filter(|why| why.contains(": add ")));
    if let Some(limit) = budget {
        let total = u128::from(held.cost) + u128::from(Price::of(&open).cost);
        if total > u128::from(limit) {
            if minimum == 0
                && deals::least() > 1
                && let Ok(alternative) =
                    open_offers_at(document, deals, need, known, cancelled, deals::least() as u32, search)
            {
                return Ok(alternative);
            }
            return Err(format!("this costs {total}, and {buyer} has {limit} for it"));
        }
    }
    if comes_back
        && let Some(offer) = open.iter().find(|offer| offer.starts_with("offer ") && offer.split(' ').count() > 5)
    {
        let thing = offer.rsplit(' ').next().unwrap_or_default();
        return Err(format!("what meets {thing} once does so for ever, and everybody can read it then"));
    }
    Ok((open, if minimum == 0 { stable_from } else { None }))
}

#[cfg(test)]
impl Market {
    pub fn ledger(&mut self) -> &Ledger {
        self.deals.read().unwrap()
    }

    pub fn document(&mut self) -> &Document {
        self.needs.read().unwrap()
    }
}

#[test]
fn streamed_quote_ids_match_the_original_encoding() {
    for cost in [0, 1, 10, u64::MAX] {
        let price = Price { cost, stake: 0 };
        for free in [0, 1, 9, 100, u64::MAX] {
            for text in ["", "offer a.b ann 2 bob", "offer 가.x a 2 b\noffer 가.y a 3 c"] {
                assert_eq!(
                    price.id(text, free),
                    deals::hash(format!("wtn quote v2\n{}\n{text}", free.min(cost)).as_bytes())
                );
            }
        }
    }
}

#[test]
fn seller_checks_keep_repeated_warnings_and_bound_distinct_names() {
    let mut ledger = Ledger::default();
    ledger.add(0, "deposit bob 100").unwrap();
    let mut sellers = SellerChecks::new(&ledger);
    for i in 0..520 {
        assert_eq!(sellers.for_offer("offer n.p ann 5 b0b"), " # b0b isn't bob");
        assert_eq!(sellers.warning(&format!("m{i}")), "");
        assert!(sellers.checked.len() <= 256);
    }
}
