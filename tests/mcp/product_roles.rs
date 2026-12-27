#[path = "../agent/mod.rs"]
mod agent;

use super::{Value, fs, json};
use agent::{Agent, Market};

const LINKS: &str = "io.github.kimjooyoon/links";
const SLOT: &str = "io.github.kimjooyoon/session";
const NAMES: &str = "io.github.kimjooyoon/toolNames";
const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const CAPS: &str = "io.modelcontextprotocol/clientCapabilities";
const EFFECT: &str = "product_effect";
const NEED: &str = "need report by ann has raw wants tax cost<=5\n";

struct Client<'a> {
    agent: &'a mut Agent,
    slot: Option<usize>,
    modern: bool,
}

impl Client<'_> {
    fn request(&mut self, method: &str, mut params: Value) -> Value {
        params["_meta"][LINKS] = true.into();
        if self.modern {
            params["_meta"][VERSION] = "2026-07-28".into();
            params["_meta"][CAPS] = json!({});
        }
        self.agent.send(self.slot.unwrap_or_default(), method, params);
        let reply = self.agent.reply();
        assert_eq!(reply["id"], 1, "{reply}");
        reply
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":args}))
    }

    fn follow(&mut self, link: &Value, tool: &str) -> Value {
        assert_eq!(link["method"], "tools/call");
        assert_eq!(link["params"]["name"], tool);
        assert_eq!(link["params"]["_meta"][SLOT], json!(self.slot));
        assert_eq!(link["params"]["_meta"][LINKS], true);
        self.request("tools/call", link["params"].clone())
    }

    fn guidance(&mut self) -> Value {
        let next = self.call("next", json!({"who":"maker"}));
        let page = data(&next);
        assert_eq!(page["missing"], json!(["tax"]), "{next}");
        let steps = page["instructions"].as_array().unwrap();
        assert!(steps.iter().all(|v| v.as_str().is_some_and(|s| !s.contains("diff"))));
        assert!(!next.to_string().contains("diff STATEMENTS"), "{next}");
        let links = &next["result"]["_meta"][LINKS]["_links"];
        let gaps = self.follow(&links["gaps"], "gaps");
        assert_eq!(data(&gaps)["missing"], json!([["tax", 1]]));
        links.clone()
    }

    fn reject_arguments(&mut self, arguments: Value) {
        let reply = self.call(EFFECT, arguments);
        if self.modern {
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            assert_eq!(reply["result"]["resultType"], "complete");
            assert!(reply["result"]["structuredContent"].is_null());
        } else {
            assert_eq!(reply["error"]["code"], -32602, "{reply}");
            assert!(reply.get("result").is_none());
        }
    }
}

fn data(reply: &Value) -> &Value {
    assert!(reply.get("error").is_none(), "{reply}");
    assert_ne!(reply["result"]["isError"], true, "{reply}");
    let data = &reply["result"]["structuredContent"];
    assert!(data.is_object(), "{reply}");
    data
}

fn exercise(label: &str, role: &[&str], mut check: impl FnMut(&mut Client<'_>)) {
    let dir = Market::new(label, "");
    let needs = dir.0.join("market.needs");
    let deals = dir.0.join("market.deals");
    fs::write(&needs, NEED).unwrap();
    for slot in [None, Some(1)] {
        let mut options = Vec::new();
        if slot.is_some() {
            options.extend(["--sessions", "2"]);
        }
        options.extend_from_slice(role);
        let mut agent = Agent::new(&dir.0, &options);
        for modern in [false, true] {
            check(&mut Client { agent: &mut agent, slot, modern });
            assert_eq!(fs::read_to_string(&needs).unwrap(), NEED);
            assert!(fs::read(&deals).unwrap().is_empty());
            assert!(!dir.0.join("keys").exists());
        }
    }
}

fn proposal() -> Value {
    json!({"id":"vat","gives":["tax"],"cost":4})
}

#[test]
fn producer_can_complete_the_link_without_publishing_or_buying() {
    exercise("product-maker", &["--as", "maker"], |client| {
        let catalog = client.request("tools/list", json!({"_meta":{(NAMES):[EFFECT,"publish_product"]}}));
        let tools = catalog["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        let tool = tools.iter().find(|t| t["name"] == EFFECT).unwrap();
        let publish = tools.iter().find(|t| t["name"] == "publish_product").unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["inputSchema"], publish["inputSchema"]);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        let links = client.guidance();
        let mut form = links[EFFECT].clone();
        assert_eq!(form["requires_input"], true);
        assert_eq!(form["params"]["arguments"], json!({"gives":["tax"]}));
        let fields = form["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 3);
        for (key, kind) in [("id", "required"), ("cost", "required"), ("takes", "optional")] {
            let path = format!("/params/arguments/{key}");
            let field = fields.iter().find(|f| f["path"] == path).unwrap();
            assert_eq!(field[kind], true);
            assert_eq!(field["type"], tool["inputSchema"]["properties"][key]["type"]);
        }
        let poll = client.call("gaps", json!({"needs_revision":"latest"}));
        let revision = data(&poll)["needs_revision"].as_str().unwrap();
        assert_eq!(revision.len(), 64);
        let expected = json!({"basis":"plan","revision":revision,"meets":1,"too_dear":0,"closer":0,"loses":0});
        form["params"]["arguments"]["id"] = json!("vat");
        form["params"]["arguments"]["cost"] = json!(4);
        for optional in [false, true] {
            if optional {
                form["params"]["arguments"]["takes"] = json!(["raw"]);
            }
            let result = client.follow(&form, EFFECT);
            assert_eq!(data(&result), &expected);
            let links = &result["result"]["_meta"][LINKS]["_links"];
            for key in ["review", "quote", "buy", "payment", "commit", "publish_product"] {
                assert!(links.get(key).is_none(), "{result}");
            }
        }
        let after = client.call("gaps", json!({"needs_revision":revision}));
        assert_eq!(data(&after), &json!({"unchanged":true}));
    });
}

#[test]
fn a_maker_cannot_supply_an_identity_or_a_write_in_the_plan() {
    exercise("product-inputs", &["--as", "maker"], |client| {
        for (key, value) in [
            ("actor", json!("other")),
            ("maker", json!("other")),
            ("who", json!("other")),
            ("by", json!("other")),
            ("payment", json!(1)),
            ("statement", json!("product vat by other gives tax cost=4")),
            ("raw", json!("product vat by other gives tax cost=4")),
            ("commit_revision", json!("a".repeat(64))),
        ] {
            let mut args = proposal();
            args[key] = value;
            client.reject_arguments(args);
        }
        for field in ["id", "gives", "cost"] {
            let mut args = proposal();
            args.as_object_mut().unwrap().remove(field);
            client.reject_arguments(args);
        }
        assert_eq!(data(&client.call(EFFECT, proposal()))["basis"], "plan");
    });
}

fn unavailable(client: &mut Client<'_>) {
    let catalog = client.request("tools/list", json!({}));
    let tools = catalog["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "quote"));
    assert!(tools.iter().all(|t| t["name"] != EFFECT));
    let selected = client.request("tools/list", json!({"_meta":{(NAMES):[EFFECT]}}));
    let direct = client.call(EFFECT, proposal());
    for reply in [selected, direct] {
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        assert!(reply.get("result").is_none());
    }
}

#[test]
fn observing_a_maker_as_sponsor_or_anonymously_only_links_to_gaps() {
    for (label, options) in [("product-public", &[][..]), ("product-sponsor", &["--sponsor", "maker"][..])] {
        exercise(label, options, |client| {
            let links = client.guidance();
            assert!(links.get(EFFECT).is_none(), "{links}");
            unavailable(client);
        });
    }
}

#[test]
fn neither_buyer_mode_can_discover_or_call_a_producer_plan() {
    for role in ["--buyer", "--ledger-buyer"] {
        exercise(role, &[role, "maker", "0"], unavailable);
    }
}
