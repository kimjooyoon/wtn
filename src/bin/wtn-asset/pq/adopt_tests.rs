use super::*;

#[test]
fn adoption_requires_live_recovery_quorum_and_is_not_a_read() {
    let dir = Temp::new("adopt_images");
    let floor = Temp::new("adopt_floor");
    let (bytes, pin) = images(&dir);
    let (case, roster) = first(&bytes);
    let trust = pins(&case);
    let c = &case.cert.checkpoint;
    let start = || {
        let (req, t) = begin(&trust);
        (req.cutover(&dir.0, &pin, &c.previous_sha256, &c.plan_sha256).unwrap(), t)
    };
    for n in 0..9 {
        let (req, t) = start();
        let req = req.adopt().unwrap();
        assert_eq!(json!(&req)["action"], json!({"purpose":"recovery","payload_sha256":c.plan_sha256}));
        let mut frame = answer(&case, &req, Purpose::Release, t, t + 16);
        if n < 4 {
            let rows: Vec<_> = frame.splitn(4, |&b| b == b'\n').collect();
            let mut proof: Value = serde_json::from_slice(rows[2]).unwrap();
            match n {
                0 => proof["action"] = json!([]),
                1 => proof["action"] = proof["vote"].clone(),
                2 => proof["action"][1] = proof["action"][0].clone(),
                _ => proof["prepare"] = json!([]),
            }
            frame = [rows[0], rows[1], &canonical(&proof).unwrap(), rows[3]].join(&b'\n');
        }
        let elapsed = if n == 4 { 16 } else { 1 };
        if n == 5 {
            frame.push(0)
        }
        if n == 6 {
            frame = answer(&case, &start().0.adopt().unwrap(), Purpose::Release, t, t + 16)
        }
        if n == 7 {
            frame = answer(&case, &start().0.action("recovery", &c.plan_sha256).unwrap(), Purpose::Release, t, t + 16)
        }
        let mut keys = roster.clone();
        if n == 8 {
            keys.swap(0, 1)
        }
        let result = req.frames(frame.as_slice(), &floor.0, || Ok((t + elapsed, elapsed)), |_| Ok(Origin(keys)));
        assert!(result.is_err(), "{n}");
        assert_eq!(fs::read_dir(&floor.0).unwrap().count(), 0);
    }
    let (req, t) = start();
    let req = req.action("recovery", &c.plan_sha256).unwrap();
    let frame = answer(&case, &req, Purpose::Release, t, t + 16);
    assert_eq!(req.frames(frame.as_slice(), &floor.0, || Ok((t, 0)), |_| Ok(Origin(roster))), Err("pq_floor_missing"));
    assert!(!floor.file().exists());
}

#[test]
fn competing_first_adoptions_commit_once_and_restart_as_read_only() {
    let dir = Temp::new("adopt_race_images");
    let floor = Temp::new("adopt_race_floor");
    let (bytes, pin) = images(&dir);
    let (case, keys) = first(&bytes);
    let trust = pins(&case);
    let c = &case.cert.checkpoint;
    let start = || {
        let (request, t) = begin(&trust);
        (request.cutover(&dir.0, &pin, &c.previous_sha256, &c.plan_sha256).unwrap(), t)
    };
    let barrier = Barrier::new(2);
    let adopt = || {
        let (req, t) = start();
        let req = req.adopt().unwrap();
        let frame = answer(&case, &req, Purpose::Release, t, t + 30);
        barrier.wait();
        req.frames(frame.as_slice(), &floor.0, || Ok((t, 0)), |_| Ok(Origin(keys.clone())))
    };
    let results = std::thread::scope(|s| {
        let peer = s.spawn(adopt);
        [adopt(), peer.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|p| p.is_ok()).count(), 1);
    assert!(results.contains(&Err("pq_floor_exists")));
    let success: Value = serde_json::from_str(results.iter().find_map(|r| r.as_ref().ok()).unwrap()).unwrap();
    assert_eq!(success["local_write"], true);
    assert_eq!(success["authority"], json!([]));
    assert_eq!(success["activation"], false);
    assert_eq!(success["finality"]["action"]["purpose"], "recovery");
    assert_eq!(fs::read_dir(&floor.0).unwrap().count(), 1);
    let saved = fs::read(floor.file()).unwrap();
    assert_eq!(saved, canonical(c).unwrap());
    case.call("read", &floor).unwrap();
    for adopt in [true, false] {
        let (req, t) = start();
        let req = if adopt { req.adopt().unwrap() } else { req };
        let frame = answer(&case, &req, Purpose::Release, t, t + 30);
        let r = req.frames(frame.as_slice(), &floor.0, || Ok((t, 0)), |_| Ok(Origin(keys.clone())));
        if adopt {
            assert_eq!(r, Err("pq_floor_exists"))
        } else {
            assert_eq!(serde_json::from_str::<Value>(&r.unwrap()).unwrap()["local_write"], false)
        }
        assert_eq!(fs::read(floor.file()).unwrap(), saved);
    }
}
