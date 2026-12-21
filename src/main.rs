//! `wtn FOLDER TOOL ARGUMENT` asks a market; `cargo plan TOOL ARGUMENT` asks the plan.

mod market;
mod mcp;
#[cfg(target_os = "macos")]
mod pages;
#[cfg(test)]
mod tests;
mod wait;

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use market::{Market, START, TRADE};

fn main() -> ExitCode {
    if std::env::args().nth(2).as_deref() == Some("mcp") {
        let args: Vec<_> = std::env::args().skip(1).collect();
        return match mcp::serve(&args[0], &args[2..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if std::env::args().nth(1).is_some_and(|document| document.ends_with(".needs")) {
        return needs::main();
    }
    let mut args = std::env::args().skip(1);
    if let (Some(folder), Some(tool), Some(input), None) = (args.next(), args.next(), args.next(), args.next())
        && matches!(tool.as_str(), "snapshot" | "quote")
        && input == "-"
    {
        let mut store = lines::Store::new(&format!("{folder}/market.deals"));
        let result = store.read().and_then(|ledger| {
            let mut needs = lines::Store::new(&format!("{folder}/market.needs"));
            let document = (tool == "quote").then(|| needs.read()).transpose()?;
            stream(ledger, document, io::stdin().lock(), io::stdout().lock()).map_err(|error| error.to_string())
        });
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    lines::main(
        || format!("{START}\n{TRADE}"),
        |folder, tool, argument| {
            let mut market = Market::open(folder)?;
            if tool == "key" { market.key(argument) } else { market.ask(tool, argument) }
        },
    )
}

/// One ledger version for the whole input. Never dispatch events, even when a question shares their name.
fn stream(
    ledger: &deals::Ledger,
    quotes: Option<&needs::Document>,
    input: impl io::Read,
    output: impl Write,
) -> io::Result<()> {
    let mut input = io::BufReader::new(input);
    let mut output = io::BufWriter::new(output);
    let mut line = String::new();
    while input.read_line(&mut line)? != 0 {
        for (name, argument) in lines::calls(&line).filter(|(name, _)| !name.starts_with('#')) {
            let answer = if let Some(document) = quotes {
                if !argument.is_empty() && !argument.trim_start().starts_with('#') {
                    Err("quote - needs one name per line".to_string())
                } else {
                    market::quote(document, ledger, name)
                }
            } else {
                match deals::TOOL.questions.iter().find(|q| q.name == name) {
                    None => Err(format!("{name} is not a ledger question")),
                    Some(_) if argument.is_empty() && !matches!(name, "offers" | "audit") => {
                        Err(format!("{name} needs an argument"))
                    }
                    Some(q) => (q.answer)(ledger, argument.trim()),
                }
            };
            let value = answer.unwrap_or_else(|error| lines::json!({"error": error}));
            writeln!(output, "{value}")?;
        }
        line.clear();
        // A client can wait for the answer before sending another question.
        if !input.buffer().contains(&b'\n') {
            output.flush()?;
        }
    }
    output.flush()
}
