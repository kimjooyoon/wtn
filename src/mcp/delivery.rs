use base64::{Engine, engine::general_purpose::STANDARD};
use miniz_oxide::{
    deflate::compress_to_vec_zlib,
    inflate::{
        TINFLStatus,
        core::{DecompressorOxide, decompress, inflate_flags::*},
    },
};

const MAX: usize = 65536;
const INVALID: &str = "invalid wtn-z1 delivery";
pub(super) const PREFIX: &str = "wtn-z1:";

pub(super) fn encode(text: &str) -> Result<String, String> {
    let n = text.len();
    if !(1..=MAX).contains(&n) {
        return Err("expected 1..65536 UTF-8 bytes".into());
    }
    let payload = STANDARD.encode(compress_to_vec_zlib(text.as_bytes(), 6));
    let wire = format!("{PREFIX}{n}:{payload}");
    if wire.len() > 4096 {
        return Err("compressed delivery exceeds 4096 bytes".into());
    }
    Ok(wire)
}

pub(super) fn decode(wire: &str) -> Result<String, String> {
    let (size, data) = wire.strip_prefix(PREFIX).and_then(|s| s.split_once(':')).ok_or(INVALID)?;
    let n = size.parse::<usize>().map_err(|_| INVALID)?;
    if wire.len() > 4096 || !(1..=MAX).contains(&n) || size != n.to_string() {
        return Err(INVALID.into());
    }
    let bytes = STANDARD.decode(data).map_err(|_| INVALID)?;
    let mut out = vec![0; n + 1];
    let flags = TINFL_FLAG_PARSE_ZLIB_HEADER | TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let (status, read, written) = decompress(&mut DecompressorOxide::new(), &bytes, &mut out, 0, flags);
    if status != TINFLStatus::Done || read != bytes.len() || written != n {
        return Err(INVALID.into());
    }
    out.truncate(n);
    String::from_utf8(out).map_err(|_| INVALID.into())
}

#[test]
fn bounded_exact_stream() {
    for text in ["x".into(), "안녕\n".repeat(1500), "a".repeat(MAX)] {
        let wire = encode(&text).unwrap();
        assert_eq!(decode(&wire).unwrap(), text);
        assert!(decode(&wire[..wire.len() - 1]).is_err());
    }
    let packet = |n: usize, bytes: &[u8]| format!("{PREFIX}{n}:{}", STANDARD.encode(bytes));
    let mut bytes = compress_to_vec_zlib(b"ok", 6);
    for n in [0, 1, 3, MAX + 1] {
        assert!(decode(&packet(n, &bytes)).is_err());
    }
    bytes.push(0);
    assert!(decode(&packet(2, &bytes)).is_err());
    bytes.pop();
    *bytes.last_mut().unwrap() ^= 1;
    assert!(decode(&packet(2, &bytes)).is_err());
    assert!(decode(&packet(1, &compress_to_vec_zlib(&[255], 6))).is_err());
    assert!(decode(&packet(MAX, &compress_to_vec_zlib(&vec![0; MAX + 1], 6))).is_err());
    assert!(encode(&"x".repeat(MAX + 1)).is_err());
    let noisy: String = (0u32..256).map(|n| deals::hash(&n.to_le_bytes())).collect();
    assert!(encode(&noisy).is_err());
}
