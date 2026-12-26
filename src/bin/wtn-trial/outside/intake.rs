use super::*;
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;

const ROUTE_BYTES: usize = 1024;

pub(super) fn replace(file: &Path, text: &str) -> Result<()> {
    let tmp = file.with_file_name(format!(".pack-{}", std::process::id()));
    let mut writer = File::options().write(true).create_new(true).mode(0o600).open(&tmp)?;
    if let Err(error) = writer.write_all(text.as_bytes()).and_then(|()| fs::rename(&tmp, file)) {
        let _ = fs::remove_file(tmp);
        return Err(error.into());
    }
    Ok(())
}

pub(super) fn resolved(home: &Path) -> std::io::Result<PathBuf> {
    for ancestor in home.ancestors() {
        match fs::canonicalize(ancestor) {
            Ok(root) => {
                return Ok(if ancestor == home { root } else { root.join(home.strip_prefix(ancestor).unwrap()) });
            }
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::NotFound.into())
}

#[derive(Serialize)]
pub(super) struct Review {
    v: u8,
    pub(super) id: String,
    orders_again: bool,
    budget: Value,
}

impl Review {
    pub(super) fn bind(head: &Head, place: &Path, root: &Path, text: &str) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"wtn.trial.review.1\0");
        for field in [head.run.as_bytes(), place.as_os_str().as_encoded_bytes(), root.as_os_str().as_encoded_bytes()] {
            hash.update((field.len() as u64).to_be_bytes());
            hash.update(field);
        }
        hash.update(text.as_bytes());
        Self { v: 1, id: lines::to_hex(&hash.finalize()), orders_again: head.orders_again, budget: head.budget.clone() }
    }
}

#[derive(Default, Serialize)]
pub(super) struct Meter {
    pub(super) judged: usize,
    pub(super) input_bytes: u64,
    route_bytes: u64,
    stored_bytes: u64,
    runs: usize,
    created: usize,
}

fn bytes(path: &Path, limit: usize, total: &mut u64) -> Result<Vec<u8>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return refused("not_packed", "no file");
    }
    let Ok(file) = options.open(path) else { return refused("not_packed", "no text") };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return refused("not_packed", "no file");
    }
    if meta.len() > MOST_BYTES as u64 {
        return refused("not_packed", "more than 8 MiB");
    }
    let mut data = Vec::with_capacity(limit.min(meta.len() as usize + 1));
    let result = file.take(limit as u64).read_to_end(&mut data);
    *total += data.len() as u64;
    if result.is_err() {
        return refused("not_packed", "no text");
    }
    Ok(data)
}

pub(super) fn read(path: &Path, total: &mut u64) -> Result<String> {
    let data = bytes(path, MOST_BYTES + 1, total)?;
    if data.len() > MOST_BYTES {
        return refused("not_packed", "more than 8 MiB");
    }
    match String::from_utf8(data) {
        Ok(text) => Ok(text),
        Err(_) => refused("not_packed", "no text"),
    }
}

fn route(path: &Path, meter: &mut Meter) -> Option<String> {
    let prefix = bytes(path, ROUTE_BYTES, &mut meter.route_bytes).ok()?;
    let end = prefix.iter().position(|&b| b == b'\n')?;
    let head: Head = serde_json::from_slice(&prefix[..end]).ok()?;
    seats_of(&head.run).ok()?;
    Some(head.run)
}

enum Stored {
    Read(String),
    Unknown,
}

impl Stored {
    fn at(path: &Path, meter: &mut Meter) -> Option<Self> {
        for part in [path.parent()?, path] {
            match fs::symlink_metadata(part) {
                Err(e) if e.kind() == ErrorKind::NotFound => return None,
                Ok(m) if (part == path && m.is_file()) || (part != path && m.is_dir()) => (),
                _ => return Some(Self::Unknown),
            }
        }
        Some(read(path, &mut meter.stored_bytes).map_or(Self::Unknown, Self::Read))
    }

    fn compare(&self, text: &str) -> Value {
        match self {
            Self::Read(old) if old == text => collision("stored", "same", "stop"),
            Self::Read(_) => collision("stored", "different", "review"),
            Self::Unknown => collision("stored", "unknown", "hold"),
        }
    }
}

fn collision(source: &str, bytes: &str, next: &str) -> Value {
    json!({"refused":"name_taken","because":"one destination per run","next":next,
           "collision":{"v":1,"source":source,"bytes":bytes}})
}

fn publish(place: &Path, text: &str, meter: &mut Meter) -> Result<Option<Stored>> {
    let folder = place.parent().ok_or("no folder")?;
    fs::create_dir_all(folder)?;
    if !fs::symlink_metadata(folder)?.is_dir() {
        return Ok(Some(Stored::Unknown));
    }
    let directory = File::open(folder)?;
    directory.lock()?;
    let tmp = folder.join(format!(".intake-{}", std::process::id()));
    let mut file = File::options().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let linked = file.write_all(text.as_bytes()).and_then(|()| fs::hard_link(&tmp, place));
    fs::remove_file(tmp)?;
    match linked {
        Ok(()) => {
            meter.created += 1;
            Ok(None)
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(Some(Stored::at(place, meter).unwrap_or(Stored::Unknown))),
        Err(e) => Err(e.into()),
    }
}

fn accepted(handed: Handed, place: &Path, keep: bool, review: Review) -> Value {
    let mut row = json!({"accepted":handed.head.run,"verdicts":handed.verdicts,"review":review});
    if keep {
        row["kept"] = json!(place);
    }
    row
}

struct Batch<'a> {
    shelf: &'a Shelf,
    files: &'a [PathBuf],
    reviews: Option<&'a [&'a str]>,
    root: PathBuf,
    keep: bool,
    rows: Vec<Value>,
    meter: Meter,
}

impl Batch<'_> {
    fn group(&mut self, route: Option<&str>, ids: &mut [usize]) -> Result<()> {
        ids.sort_unstable_by_key(|&i| (&self.files[i], i));
        let mut first = None;
        let mut distinct = false;
        let mut changed = false;
        let mut incoming = Vec::new();
        let mut stored = None;
        let mut valid = false;
        for &i in ids.iter() {
            let path = &self.files[i];
            let (handed, text) = match self.shelf.judge(path, &mut self.meter) {
                Ok(pair) => pair,
                Err(error) => {
                    self.rows[i] = error.downcast::<Refused>()?.told();
                    changed |= self.reviews.is_some();
                    continue;
                }
            };
            if route.is_some_and(|name| name != handed.head.run) {
                self.rows[i] = Refused { code: "not_packed", because: "run changed during check".into() }.told();
                changed |= self.reviews.is_some();
                continue;
            }
            valid = true;
            let place = self.shelf.place(&handed.head.run);
            let review = Review::bind(&handed.head, &place, &self.root, &text);
            if self.reviews.is_some_and(|ids| ids[i] != review.id) {
                changed = true;
                self.rows[i] = changed_review();
                continue;
            }
            if path == &place && self.reviews.is_none() {
                self.rows[i] = accepted(handed, &place, self.keep, review);
                continue;
            }
            if let Some(old) = stored.get_or_insert_with(|| Stored::at(&place, &mut self.meter)) {
                self.rows[i] = old.compare(&text);
                continue;
            }
            incoming.push(i);
            if let Some((_, _, prior, _)) = &first {
                distinct |= prior != &text;
            } else {
                first = Some((handed, place, text, review));
            }
        }
        self.meter.runs += usize::from(valid);
        let Some((handed, place, text, review)) = first else { return Ok(()) };
        if changed {
            for i in incoming {
                self.rows[i] = changed_review();
            }
        } else if distinct {
            for i in incoming {
                self.rows[i] = collision("batch", "different", "review");
            }
        } else if self.keep
            && let Some(old) = publish(&place, &text, &mut self.meter)?
        {
            for i in incoming {
                self.rows[i] = old.compare(&text);
            }
        } else {
            self.rows[incoming[0]] = accepted(handed, &place, self.keep, review);
            for &i in &incoming[1..] {
                self.rows[i] = collision("batch", "same", "deduplicate");
            }
        }
        Ok(())
    }
}

fn changed_review() -> Value {
    Refused { code: "review_changed", because: "review no longer matches run, destination or bytes".into() }.told()
}

pub(super) fn reviewed(shelf: Shelf, args: &[&str]) -> Result<(String, usize)> {
    let (pairs, rest) = args.as_chunks::<2>();
    if pairs.is_empty() || !rest.is_empty() {
        return refused("review_changed", "expected ID FILE pairs");
    }
    let mut files = Vec::with_capacity(pairs.len());
    let mut ids = Vec::with_capacity(pairs.len());
    for &[id, file] in pairs {
        if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
            return refused("review_changed", "invalid review id");
        }
        ids.push(id);
        files.push(file);
    }
    batch(shelf, &files, true, Some(&ids))
}

pub(super) fn batch(mut shelf: Shelf, files: &[&str], keep: bool, reviews: Option<&[&str]>) -> Result<(String, usize)> {
    let named = match files {
        [] => std::mem::take(&mut shelf.files),
        _ => files.iter().map(std::path::absolute).collect::<std::io::Result<_>>()?,
    };
    let root = resolved(&shelf.home)?;
    let mut batch = Batch {
        shelf: &shelf,
        files: &named,
        reviews,
        root,
        keep,
        rows: vec![Value::Null; named.len()],
        meter: Meter::default(),
    };
    if files.len() <= 1 {
        for i in 0..named.len() {
            batch.group(None, &mut [i])?;
        }
    } else {
        let mut index = BTreeMap::<String, Vec<usize>>::new();
        for (i, file) in named.iter().enumerate() {
            index.entry(route(file, &mut batch.meter).unwrap_or_default()).or_default().push(i);
        }
        for (run, mut ids) in index {
            batch.group(Some(&run), &mut ids)?;
        }
    }
    let (mut lines, mut no) = (String::new(), 0);
    for (file, mut row) in named.iter().zip(batch.rows) {
        row["file"] = file.strip_prefix(&shelf.home).unwrap_or(file).display().to_string().into();
        no += usize::from(row["refused"].is_string());
        lines += &format!("{row}\n");
    }
    let mut summary = json!({"files":named.len(),"refused":no});
    if std::env::var_os("WTN_INTAKE").is_some_and(|v| v == "1") {
        summary["intake"] = json!(batch.meter);
        summary["intake"]["v"] = 1.into();
    }
    Ok((lines + &format!("{summary}\n"), no))
}
