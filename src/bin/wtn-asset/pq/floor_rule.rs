use super::super::gates::successor;

pub struct Predecessor {
    pub checkpoint: bool,
    pub state: bool,
    pub parent: bool,
    pub counters: [u64; 4],
}

pub enum Check {
    Init(bool),
    Read(Option<bool>),
    Advance(Option<Predecessor>),
}

pub fn compare(facts: Check) -> Result<(), &'static str> {
    match facts {
        Check::Init(true) => Err("pq_floor_exists"),
        Check::Init(false) | Check::Read(Some(true)) => Ok(()),
        Check::Read(None) | Check::Advance(None) => Err("pq_floor_missing"),
        Check::Read(Some(false)) => Err("pq_floor_mismatch"),
        Check::Advance(Some(p)) => {
            if p.checkpoint && p.state && p.parent && successor(p.counters) {
                Ok(())
            } else {
                Err("pq_floor_conflict")
            }
        }
    }
}
