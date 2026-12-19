//! Market activity shared by local agents and validating nodes.

/// Settled work for one payer. Named transfers and zero-value settlements never count as purchases.
pub fn usage(ledger: &deals::Ledger, payer: &str) -> serde_json::Value {
    ledger.usage(payer)
}
