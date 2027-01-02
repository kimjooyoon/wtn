use super::*;
use std::os::unix::fs::OpenOptionsExt;

pub(super) fn trust() -> Value {
    let mut t = cohort(1, true).map(|r| r.trust).into_iter().find(|t| t.purpose == Purpose::Checkpoint).unwrap();
    t.keys.truncate(3);
    t.end = 2;
    json!(t)
}

pub(super) fn authority(old: &[String; 3], retiring: &Value, proposal: &Value, image: &str) -> String {
    pin(&json!([
        "wtn.native.pq-succession.1",
        "wtn.native.ml-dsa-87.1",
        CHAIN,
        GENESIS,
        POLICY,
        crate::HEAD,
        crate::PINNED[3].2,
        pin(old),
        pin(retiring),
        pin(proposal),
        image
    ]))
}

#[test]
fn mandate_is_external_ordered_and_covers_the_whole_transition() {
    let mut s = Setup::new("mandate-pins");
    let image = s.pins[4].to_str().unwrap().to_owned();
    let good = s.mandate.clone();
    for wrong in [pin(&s.retirement), pin(&s.input), pin(&s.old), image.clone(), digest(&[3])] {
        s.mandate = wrong;
        assert_eq!(s.plan(), Err("pq_succession_pin"));
        assert_eq!(s.run("stage", 0, |_| panic!()), Err("pq_succession_pin"));
    }
    s.mandate = good;
    s.retirement["keys"].as_array_mut().unwrap().swap(0, 1);
    assert_eq!(s.plan(), Err("pq_succession_pin"));
    s.retirement = trust();
    let template = s.input.clone();
    s.input["approvals"].as_array_mut().unwrap().swap(1, 2);
    assert_eq!(s.plan(), Err("pq_succession_pin"));
    s.input = template.clone();
    s.mandate = authority(&s.old, &s.retirement, &s.input, &digest(&[7]));
    assert_eq!(s.plan(), Err("pq_succession_pin"));
    for i in 0..15 {
        let mut t = trust();
        s.input = template.clone();
        match i {
            0 => t["algorithm"] = json!("ML-DSA-65"),
            1 => t["version"] = json!(SUITE),
            2 => t["keys"] = json!(s.old),
            3 => t["keys"] = s.input["incoming"][5]["keys"].clone(),
            4 => t["keys"][2] = t["keys"][0].clone(),
            5 => t["threshold"] = json!(2),
            6 => t["end"] = json!(3),
            7 => t["start"] = json!(1),
            8 => t["purpose"] = json!("release"),
            9 => t["policy"] = json!(GENESIS),
            10 => t["chain"] = json!("other"),
            11 => t["keys"][1] = s.input["latest"]["keys"][0].clone(),
            12 => s.input["holders"][1]["keys"][0] = t["keys"][1].clone(),
            13 => t["override"] = json!(true),
            _ => t["keys"] = json!([]),
        }
        s.mandate = authority(&s.old, &t, &s.input, &image);
        s.retirement = t;
        assert!(s.run("stage", 0, |_| panic!()).is_err(), "{i}");
        assert!(!s.path().exists());
    }
}

#[test]
fn no_archive_retirement_can_enter_a_new_stage() {
    let s = Setup::new("retirement-proof");
    for i in 0..4 {
        let result = s.run("stage", 0, |q| {
            let mut all = response(&q, None);
            assert!(all.iter().flatten().all(|(_, row)| STANDARD.decode(row).unwrap().len() == 4627));
            match i {
                0 => all[0].truncate(2),
                1 => all[0] = all[4].clone(),
                2 => all[0][0].1 = STANDARD.encode(vec![7; SIGNATURE]),
                _ => all[0].swap(1, 2),
            }
            if i == 3 {
                all[0][1].0 = 1;
                all[0][2].0 = 2;
            }
            encode(&all)
        });
        assert!(result.is_err());
        assert!(!s.path().exists());
    }
}

#[test]
fn legacy_handover_replays_unchanged_without_a_write_route() {
    let s = Setup::new("historic-read");
    let bin = s.bin.0.clone().into_os_string();
    let base = format!("{}\n", s.input);
    let plan = handover::frames(
        &mut base.as_bytes(),
        vec![],
        &["plan".into(), bin.clone()],
        None,
        |_| Ok(Origin(s.old.clone())),
        |_| unreachable!(),
    )
    .unwrap();
    let v: Value = serde_json::from_str(&plan).unwrap();
    let stmt = &v["statement"];
    let name = "wtn.native.pq-handover.1";
    assert_eq!(stmt[0], name);
    assert_eq!(stmt[6], suite::NEXT);
    assert_ne!(v["candidate"][5], s.plan().unwrap()["candidate"][5]);
    let mut f = fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(s.path()).unwrap();
    let retained = canonical(stmt).unwrap();
    f.write_all(&retained).unwrap();
    drop(f);
    let mut args = vec!["read".into(), bin, s.dir.0.clone().into_os_string()];
    args.extend(v["candidate"].as_array().unwrap().iter().map(|s| OsString::from(s.as_str().unwrap())));
    let prompt = RefCell::new(vec![]);
    let fill = |q: Value| {
        assert_eq!(q["messages"].as_array().unwrap().len(), 1);
        let mut all = vec![];
        for i in 0..16 {
            let (epoch, role) = slot(i);
            let fresh = if i == 15 { q["challenge"].clone() } else { Value::Null };
            let subject = pin(&json!([name, stmt[10][i], pin(stmt), fresh]));
            let scope = Scope { purpose: role, height: 2, parent: crate::HEAD.into(), subject_sha256: subject };
            let data = canonical(&(name, CHAIN, GENESIS, POLICY, &stmt[11][i], scope)).unwrap();
            if i == 15 {
                assert_eq!(q["messages"][0][1], STANDARD.encode(&data));
            }
            let count = match i {
                0 | 4 | 5 | 9 | 15 => 3,
                10 => 4,
                _ => 1,
            };
            all.push(
                keys(epoch, role, i != 0)
                    .iter()
                    .take(count)
                    .enumerate()
                    .map(|(j, k)| {
                        let mut sig = vec![0; if i == 0 { SIGNATURE } else { 4627 }];
                        k.sign(&data, &mut sig).unwrap();
                        (j, STANDARD.encode(sig))
                    })
                    .collect(),
            );
        }
        encode(&all)
    };
    let reply = Response { fill: RefCell::new(Some(fill)), prompt: &prompt, bytes: Cursor::default() };
    let mut input = BufReader::new(base.as_bytes().chain(reply));
    let r = handover::frames(
        &mut input,
        Prompt(&prompt),
        &args,
        None,
        |_| Ok(Origin(s.old.clone())),
        |_| Ok((floor::observe::now().unwrap(), 0)),
    )
    .unwrap();
    let report: Value = serde_json::from_str(&r).unwrap();
    assert_eq!(report["local_write"], false);
    assert_eq!(report["signature_counts"][0], 3);
    args[0] = "stage".into();
    assert_eq!(handover::run(&[][..], vec![], &args), Err("pq_succession_required"));
    args[0] = "init".into();
    args.extend((1u8..=4).map(|i| OsString::from(digest(&[i]))));
    assert_eq!(handover::first::run(&[][..], vec![], &args), Err("pq_succession_required"));
    assert_eq!(fs::read(s.path()).unwrap(), retained);
}
