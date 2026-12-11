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
    let _ = write!(out, "--- {name}\t\n+++ {name}\t\n");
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
    // `reach[k + max]` is how far into `old` the furthest path on diagonal `k` has come. `k` stays
    // within `-max..=max + 1`: the one read past `d` is diagonal 1, where the first path starts.
    let mut reach = vec![0; 2 * max.unsigned_abs() + 2];
    // `k + max` is never negative; a wrong index fails loudly rather than reading another one.
    let at = |k: isize| usize::try_from(k + max).unwrap_or(usize::MAX);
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
    use similar::DiffOp;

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
            "--- a.json\t\n+++ a.json\t\n@@ -3,5 +3,5 @@\n 2,\n 3,\n 4,\n-5,\n-]\n\\ No newline at end of file\n+5\n+]\n"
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

    /// Every pair of short texts over two letters, against the shortest edit script from their
    /// longest common subsequence, for every bound around it.
    #[test]
    fn edits_within_matches_the_shortest_edit_script() {
        let texts: Vec<Vec<&str>> = (0..=5)
            .flat_map(|len| {
                (0..1 << len).map(move |bits: usize| {
                    (0..len)
                        .map(|i| if bits >> i & 1 == 1 { "a" } else { "b" })
                        .collect()
                })
            })
            .collect();
        for old in &texts {
            for new in &texts {
                let mut lcs = vec![vec![0; new.len() + 1]; old.len() + 1];
                for i in 0..old.len() {
                    for j in 0..new.len() {
                        lcs[i + 1][j + 1] = if old[i] == new[j] {
                            lcs[i][j] + 1
                        } else {
                            lcs[i][j + 1].max(lcs[i + 1][j])
                        };
                    }
                }
                let edits = old.len() + new.len() - 2 * lcs[old.len()][new.len()];
                for max in 0..=old.len() + new.len() + 1 {
                    assert_eq!(
                        edits_within(old, new, max),
                        edits <= max,
                        "{old:?} -> {new:?} within {max}"
                    );
                }
            }
        }
    }

    /// The search runs while the lines that differ times the edits they need stay within the cap.
    #[test]
    fn the_cap_bounds_lines_times_edits() {
        // Four lines that differ, two edits: a work of 8.
        let (old, new) = (["x", "a", "b", "y"], ["x", "b", "a", "y"]);
        let searched = vec![
            DiffOp::Equal {
                old_index: 0,
                new_index: 0,
                len: 1,
            },
            DiffOp::Insert {
                old_index: 1,
                new_index: 1,
                new_len: 1,
            },
            DiffOp::Equal {
                old_index: 1,
                new_index: 2,
                len: 1,
            },
            DiffOp::Delete {
                old_index: 2,
                old_len: 1,
                new_index: 3,
            },
            DiffOp::Equal {
                old_index: 3,
                new_index: 3,
                len: 1,
            },
        ];
        let replaced = vec![
            DiffOp::Equal {
                old_index: 0,
                new_index: 0,
                len: 1,
            },
            DiffOp::Replace {
                old_index: 1,
                old_len: 2,
                new_index: 1,
                new_len: 2,
            },
            DiffOp::Equal {
                old_index: 3,
                new_index: 3,
                len: 1,
            },
        ];
        assert_eq!(ops(&old, &new, 9), searched);
        assert_eq!(ops(&old, &new, 8), searched);
        assert_eq!(ops(&old, &new, 7), replaced);
        // Six lines that differ, four edits: the lines are counted, not multiplied.
        let (old, new) = (["x", "a", "c", "y"], ["x", "b", "c", "d", "e", "y"]);
        assert!(ops(&old, &new, 24).len() > 3);
        assert_eq!(
            ops(&old, &new, 23)[1],
            DiffOp::Replace {
                old_index: 1,
                old_len: 2,
                new_index: 1,
                new_len: 4,
            }
        );
    }

    /// A replacement keeps the lines both texts start and end with, and only those.
    #[test]
    fn a_replacement_keeps_the_common_ends() {
        let old = ["p", "q", "a", "b", "c", "y", "z"];
        let new = ["p", "q", "d", "y", "z"];
        assert_eq!(
            ops(&old, &new, 0),
            [
                DiffOp::Equal {
                    old_index: 0,
                    new_index: 0,
                    len: 2,
                },
                DiffOp::Replace {
                    old_index: 2,
                    old_len: 3,
                    new_index: 2,
                    new_len: 1,
                },
                DiffOp::Equal {
                    old_index: 5,
                    new_index: 3,
                    len: 2,
                },
            ]
        );
        assert_eq!(
            ops(&["a"], &["b"], 0),
            [DiffOp::Replace {
                old_index: 0,
                old_len: 1,
                new_index: 0,
                new_len: 1,
            }]
        );
    }

    /// Two changes far apart are two hunks, each with its own line numbers, and the line between
    /// them that stays is not replaced.
    #[test]
    fn changes_apart_are_separate_hunks() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n";
        let new = old.replacen("2\n", "two\n", 1).replace("11\n", "eleven\n");
        assert_eq!(
            unified("a", old, &new).0,
            "--- a\t\n+++ a\t\n\
             @@ -1,5 +1,5 @@\n 1\n-2\n+two\n 3\n 4\n 5\n\
             @@ -8,5 +8,5 @@\n 8\n 9\n 10\n-11\n+eleven\n 12\n"
        );
    }
}
