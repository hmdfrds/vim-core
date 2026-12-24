//! The changes `:undojoin` puts into one undo step.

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
