//! `attack`: does `check` notice when the specifications are made wrong?
//!
//! Each attack changes one file in a copy of the repository, under `target/`, and
//! `check` has to fail there. An attack that gets through is a hole in `check`.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::{Result, output};

struct Attack {
    name: &'static str,
    file: &'static str,
    /// The text to replace, where it first stands. If empty, the new text goes to the end.
    old: &'static str,
    new: &'static str,
}

const LEDGER: &str = "spec/antt/src/Ledger.antt";
const BOND: &str = "spec/smt/fraud_bond_safe.smt2";

#[rustfmt::skip]
const ATTACKS: &[Attack] = &[
    Attack { name: "assume anything by an axiom", file: LEDGER, old: "", new: "\naxiom pub free_money : ⊥\n" },
    Attack { name: "leave a hole in a proof", file: LEDGER, old: "season_never_mints a = omega", new: "season_never_mints a = ?later" },
    Attack { name: "mint tokens at the end of a season", file: LEDGER, old: "{ granted = 0 }\n", new: "{ granted = a.granted + 1 }\n" },
    Attack { name: "leave a module out of the library", file: "spec/antt/src/Lib.antt", old: "pub mod Ledger\n", new: "" },
    Attack { name: "pay before the dispute window ends", file: "spec/antt/src/Claim.antt", old: "window ≤ age → Step", new: "zero ≤ age → Step" },
    Attack { name: "pay a claim in dispute", file: "spec/antt/src/Claim.antt", old: "  clear :", new: "  bribe : {age : ℕ} → Step window age disputed age paid\n  clear :" },
    Attack { name: "let an upgrade raise latency", file: "spec/antt/src/Upgrade.antt", old: "(new.latency ≤ old.latency)", new: "(old.latency ≤ new.latency)" },
    Attack { name: "ask for a smaller bond", file: "spec/antt/src/Claim.antt", old: "/ caught_percent", new: "/ 40" },
    Attack { name: "change a number but not the documents", file: "spec/antt/src/Tooling.antt", old: "max_worktrees = 8", new: "max_worktrees = 9" },
    Attack { name: "weaken the assumption of a Z3 model", file: BOND, old: "(>= (* p bond)", new: "(>= (* 2 p bond)" },
    Attack { name: "make a Z3 model hold for no reason", file: BOND, old: "(and (> p 0)", new: "(and (> p 1)" },
    Attack { name: "ask Z3 nothing", file: BOND, old: "(check-sat)", new: "(echo \"unsat\")" },
    Attack { name: "edit a generated document", file: "docs/PLAN.ko.md", old: "# WTN 계획", new: "# WTN 새 계획" },
    Attack { name: "edit a generated rule", file: "tools/rules.rs", old: "MAX_WORKTREES: u64 = 8", new: "MAX_WORKTREES: u64 = 80" },
    Attack { name: "cite a theorem that doesn't exist", file: LEDGER, old: "{{def Ledger.end_season}}", new: "{{def Ledger.proved}}" },
];

pub fn attack() -> Result<()> {
    let root = std::env::current_dir()?;
    let copy = root.join("target/attack");
    let tracked = output(Command::new("git").args(["ls-files", "--cached", "--others", "--exclude-standard"]))?;
    let tool = std::env::current_exe()?;
    let write = |file: &str, text: &str| -> Result<()> {
        let path = copy.join(file);
        fs::create_dir_all(path.parent().ok_or("no folder")?)?;
        Ok(fs::write(path, text)?)
    };
    if copy.exists() {
        fs::remove_dir_all(&copy)?;
    }
    for file in tracked.lines().filter(|file| Path::new(file).is_file()) {
        write(file, &fs::read_to_string(file)?)?;
    }
    std::os::unix::fs::symlink(root.join(".tools").canonicalize()?, copy.join(".tools"))?;
    let check = || Command::new(&tool).args(["check", "--fresh"]).env("WTN_ROOT", &copy).output();

    if !check()?.status.success() {
        return Err("the specifications don't hold as they are\nnext: cargo wtn check".into());
    }
    let mut missed = Vec::new();
    for attack in ATTACKS {
        let text = fs::read_to_string(attack.file)?;
        let changed =
            if attack.old.is_empty() { text.clone() + attack.new } else { text.replacen(attack.old, attack.new, 1) };
        if changed == text {
            return Err(format!("{}: {} no longer has the text to replace", attack.name, attack.file).into());
        }
        write(attack.file, &changed)?;
        let caught = !check()?.status.success();
        write(attack.file, &text)?;
        println!("{} {}", if caught { "caught" } else { "MISSED" }, attack.name);
        if !caught {
            missed.push(attack.name);
        }
    }
    if missed.is_empty() {
        println!("ok: {} attacks caught", ATTACKS.len());
        return Ok(());
    }
    Err(format!("{} attacks got through: {}", missed.len(), missed.join(", ")).into())
}
