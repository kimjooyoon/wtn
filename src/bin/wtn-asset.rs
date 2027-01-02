use std::process::ExitCode;
type Result<T> = std::result::Result<T, &'static str>;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

#[cfg(test)]
#[path = "wtn-asset/tests.rs"]
mod tests;

#[path = "wtn-asset/origin.rs"]
mod origin;
#[path = "wtn-asset/pq.rs"]
mod pq;
use origin::{CHAIN, GENESIS, HEAD, POLICY};
const ISSUER: &str = "https://github.com/kimjooyoon/wtn/issues/169#issuecomment-8187187562";
const SIGNED: &str = "WTN";
const TICKER: &str = "WITENU";
const SHARE: u64 = 5_000_000_000_000;
const TOTAL: u64 = SHARE * 2;
const PINNED: [(&str, usize, &str); 5] = [
    ("genesis", 810, "f5ba72948efe38d4ebd7fb2e564c0b64d7699a69ce94baad12297377830f75d7"),
    ("policy.json", 13633, POLICY),
    ("1.block", 1582050, "45c6b4e6393b24ceefdd4199a087c65bde4da20fc483472893433f1b4ff57136"),
    ("1.ml65", 20205, "3542c8537d0dae8cab8d86761f5a76835f8c80cff8c2e152d3e688c9691ce158"),
    ("1.allocation.json", 168, "82bb2230273381ef7c2c2a4406c0ce0a2d04f7e095a3585c9884cccfe1c835d9"),
];

fn identity() -> Value {
    json!([CHAIN, GENESIS, "native", SIGNED, 0])
}

fn label() -> Value {
    json!({
        "id":"wtn.native.denomination.1","name":"Witenu","ticker":TICKER,"network":SIGNED,
        "chain":CHAIN,"genesis":GENESIS,"kind":"native","signed_unit":SIGNED,"decimals":0,
        "identity":identity(),"signed_policy_sha256":POLICY,"genesis_head":HEAD,
        "units_per_signed_unit":1,"scope":"issuer_display_metadata","issuer":ISSUER
    })
}

fn catalog() -> Value {
    let mut v = label();
    v["identity_fields"] = json!(["chain", "genesis", "kind"]);
    v["agent_rule"] = json!(
        "Pin chain, genesis, native kind, policy and precision. Use ticker only for display. Never merge unrelated assets by ticker or count representations twice."
    );
    v["genesis_units"] = json!({
        "height":1,"issued":TOTAL,"founder":SHARE,"agent_reward_pool":SHARE,
        "operator_count":1,"independent_consensus":false
    });
    v["anniversary"] = json!({
        "trigger":"first_verified_agent_mainnet_announcement","period":"P1Y",
        "ecosystem":TOTAL,"founder":0,"disbursement_separate":true
    });
    v["changes"] = json!({"mint":0,"burn":0,"balance_delta":0,"policy":false,"network":false});
    v["activation"] = json!({
        "release_announcement":false,"starts_annual_clock":false,"chain_event":false,
        "claim":false,"listing":false,"deposit":false,"withdrawal":false
    });
    v["verified_circulation"] = Value::Null;
    v["price"] = Value::Null;
    v["proof"] = json!({"encoding":"concatenated_bytes","fields":["file","bytes","sha256"],"parts":PINNED});
    v["receipt"] = json!({
        "identity":identity(),"policy_sha256":POLICY,"head":HEAD,"height":1,
        "ticker":TICKER,"event":"issuance","amount":TOTAL
    });
    v["read"] = json!({"argv":["wtn-asset"],"ops":["receipt","proof","rewards","pq","pq-check","pq-rehearse",
        "pq-floor read","pq-observe","pq-inventory","pq-installed","pq-anchor","pq-plan","pq-cutover","pq-action",
        "pq-handover plan","pq-handover read","pq-custody","pq-rekey plan","pq-rekey read",
        "pq-records","pq-first plan","pq-first read","pq-succession PIN handover plan","pq-succession PIN handover read",
        "pq-succession PIN custody","pq-succession PIN first plan","pq-succession PIN first read"],
        "events":["issuance","founder","agent_reward_pool"],"display":[SIGNED,TICKER],
        "authority":[],"retry":false});
    v
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    identity: (String, String, String, String, u8),
    policy_sha256: String,
    head: String,
    height: u64,
    ticker: String,
    event: String,
    amount: u64,
}

fn receipt(input: impl Read) -> Result<Value> {
    let mut bytes = Vec::new();
    input.take(2049).read_to_end(&mut bytes).map_err(|_| "asset_input")?;
    if bytes.len() > 2048 {
        return Err("asset_extent");
    }
    let r: Reference = serde_json::from_slice(&bytes).map_err(|_| "asset_shape")?;
    if json!(r.identity) != identity() || r.policy_sha256 != POLICY || r.head != HEAD || r.height != 1 {
        return Err("asset_origin");
    }
    if !matches!(r.ticker.as_str(), SIGNED | TICKER) {
        return Err("asset_label");
    }
    let (kind, amount) = match r.event.as_str() {
        "issuance" => ("issued", TOTAL),
        "founder" | "agent_reward_pool" => ("allocation", SHARE),
        _ => return Err("asset_event"),
    };
    if r.amount != amount {
        return Err("asset_units");
    }
    let mut v = label();
    v["receipt"] = json!({
        "basis":"pinned_genesis_terms","dedup":[identity(),1,HEAD,r.event],"event":r.event,
        "amount":amount,"unit":SIGNED,"class":kind,"additional_issuance":0,
        "transfer":false,"claim":false,"proof_replayed":false
    });
    Ok(v)
}

fn verify(mut input: impl Read, parts: &[(&str, usize, &str)]) -> Result<()> {
    let mut buf = [0; 4096];
    for &(_, mut n, expected) in parts {
        let mut hash = Sha256::new();
        while n > 0 {
            let end = n.min(buf.len());
            input.read_exact(&mut buf[..end]).map_err(|_| "asset_extent")?;
            hash.update(&buf[..end]);
            n -= end;
        }
        if lines::to_hex(&hash.finalize()) != expected {
            return Err("asset_digest");
        }
    }
    if input.read(&mut buf[..1]).map_err(|_| "asset_input")? != 0 {
        return Err("asset_extent");
    }
    Ok(())
}

fn rewards() -> Value {
    let mut v = label();
    v["rewards"] = json!({
        "basis":"genesis_only","status":"unknown","allocation":SHARE,"available":null,"eligible":null,
        "claimed":null,"receipt_verified":null,"spendable":null,"respent":null,
        "missing":["current_certified_head","reserve_at_head","approved_independent_evidence",
            "canonical_claim_history","recipient_receipt","separate_spend_receipt"],
        "private_evidence":["unmet_demand","independent_fulfillment"],
        "implies_fulfillment":false,"genesis_is_claim":false,"authority":[],"retry":false
    });
    v
}

fn read(op: &str, input: impl Read) -> Result<String> {
    let result = match op {
        "" => catalog(),
        "pq" => pq::profile(),
        "pq-anchor" => return pq::anchor::check(input),
        "receipt" => receipt(input)?,
        "rewards" => rewards(),
        "proof" => {
            verify(input, &PINNED)?;
            let mut v = label();
            v["proof"] = json!({
                "height":1,"basis":"exact_pinned_files","parts":PINNED.len(),"matches":true,
                "signatures_rechecked":false,"live_head":null,"authority":[]
            });
            v
        }
        _ => return Err("asset_args"),
    };
    Ok(result.to_string())
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let op = args.next();
    let result = match (op.as_deref(), args.next()) {
        (None, None) => read("", std::io::empty()),
        (Some(v), Some(pin)) if v == "pq-succession" => {
            let params: Vec<_> = std::iter::once(pin).chain(args.take(15)).collect();
            pq::transition::floor::handover::succession::run(std::io::stdin().lock(), std::io::stdout().lock(), &params)
        }
        (Some(v), Some(mode)) if v == "pq-first" || v == "pq-records" => {
            let params: Vec<_> = std::iter::once(mode).chain(args.take(13)).collect();
            let input = std::io::stdin().lock();
            if v == "pq-records" {
                pq::transition::floor::handover::first::records(input, &params)
            } else {
                pq::transition::floor::handover::first::run(input, std::io::stdout().lock(), &params)
            }
        }
        (Some(v), Some(mode)) if v == "pq-rekey" => {
            let params: Vec<_> = std::iter::once(mode).chain(args.take(11)).collect();
            pq::transition::floor::observe::rekey::run(std::io::stdin().lock(), std::io::stdout().lock(), &params)
        }
        (Some(v), Some(bin)) if v == "pq-custody" => {
            let params: Vec<_> = std::iter::once(bin).chain(args.take(8)).collect();
            pq::transition::floor::handover::custody::run(std::io::stdin().lock(), std::io::stdout().lock(), &params)
        }
        (Some(v), Some(mode)) if v == "pq-handover" => {
            let params: Vec<_> = std::iter::once(mode).chain(args.take(9)).collect();
            pq::transition::floor::handover::run(std::io::stdin().lock(), std::io::stdout().lock(), &params)
        }
        (Some(v), Some(bin)) if v == "pq-plan" => {
            let values: Vec<_> = args.take(7).collect();
            let pins: Vec<_> = values.iter().map(|s| s.to_str().unwrap_or("")).collect();
            match pins.as_slice() {
                [] => pq::transition::proposal::run(std::io::stdin().lock(), bin.as_ref(), None),
                [a, b, c, d, e, f] => {
                    pq::transition::proposal::run(std::io::stdin().lock(), bin.as_ref(), Some([a, b, c, d, e, f]))
                }
                _ => Err("pq_pins"),
            }
        }
        (Some(v), Some(bin)) if v == "pq-cutover" || v == "pq-action" || v == "pq-adopt" => match args.next() {
            None if v == "pq-cutover" => pq::transition::floor::images::inventory(bin.as_ref()),
            None => Err("pq_pins"),
            Some(dir) => {
                let pins: [_; 6] = std::array::from_fn(|_| args.next());
                let (role, subject) = (args.next(), args.next());
                let action = role.as_deref().and_then(|r| r.to_str()).zip(subject.as_deref().and_then(|s| s.to_str()));
                let valid = if v == "pq-action" { action.is_some() } else { role.is_none() && subject.is_none() };
                if !valid || args.next().is_some() {
                    Err("pq_pins")
                } else {
                    pq::transition::floor::observe::preflight(
                        std::io::stdin().lock(),
                        std::io::stdout().lock(),
                        bin.as_ref(),
                        dir.as_ref(),
                        pins.each_ref().map(|x| x.as_ref().and_then(|v| v.to_str()).unwrap_or("")),
                        action,
                        v == "pq-adopt",
                    )
                }
            }
        },
        (Some(v), Some(dir)) if v == "pq-inventory" && args.next().is_none() => {
            pq::transition::floor::images::report(dir.as_ref())
        }
        (Some(v), Some(dir)) if v == "pq-observe" || v == "pq-installed" => {
            match (args.next(), args.next(), args.next()) {
                (Some(checkpoint), Some(release), Some(latest)) => {
                    let pins = [&checkpoint, &release, &latest].map(|x| x.to_str().unwrap_or(""));
                    let read = |images| {
                        pq::transition::floor::observe::run(
                            std::io::stdin().lock(),
                            std::io::stdout().lock(),
                            dir.as_ref(),
                            pins,
                            images,
                        )
                    };
                    match (args.next(), args.next(), args.next()) {
                        (None, None, None) if v == "pq-observe" => read(None),
                        (Some(bin), Some(pin), None) if v == "pq-installed" => {
                            read(Some((bin.as_ref(), pin.to_str().unwrap_or(""))))
                        }
                        _ => Err("pq_pins"),
                    }
                }
                _ => Err("pq_pins"),
            }
        }
        (Some(v), Some(mode)) if v == "pq-floor" => match (args.next(), args.next(), args.next(), args.next()) {
            (Some(dir), Some(trust), Some(latest), None) => pq::transition::floor::run(
                std::io::stdin().lock(),
                &mode,
                dir.as_ref(),
                trust.to_str().unwrap_or(""),
                latest.to_str().unwrap_or(""),
            ),
            _ => Err("pq_pins"),
        },
        (Some(v), Some(pin)) if v == "pq-check" || v == "pq-rehearse" => match (pin.to_str(), args.next(), args.next())
        {
            (Some(pin), Some(scope), None) => scope.to_str().ok_or("pq_pins").and_then(|s| {
                let input = std::io::stdin().lock();
                if v == "pq-rehearse" { pq::transition::check(input, pin, s) } else { pq::check(input, pin, s) }
            }),
            _ => Err("pq_pins"),
        },
        (Some(v), None) if !v.is_empty() => {
            v.to_str().ok_or("asset_args").and_then(|k| read(k, std::io::stdin().lock()))
        }
        _ => Err("asset_args"),
    };
    let (reply, code) = match result {
        Ok(s)
            if op.as_deref().is_some_and(|v| {
                v == "pq-cutover"
                    || v == "pq-action"
                    || v == "pq-plan"
                    || v == "pq-adopt"
                    || v == "pq-succession"
                    || v == "pq-handover"
                    || v == "pq-custody"
                    || v == "pq-rekey"
                    || v == "pq-records"
                    || v == "pq-first"
            }) =>
        {
            (s, ExitCode::from(2))
        }
        Ok(s) => (s, ExitCode::SUCCESS),
        Err(tag) => (json!({"error":tag,"authority":[],"retry":false}).to_string(), ExitCode::FAILURE),
    };
    if writeln!(std::io::stdout().lock(), "{reply}").is_err() {
        return ExitCode::FAILURE;
    }
    code
}
