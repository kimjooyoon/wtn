use super::{Tool, Value, navigation, write_reply};
use std::collections::BTreeMap;
use std::io::{self, Write};

pub(super) enum Response {
    Json(Value),
    List { id: Value, tools: Vec<&'static Tool>, linked: bool, route: Option<usize> },
}

struct Entry {
    schema: Box<[u8]>,
    meta: Option<(Option<usize>, Vec<u8>)>,
}

pub(super) struct Catalog<'a> {
    actor: Option<&'a str>,
    entries: BTreeMap<&'static str, Entry>,
}

impl<'a> Catalog<'a> {
    pub(super) fn new(actor: Option<&'a str>) -> Self {
        Self { actor, entries: BTreeMap::new() }
    }
    pub(super) fn write(&mut self, output: &mut impl Write, response: Response) -> io::Result<()> {
        let (id, tools, linked, route) = match response {
            Response::Json(value) => return write_reply(output, &value),
            Response::List { id, tools, linked, route } => (id, tools, linked, route),
        };
        let mut out = io::BufWriter::with_capacity(8192, output);
        out.write_all(br#"{"id":"#)?;
        serde_json::to_writer(&mut out, &id)?;
        out.write_all(br#","jsonrpc":"2.0","result":{"#)?;
        if linked {
            out.write_all(br#""_meta":"#)?;
            serde_json::to_writer(&mut out, &navigation::list_meta(route))?;
            out.write_all(b",")?;
        }
        out.write_all(br#""tools":["#)?;
        for (index, t) in tools.into_iter().enumerate() {
            if index > 0 {
                out.write_all(b",")?;
            }
            let entry = self.entries.entry(t.0).or_insert_with(|| Entry {
                schema: serde_json::to_vec(&t.schema(self.actor)).unwrap().into_boxed_slice(),
                meta: None,
            });
            if linked {
                let (slot, meta) = entry.meta.get_or_insert_with(|| (route, Vec::new()));
                if *slot != route || meta.is_empty() {
                    meta.clear();
                    serde_json::to_writer(&mut *meta, &navigation::tool_meta(t.0, !t.3, route))?;
                    *slot = route;
                }
                out.write_all(br#"{"_meta":"#)?;
                out.write_all(meta)?;
                out.write_all(b",")?;
                out.write_all(&entry.schema[1..])?;
            } else {
                out.write_all(&entry.schema)?;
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
