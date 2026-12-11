//! `--diff`: what `--fix` or `jsonvet fmt` would write, as a unified diff that `patch -p0` applies.

use std::fmt::Write as _;

use similar::udiff::UnifiedHunkHeader;
use similar::{Algorithm, DiffOp, capture_diff_slices, group_diff_ops};

use crate::messages;

/// Lines of context around each change, as `diff -u` has.
const CONTEXT: usize = 3;

/// The most lines times edits Myers' search may take, as its time grows with both: above it, as
/// when a minified file is formatted or keys are sorted, the diff replaces the part that differs
/// whole. A cap on the work, not a timeout, so the same input always gives the same diff.
const SEARCH_CAP: usize = 1 << 28;

/// The unified diff from `old` to `new` for the file shown as `name`, empty if they are the same,
/// and a line for standard error for each edit in it that a reader cannot see: a byte order mark
/// it removes, and line endings it changes on lines that stay otherwise the same. Lines keep
/// their own endings, as `patch` needs the bytes; only `\n` ends a line here, so a lone `\r`
/// stays inside one.
pub(crate) fn unified(name: &str, old: &str, new: &str) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut notes = Vec::new();
    if old == new {
        return (out, notes);
    }
    let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let ops = ops(&old_lines, &new_lines, SEARCH_CAP);
    let _ = write!(out, "--- {name}\n+++ {name}\n");
    let mut endings = false;
    for hunk in group_diff_ops(ops, CONTEXT) {
        let _ = writeln!(out, "{}", UnifiedHunkHeader::new(&hunk));
        for op in &hunk {
            let (_, old_range, new_range) = op.as_tag_tuple();
            if let DiffOp::Replace { .. } = op {
                endings |= old_lines[old_range.clone()]
                    .iter()
                    .zip(&new_lines[new_range.clone()])
                    // A final newline added or removed shows as `\ No newline at end of file`.
                    .any(|(a, b)| {
                        a != b && body(a) == body(b) && a.ends_with('\n') == b.ends_with('\n')
                    });
            }
            if let DiffOp::Equal { .. } = op {
                push_lines(&mut out, ' ', &old_lines[old_range]);
            } else {
                push_lines(&mut out, '-', &old_lines[old_range]);
                push_lines(&mut out, '+', &new_lines[new_range]);
            }
        }
    }
    if old.starts_with('\u{feff}') && !new.starts_with('\u{feff}') {
        notes.push(messages::fill("diff.byte-order-mark", &[("file", &name)]));
    }
    if endings {
        notes.push(messages::fill("diff.line-endings", &[("file", &name)]));
    }
    (out, notes)
}

/// A line without its ending, or a byte order mark, which get notes of their own.
fn body(line: &str) -> &str {
    line.trim_start_matches('\u{feff}')
        .trim_end_matches(['\r', '\n'])
}

/// Whether Myers' search goes from `old` to `new` in at most `max` lines added or removed: its
/// forward pass, which stops at that many, so this takes at most about `max` times the lines.
fn edits_within(old: &[&str], new: &[&str], max: usize) -> bool {
    // No search needs more edits than there are lines.
    let max = max.min(old.len() + new.len());
    let (Ok(n), Ok(m), Ok(max)) = (
        isize::try_from(old.len()),
        isize::try_from(new.len()),
        isize::try_from(max),
    ) else {
        return false;
    };
    // `reach[k + max + 1]` is how far into `old` the furthest path on diagonal `k` has come.
    let mut reach = vec![0; 2 * max.unsigned_abs() + 3];
    let at = |k: isize| (k + max + 1).unsigned_abs();
    for d in 0..=max {
        for k in (-d..=d).step_by(2) {
            let mut x = if k == -d || (k != d && reach[at(k - 1)] < reach[at(k + 1)]) {
                reach[at(k + 1)]
            } else {
                reach[at(k - 1)] + 1
            };
            let mut y = x - k;
            while x < n && y < m && old[x.unsigned_abs()] == new[y.unsigned_abs()] {
                (x, y) = (x + 1, y + 1);
            }
            reach[at(k)] = x;
            if x == n && y == m {
                return true;
            }
        }
    }
    false
}

/// The edits from `old` to `new`, line by line: Myers' search between the lines both start and
/// end with, or one replacement of all of them where the search would take more than `cap` lines
/// times edits.
fn ops(old: &[&str], new: &[&str], cap: usize) -> Vec<DiffOp> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_len, new_len) = (old.len() - head - tail, new.len() - head - tail);
    let (old_mid, new_mid) = (&old[head..head + old_len], &new[head..head + new_len]);
    if edits_within(old_mid, new_mid, cap / (old_len + new_len).max(1)) {
        return capture_diff_slices(Algorithm::Myers, old, new);
    }
    let mut ops = Vec::with_capacity(3);
    if head > 0 {
        ops.push(DiffOp::Equal {
            old_index: 0,
            new_index: 0,
            len: head,
        });
    }
    ops.push(DiffOp::Replace {
        old_index: head,
        old_len,
        new_index: head,
        new_len,
    });
    if tail > 0 {
        ops.push(DiffOp::Equal {
            old_index: head + old_len,
            new_index: head + new_len,
            len: tail,
        });
    }
    ops
}

/// `lines` with `tag` before each, and the marker `patch` reads for a last line with no ending.
fn push_lines(out: &mut String, tag: char, lines: &[&str]) {
    for line in lines {
        out.push(tag);
        out.push_str(line);
        if !line.ends_with('\n') {
            out.push_str("\n\\ No newline at end of file\n");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{edits_within, ops, unified};

    #[test]
    fn same_text_gives_nothing() {
        assert_eq!(unified("a.json", "[1]\n", "[1]\n"), (String::new(), vec![]));
    }

    #[test]
    fn hunks_keep_three_lines_of_context_and_mark_a_missing_newline() {
        let old = "[\n1,\n2,\n3,\n4,\n5,\n]";
        let new = "[\n1,\n2,\n3,\n4,\n5\n]\n";
        let (diff, notes) = unified("a.json", old, new);
        assert_eq!(
            diff,
            "--- a.json\n+++ a.json\n@@ -3,5 +3,5 @@\n 2,\n 3,\n 4,\n-5,\n-]\n\\ No newline at end of file\n+5\n+]\n"
        );
        assert_eq!(notes, Vec::<String>::new());
    }

    #[test]
    fn invisible_edits_get_a_note() {
        let (_, notes) = unified("a.json", "\u{feff}[1]\r\n", "[1]\n");
        assert_eq!(
            notes,
            [
                "a.json: the diff removes a byte order mark, which it cannot show",
                "a.json: the diff changes line endings, which it cannot show",
            ]
        );
        let (_, notes) = unified("a.json", "[1,]\n", "[1]\n");
        assert_eq!(notes, Vec::<String>::new());
    }

    /// Past the cap the middle is replaced whole, and the diff still covers every line.
    #[test]
    fn a_large_change_is_one_replacement() {
        let (cap, lines) = (400, 11);
        // Reordered lines cost as much to search as new ones.
        let old: Vec<String> = (0..lines).map(|i| format!("{i}\n")).collect();
        let new: Vec<String> = old.iter().rev().cloned().collect();
        let mut old: Vec<&str> = old.iter().map(String::as_str).collect();
        let mut new: Vec<&str> = new.iter().map(String::as_str).collect();
        old.insert(0, "[\n");
        new.insert(0, "[\n");
        let got = ops(&old, &new, cap);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].as_tag_tuple().1, 1..lines + 1);
        // Under the cap the search finds the line that stays.
        assert!(ops(&old, &new, 2 * cap).len() > 2);
    }

    #[test]
    fn edits_within_counts_lines_added_and_removed() {
        let old = ["a", "b", "c", "d"];
        assert!(edits_within(&old, &old, 0));
        assert!(edits_within(&old, &["a", "c", "d", "e"], 2));
        assert!(!edits_within(&old, &["a", "c", "d", "e"], 1));
        assert!(edits_within(&old, &["d", "c", "b", "a"], 6));
        assert!(!edits_within(&old, &["d", "c", "b", "a"], 5));
        assert!(edits_within(&[], &["a"], 1));
        assert!(!edits_within(&["a"], &[], 0));
    }
}
