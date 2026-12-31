//! What this node has checked. The finalized lines, the snapshots of `lines::Store` and the steps for readers stay in
//! NODE/work, each named by its SHA-256 in `checked` together with the bytes of all blocks that they come from. What
//! doesn't fit is made anew from the blocks.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufWriter, ErrorKind, Read, Seek, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::{Path, PathBuf};

use deals::{Code, Holder, Ledger, Purse, Refusal, Step};
use lines::{Document, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::light::{refused, shown};
use crate::{Block, Chain, Error, FILES, Result, State, bounded, digest};

const CHECKER: &str = "wtn-checked-1";
/// All that says what a block has to be. After a change of any of it, each block is checked again.
pub const RULES: [&str; 6] = [
    include_str!("../wtn-chain.rs"),
    include_str!("rounds.rs"),
    include_str!("work.rs"),
    include_str!("../../../Cargo.lock"),
    Ledger::SOURCE,
    needs::Document::SOURCE,
];
/// Steps for readers that are kept: of how many blocks, and how many bytes. Older ones are made again when asked for.
const SHOWN: (usize, u64) = (64, 64 << 20);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checked {
    /// Of the rules and of the bytes of the genesis.
    start: String,
    pub height: u64,
    pub head: String,
    /// Of the bytes of each block up to here.
    blocks: String,
    files: BTreeMap<String, String>,
}

/// How the name of a folder starts that is of one process.
pub const OWN: &str = ".replay-";

pub fn block_bytes(node: &Path, height: u64) -> Result<Vec<u8>> {
    let file = File::open(node.join(format!("{height}.block"))).map_err(|why| match why.kind() {
        ErrorKind::NotFound => "missing_data".into(),
        _ => Error::from(why),
    });
    bounded(file?)
}

/// Takes away what is at this place of this node, and never what a link leads to.
pub fn remove(path: &Path) -> Result<()> {
    let gone = match fs::symlink_metadata(path) {
        Ok(about) if about.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(why) => Err(why),
    };
    match gone {
        Err(why) if why.kind() != ErrorKind::NotFound => Err(why.into()),
        _ => Ok(()),
    }
}

/// Whether nobody else has these files, by a link to them or to the folder: what is written there is seen there.
fn is_own(folder: &Path, depth: usize) -> bool {
    let is_entry = |entry: std::io::Result<fs::DirEntry>| {
        let Ok((path, about)) = entry.and_then(|entry| Ok((entry.path(), entry.metadata()?))) else { return false };
        match path.ends_with("cache") {
            true => depth > 0 && is_own(&path, depth - 1),
            false => about.is_file() && about.nlink() == 1,
        }
    };
    fs::symlink_metadata(folder).is_ok_and(|about| about.is_dir())
        && fs::read_dir(folder).is_ok_and(|mut entries| entries.all(is_entry))
}

fn link(blocks: &str, block: &[u8]) -> String {
    deals::hash(format!("{blocks}{}", deals::hash(block)).as_bytes())
}

impl Checked {
    /// What was checked of exactly the blocks that are here, or nothing.
    pub fn read(node: &Path, chain: &Chain, genesis: &[u8]) -> Result<Self> {
        let start = digest(CHECKER, (RULES, deals::hash(genesis)))?;
        let none = Self {
            height: 0,
            head: chain.id.clone(),
            blocks: start.clone(),
            files: BTreeMap::new(),
            start: start.clone(),
        };
        let folder = node.join("work");
        let kept = if is_own(&folder, 1) { fs::read(folder.join("checked")).unwrap_or_default() } else { vec![] };
        let Ok((sum, kept)) = serde_json::from_slice::<(String, Self)>(&kept) else { return Ok(none) };
        if kept.start != start || sum != digest(CHECKER, &kept)? {
            return Ok(none);
        }
        let mut blocks = start;
        for height in 1..=kept.height {
            blocks = link(&blocks, &block_bytes(node, height)?);
        }
        Ok(if blocks == kept.blocks { kept } else { none })
    }
}

fn hashed(path: &Path) -> Result<(u64, Sha256)> {
    hashed_file(&mut File::open(path)?)
}

fn hashed_file(file: &mut File) -> Result<(u64, Sha256)> {
    let (mut hash, mut length) = (Sha256::new(), 0);
    let mut part = vec![0; 1 << 18];
    loop {
        match file.read(&mut part)? {
            0 => return Ok((length, hash)),
            n => (hash, length) = (hash.chain_update(&part[..n]), length + n as u64),
        }
    }
}

fn hex(hash: &Sha256) -> String {
    lines::to_hex(&hash.clone().finalize())
}

fn steps_of(height: u64) -> String {
    format!("{height:020}.steps")
}

fn move_cache<D: Document>(store: &mut Store<D>, to: PathBuf) {
    *store = std::mem::replace(store, Store::with_keys("", PathBuf::new())).with_cache(to);
}

/// The market after the finalized blocks, in a folder of this process that goes with it. There the lines are links into
/// NODE/work, until lines come that nobody has finalized.
pub struct Work<'a> {
    node: &'a Path,
    chain: &'a Chain,
    dir: PathBuf,
    is_kept: bool,
    needs: Store<needs::Document>,
    ledger: Store<Ledger>,
    texts: [(u64, Sha256); 2],
    holder: Option<Holder>,
    checked: Checked,
}

impl Drop for Work<'_> {
    fn drop(&mut self) {
        if !self.dir.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

impl<'a> Work<'a> {
    /// The market before the first block, beside that of this node.
    pub fn beside(node: &'a Path, chain: &'a Chain) -> Result<Self> {
        Self::new(node, chain, "-again")
    }

    fn new(node: &'a Path, chain: &'a Chain, end: &str) -> Result<Self> {
        let dir = node.join(format!("{OWN}{}{end}", std::process::id()));
        remove(&dir)?;
        let file = |i: usize| dir.join(FILES[i]).to_str().map(String::from).ok_or("bad_path");
        let needs = Store::with_keys(&file(0)?, dir.clone()).without_signing();
        let ledger = Store::with_keys(&file(1)?, dir.clone()).without_signing();
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let checked = Checked {
            start: String::new(),
            height: 0,
            head: chain.id.clone(),
            blocks: String::new(),
            files: BTreeMap::new(),
        };
        let work =
            Self { node, chain, dir, is_kept: false, needs, ledger, texts: Default::default(), holder: None, checked };
        FILES.iter().try_for_each(|name| File::create(work.dir.join(name)).map(|_| ()))?;
        Ok(work)
    }

    /// The market after all blocks. What was checked before isn't replayed.
    pub fn open(node: &'a Path, chain: &'a Chain, checked: Checked, count: u64) -> Result<Self> {
        let mut work = Self::new(node, chain, "")?;
        let folder = node.join("work");
        for name in FILES {
            fs::remove_file(work.dir.join(name))?;
            symlink(Path::new("../work").join(name), work.dir.join(name))?;
        }
        move_cache(&mut work.needs, folder.join("cache"));
        move_cache(&mut work.ledger, folder.join("cache"));
        (work.is_kept, work.checked) = (true, checked);
        if work.checked.height == 0 || !work.fits()? {
            work.clear()?;
        }
        let (before, height) = (work.snapshots()?, work.checked.height);
        while work.checked.height < count {
            work.take(work.checked.height + 1)?;
        }
        if count > 0 {
            work.judge()?;
            if (before, height) != (work.snapshots()?, count) {
                work.keep()?;
            }
        }
        Ok(work)
    }

    /// The next block of this node.
    pub fn take(&mut self, height: u64) -> Result<Block> {
        let bytes = block_bytes(self.node, height)?;
        let block: Block = Block::read(self.chain, &bytes)?;
        let id = block.check(self.chain, height, &self.checked.head, true)?;
        self.extend(&block, id, &bytes)?;
        Ok(block)
    }

    pub fn height(&self) -> u64 {
        self.checked.height
    }

    pub fn head(&self) -> &str {
        &self.checked.head
    }

    pub fn text(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Whether the files are those that were checked. A snapshot that isn't goes, and the store reads the lines.
    fn fits(&mut self) -> Result<bool> {
        let (folder, files) = (self.node.join("work"), &self.checked.files);
        fs::DirBuilder::new().mode(0o700).recursive(true).create(folder.join("cache"))?;
        let is_same = |name: &str, hash: &Sha256| files.get(name).is_some_and(|kept| *kept == hex(hash));
        for (text, name) in self.texts.iter_mut().zip(FILES) {
            let Ok(read) = hashed(&folder.join(name)) else { return Ok(false) };
            *text = read;
            if !is_same(name, &text.1) {
                return Ok(false);
            }
        }
        if !hashed(&folder.join("first")).is_ok_and(|(_, hash)| is_same("first", &hash)) {
            return Ok(false);
        }
        for file in fs::read_dir(folder.join("cache"))? {
            let path = file?.path();
            let name = format!("cache/{}", path.file_name().unwrap_or_default().display());
            if !hashed(&path).is_ok_and(|(_, hash)| is_same(&name, &hash)) {
                fs::remove_file(path)?;
            }
        }
        Ok(true)
    }

    fn clear(&mut self) -> Result<()> {
        let folder = self.node.join("work");
        remove(&folder)?;
        mark!();
        fs::DirBuilder::new().mode(0o700).recursive(true).create(folder.join("cache"))?;
        FILES.iter().try_for_each(|name| File::create(folder.join(name)).map(|_| ()))?;
        self.texts = Default::default();
        self.checked.files.clear();
        let start = self.checked.start.clone();
        (self.checked.height, self.checked.head, self.checked.blocks) = (0, self.chain.id.clone(), start);
        Ok(())
    }

    fn snapshots(&self) -> Result<Vec<(String, [i64; 4])>> {
        let mut all = Vec::new();
        for file in fs::read_dir(self.node.join("work/cache"))? {
            let file = file?;
            if file.path().extension().is_some_and(|end| end == "lines") {
                let about = file.metadata()?;
                let stamp = [about.len() as i64, about.ino() as i64, about.mtime(), about.mtime_nsec()];
                all.push((format!("cache/{}", file.file_name().display()), stamp));
            }
        }
        all.sort();
        Ok(all)
    }

    /// Says of which bytes this is the work. Until it is there, what was there before doesn't fit any more.
    pub fn keep(&mut self) -> Result<()> {
        let folder = self.node.join("work");
        let files = &mut self.checked.files;
        files.retain(|name, _| !name.starts_with("cache/"));
        for (name, text) in FILES.iter().zip(&self.texts) {
            files.insert(name.to_string(), hex(&text.1));
        }
        for (name, _) in self.snapshots()? {
            let hash = hex(&hashed(&folder.join(&name))?.1);
            self.checked.files.insert(name, hash);
        }
        let record = serde_json::to_vec(&(digest(CHECKER, &self.checked)?, &self.checked))?;
        mark!();
        fs::write(folder.join("checked.new"), record)?;
        mark!();
        fs::rename(folder.join("checked.new"), folder.join("checked"))?;
        mark!();
        Ok(())
    }

    pub fn append(&mut self, block: &Block) -> Result<()> {
        for ((name, events), text) in FILES.iter().zip(&block.events).zip(&mut self.texts) {
            mark!();
            File::options().append(true).open(self.dir.join(name))?.write_all(events.as_bytes())?;
            text.0 += events.len() as u64;
            text.1.update(events);
        }
        mark!();
        Ok(())
    }

    /// Lines that aren't finalized come next: they go into a copy, and nothing of them into NODE/work.
    pub fn detach(&mut self) -> Result<()> {
        for name in FILES {
            let copy = self.dir.join("copy");
            fs::copy(self.dir.join(name), &copy)?;
            fs::rename(copy, self.dir.join(name))?;
        }
        self.is_kept = false;
        move_cache(&mut self.needs, self.dir.join("cache"));
        move_cache(&mut self.ledger, self.dir.join("cache"));
        Ok(())
    }

    /// Takes in a block whose form and votes were checked. With a state it has to lead to that very state.
    pub fn extend(&mut self, block: &Block, id: String, bytes: &[u8]) -> Result<()> {
        let height = self.checked.height + 1;
        if let Some(state) = &block.state {
            let mut holder = self.holder.take().map_or_else(|| self.whole(), Ok)?;
            self.append(block)?;
            let steps = self.show(&mut holder, &block.events[1])?;
            let is_shown = steps.is_ok() && self.state(&holder)? == *state;
            if !is_shown {
                // Only the whole ledger can judge this block.
                fs::remove_file(self.dir.join("steps"))?;
                holder = self.whole().map_err(|why| match steps {
                    Err(refusal) if matches!(refusal.code, Code::Rule | Code::Signature) => refused(&refusal),
                    _ => why,
                })?;
                if self.state(&holder)? != *state {
                    return Err("other_state".into());
                }
            }
            if self.is_kept {
                self.keep_steps(height, is_shown)?;
            }
            self.holder = Some(holder);
        } else {
            self.append(block)?;
        }
        if height == 1 && self.is_kept {
            let ledger = self.ledger.read().map_err(|why| rule(self.chain, why))?;
            let people = ledger.places().filter_map(|(place, purse)| match place {
                deals::Place::Person(name) => Some((name, purse)),
                _ => None,
            });
            let first = serde_json::to_vec(&people.collect::<BTreeMap<_, _>>())?;
            fs::write(self.node.join("work/first"), &first)?;
            self.checked.files.insert("first".into(), deals::hash(&first));
        }
        self.checked.blocks = link(&self.checked.blocks, bytes);
        (self.checked.height, self.checked.head) = (height, id);
        Ok(())
    }

    /// Writes down each step with its witness, for who has only the state before.
    fn show(&self, holder: &mut Holder, events: &str) -> Result<std::result::Result<(), Refusal>> {
        let mut out = BufWriter::new(File::create(self.dir.join("steps"))?);
        for line in events.split_inclusive('\n') {
            let mut next = Some(Step::Line(line.trim_end_matches('\n').into()));
            while let Some(step) = next {
                match holder.step(&step) {
                    Ok(witness) => serde_json::to_writer(&mut out, &shown(&step, &witness))?,
                    Err(refusal) => return Ok(Err(refusal)),
                }
                out.write_all(b"\n")?;
                next = holder.pending();
            }
        }
        Ok(Ok(out.flush()?))
    }

    fn keep_steps(&mut self, height: u64, is_shown: bool) -> Result<()> {
        let folder = self.node.join("work");
        if is_shown {
            let name = steps_of(height);
            self.checked.files.insert(name.clone(), hex(&hashed(&self.dir.join("steps"))?.1));
            fs::rename(self.dir.join("steps"), folder.join(name))?;
        }
        let (mut count, mut bytes) = (0, 0);
        for height in (1..=height).rev().take(SHOWN.0 + 1) {
            let name = steps_of(height);
            count += 1;
            bytes += fs::metadata(folder.join(&name)).map_or(0, |about| about.len());
            if count > SHOWN.0 || bytes > SHOWN.1 && count > 1 {
                self.checked.files.remove(&name);
                let _ = fs::remove_file(folder.join(name));
            }
        }
        Ok(())
    }

    /// The steps of a block that were kept, if they are those that were written.
    pub fn steps(&self, height: u64) -> Option<File> {
        let name = steps_of(height);
        let mut steps = File::open(self.node.join("work").join(&name)).ok()?;
        let is_same = *self.checked.files.get(&name)? == hex(&hashed_file(&mut steps).ok()?.1);
        (is_same && steps.rewind().is_ok()).then_some(steps)
    }

    /// The steps of the last block, before another one comes. None if only the whole ledger can judge it.
    pub fn last_steps(&self) -> Option<PathBuf> {
        Some(self.dir.join("steps")).filter(|path| path.exists())
    }

    /// What people had after the first block.
    pub fn first(&self) -> Result<HashMap<lines::Name, Purse>> {
        Ok(serde_json::from_slice(&fs::read(self.node.join("work/first"))?)?)
    }

    /// From the ledger that was read as a whole: this is what counts.
    pub fn whole(&mut self) -> Result<Holder> {
        let text = fs::read_to_string(self.dir.join(FILES[1]))?;
        let ledger = self.ledger.read().map_err(|why| rule(self.chain, why))?;
        Holder::of(ledger, &text).map_err(|refusal| refused(&refusal))
    }

    pub fn state(&self, holder: &Holder) -> Result<State> {
        if !holder.checkpoint().is_finished() {
            return Err("unfinished".into());
        }
        let needs = (self.texts[0].0, hex(&self.texts[0].1));
        Ok(State { genesis: self.chain.id.clone(), needs, deals: holder.checkpoint().hash() })
    }

    pub fn needs_text(&self) -> &Sha256 {
        &self.texts[0].1
    }

    /// Both languages read all lines, and nothing was issued that the genesis doesn't allow.
    pub fn judge(&mut self) -> Result<&Ledger> {
        self.needs.read().map_err(|why| rule(self.chain, why))?;
        self.ledger()
    }

    pub fn ledger(&mut self) -> Result<&Ledger> {
        let ledger = self.ledger.read().map_err(|why| rule(self.chain, why))?;
        if self.chain.genesis.fixed.as_ref().is_some_and(|fixed| fixed.issued != ledger.issued) {
            return Err("additional_issuance".into());
        }
        Ok(ledger)
    }

    /// Only the ledger, in memory: the rest, and this folder, are given back.
    pub fn release(&mut self) -> Result<&Ledger> {
        self.needs.reopen();
        let ledger = self.ledger.read()?;
        fs::remove_dir_all(&self.dir)?;
        self.dir.clear();
        Ok(ledger)
    }
}

fn rule(chain: &Chain, why: String) -> Box<dyn std::error::Error> {
    match chain.genesis.state {
        Some(_) => lines::json!({"error":"broken_rule","because":why}).to_string().into(),
        None => why.into(),
    }
}
