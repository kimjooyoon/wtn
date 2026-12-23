// Whether a file was read by somebody else: it gets an old time of access, which the next read moves. The kit and its
// servers read as well, so they set it back before they let anybody else act.
use super::Result;
use std::fs::{self, File, FileTimes};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn old() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(24 * 60 * 60)
}

pub fn set(file: &Path) -> Result<()> {
    Ok(File::open(file)?.set_times(FileTimes::new().set_accessed(old()))?)
}

pub fn is_read(file: &Path) -> bool {
    fs::metadata(file).and_then(|file| file.accessed()).is_ok_and(|at| at != old())
}

/// Some file systems keep no times of access. There nothing is said of reads.
pub fn works(folder: &Path) -> Result<bool> {
    let probe = folder.join("probe");
    fs::write(&probe, "probe")?;
    set(&probe)?;
    let is_set = !is_read(&probe);
    fs::read(&probe)?;
    let works = is_set && is_read(&probe);
    fs::remove_file(probe)?;
    Ok(works)
}
