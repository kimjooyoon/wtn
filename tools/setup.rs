//! `setup` and `clean`: the proof checker, and the space that it takes.
//!
//! `.tools/` holds AnTT's executable, its libraries, and the commit that they
//! come from. Worktrees link to the `.tools/` of the main checkout.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::{Result, output, rules, run};

pub const ANTT: &str = ".tools/antt";
const RATTLE: &str = ".tools/rattle";
const COMMIT: &str = ".tools/commit";

/// Is the proof checker there, at the commit that this worktree wants?
pub fn installed() -> Result<()> {
    let wanted = fs::read_to_string("rattle-commit")?;
    match fs::read_to_string(COMMIT) {
        Ok(found) if found == wanted && Path::new(ANTT).exists() => Ok(()),
        Ok(found) if found != wanted => {
            Err(format!("built from {}, not {}\nnext: cargo wtn setup", found.trim(), wanted.trim()).into())
        }
        _ => Err("not installed\nnext: cargo wtn setup".into()),
    }
}

pub fn setup() -> Result<()> {
    if installed().is_ok() {
        println!("ok: the proof checker is ready");
        return Ok(());
    }
    let (free, memory) = (free_mib()?, memory_mib()?);
    if free < rules::MIN_FREE_MIB {
        return Err(format!("{free} MiB of disk are free, and {} are needed", rules::MIN_FREE_MIB).into());
    }
    if memory < rules::MIN_MEMORY_MIB {
        return Err(format!("{memory} MiB of memory, and {} are needed", rules::MIN_MEMORY_MIB).into());
    }
    // A worktree that wants another commit gets its own copy: the shared one stays.
    if Path::new(".tools").is_symlink() {
        fs::remove_file(".tools")?;
    }
    if Path::new(RATTLE).exists() {
        fs::remove_dir_all(RATTLE)?;
    }
    let commit = fs::read_to_string("rattle-commit")?;
    run(Command::new("git").args(["init", "-q", RATTLE]))?;
    let git = |args: &[&str]| run(Command::new("git").args(["-C", RATTLE]).args(args));
    // Mathlib is most of AnTT's folder, and we don't use it.
    git(&["sparse-checkout", "set", "--no-cone", "/antt/", "!/antt/mathlib/"])?;
    git(&["remote", "add", "origin", "https://github.com/anthropics/rattle"])?;
    git(&["fetch", "-q", "--depth", "1", "--filter=blob:none", "origin", commit.trim()])?;
    git(&["checkout", "-q", "FETCH_HEAD"])?;

    let folder = Path::new(RATTLE).join("antt");
    let pinned = fs::read_to_string(folder.join("rust-toolchain.toml"))?;
    let toolchain = pinned
        .lines()
        .find_map(|line| line.strip_prefix("channel = \"")?.strip_suffix('"'))
        .ok_or("no channel in rust-toolchain.toml")?;
    run(Command::new("rustup").args(["toolchain", "install", toolchain, "--profile", "minimal"]))?;
    run(Command::new("rustup")
        .args(["run", toolchain, "cargo", "build", "--release", "-p", "antt"])
        .current_dir(&folder))?;
    fs::copy(folder.join("target/release/antt"), ANTT)?;
    fs::write(COMMIT, commit)?;
    clean()
}

/// Deletes what only a rebuild of the proof checker would use.
pub fn clean() -> Result<()> {
    let before = free_mib()?;
    if installed().is_ok() {
        for leftover in ["antt/target", ".git"] {
            let leftover = Path::new(RATTLE).join(leftover);
            if leftover.exists() {
                fs::remove_dir_all(leftover)?;
            }
        }
    }
    run(Command::new("git").args(["worktree", "prune"]))?;
    println!("ok: freed {} MiB", free_mib()?.saturating_sub(before));
    Ok(())
}

pub fn free_mib() -> Result<u64> {
    let table = output(Command::new("df").args(["-Pm", "."]))?;
    let free = table.lines().last().and_then(|line| line.split_whitespace().nth(3)).ok_or("df: no answer")?;
    Ok(free.parse()?)
}

fn memory_mib() -> Result<u64> {
    if let Ok(table) = fs::read_to_string("/proc/meminfo") {
        let total = table.split_whitespace().nth(1).ok_or("/proc/meminfo: no total")?;
        return Ok(total.parse::<u64>()? / 1024);
    }
    Ok(output(Command::new("sysctl").args(["-n", "hw.memsize"]))?.parse::<u64>()? / 1024 / 1024)
}
