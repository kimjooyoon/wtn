use super::{Value, error, json};

const LATEST: &str = "2026-07-28";
const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const CLIENT: &str = "io.modelcontextprotocol/clientInfo";
const LOG: &str = "io.modelcontextprotocol/logLevel";
const SERVER: &str = "io.modelcontextprotocol/serverInfo";
// The tools are fixed by how the process was started.
const FRESH_MS: u64 = 3_600_000;
const GUIDE: &str = "Links leave out your io.modelcontextprotocol/* _meta fields: add them to each request. The watch, poll, policy, cursor or ticket of an answer names what is kept for you; after *_expired start again.";

pub(super) fn server() -> Value {
    json!({"name":"wtn","version":env!("CARGO_PKG_VERSION")})
}

/// How one request says that it speaks. What came before it never decides.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Revision {
    /// 2025-11-25, which starts with `initialize`.
    Handshake,
    /// 2026-07-28. `named` unless the request asked for as few bytes as possible.
    Stateless { named: bool },
}

impl Revision {
    pub(super) fn of(request: &Value) -> Result<Self, Value> {
        let meta = &request["params"]["_meta"];
        let refused = |why: &str| Err(error(&request["id"], -32602, why));
        if [VERSION, CAPABILITIES, CLIENT, LOG].iter().all(|key| meta.get(key).is_none())
            && request["method"] != "server/discover"
        {
            return Ok(Self::Handshake);
        }
        let Some(version) = meta[VERSION].as_str() else {
            return refused("Expected a string at params._meta[io.modelcontextprotocol/protocolVersion]");
        };
        if version == super::VERSION {
            return refused("2025-11-25 starts with initialize and has no io.modelcontextprotocol/protocolVersion");
        }
        if version != LATEST {
            let mut refusal = error(&request["id"], -32022, "Unsupported protocol version");
            refusal["error"]["data"] = json!({"supported":[LATEST,super::VERSION],"requested":version});
            return Err(refusal);
        }
        if !meta[CAPABILITIES].is_object() {
            return refused("Expected an object at params._meta[io.modelcontextprotocol/clientCapabilities]");
        }
        if meta.get(CLIENT).is_some_and(|c| !c["name"].is_string() || !c["version"].is_string()) {
            return refused("Expected name and version at params._meta[io.modelcontextprotocol/clientInfo]");
        }
        Ok(Self::Stateless { named: meta[super::navigation::STRUCTURED] != true })
    }

    pub(super) fn is_stateless(self) -> bool {
        self != Self::Handshake
    }

    pub(super) fn sign(self, meta: &mut Value) {
        if self == (Self::Stateless { named: true }) {
            meta[SERVER] = server();
        }
    }

    pub(super) fn complete(self, result: &mut Value) {
        if self.is_stateless() {
            result["resultType"] = "complete".into();
            self.sign(&mut result["_meta"]);
            if result["_meta"].is_null() {
                result.as_object_mut().unwrap().remove("_meta");
            }
        }
    }

    pub(super) fn cache(self, result: &mut Value, is_fixed: bool) {
        if self.is_stateless() {
            result["cacheScope"] = "private".into();
            result["ttlMs"] = if is_fixed { FRESH_MS } else { 0 }.into();
        }
    }

    /// Arguments that a tool does not take: since 2026-07-28 the model is told, so that it can correct them.
    pub(super) fn wrong_arguments(self, mut refusal: Value) -> Value {
        if self == Self::Handshake {
            return refusal;
        }
        let text = refusal["error"]["message"].take();
        let mut result = json!({"isError":true,"content":[{"type":"text","text":text}]});
        if let Some(data) = refusal["error"].get_mut("data").filter(|v| v["code"] == super::names::INVALID) {
            result["structuredContent"] = data.take();
        }
        self.complete(&mut result);
        json!({"jsonrpc":"2.0","id":refusal["id"],"result":result})
    }
}

pub(super) fn discovered(slots: usize) -> Value {
    let mut guide = GUIDE.to_string();
    if slots > 1 {
        guide += &format!(" Every request also needs _meta {} = your slot, 0..{}.", super::SESSION, slots - 1);
    }
    json!({"supportedVersions":[LATEST,super::VERSION],"capabilities":{"tools":{}},"instructions":guide})
}

/// The request that a notification takes back.
pub(super) fn cancelled(notice: &Value) -> Option<&Value> {
    (notice["method"] == "notifications/cancelled" && notice.get("id").is_none())
        .then(|| &notice["params"]["requestId"])
}
