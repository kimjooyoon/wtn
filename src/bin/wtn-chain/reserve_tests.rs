use super::*;

#[test]
fn reserve_request_accepts_only_the_bound_public_scope() {
    let folder = Scratch::new().unwrap();
    let args = ["reserve-at".to_owned(), "1".to_owned(), origin::HEAD.to_owned()];
    let rejected =
        |path: &std::path::Path| crate::run(path, &args, (&mut &b""[..], &mut Vec::new())).unwrap_err().to_string();
    assert_eq!(rejected(&folder.0), "reserve_stdin_only");
    assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 0);
    assert_eq!(rejected(std::path::Path::new("-")), "reserve_truncated");
    let request = |n: &str, head: &str, data: &[u8]| read(n, head, &mut &*data).unwrap_err().to_string();
    for bad in ["0", "+1", "01", "4097"] {
        assert_eq!(request(bad, origin::HEAD, b""), "reserve_height");
    }
    for bad in ["bad", &origin::HEAD.to_uppercase(), &"x".repeat(64)] {
        assert_eq!(request("1", bad, b""), "reserve_head");
    }
    assert_eq!(request("1", origin::HEAD, b""), "reserve_truncated");
    assert_eq!(request("1", origin::HEAD, b"{\"private\":1}\n"), "reserve_genesis");
    assert_eq!(request("1", origin::HEAD, &vec![b' '; light::START as usize + 1]), "too_large");
    let mut limit = 1;
    assert!(frame(&mut &b"ab"[..], &mut limit, LIMIT).is_err());
    assert_eq!(limit, 1);
    let mut src = &b"a\nb"[..];
    let mut limit = 2;
    assert_eq!(frame(&mut src, &mut limit, LIMIT).unwrap(), b"a");
    assert_eq!(limit, 0);
    assert!(frame(&mut src, &mut limit, LIMIT).is_err());
}

pub(crate) fn synthetic(pin: &str, genesis: &[u8], first: &[u8], second: &[u8], expected: &Value) {
    let b1: Block = serde_json::from_slice(first).unwrap();
    let b2: Block = serde_json::from_slice(second).unwrap();
    let h1 = b1.certificate().unwrap().id().unwrap();
    let h2 = b2.certificate().unwrap().id().unwrap();
    let one = [genesis, b"\n", first, b"\n"].concat();
    let two = [one.as_slice(), second, b"\n"].concat();
    let check = |n, head: &str, pool: &str, data: &[u8]| {
        replay(Prefix { genesis: pin, first: &h1, pool }, n, head, &mut &*data)
    };
    let fail = |n, head: &str, data: &[u8]| check(n, head, "ann", data).err().unwrap().to_string();
    assert_eq!(check(1, &h1, "ann", &one).unwrap().earned, 10_000);
    let at = check(2, &h2, "ann", &two).unwrap();
    assert_eq!((at.earned, at.free), (8_000, 0));
    assert_eq!(check(1, &h1, "pat", &one).unwrap().earned, 0);
    assert_eq!(check(2, &h2, "pat", &two).unwrap().earned, 950);
    assert_eq!(expected["head"], h2);
    assert_eq!(expected["height"], 2);
    assert_eq!(expected["available"]["earned"], at.earned);
    assert_eq!(expected["available"]["free"], at.free);
    assert_eq!(expected["issued"], json!(at.issued));
    assert_eq!(fail(2, &h2, &one), "reserve_truncated");
    assert_eq!(fail(2, &h2, &[b" ".as_slice(), &two].concat()), "reserve_genesis");
    assert_eq!(fail(2, &h2, &[one.as_slice(), b"{\"private\":0}"].concat()), "reserve_block");
    assert_eq!(fail(1, &h1, &two), "reserve_trailing");
    assert_eq!(fail(2, &h1, &two), "reserve_head");
    assert_eq!(fail(2, &h2, &[one.as_slice(), first].concat()), "reserve_certificate");
    assert_eq!(fail(2, &h2, &[two.as_slice(), b"\n"].concat()), "reserve_trailing");
    let mut unsigned = b2.clone();
    unsigned.votes.clear();
    assert_eq!(fail(2, &h2, &[one.as_slice(), &unsigned.encode().unwrap()].concat()), "reserve_certificate");
    let mut altered = b2;
    altered.events[1].push('\n');
    assert_eq!(fail(2, &h2, &[one.as_slice(), &altered.encode().unwrap()].concat()), "reserve_certificate");
    assert_eq!(
        replay(Prefix { genesis: pin, first: &h2, pool: "ann" }, 2, &h2, &mut &two[..]).err().unwrap().to_string(),
        "reserve_first"
    );
    assert_eq!(read("2", &h2, &mut &two[..]).unwrap_err().to_string(), "other_chain");
    let status = report(2, &h2, at);
    assert_eq!(status["certificate"]["checked"], 2);
    assert_eq!(status["certificate"]["issuer_seals_checked"], false);
    for k in ["distributable", "current", "canonical_claims", "recipient_net"] {
        assert_eq!(status.get(k), Some(&Value::Null));
    }
    assert_eq!(status["later_spend"]["required"], false);
    assert_eq!(status["authority"], json!([]));
    assert_eq!(status["retry"], false);
    assert!(!status.to_string().contains("pat"));
}
