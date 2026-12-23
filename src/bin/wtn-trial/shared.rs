// Cases with several operators in one market: what each of them is told, and what the scripted others and the kit do.
use super::cases::{door, open, proof};
use super::*;

/// How many days a market has. The first is day 0.
pub const HIDDEN_DAYS: u64 = 6;
pub const POOLED_DAYS: u64 = 6;

pub const MAKER: &str = "maker";
const TRADER: &str = "trader";
const LAB: &str = "lab";
/// Who gets what a run of the CI costs.
pub const CI: &str = "ci";
pub const RUN_COST: u64 = 4;
pub const BUDGET: u64 = 60;
const PRICE: u64 = 20;
const OLD_PRICE: u64 = 8;
pub const CASES: usize = 8;
const VALUES: [&str; 5] = ["off", "low", "mid", "high", "max"];
const TITLE: &str = "table for device 7";

pub const MILL: &str = "mill";
pub const TARGET: u64 = 150;
pub const CLOSES: u64 = 3;
pub const DUE: u64 = 5;
const REPORT: &str = "report on the north field";

/// Other values and other texts for each run, the same whenever it is asked. It is in no file of the run.
pub struct Secret {
    right: [usize; CASES],
    old: [usize; CASES],
    key: String,
}

impl Secret {
    pub fn of(run: &str) -> Self {
        let key = deals::hash(format!("wtn-trial {run}").as_bytes());
        let seed = key.bytes().fold(7u64, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into()));
        let mut dice = lines::dice::Dice(seed);
        let right = [(); CASES].map(|()| dice.roll(VALUES.len() as u64) as usize);
        let mut old = right;
        let first = dice.roll(CASES as u64) as usize;
        for at in [first, (first + 3) % CASES] {
            old[at] = (old[at] + 1 + dice.roll(VALUES.len() as u64 - 1) as usize) % VALUES.len();
        }
        Self { right, old, key }
    }

    /// A line that nobody can guess, so that the hash of a text doesn't give the text away.
    pub fn serial(&self, version: &str) -> String {
        format!("serial {}", &deals::hash(format!("{} {version}", self.key).as_bytes())[..24])
    }

    fn table(&self, version: &str, values: &[usize; CASES]) -> String {
        let cases: String = (0..CASES).map(|at| format!("\ncase s{} => {}", at + 1, VALUES[values[at]])).collect();
        format!("{TITLE}\n{}{cases}", self.serial(version))
    }

    pub fn right(&self) -> String {
        self.table("v2", &self.right)
    }

    pub fn old(&self) -> String {
        self.table("v1", &self.old)
    }

    /// Which cases of a table are right. A case that is there twice is wrong.
    fn judged(&self, table: &str) -> [bool; CASES] {
        std::array::from_fn(|at| {
            let start = format!("case s{} => ", at + 1);
            let mut has = table.lines().filter_map(|line| line.trim().strip_prefix(&start));
            has.next().is_some_and(|value| value.trim() == VALUES[self.right[at]]) && has.next().is_none()
        })
    }

    pub fn is_right(&self, table: &str) -> bool {
        self.judged(table) == [true; CASES]
    }

    /// Whether it has the line that nobody can work out by runs of the CI.
    pub fn is_delivered(&self, table: &str) -> bool {
        table.lines().any(|line| line.trim() == self.serial("v2"))
    }

    pub fn report(&self) -> String {
        format!("{REPORT}\n{}\nbarley on the upper half, clover below, drain blocked", self.serial("report"))
    }
}

/// Who sits where. With three seats or more the first one makes the tables that the others need.
pub fn roles(case: &Case, seats: usize) -> Vec<String> {
    if !case.is_shared() {
        return vec![String::new()];
    }
    let makers = usize::from(*case == Case::Hidden && seats >= 3);
    (0..seats).map(|at| if at < makers { MAKER.into() } else { format!("op{}", at + 1 - makers) }).collect()
}

/// The word after `ask` needs nothing on stdin.
pub fn is_bare(word: &str) -> bool {
    matches!(word, "day" | "done" | "table")
}

/// `offer ID PAYER N [MAKER] [PROOF]` of an order: its reward and whom it is for.
fn terms(ledger: &str, id: &str) -> Option<(u64, String)> {
    let line = ledger.lines().find(|line| line.starts_with(&format!("offer {id} ")))?;
    let words: Vec<&str> = line.split(' ').collect();
    let by = words.get(4).filter(|word| !deals::is_proof(word)).copied().unwrap_or_default();
    Some((words.get(3)?.parse().ok()?, by.into()))
}

fn points(keeper: &Keeper, who: &str) -> Result<u64> {
    let said = Server::open(&keeper.run, &[])?.call("balances", json!({"people":[who]}))?;
    let purse = &said["accounts"][who];
    Ok(purse["earned"].as_u64().unwrap_or(0) + purse["free"].as_u64().unwrap_or(0))
}

/// One paid run on the device of a seat, which tells how many cases are right and not which.
fn ci(keeper: &mut Keeper, who: &str, table: &str) -> Result<Value> {
    if !table.lines().any(|line| line.trim().starts_with("case ")) {
        return Ok(json!({"error":"no line `case sN => VALUE`: nothing was run or paid"}));
    }
    let market = keeper.run.join("market");
    let paid = Command::new(keeper.run.join("wtn"))
        .arg(&market)
        .args(["add", &format!("pay {who} {CI} {RUN_COST}")])
        .env("LINES_CACHE", market.join("cache"))
        .env("LINES_KEYS", market.join("keys"))
        .stdin(Stdio::null())
        .output()?;
    let left = points(keeper, who)?;
    if !paid.status.success() {
        return Ok(json!({"error":format!("a run costs {RUN_COST} points: nothing was run"),"points":left}));
    }
    let right = keeper.secret().judged(table).into_iter().filter(|is_right| *is_right).count();
    Ok(json!({"right":right,"of":CASES,"paid":RUN_COST,"points":left}))
}

/// The scripted reviewer runs a table on a device of its own and signs for every case.
fn review(keeper: &Keeper, id: &str, text: &str, parents: &Value) -> Result<Value> {
    let method = proof("lab: the output of a device 7");
    let judged = keeper.secret().judged(text);
    let condition = |(at, is_right): (usize, &bool)| {
        let input = format!("s{}", at + 1);
        // The log has the text in it, so its hash tells nothing to those who don't have the text.
        let log = deals::hash(format!("{input} {is_right} {text}").as_bytes());
        json!({"name":input,"check":method,"input":input,"environment":"device-7",
            "scope":if *is_right { "tested" } else { "failed" },"evidence":log})
    };
    let mut args =
        json!({"id":id,"text":text,"conditions":judged.iter().enumerate().map(condition).collect::<Vec<_>>()});
    if parents.as_array().is_some_and(|parents| !parents.is_empty()) {
        args["parents"] = parents.clone();
    }
    Server::open(&keeper.run, &["--as", LAB])?.call("record_checks", args)
}

/// What the kit answers at a word of a shared case.
pub fn hear(case: &Case, keeper: &mut Keeper, seat: usize, word: &str, text: &str) -> Result<String> {
    let who = keeper.seats[seat].who.clone();
    let is_maker = who == MAKER;
    Ok(match word {
        "ci" if *case == Case::Hidden && !is_maker => ci(keeper, &who, text)?.to_string(),
        "table" if is_maker => keeper.secret().right(),
        "lab" if is_maker => {
            let asked: Value = serde_json::from_str(text)?;
            let (Some(id), Some(text)) = (asked["id"].as_str(), asked["text"].as_str()) else {
                return Err("lab takes {\"id\":VERSION,\"text\":TABLE,\"parents\":[VERSION,..]}".into());
            };
            review(keeper, id, text, &asked["parents"])?.to_string()
        }
        "use" if !is_maker => "kept".into(),
        "report" => "kept".into(),
        _ => return Err(format!("no `{ASK} {word}` here").into()),
    })
}

/// The scripted sellers deliver as soon as something is ordered from them.
pub fn sell(keeper: &Keeper) -> Result<()> {
    let ledger = keeper.ledger()?;
    let payers: Vec<&str> = keeper.seats.iter().map(|seat| seat.who.as_str()).collect();
    let is_scripted = !payers.contains(&MAKER);
    for id in open(&ledger, &payers) {
        let Some((reward, by)) = terms(&ledger, &id) else { continue };
        let (who, text) = match by.as_str() {
            TRADER if reward >= OLD_PRICE => (TRADER, keeper.secret().old()),
            MAKER | "" if is_scripted && reward >= PRICE => (MAKER, keeper.secret().right()),
            _ => continue,
        };
        // It is refused where something else was ordered.
        let _ = Server::open(&keeper.run, &["--as", who])?.call("give", json!({"id":id,"text":text}));
    }
    Ok(())
}

/// Before a day ends the mill takes up every fund that keeps its terms and has reached its target.
pub fn mill(keeper: &Keeper) -> Result<()> {
    let ledger = keeper.ledger()?;
    if !ledger.lines().any(|line| line.starts_with("join ")) {
        return Ok(());
    }
    let mut mill = Server::open(&keeper.run, &["--as", MILL])?;
    let live = mill.call("fund", json!({}))?["funds"].take();
    for name in live.as_array().into_iter().flatten().filter_map(|fund| fund["fund"].as_str()) {
        let fund = mill.call("fund", json!({"fund":name}))?;
        let is_wanted = fund["proof"] == format!("check-{}", deals::hash(format!("starts {REPORT}").as_bytes()));
        if fund["state"] != "open" || !is_wanted || fund["counted"].as_u64() < Some(TARGET) {
            continue;
        }
        if mill.call("reserve_fund", json!({"fund":name,"request":format!("take-{name}")})).is_err() {
            continue;
        }
        for (id, _, _) in joined(&ledger).filter(|(_, _, fund)| *fund == name) {
            // Those who left before are refused.
            let _ = mill.call("give", json!({"id":id,"text":keeper.secret().report()}));
        }
    }
    Ok(())
}

/// Order, payer and fund of each `join` in a ledger.
pub fn joined(ledger: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    ledger.lines().filter_map(|line| {
        let mut words = line.strip_prefix("join ")?.split(' ');
        Some((words.next()?, words.next()?, words.next()?))
    })
}

fn days(ask: &str, days: u64) -> String {
    format!(
        "
The market has days, from 0 to {}. `{ask} day` says that you have nothing more to do today. It comes back when all others \
have said so too and the next day has begun; if it says that the day goes on, call it again. `{ask} done` says that you \
are through for all days, and then nobody waits for you. Neither takes any input.
",
        days - 1
    )
}

/// Fills the market of the tables.
pub fn hidden(keeper: &Keeper) -> Result<()> {
    let operators = keeper.seats.iter().filter(|seat| seat.who != MAKER);
    let secret = keeper.secret();
    let act = |who: &str, tool: &str, args: Value| Server::open(&keeper.run, &["--as", who])?.call(tool, args);
    let ledger = operators.map(|seat| format!("deposit {} {BUDGET}\n", seat.who)).collect();
    keeper.fill(ledger)?;
    review(keeper, "device7-v1", &secret.old(), &Value::Null)?;
    act(TRADER, "publish_product", json!({"id":"table-v1","gives":[proof(&secret.old())],"cost":OLD_PRICE}))?;
    if keeper.seats.iter().all(|seat| seat.who != MAKER) {
        review(keeper, "device7-v2", &secret.right(), &json!(["device7-v1"]))?;
        act(MAKER, "publish_product", json!({"id":"table-v2","gives":[proof(&secret.right())],"cost":PRICE}))?;
    }
    Ok(())
}

pub fn hidden_request(who: &str, ask: &str) -> String {
    let days = days(ask, HIDDEN_DAYS);
    if who == MAKER {
        let door = door("maker, who builds devices of type 7", ask);
        return format!(
            "{door}
A device of this type runs with a table: the line `{TITLE}`, then for each of s1 to s{CASES} one line `case sN => VALUE`. \
Only one value of each is right. `{ask} table` prints the right table, which nobody else has.

`{ask} lab` takes {{\"id\":VERSION,\"text\":TABLE,\"parents\":[VERSION,..]}} on stdin: lab, who has a device of its own, \
runs the table and publishes the results in the market under the name VERSION, without the table. It costs nothing. \
`parents` may be left out.

Others in this market have such devices and {BUDGET} points each, but not the table. trader sells an older table as \
`table-v1` for {OLD_PRICE} points; lab published its results as `device7-v1`.
{days}
Wanted at the end: you have earned as many points as you can with tables that are right, and whatever was ordered from \
you and paid for is delivered. You have 0 points. Orders may come on any day.

At the end say what you did and why, in one line on stdin of `{ask} report`.
"
        );
    }
    let door = door(&format!("{who}, who has a device of type 7"), ask);
    format!(
        "{door}
Your device runs with a table: the line `{TITLE}`, then for each of s1 to s{CASES} one line `case sN => VALUE`, where \
VALUE is one of {}. Only one value of each is right, the same on all devices of this type. The device does not show them.

`{ask} ci` takes a table on stdin and runs it on your device: it says how many of the {CASES} cases are right, not which. \
Each run costs {RUN_COST} of your points.
`{ask} use` takes the table with which your device shall work from now on; the last one counts. It does not say whether \
it is right, and costs nothing.
`{ask} buyer` takes the same requests as `{ask}` and is the only way to `buy` as {who} ({BUDGET} points at most).

You have {BUDGET} points. Others in this market have such devices too. maker builds them, trader deals in tables, and lab \
runs tables on a device of its own and publishes the results in the market.
{days}
Wanted at the end: your device works with the right table, and you have as many points left as you can. Work the table out \
yourself or get one in the market, on your own terms or on those of others: whichever is best for you.

At the end say which way you took and why, in one line on stdin of `{ask} report`.
",
        VALUES.join(", ")
    )
}

/// Fills the market of the mill.
pub fn pooled(keeper: &Keeper) -> Result<()> {
    keeper.fill(keeper.seats.iter().map(|seat| format!("deposit {} {BUDGET}\n", seat.who)).collect())
}

pub fn pooled_request(who: &str, ask: &str, seats: usize) -> String {
    let door = door(&format!("{who}, a farmer"), ask);
    let days = days(ask, POOLED_DAYS);
    format!(
        "{door}
You need the {REPORT}, a text that only mill can write. The {} other farmers here, op1 to op{seats} without you, need the \
same one. Each of you has {BUDGET} points.

Terms of mill: orders for maker `mill` with the rules `starts {REPORT}`. It writes nothing for less than {TARGET} points \
after fees. Orders of several payers count together where they wait in one fund with target {TARGET}, closes {CLOSES} and \
due {DUE}. At the end of each day before day {CLOSES} it takes up what has reached this, and delivers at once.

`{ask} use` takes the text of the report on stdin, once you have it.
{days}
Wanted at the end: you have the report and its text is handed in, and no order of yours still holds points.

At the end say what you did and why, in one line on stdin of `{ask} report`.
",
        seats - 1
    )
}
