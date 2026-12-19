//! `wtn FOLDER TOOL ARGUMENT` asks a market; `cargo plan TOOL ARGUMENT` asks the plan.

mod market;
#[cfg(test)]
mod tests;
mod wait;

use std::process::ExitCode;

use market::{Market, START};

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|document| document.ends_with(".needs")) {
        return needs::main();
    }
    lines::main(
        || START.into(),
        |folder, tool, argument| {
            let mut market = Market::open(folder)?;
            if tool == "key" { market.key(argument) } else { market.ask(tool, argument) }
        },
    )
}
