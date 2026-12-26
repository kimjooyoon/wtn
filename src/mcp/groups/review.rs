use super::*;

pub(in crate::mcp) struct Settlement {
    pub(super) before: deals::Purse,
    pub(super) fees: u64,
    pub(super) count: usize,
    pub(super) gross: u64,
    pub(super) fee: u64,
    pub(super) earned: u64,
}

impl Settlement {
    pub(in crate::mcp) fn review(ledger: &deals::Ledger, who: &str, totals: &BatchTotals) -> Option<Box<Self>> {
        (totals.count >= 256).then(|| {
            Box::new(Self {
                before: ledger.purse(&deals::Place::Person(who.into())),
                fees: ledger.fees.sum(),
                count: totals.count,
                gross: totals.gross,
                fee: totals.fee,
                earned: totals.earned,
            })
        })
    }

    pub(super) fn delta(
        &self,
        (before, fees): (deals::Purse, u64),
        (after, total): (deals::Purse, u64),
    ) -> Option<Earnings> {
        let earned = after.earned.checked_sub(before.earned)?;
        let free = after.free.checked_sub(before.free)?;
        let fee = total.checked_sub(fees)?;
        let gross = earned.checked_add(free)?.checked_add(fee)?;
        ((gross, fee, earned) == (self.gross, self.fee, self.earned)).then_some(Earnings { gross, earned, free })
    }

    pub(in crate::mcp) fn receipt(&self, ledger: &deals::Ledger, who: &str, cost: i64) -> Option<Value> {
        let after = ledger.purse(&deals::Place::Person(who.into()));
        let amounts = self.delta((self.before, self.fees), (after, ledger.fees.sum()))?;
        let mut result = amounts.totals(who, ledger.day, cost);
        result["count"] = json!(self.count);
        result["counts"] = json!({"paid":self.count});
        Some(result)
    }
}

pub(in crate::mcp) fn exact_ticket(
    revision: &str,
    unit: u64,
    minimum: u64,
    hash: &str,
    session: &Session,
    groupable: bool,
) -> String {
    use std::fmt::Write;
    let mut binding = format!("{revision} {unit} {minimum} {hash}");
    if let Some(slot) = session.slot {
        use sha2::Digest;
        static ROUTER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let router = ROUTER.get_or_init(|| lines::to_hex(&ticket_hash(b"wtn router v1").finalize()));
        write!(binding, " session {router} {slot} {}", session.epoch).unwrap();
    }
    if groupable {
        binding.push_str(" groupable");
    }
    deals::hash(binding.as_bytes())
}
