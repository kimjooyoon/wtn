use super::Market;
use std::fs::{File, Metadata, metadata};
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, OnceLock};

const MISSING: &str = "market_missing";
const MISMATCH: &str = "market_mismatch";
type Id = (u64, u64);

pub(crate) struct Pair {
    pub(crate) trusted: [File; 2],
    ids: [Id; 2],
    paths: Vec<[String; 2]>,
    failure: OnceLock<&'static str>,
}

fn identity(meta: std::io::Result<Metadata>) -> Result<Id, &'static str> {
    let info = meta.map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { MISSING } else { MISMATCH })?;
    if !info.is_file() {
        return Err(MISMATCH);
    }
    Ok((info.dev(), info.ino()))
}

fn inherited(fd: &str) -> Result<File, &'static str> {
    let n = fd.parse::<i32>().ok().filter(|n| *n >= 3).ok_or(MISMATCH)?;
    File::open(format!("/dev/fd/{n}")).map_err(|_| MISSING)
}

impl Pair {
    pub(crate) fn connect(folder: &str, peer: Option<&str>, needs: &str, deals: &str) -> Result<Market, &'static str> {
        let pair = Self::open(folder, peer, needs, deals)?;
        let mut m = Market::connect(folder);
        m.needs = m.needs.with_file_guard(pair.guard(0));
        m.deals = m.deals.with_file_guard(pair.guard(1));
        m.latest = Some(lines::Store::new(m.named.file()).with_file_guard(pair.guard(1)));
        m.named.pin = Some(pair);
        Ok(m)
    }

    fn open(folder: &str, peer: Option<&str>, needs: &str, deals: &str) -> Result<Arc<Self>, &'static str> {
        let trusted = [inherited(needs)?, inherited(deals)?];
        Self::from_files(folder, peer, trusted)
    }
    pub(crate) fn observe(deals: &str) -> Result<Arc<Self>, &'static str> {
        let folder = deals.strip_suffix("/market.deals").ok_or(MISMATCH)?;
        let needs = File::open(format!("{folder}/market.needs")).map_err(|_| MISSING)?;
        let deals = File::open(deals).map_err(|_| MISSING)?;
        Self::from_files(folder, None, [needs, deals])
    }
    fn from_files(folder: &str, peer: Option<&str>, trusted: [File; 2]) -> Result<Arc<Self>, &'static str> {
        let ids = [identity(trusted[0].metadata())?, identity(trusted[1].metadata())?];
        if ids[0] == ids[1] {
            return Err(MISMATCH);
        }
        let paths = std::iter::once(folder)
            .chain(peer)
            .map(|root| ["needs", "deals"].map(|kind| format!("{root}/market.{kind}")))
            .collect();
        let pin = Arc::new(Self { trusted, ids, paths, failure: OnceLock::new() });
        pin.current()?;
        Ok(pin)
    }

    fn guard(self: &Arc<Self>, side: usize) -> impl Fn(&File) -> Result<(), String> + Send + Sync + 'static {
        let pair = Arc::clone(self);
        move |file| pair.check(side, file)
    }

    pub(super) fn check(&self, side: usize, file: &File) -> Result<(), String> {
        if identity(file.metadata()) != Ok(self.ids[side]) {
            self.failure.get_or_init(|| MISMATCH);
        }
        self.current().map_err(String::from)
    }

    pub(crate) fn current(&self) -> Result<(), &'static str> {
        if let Some(&reason) = self.failure.get() {
            return Err(reason);
        }
        for paths in &self.paths {
            for (path, id) in paths.iter().zip(self.ids) {
                let actual = identity(metadata(path));
                if actual != Ok(id) {
                    return Err(*self.failure.get_or_init(|| actual.err().unwrap_or(MISMATCH)));
                }
            }
        }
        Ok(())
    }
}
