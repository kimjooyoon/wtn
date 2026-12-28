use super::{Attestation, BTreeMap, Book, Scheme, Scratch, fs, hash};
use std::path::PathBuf;

pub(super) struct Fixture {
    temp: Scratch,
    pub(super) jobs: PathBuf,
    pub(super) bank: PathBuf,
    pub(super) scheme: Scheme,
    pub(super) host: Attestation,
}

pub(super) fn pair(index: u8, program: &str, solver: &str, example: &str) -> String {
    let digest = hash(program.as_bytes());
    let rule = lines::to_hex(program.as_bytes());
    let proof = lines::to_hex(example.as_bytes());
    format!(
        "offer a{index} asker 20 sha256-{digest}\nprove a{index} {solver} {rule}\ncheck {rule}\n\
         offer b{index} adopter 20 check-{digest}\nprove b{index} worker {proof}\n"
    )
}

impl Fixture {
    pub(super) fn new() -> Option<Self> {
        let temp = Scratch::new().ok()?;
        let jobs = temp.0.join("usage.deals");
        let bank = temp.0.join("reserve.deals");
        let initial = "deposit treasury 300\npay treasury reserve 300 start\n";
        let uses = format!("deposit asker 200\ndeposit adopter 200\n{}", pair(1, "has A", "solver", "A"));
        let scheme = Scheme {
            funder: "treasury".into(),
            reserve: "reserve".into(),
            gross: 100,
            limit: 200,
            probes: ["A", "AB", "B", "X"].map(String::from).to_vec(),
            slots: BTreeMap::from([(3, [9; 32]), (6, [7; 32])]),
        };
        let host = Attestation {
            jobs: hash(uses.as_bytes()),
            opening: hash(initial.as_bytes()),
            opening_bytes: initial.len(),
            scheme: scheme.pin()?,
            operators: [
                ("treasury", 1),
                ("reserve", 1),
                ("asker", 2),
                ("solver", 3),
                ("adopter", 4),
                ("worker", 5),
                ("another", 6),
            ]
            .into_iter()
            .map(|(name, id)| (name.into(), id))
            .collect(),
            cleared: ["a1", "b1"].map(String::from).into(),
        };
        fs::write(&bank, initial).ok()?;
        fs::write(&jobs, uses).ok()?;
        Some(Self { temp, jobs, bank, scheme, host })
    }

    pub(super) fn open(&self) -> Option<(Book<'_>, Book<'_>)> {
        Some((Book::open(&self.jobs, &self.temp.0)?, Book::open(&self.bank, &self.temp.0)?))
    }
}
