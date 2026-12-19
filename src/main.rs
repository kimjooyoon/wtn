//! `wtn FOLDER TOOL ARGUMENT` asks a market; `cargo plan TOOL ARGUMENT` asks the plan.

mod market;
#[cfg(test)]
mod tests;

use std::process::ExitCode;

use market::{HELP, Market};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let answer = match args[..] {
        [document, ..] if document.ends_with(".needs") => return needs::main(),
        [folder, "key", name] => Market::open(folder).and_then(|mut market| market.key(name)),
        [folder, tool, "-"] => std::io::read_to_string(std::io::stdin())
            .map_err(|e| e.to_string())
            .and_then(|argument| Market::open(folder)?.ask(tool, &argument)),
        [folder, tool, ref argument @ ..] => {
            Market::open(folder).and_then(|mut market| market.ask(tool, &argument.join(" ")))
        }
        _ => {
            let questions = |lines: Vec<(&str, Option<&str>, &str)>| {
                let one = |(name, argument, help): (&str, Option<&str>, &str)| {
                    format!(
                        "{name}{}: {help}\n",
                        argument.map(|a| format!(" {}", a.to_uppercase())).unwrap_or_default()
                    )
                };
                lines.into_iter().map(one).collect::<String>()
            };
            let of_needs = needs::TOOL.questions.iter().map(|q| (q.name, q.argument, q.help)).collect();
            let of_deals = deals::TOOL.questions.iter().map(|q| (q.name, q.argument, q.help)).collect();
            Ok(format!(
                "wtn FOLDER TOOL ARGUMENT; `-` reads the argument from the input\nwtn FOLDER key NAME: for a person, in an empty market, gives the admin a key, and then others; from then on everybody has to sign\n{HELP}\n{}{}",
                questions(of_needs),
                questions(of_deals)
            ))
        }
    };
    match answer {
        Ok(answer) => {
            println!("{}", answer.trim_end());
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
