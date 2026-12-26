use super::*;

#[derive(Default)]
pub(super) struct PolicyPrefix {
    pub(super) ranked: Vec<ExactRow>,
    pub(super) totals: Vec<u64>,
    pub(super) winner: Option<Terms>,
}

impl PolicyPrefix {
    fn accept(&mut self, reward: u64, width: usize, remaining: &mut usize, target: Option<Terms>) -> bool {
        let Some(left) = remaining.checked_sub(width) else { return false };
        *remaining = left;
        let earned = self.totals.last().copied().unwrap_or(0) + reward;
        if let Some((_, floor, minimum)) = target
            && earned - (self.totals.len() + 1) as u64 * floor >= minimum
        {
            self.winner = target;
            return false;
        }
        self.totals.push(earned);
        true
    }

    pub(super) fn market(
        orders: &deals::ExactMatches,
        who: &str,
        budget: Option<usize>,
        target: Option<Terms>,
    ) -> Self {
        let mut prefix = Self::default();
        let mut remaining = budget.unwrap_or(usize::MAX);
        for (reward, names) in orders.prices() {
            if !prefix.accept(reward, "reuse   \n".len() + who.len() + names, &mut remaining, target) {
                break;
            }
        }
        prefix
    }
}

pub(super) fn policy_orders<'a>(
    orders: impl Iterator<Item = ExactOrder<'a>>,
    ledger: &deals::Ledger,
    who: &str,
    floor: u64,
    budget: Option<usize>,
    target: Option<Terms>,
) -> Result<PolicyPrefix, String> {
    let mut sources = ledger.paid_sources(who);
    let mut prefix = PolicyPrefix::default();
    let mut remaining = budget.unwrap_or(usize::MAX);
    let mut buffer = lines::Name::default();
    for order in orders {
        let row = match order {
            ExactOrder::Ranked(row) => row,
            ExactOrder::Retained(key) => {
                let id = key.resolve(&mut buffer);
                let claim = proof_job(ledger, id, who)?;
                let reward = claim.reward.split_fee().1.earned;
                if reward <= floor {
                    break;
                }
                let source = sources.lookup(claim.proof).cloned().ok_or("Retained proof unavailable")?;
                (source, id.clone(), reward, claim.amount, 0)
            }
        };
        let width = "reuse   \n".len() + row.1.len() + who.len() + row.0.len();
        let reward = row.2;
        prefix.ranked.push(row);
        if !prefix.accept(reward, width, &mut remaining, target) {
            break;
        }
    }
    Ok(prefix)
}

pub(super) type Terms = (usize, u64, u64);
pub(super) struct SavedPolicy {
    pub(super) token: String,
    pub(super) first: Terms,
    pub(super) choices: Box<[Terms]>,
}

impl SavedPolicy {
    pub(super) fn compile(args: &Value) -> Self {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"wtn exact policy v1");
        let mut choices: Vec<_> = args["unit_cost"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, cost)| {
                let unit = cost.as_u64().unwrap();
                let minimum = args["min_margin"][i].as_u64().unwrap();
                hash.update(unit.to_be_bytes());
                hash.update(minimum.to_be_bytes());
                (i, unit, minimum)
            })
            .collect();
        let first = choices[0];
        choices.sort_unstable_by_key(|&(i, unit, _)| (unit, i));
        let mut low = u64::MAX;
        choices.retain(|&(_, _, minimum)| {
            if minimum >= low {
                return false;
            }
            low = minimum;
            true
        });
        Self { token: lines::to_hex(&hash.finalize()), first, choices: choices.into_boxed_slice() }
    }

    pub(super) fn select(&self, totals: &[u64]) -> Terms {
        if totals.is_empty() {
            return self.first;
        }
        for &terms @ (_, unit, minimum) in &self.choices {
            let (n, amount) = profitable_prefix(totals, unit);
            if n == 0 {
                break;
            }
            if amount - n as u64 * unit >= minimum {
                return terms;
            }
        }
        self.choices[0]
    }
}

#[cfg(test)]
mod tests;
