//! Who reads the text of a delivery through MCP: the payer of its order and its maker, by the one identity that the
//! server was started with. The text is in the ledger in the clear, so this binds only those who can't read that file.
use super::*;

pub(super) fn may_read(actor: Option<&str>, payer: &str, maker: &str) -> bool {
    actor.is_some_and(|who| who == payer || who == maker)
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
            "Only the payer and the maker of a delivery can read it. Pay for an order of your own: publish_need wants [\"sha256-HASH\"], then quote and buy, or want with the same maker and the rules of proof."
        }
    }
}

fn locked(ledger: &deals::Ledger, actor: Option<&str>, id: &str) -> Option<deals::Claim> {
    ledger.find(id).filter(|claim| claim.content.is_some() && !may_read(actor, &claim.payer, &claim.by))
}

fn reason(actor: Option<&str>, claim: &deals::Claim) -> String {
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
    format!("{only}. Pay for an order of your own: {next}.")
}

/// For tools that judge a text by rules of the caller: enough such answers would spell it out.
pub(super) fn check(ledger: &deals::Ledger, actor: Option<&str>, id: &str) -> Result<(), String> {
    locked(ledger, actor, id).map_or(Ok(()), |claim| Err(format!("not_paid: {id}: {}", reason(actor, &claim))))
}

/// The answer to those who may not read it, with what an order of their own needs.
pub(super) fn refusal(ledger: &deals::Ledger, actor: Option<&str>, id: &str) -> Result<Option<Value>, String> {
    let Some(claim) = locked(ledger, actor, id) else { return Ok(None) };
    let mut answer = facts("refusal", &ledger.content(id)?, &claim.proof);
    answer["message"] = reason(actor, &claim).into();
    if let Some(rules) = ledger.rules(&claim.proof) {
        answer["rules"] = rules.into();
    }
    Ok(Some(answer))
}
