#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Read,
    Reopen,
    Confirm,
}

pub fn step(current: u64, presented: u64, bound: bool, action: Action) -> Option<u64> {
    if !bound || current == 0 || presented != current {
        return None;
    }
    let pending = current & 1 == 0;
    match action {
        Action::Read if !pending => Some(current),
        Action::Reopen if !pending => current.checked_add(1),
        Action::Confirm if pending => current.checked_add(1),
        _ => None,
    }
}
