use super::*;

#[test]
fn overlapping_earnings_recover_lost_replies_and_reject_reused_batch_ends() {
    struct Trace {
        market: Market,
        sessions: [Session; 4],
        cache: RouterCache,
        keyed: bool,
        args: [Value; 4],
        rows: [Value; 4],
        keys: [Value; 4],
    }
    impl Trace {
        fn call(&mut self, slot: usize, name: &str, args: Value) -> Value {
            let req = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args,
                "_meta":{"io.github.kimjooyoon/session":slot,"io.github.kimjooyoon/structuredOnly":true}}});
            let mut reply = reply(&mut self.market, None, false, &mut self.sessions, &mut self.cache, req).unwrap();
            assert!(reply["result"].is_object(), "{reply}");
            reply["result"].take()
        }

        fn check(&mut self, slot: usize, revision: &Value) {
            let (ledger, current) = self.market.deals.read_versioned().unwrap();
            assert_eq!(revision, &current);
            let args = &self.args[slot];
            let full =
                batch_earnings(ledger, "m", &args["ids"], args["cost"].as_array().unwrap().clone(), true).unwrap();
            assert_eq!(self.rows[slot], full["rows"], "keyed={} slot={slot} revision={current}", self.keyed);
        }

        fn open(&mut self, slot: usize) {
            let mut out = self.call(slot, "earnings", self.args[slot].clone())["structuredContent"].take();
            self.keys[slot] = out["watch"].take();
            assert!(self.keys[slot].is_string());
            self.rows[slot] = out["rows"].take();
            self.check(slot, &out["revision"]);
        }

        fn group(&mut self, slots: &[usize], release: bool) -> Value {
            let watches: Vec<_> = slots.iter().map(|&slot| json!({"slot":slot,"watch":self.keys[slot]})).collect();
            self.call(0, "earnings_group", json!({"watches":watches,"keyed":self.keyed,"release":release}))
        }

        fn expired(&mut self, slots: &[usize]) {
            let error = self.group(slots, true);
            assert_eq!(error["isError"], true, "{slots:?} {error}");
            assert!(error["content"][0]["text"].as_str().unwrap().contains("earnings_watch_expired"));
        }

        fn poll(&mut self, slots: &[usize], release: bool) {
            let out = self.group(slots, release);
            let data = &out["structuredContent"];
            assert_eq!(data["slots"].as_array().unwrap().len(), slots.len(), "{out}");
            for (k, &slot) in slots.iter().enumerate() {
                let info = &data["slots"][k];
                assert_eq!(info[0], slot);
                assert_eq!(info[1].is_null(), release);
                if !release {
                    assert!(info[1].is_string());
                    self.keys[slot] = info[1].clone();
                }
                let positions: Vec<_> = if self.keyed {
                    let ranges = self.args[slot]["ids"]["ranges"].as_array().unwrap();
                    data["batch_ends"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|end| {
                            Some(
                                ranges
                                    .iter()
                                    .position(|r| {
                                        let start = r["first"].as_str().unwrap().parse::<u64>().unwrap();
                                        *end == start + r["count"].as_u64().unwrap() - 1
                                    })
                                    .unwrap(),
                            )
                        })
                        .collect()
                } else {
                    info[2]
                        .as_str()
                        .unwrap()
                        .split_whitespace()
                        .map(|p| (p != "-").then(|| p.parse().unwrap()))
                        .collect()
                };
                let rows = data["rows"].as_array().unwrap();
                assert_eq!(rows.len(), positions.len());
                for (row, pos) in rows.iter().zip(positions) {
                    let Some(pos) = pos else { continue };
                    let cost = self.args[slot]["cost"][pos]["cost"].as_i64().unwrap();
                    let mut full = row.as_array().unwrap().clone();
                    full.insert(5, cost.into());
                    full.insert(6, (row[4].as_i64().unwrap() - cost).into());
                    self.rows[slot][pos] = Value::Array(full);
                }
                self.check(slot, &data["revision"]);
            }
        }
    }

    for seed in 0..24 {
        let mut permutation = [0usize, 1, 2, 3];
        let mut k = seed;
        for i in 0..3 {
            permutation.swap(i, i + k % (4 - i));
            k /= 4 - i;
        }
        for (keyed, lose) in [(false, false), (false, true), (true, false), (true, true)] {
            eprintln!("seed={seed} keyed={keyed} lose={lose}");
            let dir = std::env::temp_dir().join(format!("wtn-overlap-{}-{keyed}-{lose}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("market.deals");
            let hash = format!("sha256-{}", deals::hash(b"x"));
            let mut text = format!("deposit p 1000\noffer src p 10 {hash}\nprove src m 78\n");
            std::fs::write(&path, &text).unwrap();
            let mut edit = |id: usize| {
                text.push_str(&format!("offer j{id:03} p 20 {hash}\nreuse j{id:03} m src\n"));
                std::fs::write(&path, &text).unwrap();
            };
            let args = |slot: usize, starts: [usize; 4], sizes: [usize; 4]| {
                let ranges = std::array::from_fn::<_, 4, _>(
                    |i| json!({"prefix":"j","first":format!("{:03}",starts[i]),"count":sizes[i]}),
                );
                let cost = std::array::from_fn::<_, 4, _>(|i| json!({"count":sizes[i],"cost":slot*11+i}));
                json!({"who":"m","summary":true,"revision":"latest","watch":true,"ids":{"ranges":ranges},"cost":cost})
            };
            let order = [[0, 1, 2, 3], [1, 3, 2, 0], [3, 2, 0, 1], [2, 0, 3, 1]];
            let mut t = Trace {
                market: Market::connect(dir.to_str().unwrap()),
                sessions: [0, 1, 2, 3].map(|slot| Session { slot: Some(slot), ready: true, ..Session::default() }),
                cache: RouterCache::default(),
                keyed,
                args: std::array::from_fn(|i| args(i, order[i].map(|j| permutation[j] * 64), [64; 4])),
                keys: Default::default(),
                rows: Default::default(),
            };
            for i in 0..4 {
                t.open(i);
            }
            edit(0);
            t.poll(&[0, 1], false);
            edit(64);
            t.poll(&[1, 2], false);
            t.poll(&[2], true);
            edit(1);
            t.expired(&[0, 3, 2]);
            t.open(2);
            if lose {
                assert_eq!(t.group(&[3, 2, 0], false)["structuredContent"]["slots"].as_array().unwrap().len(), 3);
                for i in [3, 2, 0] {
                    t.expired(&[1, i]);
                    t.open(i);
                }
            } else {
                t.poll(&[3, 2, 0], false);
            }
            edit(128);
            t.poll(&[0, 1, 2, 3], true);
            for i in 0..4 {
                t.expired(&[i]);
                t.open(i);
            }
            edit(32);
            t.args[0] = args(0, [0, 32, 128, 192], [32, 96, 64, 64]);
            let mut stale = t.keys[0].clone();
            t.open(0);
            std::mem::swap(&mut stale, &mut t.keys[0]);
            t.expired(&[0]);
            t.keys[0] = stale;
            for i in 1..4 {
                t.expired(&[0, i]);
            }
            edit(33);
            t.poll(&[0], true);
            assert_eq!(t.call(0, "audit", json!({}))["structuredContent"]["adds_up"], true);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
