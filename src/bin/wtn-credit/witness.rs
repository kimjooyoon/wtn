use super::{Attestation, Award, BTreeMap, BTreeSet, Ledger, Phase, Plan, Scheme, fee, hash};

struct Source<'a> {
    asker: u64,
    solver: u64,
    owner: &'a str,
}

fn mask(scheme: &Scheme, ledger: &Ledger, code: &str) -> Option<u16> {
    if !ledger.has_text_rules(code) {
        return None;
    }
    let mut mask = 0;
    for (bit, input) in scheme.probes.iter().enumerate() {
        if ledger.draft(input).ok()?(code)? {
            mask |= 1 << bit;
        }
    }
    Some(mask)
}

fn registration(ledger: &Ledger, hex: &str) -> Option<String> {
    if hex.len() > 4096 || !hex.is_ascii() || !hex.len().is_multiple_of(2) {
        return None;
    }
    let program: Vec<u8> =
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok()).collect::<Option<_>>()?;
    let code = format!("check-{}", hash(&program));
    (ledger.rules(&code)?.as_bytes() == program).then_some(code)
}

fn verified(ledger: &Ledger, id: &str, by: &str, data: &str, offset: u64) -> Option<deals::Claim> {
    let job = ledger.find(id)?;
    if job.phase != Phase::Paid
        || job.is_doubted
        || job.paid_free != 0
        || !job.disputed_by.is_empty()
        || !job.judged_by.is_empty()
        || job.amount <= fee(job.amount)
        || &*job.by != by
        || job.content != Some(offset)
        || (!job.proof.starts_with("sha256-") && !ledger.has_text_rules(&job.proof))
        || !lines::to_hex(&ledger.original_bytes(id).ok()?).eq_ignore_ascii_case(data)
        || !ledger.attempt(id, data).ok()?
    {
        return None;
    }
    Some(job)
}

pub(super) fn derive(scheme: &Scheme, host: &Attestation, ledger: &Ledger, bytes: &str) -> Option<Plan> {
    let system = host.operator(&scheme.reserve)?;
    let mut sources = BTreeMap::new();
    let mut registered = BTreeMap::new();
    let mut reserved = BTreeSet::new();
    let mut payments = Vec::new();
    let mut seen = BTreeSet::new();
    let mut at = 0;
    let mut fields = [""; 8];
    for (n, line) in bytes.split_inclusive('\n').enumerate() {
        let offset = at;
        at += line.len() as u64;
        if n >= 16384 {
            return None;
        }
        let words = lines::events::words_in(&deals::EVENTS, line, &mut fields).ok()?;
        match words[..] {
            ["check", program] => {
                let code = registration(ledger, program)?;
                if registered.len() >= 256 {
                    return None;
                }
                let effect = mask(scheme, ledger, &code)?;
                if let Some(handle) = scheme.slots.get(&effect)
                    && reserved.insert(effect)
                    && let Some(source) = sources.remove(&code)
                {
                    registered.insert(code, (handle, source));
                }
            }
            ["prove", id, by, data] if host.cleared.contains(id) => {
                if !seen.insert(id) || seen.len() > 512 {
                    return None;
                }
                if data.len() > 8192 || sources.len() >= 256 {
                    return None;
                }
                let claim = verified(ledger, id, by, data, offset)?;
                let payer = host.operator(&claim.payer)?;
                let worker = host.operator(by)?;
                if payer == worker || [payer, worker].contains(&system) {
                    return None;
                }
                if let Some(digest) = claim.proof.strip_prefix("sha256-") {
                    let code = format!("check-{digest}");
                    sources.entry(code).or_insert(Source { asker: payer, solver: worker, owner: by });
                } else if let Some((handle, source)) = registered.get(&*claim.proof) {
                    let parties = [system, source.asker, source.solver, payer, worker];
                    if BTreeSet::from(parties).len() != parties.len() {
                        return None;
                    }
                    payments.push(Award {
                        owner: source.owner.to_string(),
                        receipt: format!("e-{}", lines::to_hex(*handle)),
                    });
                    registered.remove(&*claim.proof);
                }
            }
            _ => {}
        }
    }
    (seen.len() == host.cleared.len()).then_some(Plan { payments })
}
