use super::super::*;
use super::{SEARCHES, Search};
use lines::dice::Dice;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

// One router (or one session) on a ledger of its own.
struct Desk {
    dir: PathBuf,
    market: Market,
    sessions: Vec<Session>,
    cache: RouterCache,
}

impl Desk {
    fn new(name: &str, slots: usize, ledger: &str) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/watching");
        std::fs::create_dir_all(&root).unwrap();
        let dir = root.join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("market.deals"), ledger).unwrap();
        let mut market = Market::connect(dir.to_str().unwrap());
        // Saving a snapshot tidies its cache folder, drafts of other tests included.
        market.deals = market.deals.with_cache(dir.join("cache"));
        market.needs = market.needs.with_cache(dir.join("cache"));
        let sessions = (0..slots)
            .map(|i| Session { ready: true, slot: (slots > 1).then_some(i as u8), ..Session::default() })
            .collect();
        Self { dir, market, sessions, cache: RouterCache::default() }
    }
    fn ledger(&self) -> String {
        std::fs::read_to_string(self.dir.join("market.deals")).unwrap()
    }
    fn append(&self, text: &str) {
        use std::io::Write as _;
        let path = self.dir.join("market.deals");
        std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
    }
    fn request(&mut self, slot: usize, method: &str, mut params: Value) -> Result<Value, String> {
        params["_meta"]["io.github.kimjooyoon/session"] = slot.into();
        let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let mut reply =
            reply(&mut self.market, Some("m"), false, &mut self.sessions, &mut self.cache, request).unwrap();
        if reply["error"].is_object() {
            return Err(reply["error"].to_string());
        }
        if reply["result"]["isError"] == true {
            return Err(reply["result"]["content"][0]["text"].as_str().unwrap().into());
        }
        Ok(reply["result"].take())
    }
    fn call(&mut self, slot: usize, name: &str, args: Value) -> Result<Value, String> {
        Ok(self.request(slot, "tools/call", json!({"name":name,"arguments":args}))?["structuredContent"].take())
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn proof(source: usize) -> String {
    format!("sha256-{}", deals::hash(format!("x{source}").as_bytes()))
}

fn base(sources: usize) -> String {
    let mut text = String::from("deposit p 1000000000\n");
    for k in 0..sources {
        writeln!(text, "offer src{k} p 10 {}\nprove src{k} m {}", proof(k), market::hex(&format!("x{k}"))).unwrap();
    }
    text
}

fn since(before: [usize; 3], kind: Search) -> usize {
    SEARCHES.get()[kind as usize] - before[kind as usize]
}

fn middle(values: &mut [f64], percent: usize) -> f64 {
    values.sort_by(f64::total_cmp);
    values[(values.len() * percent).div_ceil(100) - 1]
}

mod groups;
mod pages;
mod sparse;
