use super::*;

fn packet(trials: &Trials, run: &str, answers: &Value) -> Value {
    let p: Value = serde_json::from_str(&trials.say(&["pack", run, &answers.to_string()])).unwrap();
    let file = p["packed"].as_str().unwrap();
    let checked = lines(&trials.run(&["check", file]));
    let id = p["review"]["id"].as_str().unwrap();
    assert_eq!(p["next"], json!([env!("CARGO_BIN_EXE_wtn-trial"), "accept-reviewed", id, file]));
    assert_eq!(p["review"], checked[0]["review"]);
    assert_eq!(p["review"], json!({"v":1,"id":id,"orders_again":answers["orders_again"],"budget":answers["budget"]}));
    assert_eq!(checked[0]["accepted"], run);
    p
}

fn submit(trials: &Trials, packets: &[&Value]) -> Command {
    let mut command = trials.command(&["accept-reviewed"]);
    for p in packets {
        command.args([p["review"]["id"].as_str().unwrap(), p["packed"].as_str().unwrap()]);
    }
    command
}

#[test]
#[ignore = "a measurement"]
fn reviewed_intake_cost() {
    use std::io::Read;
    use std::time::Instant;
    fn finish(mut process: std::process::Child) -> (Vec<u8>, u64) {
        let mut stdout = Vec::new();
        let read = process.stdout.take().unwrap().read_to_end(&mut stdout);
        let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
        let pid = process.id() as libc::pid_t;
        let mut status = 0;
        while unsafe { libc::wait4(pid, &mut status, 0, &mut usage) } != pid {
            assert_eq!(std::io::Error::last_os_error().kind(), std::io::ErrorKind::Interrupted);
        }
        read.unwrap();
        assert_eq!(status, 0);
        (stdout, usage.ru_maxrss as u64 * if cfg!(target_os = "macos") { 1 } else { 1024 })
    }
    let trials = Trials::new("review-cost");
    let packets: Vec<_> = (0..32)
        .map(|i| {
            let team = trials.subject_of("outside", "reorder", &format!("cost{i:02}-1"));
            let run = team.run.clone();
            team.judged();
            serde_json::from_str::<Value>(&trials.say(&["pack", &run, &answers().to_string()])).unwrap()
        })
        .collect();
    let mut samples = Vec::new();
    for width in [1, 32] {
        let batch: Vec<_> = packets[..width].iter().collect();
        let input: u64 = batch.iter().map(|p| p["bytes"].as_u64().unwrap()).sum();
        let route: u64 =
            if width == 1 { 0 } else { batch.iter().map(|p| p["bytes"].as_u64().unwrap().min(1024)).sum() };
        let mut times = [Vec::new(), Vec::new()];
        let mut memory = times.clone();
        for round in 0..8 {
            let mut prior = None;
            for lane in [round % 2, 1 - round % 2] {
                let mut command = if lane == 0 {
                    let mut c = trials.command(&["accept"]);
                    c.args(batch.iter().map(|p| p["packed"].as_str().unwrap()));
                    c
                } else {
                    submit(&trials, &batch)
                };
                command.env("WTN_INTAKE", "1").stdout(Stdio::piped());
                let start = Instant::now();
                let (stdout, peak) = finish(command.spawn().unwrap());
                let ns = start.elapsed().as_nanos() as u64;
                let summary: Value =
                    serde_json::from_str(std::str::from_utf8(&stdout).unwrap().lines().last().unwrap()).unwrap();
                assert_eq!(
                    summary["intake"],
                    json!({"v":1,"judged":width,"runs":width,"created":width,"input_bytes":input,"route_bytes":route,"stored_bytes":0})
                );
                if let Some(first) = prior.replace(stdout) {
                    assert_eq!(&first, prior.as_ref().unwrap());
                }
                for p in &batch {
                    let dest = p["destination"].as_str().unwrap();
                    assert_eq!(fs::read(dest).unwrap(), fs::read(p["packed"].as_str().unwrap()).unwrap());
                }
                fs::remove_dir_all(trials.0.join("taken")).unwrap();
                if round > 0 {
                    times[lane].push(ns);
                    memory[lane].push(peak);
                }
            }
        }
        let mid = |mut values: Vec<u64>| {
            values.sort_unstable();
            values[3]
        };
        let ns = times.clone().map(mid);
        let rss = memory.clone().map(mid);
        samples.push(json!({"n":width,"input":input,"route":route,"ns":ns,"rss":rss,"samples":[times,memory]}));
        for (lane, word) in ["accept", "reviewed"].iter().enumerate() {
            println!("measured outside.{word}.{width}.time {} ns", ns[lane]);
            println!("measured outside.{word}.{width}.peak {} bytes", rss[lane]);
        }
    }
    println!("review={}", json!(samples));
}

#[test]
fn changed_answers_require_a_new_review_and_identical_ones_stop_after_one_write() {
    let trials = Trials::new("repack");
    let mut declined = answers();
    declined["orders_again"] = false.into();
    declined["budget"] = "none".into();
    let mut sample = answers();
    sample["because"] = "one line: why adopted or left".into();
    let points = |n: u64| {
        let mut a = answers();
        a["budget"] = n.into();
        a
    };
    let values = [declined, sample, points(20), points(90), answers()];
    let mut changed = 0;
    let mut identical = 0;
    for i in 0..9 {
        let name = format!("review{i}-1");
        let run = format!("reorder/outside/{name}");
        let team = trials.subject_of("outside", "reorder", &name);
        match i / 3 {
            0 => (),
            1 => {
                for release in &RELEASES {
                    assert!(team.say("ci", &suite(release.name, &INPUTS, release.right)).contains("green"));
                }
            }
            _ => right_reorder(&team),
        }
        let judged = team.judged();
        assert_eq!(judged["right"], i >= 6);
        let dest = trials.0.join(format!("taken/reorder/{name}.run"));
        for (a, b) in [(0, 1), (1, 0), (2, 3), (3, 2), (1, 4)] {
            let prior = packet(&trials, &run, &values[a]);
            let current = packet(&trials, &run, &values[b]);
            assert_eq!(prior["packed"], current["packed"]);
            assert_ne!(prior["next"], current["next"]);
            if a == 2 || a == 3 {
                assert_eq!(prior["bytes"], current["bytes"]);
            }
            let out = submit(&trials, &[&prior]).env("WTN_INTAKE", "1").output().unwrap();
            assert_eq!(code(&out), "review_changed");
            let rows = lines(&out);
            assert_eq!(rows[0]["next"], "wtn-trial check FILE");
            assert_eq!(rows[1]["intake"]["created"], 0);
            assert_eq!(rows[1]["intake"]["input_bytes"], current["bytes"]);
            assert!(!dest.exists());
            changed += 1;
        }
        for answers in &values[..4] {
            let prior = packet(&trials, &run, answers);
            assert_eq!(packet(&trials, &run, answers), prior);
            let out = submit(&trials, &[&prior]).output().unwrap();
            assert!(out.status.success(), "{out:?}");
            assert_eq!(lines(&out)[0]["review"], prior["review"]);
            assert_eq!(fs::read(&dest).unwrap(), fs::read(prior["packed"].as_str().unwrap()).unwrap());
            let replay = submit(&trials, &[&prior]).output().unwrap();
            assert!(!replay.status.success());
            assert_collision(&lines(&replay)[0], "stored", "same", "stop");
            fs::remove_file(&dest).unwrap();
            identical += 1;
        }
    }
    assert_eq!((changed, identical), (45, 36));
}

#[test]
fn review_binds_the_destination_and_preserves_independent_groups() {
    let trials = Trials::new("review-groups");
    let [a, b, g] = alternatives(&trials);
    let run = act(&trials, "reorder", "beta-1").0;
    let other = packet(&trials, &run, &answers());
    let check = |file: &Path| {
        let row = &lines(&trials.run(&["check", file.to_str().unwrap()]))[0];
        json!({"packed":file,"review":row["review"]})
    };
    let (first, second, copy) = (check(&a), check(&b), check(&g));
    assert_eq!(first["review"], copy["review"]);
    let shifted = trials.0.join("moved");
    let out = submit(&trials, &[&first]).env("WTN_OUTSIDE", &shifted).output().unwrap();
    assert_eq!(code(&out), "review_changed");
    assert!(!shifted.exists());
    let bad = submit(&trials, &[&first]).arg("oops").output().unwrap();
    assert_eq!(code(&bad), "review_changed");
    assert!(!trials.0.join("taken").exists());
    let conflict = lines(&submit(&trials, &[&first, &second]).output().unwrap());
    for row in &conflict[..2] {
        assert_collision(row, "batch", "different", "review");
    }
    let dest = trials.0.join("taken/reorder/acme-1.run");
    fs::copy(&b, &g).unwrap();
    let batch = submit(&trials, &[&copy, &other, &first]).output().unwrap();
    assert_eq!(code(&batch), "review_changed");
    let rows = lines(&batch);
    assert_eq!(rows[2]["refused"], "review_changed");
    assert_eq!(rows[1]["accepted"], run);
    assert_eq!(rows[3], json!({"files":3,"refused":2}));
    assert!(!dest.exists());
    fs::copy(&a, &g).unwrap();
    let batch = lines(&submit(&trials, &[&first, &copy]).output().unwrap());
    assert_collision(&batch[1], "batch", "same", "deduplicate");
    assert_eq!(fs::read(&dest).unwrap(), fs::read(&a).unwrap());
    assert_collision(&lines(&submit(&trials, &[&second]).output().unwrap())[0], "stored", "different", "review");
}
