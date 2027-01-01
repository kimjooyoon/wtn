mod market;
mod mcp;
#[cfg(all(target_os = "macos", not(test)))]
#[global_allocator]
static MEMORY: wtn::pages::Pages<{ 512 << 10 }> = wtn::pages::Pages;
#[cfg(test)]
mod tests;
mod wait;

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

#[allow(unused_imports)] // cargo formal weaken asks crate::formal_mistake, which it adds to the library.
use wtn::*;

use market::Market;

fn main() -> ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--records-check") {
        let result = market::records::check(std::env::args().skip(2), io::stdin().lock());
        let (answer, exit) = match result {
            Ok(receipt) => (receipt, ExitCode::SUCCESS),
            Err(error) => (
                lines::json!({"error":error,"verified":false,"activation":false,
                "payment_authorized":false,"writes":false,"authority":[],"retry":false}),
                ExitCode::FAILURE,
            ),
        };
        return if write_answer(&mut io::stdout().lock(), &answer).is_ok() { exit } else { ExitCode::FAILURE };
    }
    if cfg!(test) && std::env::args().nth(1).is_some_and(|s| s.starts_with("--")) {
        return ExitCode::SUCCESS;
    }
    if std::env::args().nth(2).as_deref() == Some("mcp") {
        let args: Vec<_> = std::env::args().skip(1).collect();
        return match mcp::serve(&args[0], &args[2..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                // What it answers are the messages of the protocol.
                eprintln!("{}", lines::fault(&error));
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
                println!("{}", lines::fault(&error));
                ExitCode::FAILURE
            }
        };
    }
    lines::main(market::start, |folder, tool, argument| {
        if !cfg!(test) && tool == "key" {
            return Err("pqc_activation_required".into());
        }
        let mut market = Market::open(folder)?;
        if tool == "key" { market.key(argument) } else { market.data(tool, argument) }
    })
}

fn write_answer(output: &mut impl Write, answer: &impl serde::Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *output, answer)?;
    output.write_all(b"\n")
}

fn paid_line(out: &mut impl Write, by: &str, id: &str, payer: &str, tail: &[u8]) -> io::Result<()> {
    out.write_all(br#"{"amount":null,"bond":null,"by":"#)?;
    serde_json::to_writer(&mut *out, by)?;
    out.write_all(br#","claim":"#)?;
    serde_json::to_writer(&mut *out, id)?;
    out.write_all(br#","due_on_day":null,"payer":"#)?;
    serde_json::to_writer(&mut *out, payer)?;
    out.write_all(tail)
}

fn refused(code: &str, name: &str) -> String {
    lines::json!({"error":code,"name":name}).to_string()
}

const STREAM_LIMIT: usize = mcp::LIMIT + b"phase_counts ".len() + 2;
const QUOTE_LIMIT: usize = 8192;

#[derive(Default)]
struct CachedQuote {
    name: String,
    line: Vec<u8>,
}

impl CachedQuote {
    fn get(&self, name: &str) -> Option<&[u8]> {
        (!self.line.is_empty() && self.name == name).then_some(&self.line)
    }
}

struct QuoteLine<'a, W> {
    output: &'a mut W,
    line: Option<&'a mut Vec<u8>>,
    other: &'a mut Vec<u8>,
}

impl<W: Write> Write for QuoteLine<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(line) = self.line.take() {
            if bytes.len() <= QUOTE_LIMIT - line.len() {
                let size = line.len() + bytes.len();
                if size > line.capacity() {
                    let capacity = size.max(512).next_power_of_two();
                    if capacity + self.other.capacity() > QUOTE_LIMIT {
                        *self.other = Vec::new();
                    }
                    line.reserve_exact(capacity - line.len());
                }
                line.extend_from_slice(bytes);
                self.line = Some(line);
                return Ok(bytes.len());
            }
            self.output.write_all(line)?;
            line.clear();
        }
        self.output.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(line) = self.line.take() {
            self.output.write_all(line)?;
            line.clear();
        }
        self.output.flush()
    }
}

fn read_frame(input: &mut impl BufRead, line: &mut Vec<u8>, limit: usize) -> io::Result<usize> {
    use io::Read;
    line.clear();
    let end = limit + 1;
    let small = end.min(line.capacity().max(mcp::LARGE_FRAME));
    let mut n = input.take(small as u64).read_until(b'\n', line)?;
    if n == small && n < end && !line.ends_with(b"\n") {
        line.reserve_exact(end - small);
        n += input.take((end - small) as u64).read_until(b'\n', line)?;
    }
    if n > limit && !line.ends_with(b"\n") {
        input.skip_until(b'\n')?;
    }
    Ok(n)
}

fn stream(
    ledger: &deals::Ledger,
    quotes: Option<&needs::Document>,
    input: impl io::Read,
    output: impl Write,
) -> io::Result<()> {
    let mut input = io::BufReader::new(input);
    let mut output = io::BufWriter::with_capacity(if quotes.is_some() { 32 << 10 } else { 64 << 10 }, output);
    let tail = format!(",\"phase\":\"paid\",\"reward\":null,\"stake\":null,\"today\":{}}}\n", ledger.day);
    let mut claims = ledger.claim_views();
    let mut phases = ledger.phase_labels();
    let mut sellers = market::SellerChecks::new(ledger);
    let mut recent = CachedQuote::default();
    let mut prior = CachedQuote::default();
    let mut line = Vec::new();
    let mut previous_large = false;
    loop {
        let buffer = match input.fill_buf() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if buffer.is_empty() {
            break;
        }
        let buffer = &buffer[..buffer.len().min(STREAM_LIMIT)];
        let valid = match std::str::from_utf8(buffer) {
            Ok(text) => text,
            Err(error) => std::str::from_utf8(&buffer[..error.valid_up_to()]).unwrap(),
        };
        let batch = valid.rfind('\n').map(|end| &valid[..=end]);
        let consumed = batch.map_or(0, str::len);
        let text = if let Some(text) = batch {
            line.clear();
            text
        } else {
            let n = read_frame(&mut input, &mut line, STREAM_LIMIT)?;
            if n > STREAM_LIMIT {
                let error = if quotes.is_none()
                    && (line.starts_with(b"phases ")
                        || line.starts_with(b"phase_counts ")
                        || line.starts_with(b"phase_runs "))
                {
                    lines::fault(mcp::PHASE_ERROR)
                } else {
                    lines::json!({"error":"request_too_long","most":STREAM_LIMIT})
                };
                write_answer(&mut output, &error)?;
                ""
            } else if let Ok(text) = std::str::from_utf8(&line) {
                text
            } else {
                write_answer(&mut output, &lines::json!({"error":"not_utf8"}))?;
                ""
            }
        };
        for (name, argument) in lines::calls(text).filter(|(name, _)| !name.starts_with('#')) {
            if let Some(document) = quotes {
                if !argument.is_empty() && !argument.trim_start().starts_with('#') {
                    write_answer(&mut output, &lines::fault(&refused("one_name_per_line", name)))?;
                } else if let Some(line) = recent.get(name).or_else(|| prior.get(name)) {
                    output.write_all(line)?;
                } else {
                    match market::quote_with(document, &mut sellers, name) {
                        Ok(reply) if name.len() <= lines::events::NAME => {
                            if !recent.line.is_empty() {
                                std::mem::swap(&mut recent, &mut prior);
                            }
                            recent.line.clear();
                            let mut writer =
                                QuoteLine { output: &mut output, line: Some(&mut recent.line), other: &mut prior.line };
                            write_answer(&mut writer, &reply)?;
                            if !recent.line.is_empty() {
                                output.write_all(&recent.line)?;
                                recent.name.clear();
                                recent.name.push_str(name);
                            }
                        }
                        Ok(reply) => write_answer(&mut output, &reply)?,
                        Err(error) => write_answer(&mut output, &lines::fault(&error))?,
                    }
                }
                continue;
            }
            let argument =
                if matches!(name, "balance" | "offers") { market::query_argument(argument) } else { argument };
            let answer = if name == "phase_totals" {
                if argument.is_empty() {
                    Ok(mcp::phase_totals(ledger))
                } else {
                    Err(refused("takes_no_argument", name))
                }
            } else if matches!(name, "phases" | "phase_counts" | "phase_runs") {
                mcp::snapshot_phases(ledger.day, argument, name, &mut phases)
            } else if name == "claim" && !argument.is_empty() {
                let id = argument.trim();
                if let Some(claim) = claims(id) {
                    if claim.phase == deals::Phase::Paid
                        && [claim.reward, claim.bond, claim.stake] == [deals::Purse::default(); 3]
                    {
                        paid_line(&mut output, claim.by, id, claim.payer, tail.as_bytes())?;
                    } else {
                        write_answer(&mut output, &claim.answer(id, Some(ledger.day)))?;
                    }
                    continue;
                }
                Err(refused("no_claim", id))
            } else {
                match deals::TOOL.questions.iter().find(|q| q.name == name) {
                    None => Err(refused("no_tool", name)),
                    Some(_) if argument.is_empty() && !matches!(name, "offers" | "audit") => {
                        Err(refused("no_argument", name))
                    }
                    Some(q) => (q.answer)(ledger, argument.trim()),
                }
            };
            let value = answer.unwrap_or_else(|error| lines::fault(&error));
            write_answer(&mut output, &value)?;
        }
        input.consume(consumed);
        mcp::recycle_input(&mut line, &mut previous_large, STREAM_LIMIT);
        if !input.buffer().contains(&b'\n') {
            output.flush()?;
        }
    }
    output.flush()
}
