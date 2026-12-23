// A market of its own for one agent under trial, which reaches it by one command that keeps every call.
// `new` starts a keeper that holds the servers, so that sessions, watches and tickets outlive the command `ask`.
mod cases;
mod judge;
#[allow(dead_code)]
#[path = "../../../tests/contributions/sdk.rs"]
mod sdk;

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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "wtn-trial new CASE mock|agent|outside MODEL-N: prints the request for a new subject
wtn-trial judge CASE/OPERATOR/SUBJECT..: ends each run and prints one line for it
wtn-trial sum CASE: what was judged, by operator and model
cases: resale reorder format-0 format-1 format-3 format-unrelated settle-free settle-ruled
WTN_TRIALS=FOLDER: where the runs are";
const OPERATORS: [&str; 3] = ["mock", "agent", "outside"];
const ASK: &str = "ask";
const SOCKET: &str = "socket";
const CALLS: &str = "calls";
const REQUEST: &str = "request";
const VERDICT: &str = "verdict";
const LEDGER: &str = "market/market.deals";
const SLOT: &str = "io.github.kimjooyoon/session";
const IDLE: u64 = 2 * 60 * 60 * 1000;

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
        let mut server = Self { child, input, output, is_shared };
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
        Ok(answer.trim_end().to_string())
    }

    fn call(&mut self, tool: &str, args: Value) -> Result<Value> {
        let said = self.ask(&request(tool, &args))?;
        if is_error(&said) {
            return Err(format!("{tool}: {said}").into());
        }
        Ok(serde_json::from_str::<Value>(&said)?["result"]["structuredContent"].take())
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

/// What a run has besides its files: the servers that its subject talks to, by the word after `ask`.
struct Keeper {
    case: Case,
    run: PathBuf,
    servers: BTreeMap<String, Server>,
    /// How many releases of the SDK had a green CI.
    stage: usize,
    /// The ledger as the last call left it.
    ledger: String,
    calls: File,
    turn: usize,
}

impl Keeper {
    fn ledger(&self) -> Result<String> {
        Ok(fs::read_to_string(self.run.join(LEDGER))?)
    }

    fn append(&self, lines: &str) -> Result<()> {
        Ok(File::options().append(true).open(self.run.join(LEDGER))?.write_all(lines.as_bytes())?)
    }

    fn server(&mut self, channel: &str) -> Result<&mut Server> {
        if !self.servers.contains_key(channel) {
            let options = self.case.options(channel).ok_or_else(|| format!("no `{ASK} {channel}` here"))?;
            self.servers.insert(channel.into(), Server::open(&self.run, &options)?);
        }
        Ok(self.servers.get_mut(channel).ok_or("no server")?)
    }

    fn answer(&mut self, channel: &str, asked: &str) -> Result<String> {
        if let Some(said) = self.case.clone().hear(self, channel, asked)? {
            return Ok(serde_json::to_string(&said)?);
        }
        let answer = self.server(channel)?.ask(asked);
        if answer.is_err() {
            self.servers.remove(channel);
        }
        self.case.shown(answer?)
    }

    /// One request with its answer, what it wrote, and then what the others in the market do about it.
    fn exchange(&mut self, channel: &str, asked: &str) -> Result<String> {
        let is_tampered = self.ledger()? != self.ledger;
        let from = self.ledger.len();
        let is_silent = serde_json::from_str::<Value>(asked).is_ok_and(|line| line.is_object() && line["id"].is_null());
        let answer = if is_silent {
            String::new()
        } else {
            self.answer(channel, asked).unwrap_or_else(|error| {
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":error.to_string()}}).to_string()
            })
        };
        let after = self.ledger()?;
        let wrote = after.strip_prefix(self.ledger.as_str()).unwrap_or_default().to_string();
        if !wrote.is_empty() {
            self.case.clone().step(self)?;
        }
        self.ledger = self.ledger()?;
        let mut kept = json!({"at":now(),"turn":self.turn,"channel":channel,"asked":asked,"answer":answer,
            "from":from,"wrote":wrote,"ledger":deals::hash(self.ledger.as_bytes())});
        if is_tampered {
            kept["tampered"] = true.into();
        }
        writeln!(self.calls, "{kept}")?;
        Ok(answer)
    }

    /// Whether to go on: only the judge ends a run.
    fn talk(&mut self, stream: UnixStream, last: &AtomicU64) -> Result<bool> {
        let mut to = stream.try_clone()?;
        let mut lines = BufReader::new(stream).lines();
        let Some(channel) = lines.next().transpose()? else { return Ok(true) };
        if channel == "end" {
            writeln!(to)?;
            return Ok(false);
        }
        self.turn += 1;
        for line in lines {
            last.store(now(), Ordering::Relaxed);
            let answer = self.exchange(&channel, &line?)?;
            writeln!(to, "{answer}")?;
        }
        Ok(true)
    }
}

fn keep(run: PathBuf) -> Result<()> {
    let case = fs::read_to_string(run.join("case"))?.parse()?;
    let calls = File::options().create(true).append(true).open(run.join(CALLS))?;
    let mut keeper = Keeper { case, run, servers: BTreeMap::new(), stage: 0, ledger: String::new(), calls, turn: 0 };
    let text = keeper.case.clone().prepare(&mut keeper)?;
    keeper.ledger = keeper.ledger()?;
    let start = json!({"at":now(),"channel":"start","ledger":deals::hash(keeper.ledger.as_bytes())});
    writeln!(keeper.calls, "{start}")?;
    fs::write(keeper.run.join(REQUEST), text)?;
    let listener = UnixListener::bind(SOCKET)?;
    let last = std::sync::Arc::new(AtomicU64::new(now()));
    let seen = last.clone();
    std::thread::spawn(move || {
        while now() - seen.load(Ordering::Relaxed) < IDLE {
            std::thread::sleep(Duration::from_secs(20));
        }
        // The servers end with their input.
        std::process::exit(0);
    });
    for stream in listener.incoming() {
        // A subject that hangs up in between ends its turn and nothing else.
        if matches!(keeper.talk(stream?, &last), Ok(false)) {
            break;
        }
    }
    Ok(fs::remove_file(SOCKET)?)
}

fn new(case: &str, operator: &str, subject: &str) -> Result<String> {
    case.parse::<Case>()?;
    let is_name = |name: &str| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !OPERATORS.contains(&operator) || !is_name(subject) {
        return Err(USAGE.into());
    }
    let run = root()?.join(case).join(operator).join(subject);
    if run.exists() {
        return Err(format!("{case}/{operator}/{subject} is there already: name another subject").into());
    }
    let here = std::env::current_exe()?;
    let server = here.with_file_name("wtn");
    if !server.is_file() {
        return Err("no wtn beside this program: cargo build --locked --bins".into());
    }
    fs::create_dir_all(run.join("market"))?;
    fs::copy(server, run.join("wtn"))?;
    fs::copy(here, run.join(ASK))?;
    fs::write(run.join("case"), case)?;
    let log = File::create(run.join("log"))?;
    let mut keeper = Command::new(run.join(ASK))
        .arg("keep")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .process_group(0)
        .spawn()?;
    while !run.join(SOCKET).exists() {
        if keeper.try_wait()?.is_some() {
            return Err(format!("no market: {}", fs::read_to_string(run.join("log"))?).into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(fs::read_to_string(run.join(REQUEST))?)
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
        input.read_to_string(&mut text)?;
        println!("{}", serde_json::from_str::<String>(&one(&serde_json::to_string(&text)?)?)?);
        return Ok(());
    }
    for line in input.lines() {
        let line = line?;
        if !line.trim().is_empty() {
            let answer = one(&line)?;
            print!("{}", answer.trim_start());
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
            ["keep"] => keep(run.into()),
            [] => ask(""),
            [channel] => ask(channel),
            _ => Err("ask [WORD]: requests on stdin".into()),
        };
    }
    match args[..] {
        ["new", case, operator, subject] => print!("{}", new(case, operator, subject)?),
        ["judge", ref runs @ ..] if !runs.is_empty() => {
            for run in runs {
                println!("{}", judge::judge(&root()?, run)?);
            }
        }
        ["sum", case] => print!("{}", judge::sum(&root()?, case)?),
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
