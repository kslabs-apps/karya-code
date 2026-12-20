//! Keys that were sent only in part.

/// What went down in these and did not come up again, the last first. Each is a key and whether it came up.
pub fn still_down<K: PartialEq>(sent: impl IntoIterator<Item = (K, bool)>) -> Vec<K> {
    let mut down = Vec::new();
    for (key, up) in sent {
        if up { down.retain(|k| *k != key) } else { down.push(key) }
    }
    down.reverse();
    down
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_went_down_is_let_go_also_when_the_rest_was_not_taken() {
        let all = [("ctrl", false), ("shift", false), ("s", false), ("s", true), ("shift", true), ("ctrl", true)];
        let after = |n| still_down(all.into_iter().take(n));
        assert_eq!((after(0), after(2), after(3), after(4)), (vec![], vec!["shift", "ctrl"], vec!["s", "shift", "ctrl"], vec!["shift", "ctrl"]));
        assert!(after(6).is_empty());
    }
}
