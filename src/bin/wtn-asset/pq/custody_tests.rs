use super::*;
use handover::custody::{
    self,
    opening::{Opening, reconstruct},
};
use lines::Document;

pub(super) fn fixture() -> (Value, Value, String) {
    let text = "deposit a 1000000000\ndeposit b 1000000000\n".repeat(5000);
    let mut ledger = deals::Ledger::default();
    for line in text.lines() {
        ledger.add(0, line).unwrap();
    }
    ledger.settle();
    let events = [String::new(), text];
    let deals = deals::Holder::of(&ledger, &events[1]).unwrap().checkpoint().hash();
    let event_id = wtn::json_digest(("wtn-chain-v2", &events)).unwrap().0;
    let state = format!(r#"{{"genesis":"{}","needs":[0,"{}"],"deals":"{}"}}"#, GENESIS, digest(b""), deals);
    let head = digest(format!(r#"["wtn-chain-v2",[1,"{GENESIS}",{state},"{event_id}"]]"#).as_bytes());
    let g = json!({"roots":["","deposit a"],"state":"deals-1 needs-sha256",
        "fixed":{"agents":["a","b"],"issued":ledger.issued,"ledger_hash":digest(events[1].as_bytes())}});
    let b = json!({"parent":GENESIS,"height":1,"state":serde_json::from_str::<Value>(&state).unwrap(),"events":events});
    (g, b, head)
}

pub(super) fn replay(g: &Value, b: &Value, head: &str) -> Result<Opening> {
    reconstruct(&canonical(g)?, &canonical(b)?, head, None)
}

#[test]
fn custody_recomputes_event_state_and_both_halves() {
    let (genesis, block, head) = fixture();
    let view = json!(replay(&genesis, &block, &head).unwrap());
    assert_eq!(view["issued"]["earned"], crate::TOTAL);
    assert_eq!(view["founder"]["earned"], crate::SHARE);
    assert_eq!(view["rewards"], view["founder"]);
    assert_eq!(view["checkpoint"], block["state"]["deals"]);
    let mut rounds = genesis.clone();
    rounds["state"] = json!("deals-1 needs-sha256 rounds-1");
    let events = wtn::json_digest(("wtn-chain-v3", &block["events"])).unwrap().0;
    let root = &view["checkpoint"].as_str().unwrap();
    let needs = digest(b"");
    let state = format!(r#"{{"genesis":"{GENESIS}","needs":[0,"{needs}"],"deals":"{root}"}}"#);
    let next = digest(format!(r#"["wtn-chain-v3",[1,"{GENESIS}",{state},"{events}"]]"#).as_bytes());
    let wrapped = json!({"round":3,"block":block});
    assert_eq!(json!(replay(&rounds, &wrapped, &next).unwrap())["events"], events);
    assert!(replay(&rounds, &wrapped, &head).is_err());
    for i in 0..12 {
        let (mut g, mut b, mut h) = (genesis.clone(), block.clone(), head.clone());
        match i {
            0 => g["fixed"]["agents"][1] = json!("a"),
            1 => g["fixed"]["issued"]["earned"] = json!(crate::TOTAL - 1),
            2 => g["fixed"]["ledger_hash"] = json!(digest(b"wrong")),
            3 => b["state"]["needs"][0] = json!(1),
            4 => b["state"]["deals"] = json!(digest(b"wrong")),
            5 => b["state"]["genesis"] = json!(digest(b"wrong")),
            6 => b["parent"] = json!(digest(b"wrong")),
            7 => b["height"] = json!(2),
            8 => h = digest(b"wrong"),
            9 => b["events"][0] = json!("partial"),
            10 | 11 => {
                let other = if i == 10 { "deposit a 1000000000" } else { "deposit b 999999999" };
                let text = b["events"][1].as_str().unwrap().replacen("deposit b 1000000000", other, 1);
                g["fixed"]["ledger_hash"] = json!(digest(text.as_bytes()));
                b["events"][1] = json!(text);
            }
            _ => unreachable!(),
        };
        let err = replay(&g, &b, &h).err().unwrap();
        if i == 10 {
            assert_eq!(err, "pq_opening_balance")
        }
        if i == 11 {
            assert_eq!(err, "pq_opening_issuance")
        }
    }
}

#[test]
fn custody_checks_policy_and_claim_when_genesis_has_no_fixed_allocation() {
    let (mut g, b, head) = fixture();
    let policy = json!({
        "chain": crate::CHAIN, "schema": "wtn.mainnet.genesis-policy.v1", "format": "wtn-chain-v2",
        "trust":{"operator_count":1,"independent_consensus":false},
        "genesis":{"total":crate::TOTAL,"allocations":[
            {"role":"founder","wallet":"reserve","amount":crate::SHARE,"share_bps":5000},
            {"role":"ecosystem_agent_rewards","wallet":"rewards","amount":crate::SHARE,"share_bps":5000}
        ]}
    });
    let claim =
        json!({"head":head,"height":1,"issued":crate::TOTAL,"founder":crate::SHARE,"agent_reward_pool":crate::SHARE});
    let raw = canonical(&b).unwrap();
    let read = |g: &Value, p: &Value, c: &Value| reconstruct(&canonical(g).unwrap(), &raw, &head, Some((p, c))).err();
    assert_eq!(read(&g, &policy, &claim), Some("pq_opening_genesis"));
    g.as_object_mut().unwrap().remove("fixed");
    assert_eq!(replay(&g, &b, &head).err(), Some("pq_opening_genesis"));
    assert_eq!(read(&g, &policy, &claim), Some("pq_opening_key"));
    for i in 0..11 {
        let (mut p, mut c) = (policy.clone(), claim.clone());
        let rows = &mut p["genesis"]["allocations"];
        let expected = match i {
            0..=5 => {
                match i {
                    0 => rows[0]["role"] = json!("ecosystem_agent_rewards"),
                    1 => rows[1]["wallet"] = json!("reserve"),
                    2 => rows[0]["amount"] = json!(crate::SHARE - 1),
                    3 => rows[1]["share_bps"] = json!(5001),
                    4 => p["trust"]["independent_consensus"] = json!(true),
                    _ => p["genesis"]["total"] = json!(crate::TOTAL + 1),
                }
                "pq_opening_policy"
            }
            _ => {
                let field = ["head", "height", "issued", "founder", "agent_reward_pool"][i - 6];
                c[field] = json!(0);
                "pq_opening_allocation"
            }
        };
        assert_eq!(read(&g, &p, &c), Some(expected));
    }
}

fn answer(prompt: Value) -> Lists {
    const DOMAIN: &str = "wtn.native.pq-custody.1";
    assert_eq!(prompt["id"], DOMAIN);
    assert_eq!(prompt["suite"], suite::NEXT);
    let bytes = STANDARD.decode(prompt["challenge"].as_str().unwrap()).unwrap();
    let q: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(q[0], DOMAIN);
    assert_eq!(q[1], "read_only");
    assert_eq!(q[3], 1);
    assert_eq!(q[4], crate::HEAD);
    assert_eq!(q[5]["rewards"]["earned"], crate::SHARE);
    assert_eq!(q[8].as_u64().unwrap() - q[7].as_u64().unwrap(), 90);
    let requests = prompt["messages"].as_array().unwrap();
    assert_eq!(requests.len(), 7);
    [4, 5, 8, 9, 13, 14, 15]
        .into_iter()
        .zip(requests)
        .map(|(i, r)| {
            let (epoch, role) = slot(i);
            let message = STANDARD.decode(r[1].as_str().unwrap()).unwrap();
            let m: Value = serde_json::from_slice(&message).unwrap();
            let subject = pin(&json!([DOMAIN, r[0], digest(&bytes)]));
            assert_eq!(m[0], DOMAIN);
            assert_eq!(m[5], json!({"purpose":role,"height":2,"parent":crate::HEAD,"subject_sha256":subject}));
            keys(epoch, role, true)
                .into_iter()
                .take(3)
                .enumerate()
                .map(|(j, k)| {
                    let mut sig = vec![0; 4627];
                    k.sign(&message, &mut sig).unwrap();
                    (j, STANDARD.encode(sig))
                })
                .collect()
        })
        .collect()
}

fn read(s: &Setup, history: &Lists, state: &Opening, age: u64, reply: impl FnOnce(Value) -> Vec<u8>) -> Result<Value> {
    let mut args = vec![s.bin.0.clone().into_os_string(), s.dir.0.clone().into_os_string()];
    args.extend_from_slice(&s.pins);
    let prompt = RefCell::new(vec![]);
    let mut data = s.prefix().into_bytes();
    data.extend(encode(history));
    let rest = Response { fill: RefCell::new(Some(reply)), prompt: &prompt, bytes: Cursor::default() };
    let mut input = BufReader::new(data.as_slice().chain(rest));
    let bytes = custody::frames(
        &mut input,
        Prompt(&prompt),
        &args,
        Some(&s.mandate),
        |_| Ok((Origin(s.old.clone()), state.clone())),
        |_| Ok((floor::observe::now().unwrap(), age)),
    )?;
    Ok(serde_json::from_str(&bytes).unwrap())
}

#[test]
fn custody_checks_archive_before_prompt_and_rechecks_after_restart() {
    let (g, b, head) = fixture();
    let opening = replay(&g, &b, &head).unwrap();
    let mut s = Setup::new("custody");
    let mut old = vec![];
    s.run("stage", 0, |q| {
        old = response(&q, None);
        encode(&old)
    })
    .unwrap();
    old.truncate(15);
    let original = fs::read(s.path()).unwrap();
    let mut wrong = old.clone();
    wrong[0].clear();
    assert!(read(&s, &wrong, &opening, 0, |_| panic!()).is_err());
    s.pins.swap(1, 2);
    assert_eq!(read(&s, &old, &opening, 0, |_| panic!()), Err("pq_handover_pins"));
    s.pins.swap(1, 2);
    let mut past = vec![];
    let r = read(&s, &old, &opening, 0, |q| {
        past = answer(q);
        encode(&past)
    })
    .unwrap();
    assert_eq!(r["signature_counts"], json!([3, 3, 1, 3, 1, 1, 3]));
    assert_eq!(r["archived"].as_array().unwrap().len(), 15);
    assert_eq!(r["opening"], json!(opening));
    assert_eq!(r["authority"], json!([]));
    for k in ["current", "issuer_authorized", "canonical_claims", "recipient_net", "distributable"] {
        assert!(r[k].is_null());
    }
    for k in ["activation", "local_write", "chain_write", "ready", "sign", "retry"] {
        assert_eq!(r[k], false);
    }
    for i in 0..14 {
        let refused = read(&s, &old, &opening, if i == 10 { 90 } else { 0 }, |q| {
            let mut rows = answer(q);
            match i {
                0..=6 => {
                    rows[i].pop();
                }
                7 => return encode(&past),
                8 => rows.swap(0, 1),
                9 => rows.swap(4, 5),
                10 => {}
                11 => rows[6][1] = rows[6][0].clone(),
                12 => return [encode(&rows), vec![0]].concat(),
                _ => fs::write(s.bin.0.join("extra"), []).unwrap(),
            }
            encode(&rows)
        });
        assert!(refused.is_err(), "{i}");
        assert_eq!(original, fs::read(s.path()).unwrap());
    }
}
