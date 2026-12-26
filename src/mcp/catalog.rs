use super::navigation;
use super::{Revision, Tool, Value, json, write_reply};
use serde::Serialize;
use serde_json::ser::{CharEscape, CompactFormatter, Formatter, Serializer};
use std::collections::BTreeMap;
use std::io::{self, Write};

pub(super) enum Response {
    Json(Value),
    Call { id: Value, value: super::Payload, meta: Option<Value>, structured_only: bool, revision: Revision },
    List { id: Value, tools: Vec<&'static Tool>, linked: bool, route: Option<usize>, revision: Revision },
}

struct EscapeJson;

impl Formatter for EscapeJson {
    fn begin_string<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b"\\\"")
    }

    fn end_string<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.begin_string(writer)
    }

    fn write_char_escape<W: ?Sized + Write>(&mut self, writer: &mut W, escape: CharEscape) -> io::Result<()> {
        match escape {
            CharEscape::Quote | CharEscape::ReverseSolidus => writer.write_all(b"\\\\")?,
            _ => writer.write_all(b"\\")?,
        }
        CompactFormatter.write_char_escape(writer, escape)
    }
}

fn begin<'a, W: Write>(output: &'a mut W, id: &Value) -> io::Result<io::BufWriter<&'a mut W>> {
    let mut out = io::BufWriter::with_capacity(8192, output);
    out.write_all(br#"{"id":"#)?;
    serde_json::to_writer(&mut out, id)?;
    out.write_all(br#","jsonrpc":"2.0","result":{"#)?;
    Ok(out)
}

struct Links<'a>(Option<&'a str>);

impl Links<'_> {
    fn session(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(br#"{"io.github.kimjooyoon/links":true"#)?;
        if let Some(slot) = self.0 {
            out.write_all(br#","io.github.kimjooyoon/session":"#)?;
            out.write_all(slot.as_bytes())?;
        }
        Ok(())
    }

    // An object without its last brace.
    fn write(&self, out: &mut impl Write, tool: Option<&Tool>) -> io::Result<()> {
        out.write_all(br#"{"io.github.kimjooyoon/links":{"_links":{"#)?;
        let names = if let Some(t) = tool {
            if !t.3 || t.0 == "complain" {
                out.write_all(br#""form":{"href":"wtn:tool/"#)?;
                out.write_all(t.0.as_bytes())?;
                out.write_all(br##"","inputSchema":"#/inputSchema","method":"tools/call","params":{"_meta":"##)?;
                self.session(out)?;
                out.write_all(br#"},"arguments":{},"name":""#)?;
                out.write_all(t.0.as_bytes())?;
                if t.0 == "complain" {
                    out.write_all(br#""},"requires_consent":true},"#)?;
                } else {
                    out.write_all(br#""}},"#)?;
                }
            }
            if let Some(reads) = navigation::recovery_reads(t.0) {
                out.write_all(br#""reconcile":"#)?;
                self.selector(out, reads)?;
                out.write_all(b",")?;
            }
            out.write_all(br#""self":"#)?;
            std::slice::from_ref(&t.0)
        } else {
            out.write_all(br#""catalog":"#)?;
            &[]
        };
        self.selector(out, names)?;
        out.write_all(b"}}")
    }

    fn selector(&self, out: &mut impl Write, names: &[&str]) -> io::Result<()> {
        out.write_all(br#"{"href":"wtn:tools","method":"tools/list","params":{"_meta":"#)?;
        self.session(out)?;
        if let Some((first, rest)) = names.split_first() {
            out.write_all(br#","io.github.kimjooyoon/toolNames":[""#)?;
            out.write_all(first.as_bytes())?;
            for name in rest {
                out.write_all(br#"",""#)?;
                out.write_all(name.as_bytes())?;
            }
            out.write_all(br#""]"#)?;
        }
        out.write_all(b"}}}")
    }
}

pub(super) struct Catalog<'a> {
    actor: Option<&'a str>,
    entries: BTreeMap<&'static str, Box<[u8]>>,
}

impl<'a> Catalog<'a> {
    pub(super) fn new(actor: Option<&'a str>) -> Self {
        Self { actor, entries: BTreeMap::new() }
    }
    pub(super) fn write(&mut self, output: &mut impl Write, response: Response) -> io::Result<()> {
        let (id, tools, linked, route, revision) = match response {
            Response::Json(value) => return write_reply(output, &value),
            Response::Call { id, value, mut meta, structured_only, revision } => {
                if revision == (Revision::Stateless { named: true }) {
                    revision.sign(meta.get_or_insert(Value::Null));
                }
                let mut out = begin(output, &id)?;
                if let Some(meta) = meta {
                    out.write_all(br#""_meta":"#)?;
                    serde_json::to_writer(&mut out, &meta)?;
                    out.write_all(b",")?;
                }
                out.write_all(br#""content":["#)?;
                if !structured_only {
                    out.write_all(br#"{"text":""#)?;
                    value.serialize(&mut Serializer::with_formatter(&mut out, EscapeJson))?;
                    out.write_all(br#"","type":"text"}"#)?;
                }
                out.write_all(b"],")?;
                if revision.is_stateless() {
                    out.write_all(br#""resultType":"complete","#)?;
                }
                out.write_all(br#""structuredContent":"#)?;
                serde_json::to_writer(&mut out, &value)?;
                out.write_all(b"}}\n")?;
                return out.flush();
            }
            Response::List { id, tools, linked, route, revision } => (id, tools, linked, route, revision),
        };
        let mut head = json!({});
        revision.complete(&mut head);
        revision.cache(&mut head, true);
        let head = head.as_object_mut().unwrap();
        let server = head.remove("_meta").map(|meta| meta.to_string());
        let mut out = begin(output, &id)?;
        let mut digits = itoa::Buffer::new();
        let links = Links(match route {
            Some(slot) => Some(digits.format(slot)),
            None => None,
        });
        if linked {
            out.write_all(br#""_meta":"#)?;
            links.write(&mut out, None)?;
            if let Some(server) = &server {
                out.write_all(b",")?;
                out.write_all(&server.as_bytes()[1..])?;
            } else {
                out.write_all(b"}")?;
            }
            out.write_all(b",")?;
        } else if let Some(server) = &server {
            write!(out, r#""_meta":{server},"#)?;
        }
        for (key, value) in head {
            write!(out, r#""{key}":{value},"#)?;
        }
        out.write_all(br#""tools":["#)?;
        for (index, t) in tools.into_iter().enumerate() {
            if index > 0 {
                out.write_all(b",")?;
            }
            let schema = self.entries.entry(t.0).or_insert_with(|| {
                assert!(t.0.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
                serde_json::to_vec(&t.schema(self.actor)).unwrap().into_boxed_slice()
            });
            if linked {
                out.write_all(br#"{"_meta":"#)?;
                links.write(&mut out, Some(t))?;
                out.write_all(b"},")?;
                out.write_all(&schema[1..])?;
            } else {
                out.write_all(schema)?;
            }
        }
        out.write_all(b"]}}\n")?;
        out.flush()
    }
}

#[cfg(test)]
const REVISIONS: [Revision; 3] =
    [Revision::Handshake, Revision::Stateless { named: true }, Revision::Stateless { named: false }];

// The bytes that 2025-11-25 always had. Since 2026-07-28 the same with what that adds, in any order.
#[cfg(test)]
fn same(revision: Revision, mut expected: Value, is_list: bool, actual: &[u8]) {
    if revision == Revision::Handshake {
        return assert_eq!(actual, format!("{expected}\n").as_bytes());
    }
    revision.complete(&mut expected["result"]);
    if is_list {
        revision.cache(&mut expected["result"], true);
    }
    assert_eq!(serde_json::from_slice::<Value>(actual).unwrap(), expected);
    assert_eq!(actual.iter().position(|&b| b == b'\n'), Some(actual.len() - 1));
}

#[test]
fn cached_schemas_preserve_wire_bytes_and_isolate_routes() {
    use super::TOOLS;
    let mut catalog = Catalog::new(Some("ann"));
    for (id, linked, route) in [
        (json!("id\n\"한"), true, Some(255)),
        (json!(null), false, None),
        (json!(23), true, None),
        (json!(0), true, Some(0)),
        (json!(1), true, Some(9)),
        (json!(2), true, Some(10)),
        (json!(3), true, Some(99)),
        (json!(4), true, Some(100)),
        (json!(-3), true, Some(255)),
    ] {
        let tools: Vec<_> = TOOLS.iter().rev().collect();
        let mut expected = json!({"jsonrpc":"2.0","id":id,"result":{"tools":[]}});
        let result = &mut expected["result"];
        if linked {
            result["_meta"] = navigation::list_meta(route);
        }
        for t in &tools {
            let mut v = t.schema(Some("ann"));
            if linked {
                v["_meta"] = navigation::tool_meta(t.0, !t.3, route);
            }
            result["tools"].as_array_mut().unwrap().push(v);
        }
        for revision in REVISIONS {
            let mut actual = Vec::new();
            let (id, tools) = (id.clone(), tools.clone());
            catalog.write(&mut actual, Response::List { id, tools, linked, route, revision }).unwrap();
            same(revision, expected.clone(), true, &actual);
            assert_eq!(catalog.entries.len(), TOOLS.len());
        }
    }
}

#[test]
fn streamed_calls_match_json_for_escaped_text_routes_and_compact_results() {
    let mut cache = Catalog::new(None);
    let id = json!("한\n\"\\");
    let ascii: String = (0..=127).map(char::from).collect();
    for value in [
        json!({(ascii.clone()):ascii}),
        json!(null),
        json!([0,-1,true,false,{"\t":"\u{0000}\\\"\r\n🦀".repeat(4000)}]),
        json!("일".repeat(350000)),
    ] {
        for structured_only in [false, true] {
            for meta in [None, Some(navigation::list_meta(Some(255)))] {
                let content =
                    if structured_only { json!([]) } else { json!([{"text":value.to_string(),"type":"text"}]) };
                let mut expected =
                    json!({"jsonrpc":"2.0","id":id,"result":{"content":content,"structuredContent":value}});
                if let Some(m) = &meta {
                    expected["result"]["_meta"] = m.clone();
                }
                for revision in REVISIONS {
                    let mut bytes = Vec::new();
                    let (id, value, meta) = (id.clone(), super::Payload::Plain(value.clone()), meta.clone());
                    cache.write(&mut bytes, Response::Call { id, value, meta, structured_only, revision }).unwrap();
                    same(revision, expected.clone(), false, &bytes);
                }
            }
        }
    }
}
