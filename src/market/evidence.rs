use super::{Input, Ledger, grants};
use deals::{InputChecks, InputState};

pub(crate) const INPUT_WORK: u64 = 1 << 28;

pub(super) struct Evidence<'a> {
    checks: InputChecks<'a>,
    reader: Option<lines::Name>,
}

impl<'a> Evidence<'a> {
    pub(super) fn new(ledger: &'a Ledger) -> Self {
        Self { checks: InputChecks::new(ledger, INPUT_WORK), reader: None }
    }

    pub(super) fn restrict(&mut self, actor: Option<&str>) {
        self.reader = Some(actor.unwrap_or_default().into());
    }

    pub(super) fn require(&mut self, id: &str, item: &str, payer: &str, maker: &str) -> Result<(), String> {
        let allowed = self.reader.as_ref().is_none_or(|name| !name.is_empty() && (name == payer || name == maker));
        self.verify(id, item, allowed)
    }

    fn verify(&mut self, id: &str, item: &str, allowed: bool) -> Result<(), String> {
        match self.checks.decide(id, item, allowed) {
            InputState::Matched | InputState::Paid => Ok(()),
            InputState::Mismatch => Err(format!("input_mismatch {id}")),
            InputState::Pending => Err(format!("input_pending {id}")),
        }
    }

    pub(super) fn pending(
        &mut self,
        id: &str,
        who: &str,
        inputs: &[Input],
        granted: &mut Option<grants::Granted<'_>>,
    ) -> Option<String> {
        for (item, input) in inputs {
            if !deals::is_proof(item) {
                continue;
            }
            let Some((from, source)) = input else {
                return Some(format!("# {id} input_missing {item}"));
            };
            if self.reader.as_ref().is_some_and(|name| name != who)
                || (source.by != who && granted.as_mut().is_some_and(|g| g.has(from) != Ok(true)))
            {
                return Some(format!("# {id} input_pending {from}"));
            }
            if let Err(why) = self.verify(from, item, true) {
                return Some(format!("# {id} {why}"));
            }
        }
        None
    }
}
