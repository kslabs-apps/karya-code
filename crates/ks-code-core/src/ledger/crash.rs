//! Moments at which a test ends the app. In a build that is no test nothing of this is there.

#[cfg(not(test))]
#[inline(always)]
pub(crate) fn point() -> super::Result<()> {
    Ok(())
}

#[cfg(test)]
pub(crate) use on::{arm, left, point};

#[cfg(test)]
mod on {
    use std::cell::Cell;

    thread_local!(static LEFT: Cell<Option<u32>> = const { Cell::new(None) });

    /// The point after `n` others fails, once. None: no point does.
    pub(crate) fn arm(n: Option<u32>) {
        LEFT.set(n);
    }

    /// How many points are still to come before it; none when it has come.
    pub(crate) fn left() -> Option<u32> {
        LEFT.get()
    }

    pub(crate) fn point() -> super::super::Result<()> {
        match LEFT.get() {
            Some(0) => {
                LEFT.set(None);
                Err(super::super::LedgerError::File(std::io::Error::other("the app ended here")))
            }
            left => {
                LEFT.set(left.map(|n| n - 1));
                Ok(())
            }
        }
    }
}
