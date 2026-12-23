// What must not leave the machine of a run: its folders, account, host and environment. Where a call names them they are
// written over, byte by byte so that the judge counts the same; the ledger is hashed, so there they are only found.
use super::*;

/// Names that tell nothing of anybody.
const GENERIC: [&str; 10] =
    ["root", "user", "admin", "runner", "ubuntu", "agent", "localhost", "local", "build", "docker"];
/// Where the paths of machines begin.
const TOPS: [&str; 14] = [
    "Users",
    "home",
    "root",
    "private",
    "var",
    "tmp",
    "Volumes",
    "opt",
    "etc",
    "mnt",
    "srv",
    "workspace",
    "usr",
    "Library",
];
/// Shorter values of the environment are words like any others.
const LONG: usize = 12;

#[derive(Default)]
pub struct Private {
    /// Told wherever they stand.
    parts: Vec<String>,
    /// Told only as whole words.
    words: Vec<String>,
}

fn is_word(byte: Option<&u8>) -> bool {
    byte.is_some_and(|byte| byte.is_ascii_alphanumeric())
}

/// Where a word stands by itself.
fn word_at(text: &str, word: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let is_whole =
        |at: &usize| !is_word(at.checked_sub(1).and_then(|at| bytes.get(at))) && !is_word(bytes.get(at + word.len()));
    text.match_indices(word).map(|(at, _)| at).find(is_whole)
}

/// The first path of a machine: from its slash to where it can't go on.
fn path_at(text: &str) -> Option<(usize, usize)> {
    text.match_indices('/').find_map(|(at, _)| {
        let is_inside = text[..at].bytes().last().is_some_and(|b| b.is_ascii_alphanumeric() || b"._-~".contains(&b));
        let (top, rest) = text[at + 1..].split_once('/')?;
        let is_path = !is_inside && TOPS.contains(&top) && rest.starts_with(|c: char| c.is_alphanumeric() || c == '.');
        let is_end = |c: char| c.is_whitespace() || c.is_control() || "\"'`\\,;:()<>|{}[]".contains(c);
        is_path.then(|| (at, text[at..].find(is_end).unwrap_or(text.len() - at)))
    })
}

fn over(text: &mut String, at: usize, length: usize) {
    text.replace_range(at..at + length, &"_".repeat(length));
}

/// A text and all texts that are written inside it, as JSON or in hex.
fn any_inside(text: &str, is_so: &dyn Fn(&str) -> bool) -> bool {
    fn any(value: &Value, is_so: &dyn Fn(&str) -> bool) -> bool {
        match value {
            Value::String(text) => any_inside(text, is_so),
            Value::Array(items) => items.iter().any(|item| any(item, is_so)),
            Value::Object(fields) => fields.iter().any(|(name, value)| is_so(name) || any(value, is_so)),
            _ => false,
        }
    }
    let hex = |word: &str| -> Option<String> {
        let is_hex = word.len() >= 8 && word.len().is_multiple_of(2) && word.bytes().all(|b| b.is_ascii_hexdigit());
        let byte = |at: usize| u8::from_str_radix(&word[at..at + 2], 16).ok();
        String::from_utf8(is_hex.then(|| (0..word.len()).step_by(2).map(byte).collect::<Option<Vec<u8>>>())??).ok()
    };
    is_so(text)
        || serde_json::from_str(text).is_ok_and(|value| any(&value, is_so))
        || text.split_whitespace().filter_map(hex).any(|inside| is_so(&inside))
}

impl Private {
    /// What is private here, but for what stands in a public text anyway.
    pub fn here(run: &Path, public: &str) -> Result<Self> {
        let of = |name: &str| std::env::var(name).unwrap_or_default();
        let home = of("HOME");
        let host = String::from_utf8(Command::new("uname").arg("-n").output()?.stdout)?.trim().to_string();
        let account = home.rsplit('/').next().unwrap_or_default().to_string();
        let short = host.split('.').next().unwrap_or_default().to_string();
        let mut words = vec![of("USER"), of("LOGNAME"), account, short, host];
        let is_told = |word: &String| GENERIC.contains(&word.as_str()) || word_at(public, word).is_some();
        words.retain(|word| word.len() > 2 && !is_told(word));
        let folders = [run.to_path_buf(), root()?, home.into(), std::env::temp_dir(), std::env::current_dir()?];
        let real = folders.iter().filter_map(|folder| folder.canonicalize().ok());
        let folders = folders.iter().cloned().chain(real).map(|folder| folder.display().to_string());
        let folders = folders.map(|folder| folder.trim_end_matches('/').to_string()).filter(|folder| folder.len() > 3);
        let values = std::env::vars_os().filter_map(|(_, value)| value.into_string().ok());
        let is_value = |value: &String| {
            value.len() >= LONG && !value.bytes().all(|b| b.is_ascii_digit()) && !public.contains(value.as_str())
        };
        let mut parts: Vec<String> = folders.chain(values.filter(is_value)).collect();
        // What is part of another goes after it.
        parts.sort_by_key(|part| std::cmp::Reverse(part.len()));
        parts.dedup();
        Ok(Self { parts, words })
    }

    /// The same number of bytes without anything private that stands there as it is.
    pub fn hide(&self, text: &str) -> String {
        let mut text = text.to_string();
        for part in &self.parts {
            text = text.replace(part.as_str(), &"_".repeat(part.len()));
        }
        while let Some((at, length)) = path_at(&text) {
            over(&mut text, at, length);
        }
        for word in &self.words {
            while let Some(at) = word_at(&text, word) {
                over(&mut text, at, word.len());
            }
        }
        text
    }

    /// Whether it tells something private, also in what is written inside it. Without a machine only paths are known.
    pub fn is_in(&self, text: &str) -> bool {
        any_inside(text, &|text| {
            path_at(text).is_some()
                || self.parts.iter().any(|part| text.contains(part.as_str()))
                || self.words.iter().any(|word| word_at(text, word).is_some())
        })
    }
}
