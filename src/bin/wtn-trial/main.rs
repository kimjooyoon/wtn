// A market for one agent under trial or for several, each of which reaches it by a command of its own that keeps every
// call. `new` starts a keeper that holds the servers, so that sessions, watches and tickets outlive the command `ask`.
mod cases;
mod guard;
mod judge;
mod outside;
mod pool;
mod private;
#[allow(dead_code)]
#[path = "../../../tests/contributions/sdk.rs"]
mod sdk;
mod seats;
mod shared;

use cases::Case;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "wtn-trial new CASE mock|agent|outside MODEL-N: prints the request for a new subject
wtn-trial new hidden|pooled mock|agent|outside MODEL-N MODEL-N..: one market with a seat for each; a line with the request for each seat, then one with the command that judges
wtn-trial judge CASE/OPERATOR/SUBJECT[+SUBJECT..]..: ends each run and prints one line for it, or one for each seat and one for the market
wtn-trial sum CASE: what was judged, by operator and model; of outside runs only the accepted files
wtn-trial pack CASE/outside/NAME-N[+NAME-N..] ANSWERS: writes one file of a judged run for its publication; without ANSWERS it says which are asked
wtn-trial accept FILE..: judges packed runs again and keeps them in the repository
wtn-trial accept-reviewed ID FILE [ID FILE..]: accepts only matching reviews
wtn-trial check [FILE..]: the same and keeps nothing; without FILE all that the repository has
cases: resale reorder format-0 format-1 format-3 format-unrelated settle-free settle-ruled settle-tight-free settle-tight-ruled; with seats: hidden (1-8, from 3 on the first makes the tables) pooled (3-8)
WTN_TRIALS=FOLDER: where the runs are; WTN_OUTSIDE=FOLDER: where accepted files are, else trials/outside of the repository";
const OPERATORS: [&str; 3] = ["mock", "agent", "outside"];
const ASK: &str = "ask";
const SOCKET: &str = "socket";
const CALLS: &str = "calls";
const REQUEST: &str = "request";
const VERDICT: &str = "verdict";
const LEDGER: &str = "market/market.deals";
const NEEDS: &str = "market/market.needs";
/// Where a subject may keep files.
const OWN: &str = "own";
const SLOT: &str = "io.github.kimjooyoon/session";
const IDLE: u64 = 2 * 60 * 60 * 1000;
/// How long `ask day` waits before it says that the day goes on. Shells of agents often stop a command after 2 minutes.
const PATIENCE: u64 = 90 * 1000;
/// A day ends without those who have called something and then nothing for so long.
const SILENT: u64 = 15 * 60 * 1000;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn root() -> Result<PathBuf> {
    if let Some(folder) = std::env::var_os("WTN_TRIALS") {
        return Ok(std::path::absolute(folder)?);
    }
    Ok(PathBuf::from(std::env::var_os("HOME").ok_or("no HOME")?).join(".cache/formal/trials/wtn-operators"))
}

/// A real `wtn mcp` on the market of a run.
struct Server {
    run: PathBuf,
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    is_shared: bool,
}

impl Server {
    fn open(run: &Path, options: &[&str]) -> Result<Self> {
        let market = run.join("market");
        let mut child = Command::new(run.join("wtn"))
            .arg(&market)
            .arg("mcp")
            .args(options)
            .env("LINES_CACHE", market.join("cache"))
            .env("LINES_KEYS", market.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().ok_or("no output")?);
        let input = child.stdin.take();
        let is_shared = options.first() == Some(&"--sessions");
        let mut server = Self { run: run.into(), child, input, output, is_shared };
        let mut hello = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}});
        if is_shared {
            let slots: u64 = options[1].parse()?;
            hello["params"]["_meta"] = json!({SLOT:0,"io.github.kimjooyoon/initializeSlots":slots});
        }
        let said = server.ask(&hello.to_string())?;
        if is_error(&said) { Err(said.into()) } else { Ok(server) }
    }

    fn ask(&mut self, line: &str) -> Result<String> {
        let mut line = line.to_string();
        if self.is_shared
            && let Ok(mut request) = serde_json::from_str::<Value>(&line)
            && request["params"].is_object()
            && (request["params"]["_meta"].is_null() || request["params"]["_meta"].is_object())
            && request["params"]["_meta"][SLOT].is_null()
        {
            request["params"]["_meta"][SLOT] = 0.into();
            line = request.to_string();
        }
        writeln!(self.input.as_mut().ok_or("no input")?, "{line}")?;
        let mut answer = String::new();
        if self.output.read_line(&mut answer)? == 0 {
            return Err("the server ended".into());
        }
        answer.truncate(answer.trim_end().len());
        Ok(answer)
    }

    fn call(&mut self, tool: &str, args: Value) -> Result<Value> {
        let said = self.ask(&request(tool, &args))?;
        if is_error(&said) {
            return Err(format!("{tool}: {said}").into());
        }
        Ok(serde_json::from_str::<Value>(&said)?["result"]["structuredContent"].take())
    }

    fn snapshot(&self) -> Result<Child> {
        let market = self.run.join("market");
        Ok(Command::new(self.run.join("wtn"))
            .arg(&market)
            .args(["snapshot", "-"])
            .env("LINES_CACHE", market.join("cache"))
            .env("LINES_KEYS", market.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?)
    }

    fn delivery(&self, id: &str) -> Result<String> {
        let mut child = self.snapshot()?;
        writeln!(child.stdin.take().ok_or("no input")?, "read {id}")?;
        let said = child.wait_with_output()?;
        let text: Value = serde_json::from_slice(&said.stdout)?;
        Ok(text.as_str().ok_or_else(|| format!("read {id}: {text}"))?.to_string())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.input.take());
        let _ = self.child.wait();
    }
}

fn request(tool: &str, args: &Value) -> String {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string()
}

fn is_error(answer: &str) -> bool {
    serde_json::from_str::<Value>(answer)
        .map_or(true, |said| said["error"].is_object() || said["result"]["isError"] == true)
}

#[derive(Clone, Copy, PartialEq)]
enum Today {
    Acting,
    /// Has nothing more to do today.
    Waiting,
    /// Has nothing more to do on any day.
    Done,
}

/// One operator in a market, with a folder that has its command and its record of calls.
struct Seat {
    who: String,
    folder: PathBuf,
    calls: File,
    turn: usize,
    today: Today,
    /// The last day that it was told of.
    knows: u64,
    /// When it called last, or 0.
    last: u64,
}

/// What a run has besides its files: the servers that each subject talks to, by its seat and the word after `ask`.
struct Keeper {
    case: Case,
    run: PathBuf,
    servers: BTreeMap<(usize, String), Server>,
    /// How many releases of the SDK had a green CI.
    stage: usize,
    day: u64,
    /// The ledger as the last call left it.
    ledger: String,
    seats: Vec<Seat>,
    /// How many calls were kept, of all seats together.
    kept: usize,
    /// Whether a read past the command can be seen here.
    sees_reads: bool,
}

/// What somebody did to the market past the command.
#[derive(Default)]
struct Past {
    is_changed: bool,
    is_read: bool,
}

/// One request as it is kept: `from` is the length of the ledger before it.
struct Call<'a> {
    channel: &'a str,
    asked: &'a str,
    answer: &'a str,
    from: usize,
    wrote: &'a str,
}

impl Keeper {
    fn ledger(&self) -> Result<String> {
        Ok(fs::read_to_string(self.run.join(LEDGER))?)
    }

    /// The first ledger of a market.
    fn fill(&self, ledger: String) -> Result<()> {
        fs::write(self.run.join(NEEDS), "")?;
        Ok(fs::write(self.run.join(LEDGER), ledger)?)
    }

    fn secret(&self) -> shared::Secret {
        shared::Secret::of(&name_of(&self.run))
    }

    /// The files that nobody else has to read. The one with the requests has no secret in it.
    fn guarded(&self) -> Vec<PathBuf> {
        let calls = self.seats.iter().map(|seat| seat.folder.join(CALLS));
        [LEDGER, NEEDS].map(|file| self.run.join(file)).into_iter().chain(calls).collect()
    }

    /// To be asked before anything of the kit or of a server reads the market again.
    fn past(&self) -> Result<Past> {
        let is_read = self.sees_reads && self.guarded().iter().any(|file| guard::is_read(file));
        Ok(Past { is_read, is_changed: self.ledger()? != self.ledger })
    }

    fn keep(&mut self, seat: usize, turn: usize, past: &Past, call: &Call) -> Result<()> {
        self.kept += 1;
        let mut kept = json!({"at":now(),"n":self.kept,"turn":turn,"channel":call.channel,"asked":call.asked,
            "answer":call.answer,"from":call.from,"wrote":call.wrote,"ledger":deals::hash(self.ledger.as_bytes())});
        for (field, is_so) in [("tampered", past.is_changed), ("read_past", past.is_read)] {
            if is_so {
                kept[field] = true.into();
            }
        }
        writeln!(self.seats[seat].calls, "{kept}")?;
        self.unread()
    }

    /// From here on a read of a guarded file is that of somebody else.
    fn unread(&self) -> Result<()> {
        if self.sees_reads { self.guarded().iter().try_for_each(|file| guard::set(file)) } else { Ok(()) }
    }

    /// Whether nobody has more to do today, and who was not waited for.
    fn is_over_today(&self) -> Option<Vec<String>> {
        let is_silent = |seat: &Seat| seat.last > 0 && now() - seat.last > SILENT;
        let acting: Vec<&Seat> = self.seats.iter().filter(|seat| seat.today == Today::Acting).collect();
        acting.iter().all(|seat| is_silent(seat)).then(|| acting.iter().map(|seat| seat.who.clone()).collect())
    }

    /// Ends the day, and all others too if everybody is through.
    fn next_day(&mut self) -> Result<()> {
        loop {
            if self.case == Case::Pooled {
                shared::mill(self)?;
            }
            self.append("day\n")?;
            self.day += 1;
            if self.day >= self.case.days() || self.seats.iter().any(|seat| seat.today != Today::Done) {
                break;
            }
        }
        for seat in self.seats.iter_mut().filter(|seat| seat.today == Today::Waiting) {
            seat.today = Today::Acting;
        }
        self.ledger = self.ledger()?;
        Ok(())
    }

    fn append(&self, lines: &str) -> Result<()> {
        Ok(File::options().append(true).open(self.run.join(LEDGER))?.write_all(lines.as_bytes())?)
    }

    fn server(&mut self, seat: usize, channel: &str) -> Result<&mut Server> {
        let place = (seat, channel.to_string());
        if !self.servers.contains_key(&place) {
            let options = self.case.options(&self.seats[seat].who, channel);
            let options = options.ok_or_else(|| format!("no `{ASK} {channel}` here"))?;
            let options: Vec<&str> = options.iter().map(String::as_str).collect();
            self.servers.insert(place.clone(), Server::open(&self.run, &options)?);
        }
        Ok(self.servers.get_mut(&place).ok_or("no server")?)
    }

    fn answer(&mut self, seat: usize, channel: &str, asked: &str) -> Result<String> {
        if let Some(said) = self.case.clone().hear(self, seat, channel, asked)? {
            return Ok(serde_json::to_string(&said)?);
        }
        let asked = self.case.bounded(asked);
        let answer = self.server(seat, channel)?.ask(&asked);
        if answer.is_err() {
            self.servers.remove(&(seat, channel.to_string()));
        }
        self.case.shown(answer?)
    }

    /// One request with its answer, what it wrote, and then what the others in the market do about it.
    fn exchange(&mut self, seat: usize, turn: usize, channel: &str, asked: &str) -> Result<String> {
        let past = self.past()?;
        let from = self.ledger.len();
        let who = &mut self.seats[seat];
        who.last = now();
        if who.today == Today::Waiting {
            who.today = Today::Acting;
        }
        let is_silent = serde_json::from_str::<Value>(asked).is_ok_and(|line| line.is_object() && line["id"].is_null());
        let answer = if is_silent {
            String::new()
        } else {
            self.answer(seat, channel, asked).unwrap_or_else(|error| {
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":error.to_string()}}).to_string()
            })
        };
        let after = self.ledger()?;
        let wrote = after.strip_prefix(self.ledger.as_str()).unwrap_or_default().to_string();
        if !wrote.is_empty() {
            self.case.clone().step(self)?;
        }
        self.ledger = self.ledger()?;
        let call = Call { channel, asked, answer: &answer, from, wrote: &wrote };
        self.keep(seat, turn, &past, &call)?;
        Ok(answer)
    }
}

/// The keeper as the threads share it: one request runs at a time, whoever sent it.
struct Room {
    keeper: Mutex<Keeper>,
    /// A day has ended.
    dawn: Condvar,
    last: AtomicU64,
}

impl Room {
    fn keeper(&self) -> MutexGuard<'_, Keeper> {
        self.keeper.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `day` and `done`: a day ends when nobody has more to do in it, and takes no time of its own.
    fn rest(&self, seat: usize, turn: usize, word: &str) -> Result<String> {
        let mut keeper = self.keeper();
        let mut past = keeper.past()?;
        keeper.unread()?;
        let (start, days) = (keeper.day, keeper.case.days());
        keeper.seats[seat].last = now();
        // A day that began while it wasn't waiting any more is told first, and not ended.
        let is_news = word == "day" && keeper.seats[seat].knows < start;
        if !is_news {
            keeper.seats[seat].today = if word == "done" { Today::Done } else { Today::Waiting };
        }
        let until = now() + PATIENCE;
        let mut before = None;
        let mut said = json!({});
        while keeper.day == start && start < days && !is_news {
            if let Some(silent) = keeper.is_over_today() {
                let late = keeper.past()?;
                past = Past { is_read: past.is_read || late.is_read, is_changed: past.is_changed || late.is_changed };
                before = Some(keeper.ledger.clone());
                keeper.next_day()?;
                if !silent.is_empty() {
                    said["not_waited_for"] = json!(silent);
                }
                self.dawn.notify_all();
            } else if word == "done" || now() >= until {
                break;
            } else {
                let woken = self.dawn.wait_timeout(keeper, Duration::from_secs(1));
                keeper = woken.unwrap_or_else(PoisonError::into_inner).0;
            }
        }
        said["day"] = keeper.day.into();
        keeper.seats[seat].knows = keeper.day;
        if keeper.day >= days {
            said["is_over"] = true.into();
        } else if keeper.day == start && !is_news {
            let acting = keeper.seats.iter().filter(|seat| seat.today == Today::Acting);
            said["goes_on_for"] = acting.map(|seat| seat.who.as_str()).collect();
        }
        let from = before.as_ref().map_or(keeper.ledger.len(), String::len);
        let wrote = keeper.ledger.get(from..).unwrap_or_default().to_string();
        let answer = serde_json::to_string(&said.to_string())?;
        let call = Call { channel: word, asked: "", answer: &answer, from, wrote: &wrote };
        keeper.keep(seat, turn, &past, &call)?;
        Ok(answer)
    }

    fn talk(&self, seat: usize, stream: UnixStream) -> Result<()> {
        let mut to = stream.try_clone()?;
        let mut lines = BufReader::new(stream).lines();
        let Some(channel) = lines.next().transpose()? else { return Ok(()) };
        if channel == "end" {
            self.end(to);
        }
        let turn = {
            let mut keeper = self.keeper();
            keeper.seats[seat].turn += 1;
            keeper.seats[seat].turn
        };
        for line in lines {
            let line = line?;
            self.last.store(now(), Ordering::Relaxed);
            let is_rest = matches!(channel.as_str(), "day" | "done") && self.keeper().case.is_shared();
            let answer = if is_rest {
                self.rest(seat, turn, &channel)?
            } else {
                self.keeper().exchange(seat, turn, &channel, &line)?
            };
            writeln!(to, "{answer}")?;
        }
        Ok(())
    }

    /// Only the judge ends a run. It goes on when this process has ended.
    fn end(&self, _judge: UnixStream) -> ! {
        let mut keeper = self.keeper();
        let past = keeper.past().unwrap_or_default();
        let from = keeper.ledger.len();
        let _ = keeper.keep(0, 0, &past, &Call { channel: "end", asked: "", answer: "", from, wrote: "" });
        // The servers end with their input.
        keeper.servers.clear();
        for seat in &keeper.seats {
            let _ = fs::remove_file(seat.folder.join(SOCKET));
        }
        std::process::exit(0);
    }
}

/// CASE/OPERATOR/SUBJECT of a folder.
fn name_of(run: &Path) -> String {
    let words: Vec<_> = run.iter().map(|word| word.to_string_lossy()).collect();
    words[words.len().saturating_sub(3)..].join("/")
}

/// The folder of each subject of a run: several have one each in that of their market.
fn folders(case: &Case, run: &Path) -> Vec<PathBuf> {
    let name = run.file_name().unwrap_or_default().to_string_lossy();
    if case.is_shared() { name.split('+').map(|seat| run.join(seat)).collect() } else { vec![run.into()] }
}

/// The `wtn` that was built with this program.
fn server() -> Result<PathBuf> {
    let server = std::env::current_exe()?.with_file_name("wtn");
    if server.is_file() { Ok(server) } else { Err("no wtn beside this program: cargo build --locked --bins".into()) }
}

/// Makes the folders of a run and says which are those of its subjects.
fn lay(run: &Path, kind: &Case, case: &str) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(run.join("market"))?;
    fs::write(run.join("case"), case)?;
    let folders = folders(kind, run);
    folders.iter().try_for_each(fs::create_dir_all)?;
    Ok(folders)
}

/// Fills the market of a run and says what its subjects are told.
fn open(run: PathBuf) -> Result<(Keeper, Vec<String>)> {
    let case: Case = fs::read_to_string(run.join("case"))?.parse()?;
    let folders = folders(&case, &run);
    let mut seats = vec![];
    for (folder, who) in folders.iter().zip(shared::roles(&case, folders.len())) {
        let calls = File::options().create(true).append(true).open(folder.join(CALLS))?;
        seats.push(Seat { who, folder: folder.clone(), calls, turn: 0, today: Today::Acting, knows: 0, last: 0 });
    }
    let sees_reads = guard::works(&run.join("market"))?;
    let (servers, ledger) = (BTreeMap::new(), String::new());
    let mut keeper = Keeper { case, run, servers, stage: 0, day: 0, ledger, seats, kept: 0, sees_reads };
    let texts = keeper.case.clone().prepare(&mut keeper)?;
    keeper.ledger = keeper.ledger()?;
    Ok((keeper, texts))
}

fn keep(run: PathBuf) -> Result<()> {
    let (mut keeper, texts) = open(run)?;
    let sees_reads = keeper.sees_reads;
    let mut listeners = vec![];
    for (seat, text) in keeper.seats.iter_mut().zip(texts) {
        let start = json!({"at":now(),"channel":"start","as":seat.who,"sees_reads":sees_reads,
            "ledger":deals::hash(keeper.ledger.as_bytes())});
        writeln!(seat.calls, "{start}")?;
        fs::write(seat.folder.join(REQUEST), text)?;
    }
    keeper.unread()?;
    for seat in &keeper.seats {
        // A socket has a short name only from here.
        std::env::set_current_dir(&seat.folder)?;
        listeners.push(UnixListener::bind(SOCKET)?);
    }
    let room = Arc::new(Room { keeper: Mutex::new(keeper), dawn: Condvar::new(), last: AtomicU64::new(now()) });
    for (seat, listener) in listeners.into_iter().enumerate() {
        let room = room.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let room = room.clone();
                // A subject that hangs up in between ends its turn and nothing else.
                std::thread::spawn(move || drop(room.talk(seat, stream)));
            }
        });
    }
    while now() - room.last.load(Ordering::Relaxed) < IDLE {
        std::thread::sleep(Duration::from_secs(20));
    }
    // The servers end with their input.
    std::process::exit(0);
}

fn new(case: &str, operator: &str, subjects: &[&str]) -> Result<String> {
    let kind: Case = case.parse()?;
    let is_name = |name: &&str| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let is_once = |at: usize| !subjects[..at].contains(&subjects[at]);
    let are_names = subjects.iter().all(is_name) && (0..subjects.len()).all(is_once);
    if !OPERATORS.contains(&operator) || !are_names || !kind.seats().contains(&subjects.len()) {
        return Err(USAGE.into());
    }
    let subject = subjects.join("+");
    if operator == outside::OUTSIDE {
        outside::seats_of(&format!("{case}/{operator}/{subject}"))?;
    }
    let run = root()?.join(case).join(operator).join(&subject);
    if run.exists() {
        return Err(format!("{case}/{operator}/{subject} is there already: name another subject").into());
    }
    let here = std::env::current_exe()?;
    let server = server()?;
    let folders = lay(&run, &kind, case)?;
    fs::copy(server, run.join("wtn"))?;
    for folder in &folders {
        fs::create_dir_all(folder.join(OWN))?;
        fs::copy(&here, folder.join(ASK))?;
        fs::write(folder.join("case"), case)?;
    }
    let log = File::create(run.join("log"))?;
    let mut keeper = Command::new(folders[0].join(ASK))
        .arg("keep")
        .arg(&run)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .process_group(0)
        .spawn()?;
    // A socket is there a little before anybody listens.
    let is_open = |folder: &PathBuf| std::env::set_current_dir(folder).is_ok() && UnixStream::connect(SOCKET).is_ok();
    while !folders.iter().all(is_open) {
        if keeper.try_wait()?.is_some() {
            return Err(format!("no market: {}", fs::read_to_string(run.join("log"))?).into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if !kind.is_shared() {
        return Ok(fs::read_to_string(run.join(REQUEST))?);
    }
    let mut lines = String::new();
    for ((folder, seat), who) in folders.iter().zip(subjects).zip(shared::roles(&kind, subjects.len())) {
        let request = fs::read_to_string(folder.join(REQUEST))?;
        lines += &format!("{}\n", json!({"seat":seat,"as":who,"request":request}));
    }
    let judge = json!([here, "judge", format!("{case}/{operator}/{subject}")]);
    Ok(lines + &format!("{}\n", json!({"judge":judge})))
}

/// The command of the subject. MCP lines are answered one by one; other words take all of the input at once.
fn ask(channel: &str) -> Result<()> {
    let case: Case = fs::read_to_string("case")?.parse()?;
    let Ok(mut stream) = UnixStream::connect(SOCKET) else {
        let kept = json!({"at":now(),"channel":"void"});
        writeln!(File::options().append(true).open(CALLS)?, "{kept}")?;
        return Err("this run has ended".into());
    };
    writeln!(stream, "{channel}")?;
    let mut answers = BufReader::new(stream.try_clone()?);
    let mut one = |line: &str| -> Result<String> {
        writeln!(stream, "{line}")?;
        let mut answer = String::new();
        if answers.read_line(&mut answer)? == 0 {
            return Err("this run has ended".into());
        }
        Ok(answer)
    };
    let mut input = std::io::stdin().lock();
    if case.hears(channel) {
        let mut text = String::new();
        if !(case.is_shared() && shared::is_bare(channel)) {
            input.read_to_string(&mut text)?;
        }
        let answer = one(&serde_json::to_string(&text)?)?;
        // A refusal is no text but an object.
        println!("{}", serde_json::from_str(&answer).unwrap_or_else(|_| answer.trim().to_string()));
        return Ok(());
    }
    for line in input.lines() {
        let line = line?;
        if !line.trim().is_empty() {
            let answer = one(&line)?;
            // `| head` hangs up when it has enough.
            if write!(std::io::stdout(), "{}", answer.trim_start()).is_err() {
                break;
            }
        }
    }
    Ok(())
}

fn run() -> Result<()> {
    let here = std::env::current_exe()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if here.file_name().is_some_and(|name| name == ASK) {
        let run = here.parent().ok_or("no folder")?;
        // A socket has a short name only from here.
        std::env::set_current_dir(run)?;
        return match args[..] {
            ["keep", run] => keep(run.into()),
            [] => ask(""),
            [channel] => ask(channel),
            _ => Err("ask [WORD]: requests on stdin".into()),
        };
    }
    match args[..] {
        ["new", case, operator, ref subjects @ ..] => print!("{}", new(case, operator, subjects)?),
        ["judge", ref runs @ ..] if !runs.is_empty() => {
            for run in runs {
                judge::judge(&root()?, run)?.iter().for_each(|line| println!("{line}"));
            }
        }
        ["sum", case] => print!("{}", judge::sum(&root()?, case)?),
        ["pack", run] => println!("{}", outside::pack(&root()?, run, "")?),
        ["pack", run, answers] => println!("{}", outside::pack(&root()?, run, answers)?),
        [word @ ("accept" | "accept-reviewed" | "check"), ref files @ ..] if word == "check" || !files.is_empty() => {
            let (lines, refused) = outside::take(files, word)?;
            print!("{lines}");
            if refused > 0 {
                return Err(format!("{refused} refused").into());
            }
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

/// Closes what this process was given besides its input, output and errors. Where pipes aren't closed on exec from the
/// start, as on macOS, an operator that starts two commands at once leaves the pipe of one open in the other: `ask day`
/// would then hold the input of a seat, which can't end its turn, and the day would wait for that seat.
fn let_go() {
    // The folder that is listed has a number too. It is closed when all are collected.
    let given = fs::read_dir("/dev/fd").into_iter().flatten().flatten();
    let given: Vec<i32> = given.filter_map(|file| file.file_name().to_str()?.parse().ok()).collect();
    for number in given.into_iter().filter(|number| *number > 2) {
        // SAFETY: called first in `main`, when nothing here has opened a file yet.
        unsafe { libc::close(number) };
    }
}

fn main() -> ExitCode {
    let_go();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
