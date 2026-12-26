//! Whom a payer lets read what it bought: the maker that it named in an order of a product that takes the thing.
//! `next` resolves the parts of an order in the same way, so it names no part that the server then refuses.
use super::*;
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Error, Result as Io, Seek, SeekFrom};
use std::os::unix::fs::{FileExt, MetadataExt};

/// Bytes before the place that was read to, to notice that the ledger isn't the one from before.
const TAIL: u64 = 256;
/// More than the longest `offer` line.
const LINE: usize = 4096;

/// Which makers the payers named when they placed their orders of a need. The state of the ledger forgets it: who takes
/// an open order or reserves one in a fund stands there like a named maker. Each line of the ledger is read for this
/// once per process, and only after the first question that the state can't answer.
pub(crate) struct Named {
    pub(crate) pin: Option<std::sync::Arc<super::pin::Pair>>,
    file: String,
    seen: RefCell<Seen>,
}

#[derive(Default)]
struct Seen {
    to: u64,
    tail: Vec<u8>,
    /// Where the `offer` line of an order or of a product with this maker is, by a hash of both. The line itself is
    /// asked before anything is granted.
    offers: HashMap<u64, u64>,
}

fn key(kind: &str, name: &str, who: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    (kind, name, who).hash(&mut hasher);
    hasher.finish()
}

/// The ID and the maker of an `offer` line that names one for an order of a need.
fn offer(line: &[u8]) -> Option<(&str, &str)> {
    let mut words = std::str::from_utf8(line.strip_prefix(b"offer ")?).ok()?.split_whitespace();
    let (id, maker) = (words.next()?, words.nth(2)?);
    (id.contains('.') && !deals::is_proof(maker)).then_some((id, maker))
}

impl Seen {
    fn follow(&mut self, open: &File) -> Io<()> {
        let length = open.metadata()?.size();
        if length < self.to || tail_of(open, self.to)? != self.tail {
            *self = Self::default();
        }
        if length == self.to {
            return Ok(());
        }
        let mut ledger = BufReader::with_capacity(1 << 16, open);
        ledger.seek(SeekFrom::Start(self.to))?;
        let mut line = Vec::new();
        // The rest of a line that is being written comes next time.
        while ledger.read_until(b'\n', &mut line)? > 0 && line.ends_with(b"\n") {
            if let Some((id, maker)) = offer(&line) {
                self.offers.insert(key("order", id, maker), self.to);
                self.offers.entry(key("product", parts(id).1, maker)).or_insert(self.to);
            }
            self.to += line.len() as u64;
            line.clear();
        }
        self.tail = tail_of(open, self.to)?;
        Ok(())
    }
}

fn tail_of(open: &File, to: u64) -> Io<Vec<u8>> {
    let from = to.saturating_sub(TAIL);
    let mut tail = vec![0; (to - from) as usize];
    open.read_exact_at(&mut tail, from)?;
    Ok(tail)
}

impl Named {
    pub(crate) fn new(file: &str) -> Self {
        Self { file: file.into(), seen: RefCell::default(), pin: None }
    }

    pub(crate) fn file(&self) -> &str {
        &self.file
    }

    fn failed(&self, error: Error) -> String {
        format!("{}: {error}", if self.pin.is_some() { "log" } else { &self.file })
    }

    /// Reads what the ledger has more than last time.
    fn follow(&self) -> Result<File, String> {
        let open = File::open(&self.file).map_err(|e| self.failed(e))?;
        if let Some(pin) = &self.pin {
            pin.check(1, &open)?;
        }
        self.seen.borrow_mut().follow(&open).map_err(|e| self.failed(e))?;
        Ok(open)
    }

    /// The order in the line that names `who` for this order or product.
    fn find(&self, open: &File, kind: &str, name: &str, who: &str) -> Result<Option<String>, String> {
        let Some(at) = self.seen.borrow().offers.get(&key(kind, name, who)).copied() else { return Ok(None) };
        let mut line = [0; LINE];
        let length = open.read_at(&mut line, at).map_err(|e| self.failed(e))?;
        let line = line[..length].split(|&b| b == b'\n').next().unwrap_or_default();
        let is_it = |id: &str| if kind == "order" { id == name } else { parts(id).1 == name };
        Ok(offer(line).filter(|(id, maker)| *maker == who && is_it(id)).map(|(id, _)| id.to_string()))
    }

    /// A product with inputs is there before any order of it, else its maker would choose afterwards what a payer shows.
    pub(crate) fn check_products(&self, who: &str, statements: &str) -> Result<(), String> {
        let product = |line: &'_ str| -> Option<String> {
            let mut words = line.strip_prefix("product ")?.split(' ');
            let id = words.next()?;
            words.any(|word| word == "takes").then(|| id.to_string())
        };
        let new: HashSet<String> = statements.lines().filter_map(product).collect();
        if new.is_empty() {
            return Ok(());
        }
        let open = self.follow()?;
        for product in new {
            if let Some(id) = self.find(&open, "product", &product, who)? {
                return Err(format!("order {id} names {product} already: take another name for a product with inputs"));
            }
        }
        Ok(())
    }
}

/// What the orders that name `who` as their maker let them read.
pub(crate) struct Granted<'a> {
    who: &'a str,
    deals: &'a Ledger,
    needs: &'a Document,
    named: &'a Named,
    open: Option<File>,
    needed: HashMap<(String, lines::Name), HashSet<String>>,
}

impl<'a> Granted<'a> {
    pub(crate) fn new(who: &'a str, deals: &'a Ledger, needs: &'a Document, named: &'a Named) -> Self {
        Self { who, deals, needs, named, open: None, needed: HashMap::new() }
    }

    /// Whether the payer of delivery `id` has an order of its own that takes it from `who`, in work or delivered.
    pub(crate) fn has(&mut self, id: &str) -> Result<bool, String> {
        if !id.contains('.') {
            return Ok(false);
        }
        let Some(part) = self.deals.find(id) else { return Ok(false) };
        let key = (parts(id).0.to_string(), part.payer);
        if !self.needed.contains_key(&key) {
            let needed = self.needed_for(&key.0, &key.1)?;
            self.needed.insert(key.clone(), needed);
        }
        Ok(self.needed[&key].contains(id))
    }

    fn needed_for(&mut self, need: &str, payer: &str) -> Result<HashSet<String>, String> {
        let (mut inputs, mut needed, mut unclear) = (Inputs::default(), HashSet::new(), Vec::new());
        for (id, order) in self.deals.called(need) {
            let is_over = matches!(order.phase, Phase::Cancelled | Phase::Ignored | Phase::Given);
            if order.by != self.who || order.payer != payer || is_over || parts(&id).0 != need {
                continue;
            }
            let given = inputs.resolve(self.needs, self.deals, &id, &order).iter();
            let given = given.filter_map(|(_, input)| input.as_ref()).filter(|(_, input)| input.content.is_some());
            let mut given = given.map(|(from, _)| from.as_str()).filter(|from| !needed.contains(*from)).peekable();
            if given.peek().is_none() {
                continue;
            }
            let given: Vec<_> = given.map(str::to_string).collect();
            // Who takes an open order or reserves a fund stands in the claim like a maker that the payer named.
            if order.phase == Phase::Offered && self.deals.fund_of(&id).is_none() {
                needed.extend(given);
            } else {
                unclear.push((id, given));
            }
        }
        for (id, given) in unclear {
            if given.iter().all(|from| needed.contains(from)) {
                continue;
            }
            if self.open.is_none() {
                self.open = Some(self.named.follow()?);
            }
            let open = self.open.as_ref().expect("just opened");
            if self.named.find(open, "order", &id, self.who)?.is_some() {
                needed.extend(given);
            }
        }
        Ok(needed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn names_are_read_once_and_never_believed_of_another_file() {
        let file = std::env::temp_dir().join(format!("wtn-named-{}", std::process::id()));
        let path = file.to_str().unwrap();
        let append = |text: &str| write!(File::options().append(true).open(&file).unwrap(), "{text}").unwrap();
        let named = Named::new(path);
        let is_named = |kind: &str, name: &str, who: &str| {
            let open = named.follow().unwrap();
            named.find(&open, kind, name, who).unwrap()
        };
        let to = || named.seen.borrow().to;
        std::fs::write(&file, "deposit ann 100\noffer n.s ann 10 bob\noffer n.u ann 10\noffer n.v ann 10 sha256-0\n")
            .unwrap();
        assert_eq!(is_named("order", "n.s", "bob").as_deref(), Some("n.s"));
        assert_eq!(is_named("product", "s", "bob").as_deref(), Some("n.s"));
        for (name, who) in [("n.s", "eve"), ("n.u", "bob"), ("n.u", ""), ("n.v", "sha256-0"), ("s", "bob")] {
            assert_eq!(is_named("order", name, who), None, "{name} {who}");
        }
        // A line that is still being written counts when it is whole, and what was read before isn't read again.
        let before = to();
        append("offer n.2.s ann 10 ev");
        assert_eq!((is_named("order", "n.2.s", "ev"), to()), (None, before));
        append("e\nday\n");
        assert_eq!(is_named("order", "n.2.s", "eve").as_deref(), Some("n.2.s"));
        assert_eq!(to(), std::fs::metadata(&file).unwrap().size());
        // Another ledger in its place, once shorter and once longer than it.
        for days in [1, 100] {
            std::fs::write(&file, "offer n.s ann 10 eve\n".to_string() + &"day\n".repeat(days)).unwrap();
            assert_eq!(is_named("order", "n.s", "bob"), None, "{days}");
            assert_eq!(is_named("order", "n.s", "eve").as_deref(), Some("n.s"), "{days}");
            append("offer n.s ann 10 bob\n");
            assert_eq!(is_named("order", "n.s", "bob").as_deref(), Some("n.s"), "{days}");
        }
        // Even if its end is the same, the line itself decides.
        let mut text = std::fs::read(&file).unwrap();
        text[..20].copy_from_slice(b"offer n.s ann 10 dan");
        std::fs::write(&file, text).unwrap();
        assert_eq!((is_named("order", "n.s", "eve"), is_named("order", "n.s", "dan")), (None, None));
        std::fs::remove_file(&file).unwrap();
    }
}
