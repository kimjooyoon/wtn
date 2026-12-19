//! Market activity shared by local agents and validating nodes.

/// Settled work for one payer. Named transfers and zero-value settlements never count as purchases.
pub fn usage(ledger: &deals::Ledger, payer: &str) -> serde_json::Value {
    let mut jobs = 0u64;
    let mut gross = 0u64;
    let mut last = None;
    for (_, claim) in ledger.bought(payer) {
        if claim.phase == deals::Phase::Paid && claim.amount > 0 {
            jobs += 1;
            gross += claim.amount;
            last = last.max(Some(claim.since));
        }
    }
    serde_json::json!({"payer":payer,"day":ledger.day,"paid_jobs":jobs,"gross_rewards":gross,"last_paid_day":last})
}
