use super::*;

/// `(offset, old length, new text)`
type Edit = (usize, usize, &'static str);

fn change(before: &str, edits: &[Edit]) -> (String, ChangedLines) {
    let mut text = before.to_owned();
    let mut lines = None;
    for &(at, len, new) in edits {
        lines = ChangedLines::add(lines, at..at + len, new, text.as_str());
        assert!(lines.is_some(), "{edits:?}");
        text.replace_range(at..at + len, new);
    }
    (text, lines.expect("an edit"))
}

/// `(start, end)` of `'[` and `']` after the undo and after the redo.
fn ends(before: &str, edits: &[Edit]) -> [(usize, usize); 2] {
    let (undo, redo) = change(before, edits).1.marks();
    [(undo.start, undo.end), (redo.start, redo.end)]
}

/// Values by undo.c `u_undoredo()`, from the entry `u_save()` makes for the
/// command.
#[test]
fn marks_are_at_the_start_of_the_first_and_last_line() {
    let text = "one\ntwo\nthree\nfour\n";
    for (command, edits, want) in [
        ("x", &[(5, 1, "")][..], [(4, 4), (4, 4)]),
        ("J", &[(7, 1, " ")], [(4, 8), (4, 4)]),
        ("i<CR>", &[(5, 0, "\n")], [(4, 4), (4, 6)]),
        ("dd", &[(4, 4, "")], [(4, 4), (4, 4)]),
        ("2dd", &[(4, 10, "")], [(4, 8), (4, 4)]),
        ("o", &[(7, 0, "\n"), (8, 0, "x")], [(8, 8), (8, 8)]),
        ("yyp", &[(8, 0, "two\n")], [(8, 8), (8, 8)]),
        ("G2dd", &[(8, 11, "")], [(4, 14), (4, 4)]),
        ("Go", &[(18, 0, "\nx\ny")], [(14, 14), (14, 21)]),
    ] {
        assert_eq!(ends(text, edits), want, "{command}");
    }
}

/// `(range, deletes, delta)` of the undo and of the redo.
fn replaced(edits: &[Edit]) -> [(Range<usize>, bool, isize); 2] {
    let (undo, redo) = change("one\ntwo\nthree\nfour\n", edits).1.marks();
    [undo, redo].map(|marks| {
        let lines = marks.replaced;
        assert!(!lines.scattered);
        (lines.range, lines.deletes, lines.delta)
    })
}

/// `mark_adjust()` in `u_undoredo()`: the marks on the lines are deleted when
/// their number changes, and those below move with their line.
#[test]
fn the_other_marks_follow_their_lines() {
    for (command, edits, want) in [
        (
            "x",
            &[(5, 1, "")][..],
            [(4..7, false, 1), (4..8, false, -1)],
        ),
        ("dd", &[(4, 4, "")], [(4..4, true, 4), (4..8, true, -4)]),
        ("o", &[(7, 0, "\nx")], [(8..10, true, -2), (8..8, true, 2)]),
        ("J", &[(7, 1, " ")], [(4..14, true, 0), (4..14, true, 0)]),
    ] {
        assert_eq!(replaced(edits), want, "{command}");
    }
}

/// `:g/o$/d` keeps `three` between the lines it deletes.
#[test]
fn lines_between_the_changes_stay() {
    let edits = [(4, 4, ""), (10, 5, "")];
    let (_, redo) = change("one\ntwo\nthree\nfour\n", &edits).1.marks();
    assert!(redo.replaced.scattered);
}

/// Any order of edits gives the starts of the lines between the first and the
/// last change.
#[test]
fn line_starts_follow_any_edits() {
    let mut seed = 7_u64;
    let mut random = move |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % u64::try_from(below).unwrap()).unwrap()
    };
    let news = ["", "x", "\n", "ab\ncd", "\n\n", "e\n"];
    for _ in 0..3000 {
        let before = "aa\nb\n\ncccc\ndd\n";
        let mut text = before.to_owned();
        let mut lines = None;
        for _ in 0..=random(6) {
            let at = random(text.len() + 1);
            let len = random((text.len() - at).min(5) + 1);
            let new = news[random(news.len())];
            lines = ChangedLines::add(lines, at..at + len, new, text.as_str());
            text.replace_range(at..at + len, new);
        }
        let lines = lines.expect("an edit");
        for (side, text) in [(&lines.old, before), (&lines.new, &text)] {
            let want: Vec<usize> = starts_in(&text[lines.start..side.end], lines.start).collect();
            let got: Vec<usize> = (0..side.starts.len()).filter_map(|i| side.at(i)).collect();
            assert_eq!(got, want);
        }
        assert_eq!(before[lines.old.end..], text[lines.new.end..]);
        assert_eq!(before[..lines.start], text[..lines.start]);
    }
}
