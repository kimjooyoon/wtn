use super::*;
#[path = "admission.rs"]
mod admission;
#[path = "pin.rs"]
mod pin;
#[path = "scan.rs"]
mod scan;

const LINKS: &str = "io.github.kimjooyoon/links";
const SLOT: &str = "io.github.kimjooyoon/session";
const TEXT: &str = "영수증에서 세액만 추출해 주는 기능 있나요?";
struct Peer {
    child: std::process::Child,
    output: BufReader<std::process::ChildStdout>,
    modern: bool,
    root: Value,
    counts: [usize; 3],
    allowance: Option<u64>,
}
impl Drop for Peer {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}
fn links(result: &Value) -> &Value {
    &result["_meta"][LINKS]["_links"]
}
impl Peer {
    fn open(dir: &Path, opts: &[&str], modern: bool, slot: Option<usize>) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_wtn"))
            .arg(dir)
            .arg("mcp")
            .args(opts)
            .env("LINES_CACHE", dir.join("cache"))
            .env("LINES_KEYS", dir.join("keys"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self::start(child, modern, slot, false)
    }
    fn start(mut child: std::process::Child, modern: bool, slot: Option<usize>, pinned: bool) -> Self {
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut peer = Self { child, output, modern, root: Value::Null, counts: [0; 3], allowance: None };
        let (method, group) = if modern { ("server/discover", "extensions") } else { ("initialize", "experimental") };
        let mut meta = json!({LINKS:true});
        if let Some(n) = slot {
            meta[SLOT] = n.into();
        }
        let reply = peer.visit(&json!({"method":method,"params":{"_meta":meta}}), Value::Null);
        if pinned {
            assert_eq!(reply["capabilities"][group][LINKS]["market"]["scope"], "pinned_pair", "{reply}");
        }
        peer.allowance = reply["_meta"]["io.github.kimjooyoon/buyerRemaining"].as_u64();
        peer.root = reply["capabilities"][group][LINKS]["_links"].clone();
        assert!(peer.root["start"].is_object(), "{reply}");
        if !modern {
            let mut notice = json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}});
            if let Some(n) = slot {
                notice["params"]["_meta"][SLOT] = n.into();
            }
            peer.send(&notice);
        }
        peer
    }
    fn send(&mut self, request: &Value) {
        let line = request.to_string();
        self.counts[1] += line.len() + 1;
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}").unwrap();
    }
    fn submit(&mut self, link: &Value, fields: Value) {
        assert!(link["method"].is_string(), "{link}");
        let mut params = link["params"].clone();
        if let Some(args) = fields.as_object() {
            for (k, v) in args {
                params["arguments"][k] = v.clone();
            }
        }
        if self.modern {
            params["_meta"]["io.modelcontextprotocol/protocolVersion"] = "2026-07-28".into();
            params["_meta"]["io.modelcontextprotocol/clientCapabilities"] = json!({});
        }
        self.send(&json!({"jsonrpc":"2.0","id":1,"method":link["method"],"params":params}));
    }
    fn visit(&mut self, link: &Value, fields: Value) -> Value {
        self.submit(link, fields);
        let mut line = String::new();
        self.counts[0] += 1;
        self.counts[2] += self.output.read_line(&mut line).unwrap();
        let mut ans: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(ans["id"], 1);
        if ans.get("error").is_some() {
            return ans;
        }
        ans["result"].take()
    }
    fn form(&mut self, link: &Value) -> Value {
        let result = self.visit(link, Value::Null);
        let t = result["tools"].as_array().unwrap();
        assert_eq!(t.len(), 1);
        links(&t[0])["form"].clone()
    }
}
pub(super) fn linked_draft(path: &Path, args: Value) -> Value {
    let mut peer = Peer::open(path, &["--sessions", "2"], true, Some(1));
    let request =
        json!({"method":"tools/call","params":{"_meta":{LINKS:true,SLOT:1},"name":"match_work","arguments":args}});
    let page = peer.visit(&request, Value::Null);
    let first = &page["structuredContent"];
    assert_eq!(first["scanned"], 256);
    assert_eq!(first["items"], json!([]));
    let mut next = links(&page)["next"].clone();
    assert_eq!(next["params"]["arguments"]["revision"], first["revision"]);
    assert!(first["revision"].is_string());
    assert_eq!(next["fields"][0]["type"], "string");
    assert!(next["params"]["arguments"].get("text").is_none());
    let field = &next["fields"][0];
    let input = request.pointer(field["from_request"].as_str().unwrap()).unwrap();
    let key = field["path"].as_str().unwrap().to_owned();
    next["params"]["arguments"]["text"] = input.clone();
    assert_eq!(next.pointer(&key), Some(input));
    let last = peer.visit(&next, Value::Null);
    assert!(links(&last)["next"].is_null());
    assert_eq!(last["structuredContent"]["revision"], first["revision"]);
    last["structuredContent"].clone()
}

fn market(label: &str) -> Sandbox {
    let dir = Sandbox(std::env::temp_dir().join(format!("wtn-first-{label}-{}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    fs::write(dir.0.join("market.deals"), "deposit pool 300\ndeposit mill 120\n").unwrap();
    fs::write(
        dir.0.join("market.needs"),
        "product p by mill gives tax cost=20\nneed n by mina wants tax\nneed m by mina wants tax\n",
    )
    .unwrap();
    dir
}
fn path(dir: &Path, modern: bool, lost: bool) -> ([usize; 3], u128) {
    let start = std::time::Instant::now();
    let author = &["--as", "mina"];
    let mut mina = Peer::open(dir, author, modern, None);
    let form = mina.form(&mina.root["ask"].clone());
    assert_eq!(form["requires_consent"], true);
    let published = mina.visit(&form, json!({"id":"ocr1","text":TEXT,"public":true}));
    assert_eq!(published["structuredContent"]["status"], "published", "{published}");
    assert!(!links(&published).to_string().contains(TEXT));
    let mut pool = Peer::open(dir, &["--sponsor", "pool"], modern, None);
    let queue = pool.visit(&pool.root["queue"].clone(), Value::Null);
    assert_eq!(queue["structuredContent"]["items"][0]["id"], "ocr1", "{queue}");
    let review = pool.visit(&links(&queue)["review"][0], json!({"reward":100}));
    assert_eq!(review["structuredContent"]["text"], TEXT);
    assert_eq!(review["structuredContent"]["author"], "mina");
    assert!(!links(&review).to_string().contains(TEXT));
    let approval = &links(&review)["review"];
    assert_eq!(approval["requires_review"], true);
    let paid = pool.visit(approval, Value::Null);
    let mut counts = pool.counts;
    let mut status = links(&published)["status"].clone();
    if lost {
        drop(pool);
        for (total, n) in counts.iter_mut().zip(mina.counts) {
            *total += n;
        }
        drop(mina);
        mina = Peer::open(dir, author, modern, None);
        status = mina.form(&mina.root["status"].clone());
        status["params"]["arguments"]["id"] = "ocr1".into();
    } else {
        assert_eq!(paid["structuredContent"]["status"], "paid", "{paid}");
    }
    let received = mina.visit(&status, Value::Null);
    let value = &received["structuredContent"];
    assert_eq!(value["status"], "received", "{received}");
    assert_eq!(value["scope"], "text");
    assert_eq!(value["receipt"], review["structuredContent"]["receipt"]);
    assert_eq!(value["sponsor"], "pool");
    assert_eq!(value["net"], 95);
    assert_eq!(value["fee"], 5);
    let quote = mina.form(&links(&received)["quote"]);
    let priced = mina.visit(&quote, json!({"need":"n"}));
    assert_eq!(links(&priced)["review"]["requires_review"], true, "{priced}");
    for (total, n) in counts.iter_mut().zip(mina.counts) {
        *total += n;
    }
    let elapsed = start.elapsed().as_micros();
    let log = fs::read_to_string(dir.join("market.deals")).unwrap();
    assert_eq!(log.lines().filter(|s| s.starts_with("pay pool mina 100 ")).count(), 1);
    assert!(!log.contains("offer "));
    (counts, elapsed)
}

#[test]
fn links_find_the_first_reward_and_quote_after_restart() {
    for modern in [false, true] {
        for lost in [false, true] {
            let dir = market("path");
            path(&dir.0, modern, lost);
        }
    }
}

#[test]
fn sponsor_recovers_transfer_terms_without_repeating_approval() {
    const NAMES: &str = "io.github.kimjooyoon/toolNames";
    const ONLY: &str = "io.github.kimjooyoon/structuredOnly";
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            for structured in [false, true] {
                for swapped in [false, true] {
                    let dir = market("recover");
                    let opts = ["--sessions", "3", "--sponsor", "pool"];
                    let sponsor = || Peer::open(&dir.0, if slot.is_some() { &opts } else { &opts[2..] }, modern, slot);
                    let mut author = Peer::open(&dir.0, &["--as", "mina"], modern, None);
                    assert!(author.root.get("recover_reward").is_none());
                    publish(&mut author, "q0", "Receipt tax");
                    publish(&mut author, "q1", "Receipt date");
                    let mut payer = sponsor();
                    let files = || ["market.deals", "market.needs"].map(|p| fs::read(dir.0.join(p)).unwrap());
                    let mut lookup = payer.root["catalog"].clone();
                    lookup["params"]["_meta"][NAMES] = json!(["review_reward", "reward_demand"]);
                    let tools = payer.visit(&lookup, Value::Null);
                    let tools = tools["tools"].as_array().unwrap();
                    assert_eq!(tools.len(), 2);
                    for t in tools {
                        assert_eq!(links(t)["reconcile"], payer.root["recover_reward"]);
                    }
                    let inspect = |peer: &mut Peer, id: &str, amount: u64| {
                        let mut form =
                            links(tools.iter().find(|t| t["name"] == "review_reward").unwrap())["form"].clone();
                        if structured {
                            form["params"]["_meta"][ONLY] = true.into();
                        }
                        peer.visit(&form, json!({"id":id,"reward":amount}))
                    };
                    let saved = inspect(&mut payer, "q0", 100);
                    let link = &links(&saved)["transfer"];
                    let receipt = &saved["structuredContent"]["receipt"];
                    assert_eq!(link["params"]["name"], "claim", "{saved}");
                    assert_eq!(link["params"]["arguments"], json!({"id":receipt}));
                    assert_eq!(link["params"]["_meta"][ONLY], true);
                    assert_eq!(link["params"]["_meta"][SLOT], json!(slot));
                    assert_eq!(
                        link["match"],
                        json!({"claim":receipt,"phase":"given","payer":"pool","by":"mina","amount":100})
                    );
                    assert_eq!(link["scope"], "transfer");
                    assert_eq!(link["requires_same_market"], true);
                    assert_eq!(link["retry_payment"], false);
                    assert!(!link.to_string().contains("Receipt tax"));
                    let original = files();
                    let missing = payer.visit(link, Value::Null);
                    assert_eq!(missing["isError"], true, "{missing}");
                    assert!(links(&missing).get("review").is_none());
                    assert_eq!(files(), original);
                    let amounts = if swapped { [200, 100] } else { [100, 200] };
                    let mut ids = vec![];
                    for (id, amount) in ["q0", "q1"].into_iter().zip(amounts) {
                        let before = inspect(&mut payer, id, amount);
                        let mut pay = links(&before)["review"].clone();
                        assert_eq!(pay["requires_review"], true);
                        if structured {
                            pay["params"]["_meta"][ONLY] = true.into();
                        }
                        let done = payer.visit(&pay, Value::Null);
                        assert_eq!(done["structuredContent"]["status"], "paid", "{done}");
                        assert_eq!(links(&done)["transfer"], links(&before)["transfer"]);
                        assert!(links(&done).get("review").is_none());
                        ids.push(before["structuredContent"]["receipt"].clone());
                    }
                    drop(payer);
                    let after = files();
                    let mut resumed = sponsor();
                    let item = resumed.visit(link, Value::Null);
                    let row = &item["structuredContent"];
                    assert_eq!(row["amount"], amounts[0], "{item}");
                    assert_eq!(link["match"].as_object().unwrap().iter().all(|(k, v)| row.get(k) == Some(v)), !swapped);
                    assert!(row.get("text").is_none());
                    let catalog = resumed.visit(&resumed.root["recover_reward"].clone(), Value::Null);
                    let tools = catalog["tools"].as_array().unwrap();
                    assert_eq!(tools.len(), 2);
                    let form = |name: &str| &links(tools.iter().find(|t| t["name"] == name).unwrap())["form"];
                    assert_eq!(form("claim")["params"]["_meta"][SLOT], json!(slot));
                    let many = resumed.visit(form("claims"), json!({"ids":ids,"revision":"latest"}));
                    let rows = &many["structuredContent"]["items"];
                    assert_eq!(rows[0], *row, "{many}");
                    assert_eq!(rows[1]["claim"], ids[1]);
                    assert_eq!(rows[1]["amount"], amounts[1]);
                    assert_eq!(after, files());
                }
            }
        }
    }
}

#[test]
fn publication_requires_exact_consent_on_each_call() {
    for modern in [false, true] {
        for linked in [false, true] {
            let dir = market("consent");
            let need = dir.0.join("market.needs");
            let deals = dir.0.join("market.deals");
            let initial = fs::read(&need).unwrap();
            let ledger = fs::read(&deals).unwrap();
            let mut author = Peer::open(&dir.0, &["--as", "mina"], modern, None);
            let mut call = json!({"method":"tools/call","params":{"name":"complain","arguments":{}}});
            if linked {
                call["params"]["_meta"] = json!({LINKS:true});
            }
            let mut expected = initial;
            for id in ["before", "after"] {
                for value in [None, Some(json!(false)), Some(Value::Null), Some(json!(1)), Some(json!("true"))] {
                    let mut fields = json!({"id":id,"text":"unpublished sample"});
                    if let Some(v) = &value {
                        fields["public"] = v.clone();
                    }
                    let reply = author.visit(&call, fields);
                    if value.is_none() || value == Some(json!(false)) {
                        assert_eq!(reply["structuredContent"], json!({"id":id,"status":"private"}), "{reply}");
                        assert!(links(&reply)["status"].is_null());
                    } else if modern {
                        assert_eq!(reply["isError"], true, "{reply}");
                    } else {
                        assert_eq!(reply["error"]["code"], -32602, "{reply}");
                    }
                    assert!(!reply.to_string().contains("unpublished sample"));
                    assert_eq!(fs::read(&need).unwrap(), expected);
                    assert_eq!(fs::read(&deals).unwrap(), ledger);
                }
                if id == "before" {
                    let ok = author.visit(&call, json!({"id":id,"text":"public sample","public":true}));
                    assert_eq!(ok["structuredContent"]["status"], "published");
                    expected.extend_from_slice(b"complaint before by mina \"public sample\"\n");
                    assert_eq!(fs::read(&need).unwrap(), expected);
                    assert_eq!(fs::read(&deals).unwrap(), ledger);
                }
            }
        }
    }
}

#[test]
fn linked_publication_needs_consent_and_roles_stay_separate() {
    for modern in [false, true] {
        let dir = market("roles");
        let needs = dir.0.join("market.needs");
        let original = fs::read(&needs).unwrap();
        let mut author = Peer::open(&dir.0, &["--as", "mina"], modern, None);
        let ask = author.form(&author.root["ask"].clone());
        for fields in [json!({"id":"a","text":TEXT}), json!({"id":"a","text":TEXT,"public":false})] {
            let reply = author.visit(&ask, fields);
            assert_eq!(reply["structuredContent"]["status"], "private");
            assert!(links(&reply)["status"].is_null());
        }
        assert_eq!(fs::read(needs).unwrap(), original);
        assert!(author.root["queue"].is_null());
        let pool = Peer::open(&dir.0, &["--sponsor", "pool"], modern, None);
        assert!(pool.root["ask"].is_null());
        for options in [&[][..], &["--buyer", "mina", "100"], &["--ledger-buyer", "mina", "100"]] {
            let mut peer = Peer::open(&dir.0, options, modern, None);
            for key in ["ask", "queue", "status"] {
                assert!(peer.root[key].is_null());
            }
            for link in [&ask, &pool.root["queue"], &author.root["status"]] {
                assert_eq!(peer.visit(link, json!({"id":"a","text":TEXT,"public":true}))["error"]["code"], -32602);
            }
        }
        let mut sponsor = Peer::open(&dir.0, &["--sessions", "2", "--sponsor", "pool"], modern, Some(1));
        let published = author.visit(&ask, json!({"id":"a","text":TEXT,"public":true}));
        let pending = author.visit(&links(&published)["status"], Value::Null);
        assert_eq!(pending["structuredContent"]["status"], "pending");
        let queue = sponsor.visit(&sponsor.root["queue"].clone(), Value::Null);
        let preview = sponsor.visit(&links(&queue)["review"][0], json!({"reward":100}));
        let link = &links(&preview)["review"];
        assert_eq!(link["params"]["_meta"][SLOT], 1);
        let mut wrong = link.clone();
        wrong["params"]["_meta"][SLOT] = 0.into();
        let mut zero = Peer::open(&dir.0, &["--sessions", "2", "--sponsor", "pool"], modern, Some(0));
        assert_eq!(zero.visit(&wrong, Value::Null)["isError"], true);
        assert_eq!(sponsor.visit(link, Value::Null)["structuredContent"]["status"], "paid");
    }
}

fn publish(peer: &mut Peer, id: &str, text: &str) -> Value {
    let form = peer.form(&peer.root["ask"].clone());
    let published = peer.visit(&form, json!({"id":id,"text":text,"public":true}));
    assert_eq!(published["structuredContent"]["status"], "published");
    links(&published)["status"].clone()
}

fn review(peer: &mut Peer, id: &str) -> Value {
    let batch = peer.visit(&peer.root["queue"].clone(), Value::Null);
    let link = links(&batch)["review"]
        .as_array()
        .unwrap()
        .iter()
        .find(|link| link["params"]["arguments"]["id"] == id)
        .unwrap();
    let inspected = peer.visit(link, json!({"reward":100}));
    let pay = links(&inspected)["review"].clone();
    assert_eq!(pay["requires_review"], true, "{inspected}");
    pay
}

#[test]
fn one_receipt_survives_races_but_never_credits_a_different_author() {
    let dir = market("race");
    let mut mina = Peer::open(&dir.0, &["--as", "mina"], true, None);
    let mut other = Peer::open(&dir.0, &["--as", "lee"], true, None);
    let mut pool = Peer::open(&dir.0, &["--sponsor", "pool"], true, None);
    let first = publish(&mut mina, "first", "Read Tax");
    let same = publish(&mut mina, "repeat", "read    TAX");
    let other_question = publish(&mut other, "similar", "read  tax");
    let alt = publish(&mut other, "alt", "Extract tax");
    assert!(other.visit(&first, Value::Null)["isError"] == true);
    let stale = review(&mut pool, "first");
    let ledger = dir.0.join("market.deals");
    writeln!(fs::OpenOptions::new().append(true).open(&ledger).unwrap(), "deposit pool 1").unwrap();
    assert_eq!(pool.visit(&stale, Value::Null)["isError"], true);
    let approval = review(&mut pool, "first");
    let mut second = Peer::open(&dir.0, &["--sponsor", "pool"], true, None);
    let concurrent = review(&mut second, "first");
    let answers = std::thread::scope(|s| {
        let a = s.spawn(|| pool.visit(&approval, Value::Null));
        let b = second.visit(&concurrent, Value::Null);
        [a.join().unwrap(), b]
    });
    assert_eq!(answers.iter().filter(|r| r["structuredContent"]["status"] == "paid").count(), 1, "{answers:?}");
    assert_eq!(answers.iter().filter(|r| r["isError"] == true).count(), 1);
    let first = mina.visit(&first, Value::Null);
    let same = mina.visit(&same, Value::Null);
    assert_eq!(first["structuredContent"]["status"], "received");
    assert_eq!(same["structuredContent"]["receipt"], first["structuredContent"]["receipt"]);
    assert_eq!(same["structuredContent"]["scope"], "text");
    let duplicate = other.visit(&other_question, Value::Null);
    assert_eq!(duplicate["structuredContent"]["status"], "duplicate");
    assert!(links(&duplicate)["order"].is_null());
    assert_eq!(other.visit(&alt, Value::Null)["structuredContent"]["status"], "pending");
    let approve = review(&mut pool, "alt");
    writeln!(fs::OpenOptions::new().append(true).open(dir.0.join("market.needs")).unwrap(), "retract alt by lee")
        .unwrap();
    assert_eq!(pool.visit(&approve, Value::Null)["isError"], true);
    assert_eq!(other.visit(&alt, Value::Null)["structuredContent"]["status"], "retracted");
    assert_eq!(pool.visit(&approval, Value::Null)["isError"], true);
    assert_eq!(fs::read_to_string(ledger).unwrap().lines().filter(|s| s.starts_with("pay ")).count(), 1);
}

#[test]
fn sponsor_pages_skip_self_and_restart_after_new_publications() {
    let dir = market("pages");
    let mut author = Peer::open(&dir.0, &["--as", "mina"], true, None);
    let mut pool = Peer::open(&dir.0, &["--sponsor", "pool"], true, None);
    let mut sponsor = Peer::open(&dir.0, &["--as", "pool"], true, None);
    publish(&mut sponsor, "myself", "not a candidate");
    for i in 0..9 {
        publish(&mut author, &format!("q{i}"), &format!("question {i}"));
    }
    let batch = pool.visit(&pool.root["queue"].clone(), Value::Null);
    assert_eq!(batch["structuredContent"]["items"].as_array().unwrap().len(), 8);
    assert_eq!(batch["structuredContent"]["items"][0]["id"], "q0");
    let next = &links(&batch)["next"];
    assert_eq!(pool.visit(next, Value::Null)["structuredContent"]["items"][0]["id"], "q8");
    publish(&mut author, "q10", "one more");
    assert_eq!(pool.visit(next, Value::Null)["isError"], true);
}

fn write_from_catalog(peer: &mut Peer, link: &Value, args: Value) -> Value {
    let response = peer.visit(link, Value::Null);
    let tools = response["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    let tool = &tools[0];
    let mut meta = links(tool)["self"]["params"]["_meta"].clone();
    meta.as_object_mut().unwrap().remove("io.github.kimjooyoon/toolNames");
    peer.visit(
        &json!({"method":"tools/call","params":{"name":tool["name"],"_meta":meta,"arguments":args}}),
        Value::Null,
    )
}

#[test]
fn inspect_a_paid_delivery_before_a_separately_approved_reorder() {
    let dir = market("repeat");
    let mut mina = Peer::open(&dir.0, &["--as", "mina"], true, None);
    let mut pool = Peer::open(&dir.0, &["--sponsor", "pool"], true, None);
    let status = publish(&mut mina, "tax", TEXT);
    let approval = review(&mut pool, "tax");
    assert_eq!(pool.visit(&approval, Value::Null)["structuredContent"]["net"], 95);
    let receipt = mina.visit(&status, Value::Null);
    let order = &links(&receipt)["order"];
    assert_eq!(order["requires_review"], true);
    let mut mill = Peer::open(&dir.0, &["--as", "mill"], true, None);
    let start = mill.visit(&mill.root["start"].clone(), Value::Null);
    let available = &links(&start["tools"][0])["form"];
    for (id, text) in [("tx1", "Tax 7"), ("tx2", "Tax 9")] {
        let purchase =
            write_from_catalog(&mut mina, order, json!({"id":id,"reward":40,"maker":"mill","rules":"starts Tax "}));
        let job = mill.visit(available, json!({"who":"mill"}));
        assert_eq!(job["structuredContent"]["items"][0]["id"], id, "{job}");
        let made = write_from_catalog(&mut mill, &links(&job)["fulfill"], json!({"id":id,"text":text}));
        assert!(made["structuredContent"]["receipt"].is_string(), "{made}");
        let read = mina.visit(&links(&purchase)["delivery"][0], Value::Null);
        assert_eq!(read["structuredContent"]["value"], text, "{read}");
    }
    let wallets = super::session(&dir.0, &[], vec![("balances", json!({"people":["pool","mina","mill"]}))]);
    let balances = &wallets[0]["result"]["structuredContent"]["accounts"];
    assert_eq!(balances["pool"]["earned"], 200);
    assert_eq!(balances["mina"]["earned"], 15);
    assert_eq!(balances["mill"]["earned"], 196);
}

#[test]
fn a_reviewed_quote_links_only_the_buyers_new_deliveries() {
    for unread in [true, false] {
        first_delivery(unread);
    }
}
fn first_delivery(unread: bool) {
    let dir = market("deliver");
    let mut mina = Peer::open(&dir.0, &["--as", "mina"], true, None);
    let mut pool = Peer::open(&dir.0, &["--sponsor", "pool"], true, None);
    let status = publish(&mut mina, "query", TEXT);
    let approve = review(&mut pool, "query");
    assert_eq!(pool.visit(&approve, Value::Null)["structuredContent"]["status"], "paid");
    let received = mina.visit(&status, Value::Null);
    let form = mina.form(&links(&received)["quote"]);
    let quoted = mina.visit(&form, json!({"need":"n"}));
    let saved = links(&quoted)["delivery"][0].clone();
    assert_eq!(saved["params"]["arguments"]["id"], "n.p");
    if unread {
        mina.submit(&links(&quoted)["review"], Value::Null);
    } else {
        let purchase = mina.visit(&links(&quoted)["review"], Value::Null);
        assert_eq!(links(&purchase)["delivery"][0]["params"]["arguments"]["id"], "n.p", "{purchase}");
        assert!(links(&purchase)["review"].is_null());
        assert_eq!(links(&purchase)["delivery"][0], saved);
    }
    drop(mina);
    let mut mill = Peer::open(&dir.0, &["--as", "mill"], true, None);
    let start = mill.visit(&mill.root["start"].clone(), Value::Null);
    let work = mill.visit(&links(&start["tools"][0])["form"], json!({"who":"mill"}));
    let id = &work["structuredContent"]["items"][0]["id"];
    let made = write_from_catalog(&mut mill, &links(&work)["fulfill"], json!({"id":id,"text":"Tax 8"}));
    assert!(made["structuredContent"]["receipt"].is_string(), "{made}");
    let mut restored = Peer::open(&dir.0, &["--as", "mina"], true, None);
    let result = restored.visit(&saved, Value::Null);
    assert_eq!(result["structuredContent"]["value"], "Tax 8", "{result}");
    assert_eq!(
        fs::read_to_string(dir.0.join("market.deals")).unwrap().lines().filter(|s| s.starts_with("offer n.p ")).count(),
        1
    );
}

#[test]
fn withdrawal_during_a_funding_read_exposes_neither_review_nor_payment() {
    for modern in [false, true] {
        for slot in [None, Some(1)] {
            for paying in [false, true] {
                let dir = market("withdraw");
                let needs = dir.0.join("market.needs");
                let ledger = dir.0.join("market.deals");
                let cache = dir.0.join("cache");
                let opts = if slot.is_some() {
                    &["--sessions", "2", "--sponsor", "pool"][..]
                } else {
                    &["--sponsor", "pool"][..]
                };
                let statements = format!("{}complaint wait by mina \"Read Tax\"\n", "#\n".repeat(1023));
                fs::write(&needs, statements).unwrap();
                let mut request = json!({"method":"tools/call","params":{"name":"review_reward","arguments":{"id":"wait","reward":100},"_meta":{LINKS:true}}});
                if let Some(n) = slot {
                    request["params"]["_meta"][SLOT] = n.into();
                }
                if paying {
                    let mut warm = Peer::open(&dir.0, opts, modern, slot);
                    let reply = warm.visit(&request, Value::Null);
                    request = links(&reply)["review"].clone();
                    assert_eq!(request["requires_review"], true);
                    drop(warm);
                    fs::rename(&cache, dir.0.join("first-cache")).unwrap();
                }
                let mut peer = Peer::open(&dir.0, opts, modern, slot);
                let before = fs::read(&ledger).unwrap();
                let hold = fs::File::open(&ledger).unwrap();
                hold.lock().unwrap();
                let result = std::thread::scope(|s| {
                    let update = s.spawn(move || {
                        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                        while !fs::read_dir(&cache)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "lines"))
                        {
                            assert!(std::time::Instant::now() < deadline, "question snapshot was not published");
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        let mut file = fs::OpenOptions::new().append(true).open(&needs).unwrap();
                        file.lock().unwrap();
                        writeln!(file, "retract wait by mina").unwrap();
                        file.sync_data().unwrap();
                        drop(file);
                        drop(hold);
                    });
                    let answer = peer.visit(&request, Value::Null);
                    update.join().unwrap();
                    answer
                });
                assert_eq!(result["isError"], true, "{result}");
                assert!(links(&result)["review"].is_null());
                assert!(result["structuredContent"].is_null());
                assert!(result["content"][0]["text"].as_str().unwrap().contains("questions changed"), "{result}");
                assert_eq!(fs::read(&ledger).unwrap(), before);
                assert_eq!(peer.visit(&request, Value::Null)["isError"], true);
            }
        }
    }
}
