use super::*;

pub(super) const SESSION: &str = "io.github.kimjooyoon/session";

// The slot a request is for and the revision it speaks, or None if it wants no answer.
pub(super) fn route(request: &Value, slots: usize) -> Result<Option<(usize, Revision)>, Value> {
    let id = &request["id"];
    if request["jsonrpc"] != "2.0"
        || !request["method"].is_string()
        || (request.get("id").is_some() && !id.is_string() && !id.is_i64() && !id.is_u64())
    {
        return Err(error(&Value::Null, -32600, "Invalid request"));
    }
    if request.get("id").is_none() {
        return Ok(None);
    }
    let revision = Revision::of(request)?;
    let slot = &request["params"]["_meta"][SESSION];
    // What a client asks before it knows of slots uses nothing of any.
    if slots == 1 || (slot.is_null() && request["method"] == "server/discover") {
        return Ok(Some((0, revision)));
    }
    let slot = slot.as_u64().filter(|&n| n < slots as u64);
    slot.map(|n| Some((n as usize, revision)))
        .ok_or_else(|| error(id, -32602, "Expected a valid params._meta[io.github.kimjooyoon/session] index"))
}

fn market_fault(code: &str, buyer: bool) -> Value {
    let (role, tools, before) = if buyer {
        ("buyer", &["receipts", "read"][..], "quote")
    } else {
        ("author", &["reward_status"][..], "review")
    };
    let mut then = navigation::catalog(None, tools);
    then["role"] = json!(role);
    json!({"error":code,"retry_payment":false,"outcome":"unknown",
        "_links":{"reconnect":{"href":"wtn:market-fds","by":"host","sessions":1,"then":then,"before":before}}})
}

pub(super) fn market_error(id: &Value, code: &str, buyer: bool) -> Response {
    let mut refusal = error(id, -32031, code);
    refusal["error"]["data"] = market_fault(code, buyer);
    Response::Json(refusal)
}

#[cfg(test)]
pub(super) fn reply(
    m: &mut Market,
    actor: Option<&str>,
    sponsor: bool,
    sessions: &mut [Session],
    cache: &mut RouterCache,
    request: Value,
) -> Option<Value> {
    let response = dispatch(m, actor, sponsor, sessions, cache, request)?;
    if let Response::Json(value) = response {
        return Some(value);
    }
    let mut bytes = Vec::new();
    Catalog::new(actor).write(&mut bytes, response).unwrap();
    Some(serde_json::from_slice(&bytes).unwrap())
}

pub(super) fn write_reply(output: &mut impl Write, response: &Value) -> io::Result<()> {
    let mut output = io::BufWriter::with_capacity(8192, output);
    serde_json::to_writer(&mut output, response)?;
    output.write_all(b"\n")?;
    output.flush()
}

pub(crate) fn recycle_input(line: &mut Vec<u8>, previous_large: &mut bool, limit: usize) {
    if line.len() > limit {
        *line = Vec::new();
        *previous_large = false;
        return;
    }
    let large = line.len() > LARGE_FRAME;
    let capacity = line.capacity();
    if capacity > limit + 1 || (capacity > LARGE_FRAME && !(large && *previous_large)) {
        *line = Vec::new();
    } else if capacity > 8192 && capacity > 4 * line.len() {
        *line = if large { Vec::with_capacity(line.len().next_power_of_two()) } else { Vec::new() };
    }
    *previous_large = large;
}

pub fn serve(folder: &str, options: &[String]) -> Result<(), String> {
    const USAGE: &str = "wtn FOLDER mcp [--market-fds NEEDS_FD DEALS_FD [--market-peer FOLDER]] [--new-names 1] [--sessions 2..256] [--as WHO | --sponsor WHO | --buyer WHO POINTS | --ledger-buyer WHO POINTS]";
    let (pin, options) = match options {
        [flag, needs, deals, rest @ ..] if flag == "--market-fds" => {
            let (peer, rest) = match rest {
                [option, peer, tail @ ..] if option == "--market-peer" => (Some(peer.as_str()), tail),
                _ => (None, rest),
            };
            (Some((peer, needs, deals)), rest)
        }
        _ => (None, options),
    };
    let (new_names, options) = match options {
        [flag, v, rest @ ..] if flag == "--new-names" && v == "1" => (true, rest),
        _ => (false, options),
    };
    let (count, options) = match options {
        [flag, n, rest @ ..] if flag == "--sessions" => {
            let count = n.parse::<usize>().ok().filter(|v| (2..=256).contains(v)).ok_or(USAGE)?;
            (count, rest)
        }
        _ => (1, options),
    };
    let mut buyer_remaining = None;
    let mut ledger_limit = None;
    let sponsor = options.first().is_some_and(|s| s == "--sponsor");
    let actor = match options {
        [] => None,
        [flag, who, limit] if matches!(flag.as_str(), "--buyer" | "--ledger-buyer") && name(who) => {
            buyer_remaining = Some(limit.parse::<u64>().map_err(|_| USAGE)?);
            if flag == "--ledger-buyer" {
                ledger_limit = buyer_remaining;
            }
            Some(who.as_str())
        }
        [flag, who] if (flag == "--as" || sponsor) && name(who) => Some(who.as_str()),
        _ => return Err(USAGE.into()),
    };
    let mut m = match pin {
        Some((peer, needs, deals)) => market::pin::Pair::connect(folder, peer, needs, deals)
            .map_err(|code| market_fault(code, buyer_remaining.is_some()).to_string())?,
        None if actor.is_some() => Market::open(folder)?,
        None => Market::connect(folder),
    };
    m.deals = m.deals.with_sync().with_batched_snapshots().with_only_marks();
    m.needs = m.needs.with_sync().with_only_marks();
    let mut sessions: Vec<_> =
        (0..count).map(|i| Session { slot: (count > 1).then_some(i as u8), ..Session::default() }).collect();
    let inbox = (count > 1).then(|| turns::Inbox::open(count));
    let mut frames = if inbox.is_none() { Some(turns::Frames::stdin()) } else { None };
    let mut cache =
        RouterCache { new_names, inbox: inbox.clone(), buyer_remaining, ledger_limit, ..RouterCache::default() };
    let mut catalog = Catalog::new(actor);
    loop {
        let frame = if let Some(frames) = &mut frames {
            let frame = frames.next()?;
            cache.input_waiting = frames.is_waiting();
            frame
        } else {
            inbox.as_ref().unwrap().take()?
        };
        let responses = match frame {
            None => {
                m.deals.finish_snapshot();
                return Ok(());
            }
            Some(Ok(request)) => turns::together(&mut m, inbox.as_deref(), request, turns::HELD, |m, request| {
                let id = turns::cancellable(&request).cloned();
                let response = dispatch(m, actor, sponsor, &mut sessions, &mut cache, request);
                let is_cancelled = match (id, &mut frames, &inbox) {
                    (Some(id), Some(frames), _) => frames.is_cancelled(&id)?,
                    (Some(_), _, Some(inbox)) => inbox.is_cancelled(),
                    _ => false,
                };
                Ok(response.filter(|_| !is_cancelled))
            })?,
            Some(Err(refusal)) => vec![Response::Json(refusal)],
        };
        let fault = m.named.pin.as_ref().and_then(|p| p.current().err());
        for response in responses {
            let response = if let Some(code) = fault {
                let id = match &response {
                    Response::Json(value) => &value["id"],
                    Response::Call { id, .. } | Response::List { id, .. } => id,
                };
                market_error(id, code, buyer_remaining.is_some())
            } else {
                response
            };
            catalog.write(&mut io::stdout().lock(), response).map_err(|e| {
                json!({"error":"reply_failed","because":e.to_string(),"outcome":"unknown","retry":false,"next":"reconcile"}).to_string()
            })?;
        }
    }
}

#[test]
fn repeated_frames_reuse_storage_until_size_class_changes() {
    use std::io::{BufReader, Read};
    let mut line = Vec::new();
    let mut previous = false;
    let mut frame = |len, retained, stable| {
        let mut input =
            BufReader::with_capacity(997, std::io::repeat(b'a').take((len - 1) as u64).chain(&b"\nnext\n"[..]));
        let before = line.as_ptr();
        assert_eq!(crate::read_frame(&mut input, &mut line, LIMIT).unwrap(), len);
        assert_eq!(line.len(), len);
        assert!(line.ends_with(b"\n"));
        assert_eq!(std::io::read_to_string(input).unwrap(), "next\n");
        recycle_input(&mut line, &mut previous, LIMIT);
        assert_eq!(line.capacity(), retained);
        if stable {
            assert_eq!(line.as_ptr(), before);
        }
    };
    frame(70000, 0, false);
    frame(70000, 128 << 10, false);
    for n in [70000, 100000, 128 << 10] {
        frame(n, 128 << 10, true);
    }
    frame((128 << 10) + 1, 256 << 10, false);
    frame(200000, 256 << 10, true);
    frame(256 << 10, 256 << 10, true);
    frame((256 << 10) + 1, LIMIT + 1, false);
    frame(LIMIT, LIMIT + 1, true);
    frame(1024, 0, false);
}

#[test]
fn router_input_recycles_bursts_and_drops_excess_capacity() {
    let mut large = false;
    for (capacity, n, retained) in [
        (8192, 1, 8192),
        (32768, 8192, 32768),
        (32768, 8191, 0),
        (65536, 16384, 65536),
        (131072, 70000, 0),
        (131072, 70000, 131072),
        (LIMIT, 70000, 131072),
        (LIMIT, LIMIT, LIMIT),
        (LIMIT, 128, 0),
        (LIMIT + 1, LIMIT, 0),
        (LIMIT + 1, LIMIT, LIMIT + 1),
        (LIMIT + 2, LIMIT, 0),
        (LIMIT + 1, LIMIT + 1, 0),
    ] {
        let mut line = Vec::with_capacity(capacity);
        line.resize(n, 0);
        recycle_input(&mut line, &mut large, LIMIT);
        assert_eq!(line.capacity(), retained);
        assert_eq!(large, (LARGE_FRAME + 1..=LIMIT).contains(&n));
    }
}

#[test]
fn wire_reply_handles_short_writes_and_flushes_each_line() {
    #[derive(Default)]
    struct Sink {
        bytes: Vec<u8>,
        flushes: usize,
        fail_at: Option<usize>,
        fail_flush: bool,
    }
    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let left = self.fail_at.unwrap_or(usize::MAX) - self.bytes.len();
            if left == 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let n = buf.len().min(7).min(left);
            self.bytes.extend_from_slice(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            if self.fail_flush {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            Ok(())
        }
    }
    let large = json!({"name":"a".repeat(20000),"nested":["한글\n\t\\\"\u{0001}".repeat(2000)]});
    let mut sink = Sink::default();
    for (i, value) in [large.clone(), json!({"id":42})].iter().enumerate() {
        write_reply(&mut sink, value).unwrap();
        assert_eq!(sink.flushes, i + 1);
        assert_eq!(sink.bytes, format!("{value}\n").as_bytes());
        sink.bytes.clear();
    }
    for (fail_at, fail_flush) in [(Some(0), false), (Some(8193), false), (None, true)] {
        let mut sink = Sink { fail_at, fail_flush, ..Sink::default() };
        assert_eq!(write_reply(&mut sink, &large).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }
}
