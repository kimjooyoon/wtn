//! `wtn FOLDER TOOL ARGUMENT` asks a market; `cargo plan TOOL ARGUMENT` asks the plan.

mod market;
#[cfg(test)]
mod tests;
mod wait;

use std::process::ExitCode;

use market::{HELP, Market};

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|document| document.ends_with(".needs")) {
        return needs::main();
    }
    let help = || {
        format!(
            "wtn FOLDER TOOL ARGUMENT; `-` reads the argument from the input\nwtn FOLDER key NAME: for a person, in an empty market, gives the admin a key, and then others; from then on everybody has to sign\n{HELP}\n{}{}",
            needs::TOOL.list(),
            deals::TOOL.list()
        )
    };
    lines::main(help, |folder, tool, argument| {
        let mut market = Market::open(folder)?;
        if tool == "key" { market.key(argument) } else { market.ask(tool, argument) }
    })
}
