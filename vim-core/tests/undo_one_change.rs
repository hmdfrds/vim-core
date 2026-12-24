//! What one undo step holds: the two halves of `:m`, and the changes
//! `:undojoin` puts together.

use proptest::prelude::*;
use vim_test::prelude::*;

const LINES: &str = "l1\nl2\nl3\nl4\nl5\nl6\n";

fn session(text: &str) -> TestSession {
    TestSession::new(&format!("|{text}"))
}

fn line(s: &TestSession, at: usize) -> usize {
    s.text()[..at].matches('\n').count() + 1
}

/// The lines of `'[`, `']` and `'.`, from 1.
fn mark_lines(s: &TestSession) -> [Option<usize>; 3] {
    ['[', ']', '.'].map(|name| s.mark(name).map(|at| line(s, at)))
}

/// The line, from 1, and the column.
fn caret(s: &TestSession) -> (usize, usize) {
    (s.cursor_offset() / 3 + 1, s.cursor_offset() % 3)
}

/// ex_cmds.c `do_move()` calls `u_save()` twice, but nothing syncs undo in
/// between, so both entries go to one header.
#[test]
fn a_move_is_one_undo_step() {
    for (command, moved) in [
        (":2,3m5<CR>", "l1\nl4\nl5\nl2\nl3\nl6\n"),
        (":4,5m1<CR>", "l1\nl4\nl5\nl2\nl3\nl6\n"),
        (":1m6<CR>", "l2\nl3\nl4\nl5\nl6\nl1\n"),
        (":6m0<CR>", "l6\nl1\nl2\nl3\nl4\nl5\n"),
    ] {
        let mut s = session(LINES);
        s.feed(command);
        assert_eq!(s.text(), moved, "{command}");
        s.feed("u");
        assert_eq!(s.text(), LINES, "{command} u");
        s.feed("u");
        assert_eq!(s.text(), LINES, "{command} uu");
        s.feed("<C-r>");
        assert_eq!(s.text(), moved, "{command} redo");
    }
}

/// The step before a `:m` and the one after it stay their own.
#[test]
fn a_move_takes_no_other_change_along() {
    let mut s = session(LINES);
    s.feed("x:1m2<CR>x");
    assert_eq!(s.text(), "l2\n\nl3\nl4\nl5\nl6\n");
    for text in ["l2\n1\nl3\nl4\nl5\nl6\n", "1\nl2\nl3\nl4\nl5\nl6\n", LINES] {
        s.feed("u");
        assert_eq!(s.text(), text);
    }
    s.feed("3<C-r>");
    assert_eq!(s.text(), "l2\n\nl3\nl4\nl5\nl6\n");
    s.feed(":undo 2<CR>");
    assert_eq!(s.text(), "l2\n1\nl3\nl4\nl5\nl6\n");
    s.feed(":undo 1<CR>");
    assert_eq!(s.text(), "1\nl2\nl3\nl4\nl5\nl6\n");
    s.feed("g+g+");
    assert_eq!(s.text(), "l2\n\nl3\nl4\nl5\nl6\n");
    s.feed("g-g-g-");
    assert_eq!(s.text(), LINES);
}

/// `'[` and `']` take in every entry of the header and `'.` is the first
/// line of the one gone over last (undo.c `u_undoredo()`, whose entries turn
/// round each time). After the `:m`: ex_cmds.c `do_move()`.
#[test]
fn a_move_its_undo_and_its_redo_set_the_change_marks() {
    let some = |lines: [usize; 3]| lines.map(Some);
    for (command, moved, undone, redone) in [
        (":2,3m5<CR>", [4, 5, 2], [2, 6, 6], [2, 5, 2]),
        (":4,5m1<CR>", [2, 3, 2], [2, 5, 2], [2, 6, 6]),
        (":3m1<CR>", [2, 2, 2], [2, 3, 2], [2, 4, 4]),
        // The line below the last is the last.
        (":2,3m6<CR>", [5, 6, 2], [2, 6, 6], [2, 6, 2]),
    ] {
        let mut s = session(LINES);
        s.feed(command);
        assert_eq!(mark_lines(&s), some(moved), "{command}");
        s.feed("u");
        assert_eq!(mark_lines(&s), some(undone), "{command} u");
        s.feed("<C-r>");
        assert_eq!(mark_lines(&s), some(redone), "{command} redo");
        s.feed("u");
        assert_eq!(mark_lines(&s), some(undone), "{command} second u");
    }
    // The last line has no line break.
    let mut s = session("l1\nl2");
    s.feed(":1m2<CR>u");
    assert_eq!(mark_lines(&s), some([1, 2, 2]));
    s.feed("<C-r>");
    assert_eq!(mark_lines(&s), some([1, 2, 1]));
}

/// A mark set after the undo moves with its line at the redo (undo.c
/// `u_undoredo()`, `mark_adjust()`), also next to a last line with no line
/// break.
#[test]
fn a_redone_move_moves_a_new_mark() {
    for (text, command, on, want) in [
        (LINES, ":2,3m5<CR>", 4, 2),
        (LINES, ":4,5m1<CR>", 3, 5),
        (LINES, ":3m1<CR>", 4, 4),
        ("l1\nl2\nl3", ":2m3<CR>", 3, 2),
    ] {
        let mut s = session(text);
        s.feed(&format!("{command}u{on}Gma<C-r>"));
        let at = s.mark('a').map(|at| line(&s, at));
        assert_eq!(at, Some(want), "{command}");
    }
}

/// `goto_sequence()` takes any node of a change for the whole change.
#[test]
fn goto_sequence_goes_to_the_end_of_a_change() {
    let mut s = session(LINES);
    s.feed("x:1m2<CR>x");
    let tree = s.session_mut().engine_mut().undo_tree_mut();
    let end = tree.goto_sequence(3);
    assert!(matches!(end, Some((1, 0, _))), "{end:?}");
    assert_eq!(tree.goto_sequence(2), end);
}

/// The cursor stays where it was with its line in an entry or beside one,
/// and else goes to the first line brought back (undo.c `u_undoredo()`,
/// "top < newlnum").
#[test]
fn an_undone_move_puts_the_cursor_back() {
    for (keys, want) in [
        ("l:2,3m5<CR>", (1, 1)),
        ("3Gl:2,3m5<CR>", (3, 1)),
        ("4Gl:2,3m5<CR>", (4, 1)),
        ("5Gl:2,3m5<CR>", (2, 0)),
        ("l:4,5m1<CR>", (1, 1)),
        ("2Gl:4,5m1<CR>", (2, 1)),
        ("3Gl:4,5m1<CR>", (6, 0)),
        ("5Gl:4,5m1<CR>", (5, 1)),
    ] {
        let mut s = session(LINES);
        s.feed(keys);
        s.feed("u");
        assert_eq!(caret(&s), want, "{keys}");
    }
}

/// ex_docmd.c `ex_copymove()` ends with `beginline(BL_SOL | BL_FIX)`: with
/// 'nostartofline' that is `coladvance(curswant)`. `do_move()` also returns
/// OK for lines that stay where they are.
#[test]
fn a_move_and_a_copy_keep_the_column() {
    let text = "abcd\nxy\n    efgh\n\n\tz\n";
    for (keys, want) in [
        ("ll:m1<CR>", 2),
        ("ll:m2<CR>", 3 + 2),
        ("ll:m0<CR>", 2),
        ("ll:t.<CR>", 5 + 2),
        ("ll:t0<CR>", 2),
        ("$:2t.<CR>", 5 + 1),
        ("ll:2,3m0<CR>", 3 + 2),
        ("ll:4t.<CR>", 5),
        // The Tab covers columns 0 to 7.
        ("ll:5t.<CR>", 5),
    ] {
        let mut s = session(text);
        s.feed(keys);
        assert_eq!(s.cursor_offset(), want, "{keys}");
    }
    // Curswant itself stays: `j` goes on in the old column.
    let mut s = session("abcd\nx\nabcd\nabcd\n");
    s.feed("lll:2t2<CR>j");
    assert_eq!(s.cursor_offset(), 7 + 2 + 3);
}

/// `:g` with `:m` is one step, whatever the number of lines.
#[test]
fn a_global_move_stays_one_undo_step() {
    let mut s = session(LINES);
    s.feed(":g/l/m0<CR>");
    assert_eq!(s.text(), "l6\nl5\nl4\nl3\nl2\nl1\n");
    s.feed("u");
    assert_eq!(s.text(), LINES);
    s.feed("<C-r>");
    assert_eq!(s.text(), "l6\nl5\nl4\nl3\nl2\nl1\n");
}

/// The changes after `:undojoin` go on with the last one until a key is
/// typed (undo.c `ex_undojoin()` clears `b_u_synced`, getchar.c
/// `may_sync_undo()` syncs).
#[test]
fn undojoin_joins_what_is_not_typed() {
    for (keys, changed) in [
        ("x:undojoin | normal x<CR>", "cdef\n"),
        ("x:undojoin|s/f/F/<CR>", "bcdeF\n"),
        ("x:undojoin|normal xx<CR>", "def\n"),
        ("x:undojoin|normal x<CR>:undojoin|normal x<CR>", "def\n"),
        ("x:undoj|normal x<CR>", "cdef\n"),
        // A `:m` that moves nothing makes no change, and one that does goes
        // on in the same change.
        ("x:undojoin|1m0|normal x<CR>", "cdef\n"),
        ("x:undojoin|1t1|1m2|normal x<CR>", "bcdef\ncdef\n"),
    ] {
        let mut s = session("abcdef\n");
        s.feed(keys);
        assert_eq!(s.text(), changed, "{keys}");
        s.feed("u");
        assert_eq!(s.text(), "abcdef\n", "{keys} u");
        s.feed("<C-r>");
        assert_eq!(s.text(), changed, "{keys} redo");
        s.feed("g-");
        assert_eq!(s.text(), "abcdef\n", "{keys} g-");
        s.feed(":undo 1<CR>");
        assert_eq!(s.text(), changed, "{keys} :undo 1");
        s.feed("xu");
        assert_eq!(s.text(), changed, "{keys} xu");
    }
}

#[test]
fn undojoin_joins_in_a_mapping_and_a_macro() {
    let mut s = session("abcdef\n");
    s.feed(":nnoremap Q :undojoin<lt>CR>x<CR>");
    s.feed("xQ");
    assert_eq!(s.text(), "cdef\n");
    s.feed("u");
    assert_eq!(s.text(), "abcdef\n");
}

/// A typed `x` runs `gotchars()`, so it is a change of its own (Vim's
/// test_undo.vim: "next change must not be as if typed").
#[test]
fn a_typed_key_ends_undojoin() {
    let mut s = session("abcdef\n");
    s.feed("x:undojoin<CR>x");
    assert_eq!(s.text(), "cdef\n");
    s.feed("u");
    assert_eq!(s.text(), "bcdef\n");
    s.feed("u");
    assert_eq!(s.text(), "abcdef\n");
}

/// undo.c `ex_undojoin()`: "E790: undojoin is not allowed after undo" with a
/// change left to redo, and nothing before the first change.
#[test]
fn undojoin_fails_only_with_a_change_to_redo() {
    let error = |s: &TestSession| {
        let mut errors = s.last_effects().iter().map(|e| format!("{e:?}"));
        errors.any(|e| e.contains("ShowError") && e.contains("E790"))
    };
    for (keys, fails) in [
        (":undojoin<CR>", false),
        ("x:undojoin<CR>", false),
        ("xu:undojoin<CR>", true),
        ("xxu:undojoin<CR>", true),
        ("xu<C-r>:undojoin<CR>", false),
        ("xux:undojoin<CR>", false),
    ] {
        let mut s = session("abcdef\n");
        s.feed(keys);
        assert_eq!(error(&s), fails, "{keys}");
    }
    let mut s = session("abcdef\n");
    s.feed(":undojoin|normal x<CR>u");
    assert_eq!(s.text(), "abcdef\n");
    s.feed("<C-r>xu");
    assert_eq!(s.text(), "bcdef\n");
}

/// undo.c `u_savecommon()` sets `b_new_change` only with a new header, so a
/// joined change moves the last entry of the changelist.
#[test]
fn a_joined_change_makes_no_changelist_entry() {
    let entries = |keys: &str| {
        let mut s = session(LINES);
        s.feed(keys);
        let list = s.session().engine().state().changelist().entries();
        list.iter().map(|e| e[0].get()).collect::<Vec<_>>()
    };
    assert_eq!(entries("x:normal jjx<CR>"), [0, 5]);
    assert_eq!(entries("x:undojoin|normal jjx<CR>"), [5]);
}

/// The marks after an undo take in both changes, the cursor goes to the
/// first line changed.
#[test]
fn an_undone_join_marks_both_changes() {
    let mut s = session(LINES);
    s.feed("4Gx:undojoin|normal 2Gx<CR>u");
    assert_eq!(s.text(), LINES);
    assert_eq!(mark_lines(&s), [Some(2), Some(4), Some(4)]);
    s.feed("<C-r>");
    assert_eq!(mark_lines(&s), [Some(2), Some(4), Some(2)]);
}

proptest! {
    /// Whatever nodes the changes take, `u`, `<C-r>` and `:undo N` move over
    /// whole changes.
    #[test]
    fn every_change_is_one_step(
        changes in prop::collection::vec((0..7_usize, 1..5_usize, 0..5_usize, any::<bool>()), 1..12)
    ) {
        let mut s = session(LINES);
        let mut texts = vec![LINES.to_owned()];
        for (kind, line, to, join) in changes {
            let command = [
                format!("normal {line}Gx"),
                format!("{line}m{to}"),
                format!("{line},{}m0", line + 1),
                format!("{line}t{to}"),
                format!("{line}d"),
                format!("g/{line}/m0"),
                format!("{line}s/$/z/"),
            ][kind].clone();
            let node = |s: &TestSession| s.session().engine().undo_tree().current();
            let before = node(&s);
            let join = join && texts.len() > 1;
            s.feed(&format!(":{}{command}<CR>", if join { "undojoin|" } else { "" }));
            if node(&s) == before {
                continue;
            }
            if join {
                texts.pop();
            }
            texts.push(s.text().to_owned());
        }
        for text in texts.iter().rev().skip(1) {
            s.feed("u");
            prop_assert_eq!(s.text(), text);
        }
        for text in &texts[1..] {
            s.feed("<C-r>");
            prop_assert_eq!(s.text(), text);
        }
        for (n, text) in texts.iter().enumerate().rev().chain(texts.iter().enumerate()) {
            s.feed(&format!(":undo {n}<CR>"));
            prop_assert_eq!(s.text(), text, ":undo {}", n);
        }
        for text in texts.iter().rev().skip(1) {
            s.feed("g-");
            prop_assert_eq!(s.text(), text);
        }
    }
}
