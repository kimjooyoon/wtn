use super::*;

impl Market {
    pub fn next(&mut self, who: &str, shown: usize) -> Result<String, String> {
        let (lines, _) = self.next_for(who, shown, None)?;
        Ok(if lines.is_empty() {
            format!("# nothing to do for {who}; `help trade` shows how to start")
        } else {
            lines.join("\n")
        })
    }

    pub(crate) fn next_guarded(
        &mut self,
        who: &str,
        shown: usize,
        actor: Option<&str>,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        self.next_for(who, shown, Some(actor.unwrap_or_default()))
    }

    fn next_for(
        &mut self,
        who: &str,
        shown: usize,
        reader: Option<&str>,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        if who.is_empty() {
            return Err("next needs a name".into());
        }
        let deals = self.deals.read()?;
        let document = self.needs.ready(["gaps"])?;
        let mut lines = Vec::new();
        let guard = reader.map(|_| &self.named);
        let _ = Actions { guard, reader: reader.map(Into::into), ..Actions::new(deals, document) }.for_agent(
            who,
            shown,
            None,
            |line| {
                lines.push(line);
                ControlFlow::Continue(())
            },
        );
        let mut missing = Vec::new();
        for gap in document.gaps(5, 1).missing {
            let (thing, people) = (gap.thing, gap.people);
            if reader.is_some() {
                missing.push(thing);
            } else {
                lines.push(format!(
                    "# a product that gives {thing} would help {people} people; diff STATEMENTS tells what one would change"
                ));
            }
        }
        Ok((lines, missing))
    }
}
