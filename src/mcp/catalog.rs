use super::{Tool, Value, navigation, write_reply};
use serde::Serialize;
use serde_json::ser::{CharEscape, CompactFormatter, Formatter, Serializer};
use std::collections::BTreeMap;
use std::io::{self, Write};

pub(super) enum Response {
    Json(Value),
    Call { id: Value, value: super::Payload, meta: Option<Value>, structured_only: bool },
    List { id: Value, tools: Vec<&'static Tool>, linked: bool, route: Option<usize> },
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

enum Part {
    Json(Box<[u8]>),
    Session,
    Name,
}

#[derive(Default)]
struct Links(Vec<Part>);

impl Links {
    fn write(
        &mut self,
        out: &mut impl Write,
        field: &[u8],
        name: &'static str,
        build: impl FnOnce() -> Value,
    ) -> io::Result<()> {
        if self.0.is_empty() {
            let json = build().to_string();
            let slot = format!(r#","{}":0"#, navigation::SLOT);
            for (i, segment) in json.split(&slot).enumerate() {
                if i > 0 {
                    self.0.push(Part::Session);
                }
                for (j, text) in segment.split(r"\u0001").enumerate() {
                    if j > 0 {
                        self.0.push(Part::Name);
                    }
                    self.0.push(Part::Json(text.as_bytes().into()));
                }
            }
        }
        for part in &self.0 {
            out.write_all(match part {
                Part::Json(bytes) => bytes,
                Part::Session => field,
                Part::Name => name.as_bytes(),
            })?;
        }
        Ok(())
    }
}

pub(super) struct Catalog<'a> {
    actor: Option<&'a str>,
    entries: BTreeMap<&'static str, Box<[u8]>>,
    list: Links,
    forms: [Links; 2],
}

impl<'a> Catalog<'a> {
    pub(super) fn new(actor: Option<&'a str>) -> Self {
        Self { actor, entries: BTreeMap::new(), list: Links::default(), forms: Default::default() }
    }
    pub(super) fn write(&mut self, output: &mut impl Write, response: Response) -> io::Result<()> {
        let (id, tools, linked, route) = match response {
            Response::Json(value) => return write_reply(output, &value),
            Response::Call { id, value, meta, structured_only } => {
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
                out.write_all(br#"],"structuredContent":"#)?;
                serde_json::to_writer(&mut out, &value)?;
                out.write_all(b"}}\n")?;
                return out.flush();
            }
            Response::List { id, tools, linked, route } => (id, tools, linked, route),
        };
        let mut out = begin(output, &id)?;
        let mut field = Vec::new();
        if linked {
            if let Some(slot) = route {
                write!(field, r#","{}":{slot}"#, navigation::SLOT)?;
            }
            out.write_all(br#""_meta":"#)?;
            self.list.write(&mut out, &field, "", || navigation::list_meta(Some(0)))?;
            out.write_all(b",")?;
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
                self.forms[usize::from(t.3)]
                    .write(&mut out, &field, t.0, || navigation::tool_meta("\x01", !t.3, Some(0)))?;
                out.write_all(b",")?;
                out.write_all(&schema[1..])?;
            } else {
                out.write_all(schema)?;
            }
        }
        out.write_all(b"]}}\n")?;
        out.flush()
    }
}

#[test]
fn cached_schemas_preserve_wire_bytes_and_isolate_routes() {
    use super::TOOLS;
    use serde_json::json;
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
        let mut actual = Vec::new();
        catalog.write(&mut actual, Response::List { id, tools, linked, route }).unwrap();
        assert_eq!(actual, format!("{expected}\n").into_bytes());
        assert_eq!(catalog.entries.len(), TOOLS.len());
    }
}

#[test]
fn streamed_calls_match_json_for_escaped_text_routes_and_compact_results() {
    use serde_json::json;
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
                let mut bytes = Vec::new();
                cache
                    .write(
                        &mut bytes,
                        Response::Call {
                            id: id.clone(),
                            value: super::Payload::Plain(value.clone()),
                            meta,
                            structured_only,
                        },
                    )
                    .unwrap();
                assert_eq!(bytes, format!("{expected}\n").as_bytes());
            }
        }
    }
}
