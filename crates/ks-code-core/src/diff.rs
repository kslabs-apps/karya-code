//! What changes between two texts, line by line, for a person to read before they agree.

/// Unchanged lines that are shown around a change.
const AROUND: usize = 3;
/// With more pairs of lines than this to compare, the changed part is shown as removed and added whole.
const MOST: usize = 4_000_000;

/// The changed lines begin with `- ` or `+ `, the others with two spaces. A long unchanged part is one `...`.
/// Empty when nothing changes.
pub fn lines(before: &str, after: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (before.lines().collect(), after.lines().collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    let mut all: Vec<(char, &str)> = a[..start].iter().map(|l| (' ', *l)).collect();
    changed(&a[start..a.len() - end], &b[start..b.len() - end], &mut all);
    all.extend(a[a.len() - end..].iter().map(|l| (' ', *l)));

    let near = |n: usize| all[n.saturating_sub(AROUND)..all.len().min(n + AROUND + 1)].iter().any(|(sign, _)| *sign != ' ');
    let (mut out, mut skipped) = (String::new(), false);
    for (n, (sign, line)) in all.iter().enumerate() {
        if near(n) {
            out += &format!("{sign} {line}\n");
        } else if !skipped {
            out += "...\n";
        }
        skipped = !near(n);
    }
    if all.iter().all(|(sign, _)| *sign == ' ') { String::new() } else { out }
}

/// The longest common lines stay, what is between them is removed or added.
fn changed<'a>(a: &[&'a str], b: &[&'a str], out: &mut Vec<(char, &'a str)>) {
    let width = b.len() + 1;
    let mut same = if a.len().saturating_mul(b.len()) <= MOST { vec![0u32; (a.len() + 1) * width] } else { Vec::new() };
    if !same.is_empty() {
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                same[i * width + j] = if a[i] == b[j] { same[(i + 1) * width + j + 1] + 1 } else { same[(i + 1) * width + j].max(same[i * width + j + 1]) };
            }
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && !same.is_empty() && a[i] == b[j] {
            out.push((' ', a[i]));
            (i, j) = (i + 1, j + 1);
        } else if i < a.len() && (j == b.len() || same.is_empty() || same[(i + 1) * width + j] >= same[i * width + j + 1]) {
            out.push(('-', a[i]));
            i += 1;
        } else {
            out.push(('+', b[j]));
            j += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_changes_is_shown_with_some_lines_around() {
        let before: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        let after = before.replace("line 10\n", "दसवीं\nextra\n").replace("line 20\n", "");
        assert_eq!(lines(&before, &after), "...\n  line 7\n  line 8\n  line 9\n- line 10\n+ दसवीं\n+ extra\n  line 11\n  line 12\n  line 13\n...\n  line 17\n  line 18\n  line 19\n- line 20\n");
        assert_eq!(lines(&before, &before), "");
        assert_eq!(lines("", "a"), "+ a\n");
        assert_eq!(lines("a\nb\nc", "b\nx\nc"), "- a\n  b\n+ x\n  c\n");
    }

    #[test]
    fn the_signs_give_back_both_texts() {
        let texts = ["", "a", "a\na\nb", "b\na\na", "x\na\ny\nb", "a\n\nb\n\na"];
        for before in texts {
            for after in texts {
                let shown = lines(before, after);
                let side = |sign: &str| shown.lines().filter_map(|l| l.strip_prefix(sign).or(l.strip_prefix("  "))).collect::<Vec<_>>().join("\n");
                assert!(before == after || (side("- "), side("+ ")) == (before.into(), after.into()), "{before:?} {after:?} {shown}");
            }
        }
    }

    #[test]
    fn very_long_texts_do_not_take_all_memory() {
        let text = |word: &str| (0..5000).map(|n| format!("{word} {n}\n")).collect::<String>();
        let shown = lines(&text("a"), &text("b"));
        assert_eq!(shown.lines().count(), 10_000);
        assert!(shown.starts_with("- a 0\n- a 1\n") && shown.ends_with("+ b 4999\n"));
    }
}
