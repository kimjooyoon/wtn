//! Who reads the text of a delivery through MCP: the payer of its order, its maker, and whom the payer named as the
//! maker of a product that takes it. All by the one identity that the server was started with. The text is in the
//! ledger in the clear, so this binds only those who can't read that file.
use super::*;
use std::collections::HashSet;

/// Deliveries that a payer lets this session read though it neither paid for them nor made them.
pub(super) type Granted = HashSet<String>;

fn is_party(actor: Option<&str>, payer: &str, maker: &str) -> bool {
    actor.is_some_and(|who| who == payer || who == maker)
}

pub(super) fn may_read(actor: Option<&str>, granted: &Granted, id: &str, payer: &str, maker: &str) -> bool {
    is_party(actor, payer, maker) || granted.contains(id)
}

/// Which of `ids` are granted now. At an older `revision` they have to be granted there too, and it stays readable:
/// to read `m.deals` would end it.
pub(super) fn granted<'a>(
    m: &mut Market,
    actor: Option<&str>,
    revision: &str,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<Granted, String> {
    let Some(who) = actor else { return Ok(Granted::new()) };
    let Market { deals, needs, named, latest, .. } = m;
    let Some(key) = revision.strip_prefix("snapshot-") else {
        return granted_in(deals.read()?, needs, named, who, ids);
    };
    // Whoever reads it next says that it has expired.
    let Some(pinned) = deals.retained(key)? else { return Ok(Granted::new()) };
    let before = granted_in(pinned, needs, named, who, ids)?;
    if before.is_empty() {
        return Ok(before);
    }
    // Loaded once, then it follows the file.
    let now = latest.get_or_insert_with(|| lines::Store::new(named.file())).read()?;
    granted_in(now, needs, named, who, before.iter().map(String::as_str))
}

fn granted_in<'a>(
    deals: &deals::Ledger,
    needs: &mut lines::Store<needs::Document>,
    named: &market::grants::Named,
    who: &str,
    ids: impl IntoIterator<Item = &'a str>,
) -> Result<Granted, String> {
    let mut claim = deals.claim_views();
    let is_locked = |id: &&str| claim(id).is_some_and(|c| c.content.is_some() && !is_party(Some(who), c.payer, c.by));
    let locked: Vec<&str> = ids.into_iter().filter(is_locked).collect();
    if locked.is_empty() {
        return Ok(Granted::new());
    }
    let mut parts = market::grants::Granted::new(who, deals, needs.read()?, named);
    let mut granted = Granted::new();
    for id in locked {
        if parts.has(id)? {
            granted.insert(id.to_string());
        }
    }
    Ok(granted)
}

/// What everybody may know of a text.
fn facts(kind: &str, text: &str, proof: &str) -> Value {
    let mut shown = json!({(kind):"not_paid","sha256":deals::hash(text.as_bytes()),"bytes":text.len()});
    // The proof of an exact text says no more than this hash.
    if proof.starts_with("check-") {
        shown["proof"] = proof.into();
    }
    shown
}

/// Stands in a list where the text would be.
pub(super) fn withheld(text: &str, proof: &str) -> Value {
    facts("withheld", text, proof)
}

/// Said once in a list that withholds something.
pub(super) fn note(actor: Option<&str>) -> &'static str {
    match actor {
        None => "Only the payer and the maker of a delivery can read it, and this session has no identity.",
        Some(_) => {
            "Only the payer and the maker of a delivery can read it. Pay for an order of your own: publish_need wants [\"sha256-HASH\"], then quote and buy, or want with the same maker and the rules of proof. As a part of your work its payer shows it by an order that names you as the maker of a product that takes it."
        }
    }
}

fn locked(ledger: &deals::Ledger, actor: Option<&str>, granted: &Granted, id: &str) -> Option<deals::Claim> {
    ledger.find(id).filter(|claim| claim.content.is_some() && !may_read(actor, granted, id, &claim.payer, &claim.by))
}

fn reason(actor: Option<&str>, id: &str, claim: &deals::Claim) -> String {
    let (payer, by) = (&claim.payer, &claim.by);
    let only = format!("Only {payer}, who ordered it, and {by}, who made it, can read it");
    if actor.is_none() {
        return format!("{only}, and this session has no identity.");
    }
    let next = match claim.proof.split_once('-') {
        Some(("sha256", _)) => format!("publish_need wants [\"{}\"], then quote and buy", claim.proof),
        Some(_) => format!("want with maker {by} and the same rules"),
        None => format!("publish_need for what {by} offers, then quote and buy"),
    };
    // Only orders of a need have parts.
    let part = if id.contains('.') {
        format!(
            " Or {payer} shows it as a part, by an order for the same need that names you as the maker of a product that takes it."
        )
    } else {
        String::new()
    };
    format!("{only}. Pay for an order of your own: {next}.{part}")
}

/// For tools that judge a text by rules of the caller: enough such answers would spell it out.
pub(super) fn check(ledger: &deals::Ledger, actor: Option<&str>, granted: &Granted, id: &str) -> Result<(), String> {
    let refused = |claim| Err(format!("not_paid: {id}: {}", reason(actor, id, &claim)));
    locked(ledger, actor, granted, id).map_or(Ok(()), refused)
}

/// The answer to those who may not read it, with what an order of their own needs.
pub(super) fn refusal(
    ledger: &deals::Ledger,
    actor: Option<&str>,
    granted: &Granted,
    id: &str,
) -> Result<Option<Value>, String> {
    let Some(claim) = locked(ledger, actor, granted, id) else { return Ok(None) };
    let mut answer = facts("refusal", &ledger.content(id)?, &claim.proof);
    answer["message"] = reason(actor, id, &claim).into();
    if let Some(rules) = ledger.rules(&claim.proof) {
        answer["rules"] = rules.into();
    }
    Ok(Some(answer))
}
