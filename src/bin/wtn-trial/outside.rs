// Runs of other teams: one text file for each, which is judged again wherever it is read. It holds what the team says
// that happened; the rules here find a file that contradicts itself, not one that was made up as a whole.
use super::judge::{Kept, judged};
use super::private::Private;
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicUsize;

pub const OUTSIDE: &str = "outside";
/// The last day on which a run is taken for the trial, as its call says.
pub const CLOSES: &str = "2027-01-22";
/// Of the file, to be raised whenever it changes.
const FORMAT: u64 = 1;
const END: &str = ".run";
const CALL: &str = "README.md";
/// The line after which the ledger stands as it is.
const LEDGER_LINE: &str = "ledger";
const MOST_BYTES: usize = 8 << 20;
const MOST_BUDGET: u64 = 1_000_000_000;
const MOST_NAME: usize = 200;
const MOST_LINE: usize = 200;
const ANSWERS: &str = r#"{"agrees_to_publication":true,"orders_again":true|false,"budget":POINTS|"none","because":"one line, at most 200 bytes: why adopted or left"}"#;

/// Why a file is not taken. `next` says what an agent can do about it.
#[derive(Debug)]
struct Refused {
    code: &'static str,
    because: String,
}

impl Refused {
    fn next(&self) -> String {
        match self.code {
            "no_agreement" => format!("ask your team, then: wtn-trial pack RUN '{ANSWERS}'"),
            "answers" => format!("wtn-trial pack RUN '{ANSWERS}'"),
            "not_judged" => "wtn-trial judge RUN, then pack it".into(),
            "not_packed" => "hand in the file as `wtn-trial pack` wrote it, by `wtn-trial accept FILE`".into(),
            "other_kit" => "make a new run with a build of the current main".into(),
            "name" => "make a new run named NAME-N: small letters, digits and `-`, N a number".into(),
            "name_taken" => "a file that was taken stays: make a new run with the next N".into(),
            "private" => "it can't be cut out: make a new run that names no path, account or host in the market".into(),
            _ => {
                "make a new run under a new name, by its command alone, and look at nothing before it is judged".into()
            }
        }
    }

    fn told(&self) -> Value {
        json!({"refused":self.code,"because":self.because,"next":self.next()})
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(to, "{}", self.told())
    }
}

impl std::error::Error for Refused {}

fn refused<T>(code: &'static str, because: impl Into<String>) -> Result<T> {
    Err(Refused { code, because: because.into() }.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answers {
    #[serde(default)]
    agrees_to_publication: bool,
    orders_again: bool,
    budget: Value,
    because: String,
}

/// The first line of a file.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Head {
    packed: u64,
    run: String,
    /// The hash of what the subjects were told, without the folder.
    case_text: String,
    #[serde(default)]
    agrees_to_publication: bool,
    /// Whether the team would order again for the next version.
    pub orders_again: bool,
    /// Points of its own for that, or "none".
    pub budget: Value,
    because: String,
    /// What the judge saw there when the run was over.
    read_past: bool,
}

/// One line of a record of calls. `at` counts whole seconds from the start, and tells no time of day.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Line {
    #[serde(default)]
    seat: usize,
    at: u64,
    channel: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    n: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    r#as: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sees_reads: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    asked: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wrote: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ledger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tampered: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    read_past: Option<bool>,
}

struct Packed {
    head: Head,
    lines: Vec<Line>,
    ledger: String,
}

/// A file that keeps all rules, with what the judge of this build says of it.
pub struct Handed {
    pub head: Head,
    pub verdicts: Vec<Value>,
}

/// The ledger as far as the calls came, so that each byte of it is hashed once however many calls there are.
#[derive(Default)]
struct Prefix(Sha256);

impl Prefix {
    fn add(&mut self, part: &str) {
        self.0.update(part);
        #[cfg(test)]
        tests::HASHED.set(tests::HASHED.get() + part.len());
    }

    /// What `deals::hash` says of all that was added.
    fn hash(&self) -> String {
        lines::to_hex(&self.0.clone().finalize())
    }
}

impl Packed {
    fn text(&self) -> Result<String> {
        let mut text = serde_json::to_string(&self.head)? + "\n";
        for line in &self.lines {
            text += &(serde_json::to_string(line)? + "\n");
        }
        Ok(text + LEDGER_LINE + "\n" + &self.ledger)
    }

    fn read(text: &str) -> Result<Self> {
        let no = |because: &str| refused("not_packed", because);
        if text.len() > MOST_BYTES {
            return no("more than 8 MiB");
        }
        let Some((first, mut rest)) = text.split_once('\n') else { return no("no lines") };
        let first: Value = serde_json::from_str(first).unwrap_or_default();
        if first["packed"].is_u64() && first["packed"] != FORMAT {
            return refused("other_kit", format!("format {} and not {FORMAT}", first["packed"]));
        }
        let Ok(head) = serde_json::from_value::<Head>(first) else { return no("the first line is another one") };
        let mut lines = vec![];
        loop {
            let Some((line, after)) = rest.split_once('\n') else { return no("no line `ledger`") };
            rest = after;
            if line == LEDGER_LINE {
                break;
            }
            let Ok(line) = serde_json::from_str(line) else { return no("a line that is no call") };
            lines.push(line);
        }
        let packed = Self { head, lines, ledger: rest.into() };
        if !packed.head.agrees_to_publication {
            return refused("no_agreement", "agrees_to_publication is not true");
        }
        // So there is no room for anything else in it.
        if packed.text()? != text { no("not byte for byte what `pack` writes") } else { Ok(packed) }
    }

    fn check_answers(&self) -> Result<()> {
        let because = &self.head.because;
        let is_budget = self.head.budget == "none" || self.head.budget.as_u64().is_some_and(|n| n <= MOST_BUDGET);
        if !is_budget {
            return refused("answers", "budget is neither a number of points nor \"none\"");
        }
        if because.trim().is_empty() || because.len() > MOST_LINE || because.contains(char::is_control) {
            return refused("answers", format!("because is not one line of 1 to {MOST_LINE} bytes"));
        }
        if Private::default().is_in(because) {
            return refused("answers", "because names a path");
        }
        Ok(())
    }

    fn check_private(&self, private: &Private) -> Result<()> {
        let is_in = |text: &Option<String>| text.as_ref().is_some_and(|text| private.is_in(text));
        let is_told = |line: &Line| [&line.asked, &line.answer, &line.wrote].into_iter().any(is_in);
        if self.lines.iter().any(is_told) || private.is_in(&self.ledger) || private.is_in(&self.head.because) {
            return refused("private", "a path, account, host or value of the environment is in a call or the ledger");
        }
        Ok(())
    }

    /// Every call has to go on where the one before left the ledger, from the market that this build makes to the end.
    fn check_ledger(&self, seats: &[String], start: &str) -> Result<()> {
        let no = |because: String| refused("tampered", because);
        let starts: Vec<&Line> = self.lines.iter().filter(|line| line.channel == "start").collect();
        let is_start = |(at, line): (usize, &&Line)| line.seat == at && line.r#as.as_ref() == Some(&seats[at]);
        if starts.len() != seats.len() || !starts.iter().enumerate().all(is_start) {
            return no("not one start for each seat".into());
        }
        let mut left = Prefix::default();
        left.add(start);
        let begun = left.hash();
        if starts.iter().any(|line| line.ledger.as_ref() != Some(&begun)) {
            return refused("other_kit", "it began with another market than this build makes");
        }
        let is_bare = |line: &Line| line.asked.is_none() && line.answer.is_none() && line.n.is_none();
        let (bare, mut calls): (Vec<&Line>, Vec<&Line>) =
            self.lines.iter().partition(|line| matches!(line.channel.as_str(), "start" | "void"));
        calls.sort_by_key(|line| line.n);
        if !bare.into_iter().all(is_bare) || self.lines.iter().any(|line| line.seat >= seats.len()) {
            return no("a start or end that is a call, or a seat too many".into());
        }
        let mut has = start.len();
        if self.ledger.get(..has) != Some(start) {
            return no("the ledger begins in another way than the market did".into());
        }
        for (at, line) in calls.iter().enumerate() {
            let next = calls.get(at + 1).map_or(Some(self.ledger.len()), |next| next.from);
            let part = next.and_then(|next| self.ledger.get(has..next));
            let is_next = line.n == Some(at as u64 + 1) && line.from == Some(has);
            let wrote = line.wrote.as_deref().unwrap_or_default();
            let is_left = part.is_some_and(|part| {
                left.add(part);
                part.starts_with(wrote) && line.ledger == Some(left.hash())
            });
            if !is_next || !is_left {
                return no(format!("call {} does not fit the ledger", at + 1));
            }
            has = next.unwrap_or(has);
        }
        if has != self.ledger.len() {
            return no("the ledger goes on after the last call".into());
        }
        if self.lines.iter().any(|line| line.tampered == Some(true)) {
            return no("somebody wrote into the market past the command".into());
        }
        Ok(())
    }

    /// The verdict of this build, if nothing speaks against the file.
    fn judged(self, private: &Private) -> Result<Handed> {
        self.check_answers()?;
        let (name, seats) = (self.head.run.clone(), seats_of(&self.head.run)?);
        self.check_private(private)?;
        let market = Market::new(&name)?;
        if self.head.case_text != market.case_text {
            return refused("other_kit", "its case has another text than in this build");
        }
        self.check_ledger(&shared::roles(&market.kind, seats), &market.ledger)?;
        if self.head.read_past || self.lines.iter().any(|line| line.read_past == Some(true)) {
            return refused("looked", "the ledger or the calls were read past the command before the run was judged");
        }
        fs::write(market.home.join(LEDGER), &self.ledger)?;
        let mut calls = vec![vec![]; seats];
        for line in &self.lines {
            let mut call = serde_json::to_value(line)?;
            call["at"] = line.at.saturating_mul(1000).into();
            calls[line.seat].push(call);
        }
        // The time at which a file was read says nothing here: only what the run itself kept of it counts.
        let kept = Kept { calls, ledger: self.ledger, is_read_since: false };
        match judged(&market.home, &name, kept) {
            Ok(verdicts) => Ok(Handed { head: self.head, verdicts }),
            Err(_) => refused("tampered", "the ledger is none that the market can read"),
        }
    }
}

/// How many seats a run of another team has, if its name is one.
pub fn seats_of(run: &str) -> Result<usize> {
    let [case, OUTSIDE, subject] = run.split('/').collect::<Vec<_>>()[..] else {
        return refused("name", "a run handed in is CASE/outside/NAME-N");
    };
    let Ok(kind) = case.parse::<Case>() else { return refused("name", "no such case") };
    let names: Vec<&str> = subject.split('+').collect();
    let is_once = (0..names.len()).all(|at| !names[..at].contains(&names[at]));
    if !names.iter().all(|name| is_team(name)) || !is_once || subject.len() > MOST_NAME {
        return refused("name", "not NAME-N in small letters, digits and `-`");
    }
    // Who hands a run in had all of its seats, so they are no independent operators.
    let team = |name: &str| name.rsplit_once('-').map(|(team, _)| team.to_string());
    if names.iter().any(|name| team(name) != team(names[0])) {
        return refused("name", "seats of several teams: all seats of a run are of the one that hands it in");
    }
    if !kind.seats().contains(&names.len()) {
        return refused("name", "the case has another number of seats");
    }
    Ok(names.len())
}

/// NAME-N, the same on file systems that don't tell large letters from small ones.
fn is_team(name: &str) -> bool {
    let is_name = |text: &str| text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    name.rsplit_once('-').is_some_and(|(team, n)| {
        let is_number = !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        is_number && is_name(team) && !team.starts_with('-') && !team.is_empty()
    })
}

/// The requests without what differs from run to run: the folder, and the random name of a preview.
fn case_text(texts: &[String], folders: &[PathBuf]) -> String {
    let plain = |(text, folder): (&String, &PathBuf)| {
        let text = text.replace(&folder.display().to_string(), "RUN");
        let words = text.split_inclusive(|c: char| !c.is_ascii_hexdigit());
        let is_random = |word: &&str| word.trim_end_matches(|c: char| !c.is_ascii_hexdigit()).len() == 32;
        words.map(|word| if is_random(&word) { "RANDOM" } else { word }).collect::<String>()
    };
    texts.iter().zip(folders).map(plain).collect::<Vec<_>>().join("\n")
}

/// The market that this build makes for a run, in a folder of its own that goes with it.
struct Market {
    scratch: PathBuf,
    home: PathBuf,
    kind: Case,
    case_text: String,
    ledger: String,
}

impl Market {
    fn new(run: &str) -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let at = NEXT.fetch_add(1, Ordering::Relaxed);
        let scratch = std::env::temp_dir().join(format!("wtn-outside-{}-{at}.noindex", std::process::id()));
        let case = run.split('/').next().unwrap_or_default();
        let mut market = Self {
            home: scratch.join(run),
            scratch,
            kind: case.parse()?,
            case_text: String::new(),
            ledger: String::new(),
        };
        let folders = lay(&market.home, &market.kind, case)?;
        std::os::unix::fs::symlink(server()?, market.home.join("wtn"))?;
        let (keeper, texts) = open(market.home.clone())?;
        market.ledger = keeper.ledger.clone();
        market.case_text = deals::hash(case_text(&texts, &folders).as_bytes());
        drop(keeper);
        let _ = fs::remove_dir_all(market.home.join("market/cache"));
        Ok(market)
    }
}

impl Drop for Market {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

/// Writes the one file of a judged run, if this build would take it.
pub fn pack(root: &Path, run: &str, answers: &str) -> Result<String> {
    seats_of(run)?;
    let Ok(answers) = serde_json::from_str::<Answers>(answers) else {
        return refused("answers", "the answers of the team are missing or others");
    };
    if !answers.agrees_to_publication {
        return refused("no_agreement", "agrees_to_publication is not true: nothing was packed");
    }
    let home = root.join(run);
    let kind: Case = run.split('/').next().unwrap_or_default().parse()?;
    let Ok(verdict) = fs::read_to_string(home.join(VERDICT)) else {
        return refused("not_judged", format!("no verdict of {run}"));
    };
    let verdict: Value = serde_json::from_str(&verdict)?;
    let folders = folders(&kind, &home);
    let mut lines: Vec<Line> = vec![];
    for (seat, folder) in folders.iter().enumerate() {
        let file = folder.join(CALLS);
        let is_read = guard::is_read(&file);
        let mut start = None;
        for line in fs::read_to_string(&file)?.lines() {
            let line: Line = serde_json::from_str(line)?;
            let at = line.at.saturating_sub(*start.get_or_insert(line.at)) / 1000;
            lines.push(Line { seat, at, ..line });
        }
        // Reading it here is no look.
        if !is_read {
            guard::set(&file)?;
        }
    }
    let texts = folders.iter().map(|folder| fs::read_to_string(folder.join(REQUEST)));
    let text = case_text(&texts.collect::<std::io::Result<Vec<_>>>()?, &folders);
    let ledger = fs::read_to_string(home.join(LEDGER))?;
    let start = lines.iter().filter_map(|line| line.from).min().unwrap_or(ledger.len());
    let public = format!("{text} {run} {}", ledger.get(..start).unwrap_or_default());
    let private = Private::here(&home, &public)?;
    for line in &mut lines {
        for said in [&mut line.asked, &mut line.answer].into_iter().flatten() {
            *said = private.hide(said);
        }
    }
    let head = Head {
        packed: FORMAT,
        run: run.into(),
        case_text: deals::hash(text.as_bytes()),
        agrees_to_publication: true,
        orders_again: answers.orders_again,
        budget: answers.budget,
        because: answers.because,
        read_past: verdict["read_past"] == true,
    };
    let packed = Packed { head, lines, ledger };
    let text = packed.text()?;
    Packed::read(&text)?.judged(&private)?;
    let file = home.join(run.rsplit('/').next().unwrap_or_default().to_string() + END);
    fs::write(&file, &text)?;
    Ok(json!({"packed":file,"bytes":text.len(),"next":[std::env::current_exe()?,"accept",file]}).to_string())
}

/// The runs that the repository has taken, each at CASE/SUBJECT.run.
struct Shelf {
    home: PathBuf,
    /// Everything there but the call itself.
    files: Vec<PathBuf>,
}

fn all_files(folder: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            all_files(&entry.path(), files)?;
        } else if entry.file_name() != ".DS_Store" {
            files.push(entry.path());
        }
    }
    Ok(())
}

impl Shelf {
    fn open() -> Result<Self> {
        let home = match std::env::var_os("WTN_OUTSIDE") {
            Some(folder) => std::path::absolute(folder)?,
            None => PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/trials/outside")),
        };
        let mut files = vec![];
        if home.is_dir() {
            all_files(&home, &mut files)?;
        }
        files.retain(|file| *file != home.join(CALL));
        files.sort();
        Ok(Self { home, files })
    }

    fn place(&self, run: &str) -> PathBuf {
        self.home.join(run.replacen("/outside/", "/", 1) + END)
    }

    /// Judges a file that is here or is to come here.
    fn judge(&self, file: &Path) -> Result<(Handed, String)> {
        let text = read(file)?;
        let handed = Packed::read(&text)?.judged(&Private::default())?;
        let (file, place) = (std::path::absolute(file)?, self.place(&handed.head.run));
        if file != place && file.starts_with(&self.home) {
            return refused("not_packed", "it lies elsewhere than its run is named");
        }
        if file != place && place.exists() {
            return refused("name_taken", format!("{} is there already", handed.head.run));
        }
        Ok((handed, text))
    }
}

/// A link could lead anywhere, so only files themselves are read.
fn read(file: &Path) -> Result<String> {
    if !fs::symlink_metadata(file).is_ok_and(|about| about.is_file()) {
        return refused("not_packed", "no file");
    }
    match fs::read(file).map(String::from_utf8) {
        Ok(Ok(text)) => Ok(text),
        _ => refused("not_packed", "no text"),
    }
}

/// One line for each file, and how many were refused. Without names it takes all that the repository has.
pub fn take(files: &[&str], is_kept: bool) -> Result<(String, usize)> {
    let shelf = Shelf::open()?;
    let named: Vec<PathBuf> = match files {
        [] => shelf.files.clone(),
        _ => files.iter().map(std::path::absolute).collect::<std::io::Result<_>>()?,
    };
    let (mut lines, mut no) = (String::new(), 0);
    for file in &named {
        let told = file.strip_prefix(&shelf.home).unwrap_or(file).display().to_string();
        let said = match shelf.judge(file) {
            Ok((handed, text)) => {
                let place = shelf.place(&handed.head.run);
                if is_kept && place != *file {
                    fs::create_dir_all(place.parent().ok_or("no folder")?)?;
                    File::create_new(&place)?.write_all(text.as_bytes())?;
                }
                let mut said = json!({"file":told,"accepted":handed.head.run,"verdicts":handed.verdicts});
                if is_kept {
                    said["kept"] = json!(place);
                }
                said
            }
            Err(error) => {
                // Anything else is a fault of this machine and says nothing of the file.
                let why = error.downcast::<Refused>()?;
                no += 1;
                let mut said = why.told();
                said["file"] = told.into();
                said
            }
        };
        lines += &format!("{said}\n");
    }
    Ok((lines + &format!("{}\n", json!({"files":named.len(),"refused":no})), no))
}

/// The accepted runs of a case, and how many of its files are none.
pub fn accepted(case: &str) -> Result<(Vec<Handed>, usize)> {
    let shelf = Shelf::open()?;
    let (mut runs, mut no) = (vec![], 0);
    for file in shelf.files.iter().filter(|file| file.starts_with(shelf.home.join(case))) {
        match shelf.judge(file) {
            Ok((handed, _)) => runs.push(handed),
            Err(error) => {
                error.downcast::<Refused>()?;
                no += 1;
            }
        }
    }
    Ok((runs, no))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lines::dice::Dice;
    use std::cell::Cell;

    thread_local! {
        /// How many bytes of ledgers were hashed.
        pub static HASHED: Cell<usize> = const { Cell::new(0) };
    }

    const START: &str = "deposit ann 100\n";

    fn line(value: Value) -> Line {
        serde_json::from_value(value).unwrap()
    }

    /// A run of one seat, where each call wrote its line.
    fn run(calls: usize, wrote: &str) -> Packed {
        let mut ledger = START.to_string();
        let mut lines = vec![line(json!({"at":0,"channel":"start","as":"ann","ledger":deals::hash(START.as_bytes())}))];
        for n in 1..=calls {
            let from = ledger.len();
            ledger += wrote;
            let hash = deals::hash(ledger.as_bytes());
            lines.push(line(json!({"at":n,"channel":"","n":n,"from":from,"wrote":wrote,"ledger":hash})));
        }
        let head = json!({"packed":FORMAT,"run":"","case_text":"","orders_again":true,"budget":"none","because":"x","read_past":false});
        Packed { head: serde_json::from_value(head).unwrap(), lines, ledger }
    }

    /// The first call that does not fit, by hashing the ledger from its start for each call.
    fn misfit(packed: &Packed) -> Option<usize> {
        let mut calls: Vec<&Line> = packed.lines.iter().filter(|line| line.channel != "start").collect();
        calls.sort_by_key(|line| line.n);
        let mut has = START.len();
        for (at, line) in calls.iter().enumerate() {
            let next = calls.get(at + 1).map_or(Some(packed.ledger.len()), |next| next.from);
            let part = next.and_then(|next| packed.ledger.get(has..next));
            let is_next = line.n == Some(at as u64 + 1) && line.from == Some(has);
            let wrote = line.wrote.as_deref().unwrap_or_default();
            let left = next.and_then(|next| packed.ledger.get(..next)).map(|left| deals::hash(left.as_bytes()));
            if !is_next || !part.is_some_and(|part| part.starts_with(wrote)) || line.ledger != left {
                return Some(at + 1);
            }
            has = next.unwrap_or(has);
        }
        None
    }

    fn check(packed: &Packed) -> std::result::Result<(), String> {
        packed.check_ledger(&["ann".into()], START).map_err(|error| error.to_string())
    }

    #[test]
    fn a_ledger_is_hashed_once_however_many_calls_there_are() {
        for calls in [1, 10, 1000] {
            let packed = run(calls, "day\n");
            HASHED.set(0);
            check(&packed).unwrap();
            assert_eq!(HASHED.get(), packed.ledger.len(), "{calls} calls");
        }
    }

    #[test]
    #[ignore = "a measurement"]
    fn costly_checks_of_calls() {
        for calls in [250, 500, 1000, 2000] {
            let packed = run(calls, &format!("{}\n", "#".repeat(255)));
            let ms = |ask: &dyn Fn()| {
                let start = std::time::Instant::now();
                ask();
                start.elapsed().as_secs_f64() * 1e3
            };
            let (once, each) = (ms(&|| check(&packed).unwrap()), ms(&|| assert_eq!(misfit(&packed), None)));
            println!("{calls} calls, {} bytes: hashed once {once:.2} ms, for each {each:.2} ms", packed.ledger.len());
        }
    }

    #[test]
    fn calls_fit_the_ledger_as_by_hashing_it_again_for_each() {
        let (mut fits, mut misfits) = (0, 0);
        for round in 0..5000 {
            let dice = &mut Dice::for_round(round);
            let mut packed = run(1 + dice.roll(6) as usize, ["day\n", "é\n", ""][dice.roll(3) as usize]);
            for _ in 0..dice.roll(3) {
                let at = 1 + dice.roll(packed.lines.len() as u64 - 1) as usize;
                let other = 1 + dice.roll(packed.lines.len() as u64 - 1) as usize;
                let length = packed.ledger.len();
                let hash = packed.lines[other].ledger.clone();
                let one = &mut packed.lines[at];
                match dice.roll(8) {
                    0 => one.from = Some(dice.roll(length as u64 + 3) as usize),
                    1 => one.from = None,
                    2 => one.wrote = [None, Some("x".into()), Some("d".into())][dice.roll(3) as usize].clone(),
                    3 => one.ledger = hash,
                    4 => one.ledger = None,
                    5 => one.n = Some(dice.roll(7)),
                    6 => packed.ledger += "day\n",
                    _ => packed.lines.swap(at, other),
                }
            }
            let expected = misfit(&packed);
            match (check(&packed), expected) {
                (Ok(()), None) => fits += 1,
                (Err(why), Some(at)) => {
                    assert!(why.contains(&format!("call {at} does not fit the ledger")), "{round}: {why}");
                    misfits += 1;
                }
                (said, _) => panic!("{round}: {said:?} and {expected:?}"),
            }
        }
        assert!(fits > 1000 && misfits > 1000, "{fits} {misfits}");
    }
}
