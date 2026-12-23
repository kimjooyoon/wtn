//! Whom a payer lets read what it bought: the maker that it named in an order of a product that takes the thing.
//! `next` resolves the parts of an order in the same way, so it names no part that the server then refuses.
use super::*;
use std::io::BufRead;

/// Every `offer` line of the ledger, by its words, until `each` has seen enough.
fn offers(file: &str, mut each: impl FnMut(&[&str]) -> ControlFlow<()>) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{file}: {e}");
    let mut ledger = std::io::BufReader::with_capacity(1 << 16, std::fs::File::open(file).map_err(error)?);
    let mut line = Vec::new();
    while ledger.read_until(b'\n', &mut line).map_err(error)? > 0 {
        if line.starts_with(b"offer ")
            && let Ok(text) = std::str::from_utf8(&line)
            && each(&text.split_whitespace().collect::<Vec<_>>()).is_break()
        {
            break;
        }
        line.clear();
    }
    Ok(())
}

/// Whether the payer named `who` when it placed the order. An ID is used once.
fn is_named(file: &str, id: &str, who: &str) -> Result<bool, String> {
    let mut is_named = false;
    offers(file, |words| {
        if words.get(1) != Some(&id) {
            return ControlFlow::Continue(());
        }
        is_named = words.get(4) == Some(&who) && !deals::is_proof(who);
        ControlFlow::Break(())
    })?;
    Ok(is_named)
}

/// What the orders that name `who` as their maker let them read.
pub(crate) struct Granted<'a> {
    who: &'a str,
    deals: &'a Ledger,
    needs: &'a Document,
    file: &'a str,
    needed: HashMap<String, HashSet<String>>,
}

impl<'a> Granted<'a> {
    pub(crate) fn new(who: &'a str, deals: &'a Ledger, needs: &'a Document, file: &'a str) -> Self {
        Self { who, deals, needs, file, needed: HashMap::new() }
    }

    /// Whether the payer of delivery `id` has an order of its own that takes it from `who`, in work or delivered.
    pub(crate) fn has(&mut self, id: &str) -> Result<bool, String> {
        if !id.contains('.') {
            return Ok(false);
        }
        let need = parts(id).0;
        if !self.needed.contains_key(need) {
            let needed = self.needed_for(need)?;
            self.needed.insert(need.to_string(), needed);
        }
        Ok(self.needed[need].contains(id))
    }

    fn needed_for(&self, need: &str) -> Result<HashSet<String>, String> {
        let (mut inputs, mut needed) = (Inputs::default(), HashSet::new());
        for (id, order) in self.deals.called(need) {
            let is_over = matches!(order.phase, Phase::Cancelled | Phase::Ignored | Phase::Given);
            if order.by != self.who || is_over || parts(&id).0 != need {
                continue;
            }
            let given = inputs.resolve(self.needs, self.deals, &id, &order).iter();
            let given = given.filter_map(|(_, input)| input.as_ref()).filter(|(_, input)| input.content.is_some());
            let given: Vec<_> = given.map(|(from, _)| from.to_string()).collect();
            // Who takes an open order or reserves a fund stands in the claim like a maker that the payer named.
            let is_as_ordered = order.phase == Phase::Offered && self.deals.fund_of(&id).is_none();
            if !given.is_empty() && (is_as_ordered || is_named(self.file, &id, self.who)?) {
                needed.extend(given);
            }
        }
        Ok(needed)
    }
}

/// A product with inputs is there before any order of it, else its maker would choose afterwards what a payer shows.
pub(crate) fn check_products(file: &str, who: &str, statements: &str) -> Result<(), String> {
    let product = |line: &'_ str| -> Option<String> {
        let mut words = line.strip_prefix("product ")?.split(' ');
        let id = words.next()?;
        words.any(|word| word == "takes").then(|| id.to_string())
    };
    let new: HashSet<String> = statements.lines().filter_map(product).collect();
    if new.is_empty() {
        return Ok(());
    }
    let mut found = None;
    offers(file, |words| {
        if let [_, id, _, _, maker, ..] = words
            && *maker == who
            && let Some((_, product)) = id.rsplit_once('.')
            && new.contains(product)
        {
            found = Some(format!("order {id} names {product} already: take another name for a product with inputs"));
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    })?;
    found.map_or(Ok(()), Err)
}
