pub const WINDOW: u64 = 300;

pub fn successor([height, release, next_height, next_release]: [u64; 4]) -> bool {
    height > 0 && height.checked_add(1) == Some(next_height) && release.checked_add(1) == Some(next_release)
}

pub fn window([opened, issued, expires, checked, elapsed]: [u64; 5]) -> Result<(), &'static str> {
    let deadline = opened.checked_add(WINDOW).ok_or("pq_clock")?;
    if opened > issued
        || issued > checked
        || checked >= expires
        || expires > deadline
        || elapsed >= expires.saturating_sub(opened)
    {
        return Err("pq_window");
    }
    Ok(())
}
