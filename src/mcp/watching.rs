#[derive(Clone, Copy)]
pub(super) enum Search {
    // All orders of the market.
    Market,
    // All orders of a watch.
    Watched,
    // One order looked at for a watch.
    Job,
}

#[cfg(test)]
thread_local!(static SEARCHES: std::cell::Cell<[usize; 3]> = const { std::cell::Cell::new([0; 3]) });

#[inline]
pub(super) fn searched(_kind: Search) {
    #[cfg(test)]
    {
        let mut all = SEARCHES.get();
        all[_kind as usize] += 1;
        SEARCHES.set(all);
    }
}

#[cfg(test)]
mod tests;
