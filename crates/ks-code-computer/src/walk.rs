//! The way through the elements of a window, the same on every system.

use std::time::Instant;

use crate::desktop::{Element, Fault};

const DEEPEST: usize = 60;

/// What was found, with the node of each, and whether that is all.
pub type Walked<N> = (Vec<(N, Element)>, bool);

/// All of a window, parents first, up to a number, a depth and a moment. What goes away meanwhile is left out.
pub fn walk<N>(top: N, most: usize, until: Instant, mut read: impl FnMut(&N, usize, usize) -> Result<(Element, Vec<N>), Fault>) -> Result<Walked<N>, Fault> {
    let (mut found, mut waiting, mut whole) = (Vec::new(), vec![(top, 0)], true);
    while let Some((node, depth)) = waiting.pop() {
        if found.len() >= most || Instant::now() >= until {
            whole = false;
            break;
        }
        let (element, mut inside) = match read(&node, found.len(), depth) {
            Ok(read) => read,
            Err(fault) if found.is_empty() || matches!(fault, Fault::NotPermitted(_)) => return Err(fault),
            Err(Fault::Gone) => continue,
            Err(_) => {
                whole = false;
                continue;
            }
        };
        if depth >= DEEPEST && !inside.is_empty() {
            (whole, inside) = (false, Vec::new());
        }
        found.push((node, element));
        waiting.extend(inside.into_iter().rev().map(|n| (n, depth + 1)));
    }
    Ok((found, whole))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::desktop::{Need, Role};
    use crate::fake;
    use crate::picture::Rect;

    /// A node is its number; each has the numbers that follow from `inside`.
    fn walked(most: usize, until: Instant, inside: impl Fn(usize) -> Result<Vec<usize>, Fault>) -> Result<(Vec<usize>, Vec<usize>, bool), Fault> {
        let (found, whole) = walk(0, most, until, |n, _, depth| Ok((Element { depth, ..fake::element(*n as u64, Role::Group, "", Rect::default()) }, inside(*n)?)))?;
        let (numbers, depths) = found.into_iter().map(|(n, e)| (n, e.depth)).unzip();
        Ok((numbers, depths, whole))
    }

    #[test]
    fn a_window_is_walked_from_the_top_and_always_ends() {
        let later = Instant::now() + Duration::from_secs(60);
        let small = |n| Ok(match n { 0 => vec![1, 4], 1 => vec![2, 3], _ => vec![] });
        assert_eq!(walked(9, later, small), Ok((vec![0, 1, 2, 3, 4], vec![0, 1, 2, 2, 1], true)));
        assert_eq!(walked(5, later, small).map(|w| w.2), Ok(true));
        assert_eq!(walked(3, later, small), Ok((vec![0, 1, 2], vec![0, 1, 2], false)));
        assert_eq!(walked(9, Instant::now(), small).map(|w| (w.0.len(), w.2)), Ok((0, false)));
        // An app that says it is inside itself.
        let (numbers, _, whole) = walked(1_000, later, |n| Ok(vec![n])).unwrap();
        assert!(numbers.len() == DEEPEST + 1 && !whole);
        let fails = |at: usize, fault: Fault| walked(9, later, move |n| if n == at { Err(fault.clone()) } else { small(n) });
        assert_eq!(fails(1, Fault::Gone), Ok((vec![0, 4], vec![0, 1], true)));
        assert_eq!(fails(1, Fault::System("no answer".into())).map(|w| w.2), Ok(false));
        assert_eq!((fails(0, Fault::Gone), fails(4, Fault::NotPermitted(Need::Look))), (Err(Fault::Gone), Err(Fault::NotPermitted(Need::Look))));
    }
}
