use super::{
    CHAIN, Checkpoint, Deserialize, GENESIS, POLICY, Purpose, ROLES, Result, Scope, Serialize, Value, canonical,
    digest, hash, json,
};
use crate::pq::{Suite, suite, transition::Evidence, verify_signed};

pub(in crate::pq::transition) const DOMAIN: &str = "wtn.native.pq-finality.1";
const ACTION: &str = "wtn.native.pq-action.1";
const V2: &str = "wtn-chain-v2";
type Signatures = Vec<(usize, String)>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::pq::transition) struct LedgerState {
    genesis: String,
    needs: (u64, String),
    deals: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proof {
    state: LedgerState,
    events: String,
    prepare: Signatures,
    vote: Signatures,
    action: Signatures,
}

#[derive(Serialize)]
pub(in crate::pq::transition) struct Action<'a> {
    purpose: Purpose,
    payload_sha256: &'a str,
}

impl<'a> Action<'a> {
    pub(in crate::pq::transition) fn parse(role: &str, payload_sha256: &'a str) -> Result<Self> {
        let purpose = match role {
            "transfer" => Purpose::Transfer,
            "credit" => Purpose::Credit,
            "receipt" => Purpose::Receipt,
            "recovery" => Purpose::Recovery,
            "release" => Purpose::Release,
            "update" => Purpose::Update,
            _ => return Err("pq_action_role"),
        };
        if !hash(payload_sha256) {
            return Err("pq_action_subject");
        }
        Ok(Self { purpose, payload_sha256 })
    }
}

fn signed(e: &Evidence, domain: &str, purpose: Purpose, subject: &str, signatures: &Signatures) -> Result<u32> {
    let i = ROLES.iter().position(|&r| r == purpose).ok_or("pq_action_role")?;
    let trust = &e.incoming[i].trust;
    let next = &e.plan.next;
    let pin = &next.trust[i];
    if Suite::from(trust)? != Suite::Category5 {
        return Err("pq_finality_suite");
    }
    let scope = Scope { purpose, height: next.height, parent: e.prior.head.clone(), subject_sha256: subject.into() };
    let data = super::super::proof_message(domain, pin, &scope)?;
    verify_signed(trust, &scope, signatures, pin, &digest(&canonical(&scope)?), &data)
}

impl LedgerState {
    pub(in crate::pq::transition) fn first_header(&self, events: &str) -> Result<Vec<u8>> {
        canonical(&(V2, (2, crate::HEAD, self, events)))
    }

    pub(in crate::pq::transition) fn extend(before: &str, event: &str, deals: &str) -> Result<(Self, String)> {
        if !event.ends_with('\n') || event.trim().is_empty() || event.lines().count() != 1 {
            return Err("pq_first_event");
        }
        let needs = [before, event].concat();
        let state = Self {
            genesis: GENESIS.into(),
            needs: (needs.len() as u64, digest(needs.as_bytes())),
            deals: deals.into(),
        };
        let events = wtn::json_digest((V2, [event, ""])).map_err(|_| "pq_format")?.0;
        Ok((state, events))
    }

    pub(in crate::pq::transition) fn head(&self, height: u64, parent: &str, events: &str) -> Result<String> {
        self.id(V2, height, parent, events)
    }

    pub(in crate::pq::transition) fn opening(
        &self,
        events: &[String; 2],
        deals: &str,
        rounds: bool,
    ) -> Result<(String, String)> {
        let domain = if rounds { "wtn-chain-v3" } else { V2 };
        let needs = events[0].as_bytes();
        if self.deals != deals || self.needs != (needs.len() as u64, digest(needs)) {
            return Err("pq_opening_state");
        }
        let hash = wtn::json_digest((domain, events)).map_err(|_| "pq_format")?.0;
        Ok((self.id(domain, 1, GENESIS, &hash)?, hash))
    }

    fn id(&self, domain: &str, height: u64, parent: &str, events: &str) -> Result<String> {
        if self.genesis != GENESIS || ![self.needs.1.as_str(), self.deals.as_str(), events].into_iter().all(hash) {
            return Err("pq_finality_state");
        }
        Ok(wtn::json_digest((domain, (height, parent, self, events))).map_err(|_| "pq_format")?.0)
    }
}

pub(in crate::pq::transition) fn subject(c: &Checkpoint) -> Result<String> {
    Ok(digest(&canonical(&(digest(&canonical(c)?), &c.state.head))?))
}

impl Proof {
    pub(super) fn verify(
        self,
        c: &Checkpoint,
        e: &Evidence,
        action: Option<&Action<'_>>,
        request_subject: &str,
    ) -> Result<Value> {
        let head = self.state.head(c.state.height, &c.parent, &self.events)?;
        if head != c.state.head || e.plan.next.head != head || c.parent != e.prior.head {
            return Err("pq_finality_head");
        }
        let subject = subject(c)?;
        let prepare = signed(e, DOMAIN, Purpose::Prepare, &subject, &self.prepare)?;
        let vote = signed(e, DOMAIN, Purpose::Vote, &subject, &self.vote)?;
        let assertion = match action {
            Some(a) => {
                let count = signed(e, ACTION, a.purpose, request_subject, &self.action)?;
                json!({"purpose":a.purpose,"signatures":count,"request_subject_sha256":request_subject})
            }
            None if self.action.is_empty() => Value::Null,
            None => return Err("pq_unexpected_action"),
        };
        Ok(json!({"id":DOMAIN,"suite":suite::NEXT,"header":V2,"head":head,
            "prepare":prepare,"vote":vote,"action":assertion,"scope":"pq_header_only","events_replayed":false,
            "application_authorized":false,"independent_control":null,"authority":[]}))
    }
}

pub(super) fn profile() -> Value {
    json!({"id":DOMAIN,"suite":suite::NEXT,"header":[V2,["height","parent",["genesis","needs","deals"],"events_sha256"]],
        "state":"ordered object genesis,needs=[bytes,sha256],deals","proof":["state","events","prepare","vote","action"],
        "scope":"pq_header_only","policy_change":false,"legacy_votes_accepted":false,
        "subject_sha256":"sha256(ordered_compact([checkpoint_sha256,head]))",
        "message":[DOMAIN,CHAIN,GENESIS,POLICY,"ROLE_TRUST_SHA256","scope_object"],
        "roles":["prepare","vote"],"lists":[["key_index","base64"]],"authority":[],
        "action":{"id":ACTION,"argv_replace":["pq-cutover","pq-action"],"argv_append":["ROLE","PAYLOAD_SHA256"],
            "roles":["transfer","credit","receipt","recovery","release","update"],
            "request_append":{"action":["purpose","payload_sha256"]},"subject_sha256":"same_as_release_reply",
            "message":[ACTION,CHAIN,GENESIS,POLICY,"ROLE_TRUST_SHA256","scope_object"],
            "absent":"empty_action_list","authorization":false}})
}
