//! The cursor, curswant, the marks and `gv` after Visual or Select ends.

use vim_core::execution::{InvocationContext, VimApi};
use vim_core::primitives::{CallerId, CapabilityTier};
use vim_test::prelude::*;

const TEXT: &str = "|abc\ndefgh\n\nxyz\n";
const LINE_END: usize = 2_147_483_647;

/// Keys that end Visual where the cursor is, and whether curswant becomes the
/// column of the cursor: normal.c `nv_esc()` sets `w_set_curswant`,
/// `nv_visual()`, `nv_normal()` and `do_window()` do not.
fn ends(select: &str) -> [(String, bool); 6] {
    let same = select.trim_start_matches('0');
    let same = if same.starts_with('<') {
        "<C-v>"
    } else {
        &same[..1]
    };
    [
        ("<Esc>".into(), true),
        ("<C-c>".into(), true),
        ("<C-[>".into(), true),
        (same.into(), false),
        ("<C-\\><C-n>".into(), false),
        ("<C-g><Esc>".into(), true),
    ]
}

fn curswant(s: &TestSession) -> usize {
    s.curswant().min(LINE_END)
}

fn after(text: &str, keys: &str) -> TestSession {
    let mut s = TestSession::new(text);
    s.feed(keys);
    s
}

#[test]
fn the_cursor_steps_back_from_the_line_break() {
    for (text, select, at, column) in [
        (TEXT, "v$", 2, 2),
        (TEXT, "V$", 2, 2),
        (TEXT, "<C-v>j$", 8, 4),
        (TEXT, "<C-v>$", 2, 2),
        ("|abc", "v$", 2, 2),
        ("|日本\nx", "v$", 3, 2),
        ("|a\t\n", "v$", 1, 3),
        // Not from anywhere else.
        (TEXT, "vl", 1, 1),
        (TEXT, "Vj", 4, 0),
        ("|\nabc", "v$", 0, 0),
        ("|", "v$", 0, 0),
    ] {
        for (end, resets) in ends(select) {
            let s = after(text, &format!("{select}{end}"));
            let tag = format!("{text:?} {select}{end}");
            assert_eq!(s.mode(), Mode::Normal, "{tag}");
            assert_eq!(s.cursor_offset(), at, "{tag}");
            assert_eq!(s.session().selection_raw(), None, "{tag}");
            let wanted = if !resets && select.ends_with('$') {
                LINE_END
            } else {
                column
            };
            assert_eq!(curswant(&s), wanted, "{tag}");
        }
    }
}

/// window.c `do_window()` ends Visual with `reset_VIsual_and_resel()`.
#[test]
fn a_window_command_ends_visual_off_the_line_break() {
    let s = after(TEXT, "v$<C-w>s");
    assert_eq!((s.mode(), s.cursor_offset()), (Mode::Normal, 2));
    assert_eq!(curswant(&s), LINE_END);
}

#[test]
fn every_end_leaves_the_same_marks_and_area() {
    for select in ["vj", "v$", "lVj", "jlVk", "l<C-v>jl"] {
        let mut expected = None;
        let ends = ends(select.trim_start_matches(['j', 'l']));
        let ends = ends.iter().map(|(end, _)| end.as_str());
        for end in ends.chain([":<Esc>", ":nohl<CR>", ":<C-u>nohl<CR>", "<C-w>s", "y"]) {
            let mut s = after(TEXT, &format!("{select}{end}"));
            let marks = (s.mark('<'), s.mark('>'));
            s.feed("gv");
            let left = (marks, s.mode(), s.session().selection_raw());
            assert_ne!(left.2, None, "{select}{end}");
            assert_eq!(*expected.get_or_insert(left), left, "{select}{end}");
        }
    }
}

/// ops.c `do_pending_operator()`: `:` is an operator, which ends Visual with
/// the cursor on the start of the area and curswant there.
#[test]
fn a_command_line_from_visual_leaves_the_cursor_at_the_start() {
    for (select, at, column) in [
        ("lv$", 1, 1),
        ("lvj", 1, 1),
        ("jlvk", 1, 1),
        ("lVj", 0, 0),
        ("jlVk", 0, 0),
        ("ll<C-v>jh", 1, 1),
        ("jl<C-v>kl", 1, 1),
        ("lv$<C-g><C-g>", 1, 1),
    ] {
        for end in [
            ":<Esc>",
            ":<C-c>",
            ":<C-u><BS>",
            ":<C-\\><C-n>",
            ":nohl<CR>",
            ":<C-u>nohl<CR>",
        ] {
            let s = after(TEXT, &format!("{select}{end}"));
            let tag = format!("{select}{end}");
            assert_eq!(s.mode(), Mode::Normal, "{tag}");
            assert_eq!(s.session().selection_raw(), None, "{tag}");
            assert_eq!((s.cursor_offset(), curswant(&s)), (at, column), "{tag}");
        }
    }
}

/// `:` ends Visual, `/` does not.
#[test]
fn a_cancelled_search_keeps_visual() {
    for end in ["<Esc>", "<C-\\><C-n>"] {
        let s = after(TEXT, &format!("v$/x{end}"));
        assert_eq!(s.mode(), Mode::Visual(VisualType::Char), "{end}");
        assert_eq!(s.cursor_offset(), 3, "{end}");
    }
}

/// `.` is the line of the cursor, which `:` put at the start.
#[test]
fn a_command_from_visual_runs_at_the_start_of_the_area() {
    let s = after(TEXT, "Vj:t.<CR>");
    assert_eq!(s.text(), "abc\nabc\ndefgh\ndefgh\n\nxyz\n");
}

/// Vim keeps Visual after a `:normal` or a `<Cmd>` mapping that ends in it.
#[test]
fn a_command_that_ends_in_visual_stays_there() {
    for keys in [":normal! v$<CR>", ":xnoremap q <lt>Cmd>nohl<lt>CR><CR>v$q"] {
        let s = after(TEXT, keys);
        assert_eq!(s.mode(), Mode::Visual(VisualType::Char), "{keys}");
        assert_eq!(s.cursor_offset(), 3, "{keys}");
    }
    let s = after(TEXT, ":normal! v$<CR><Esc>");
    assert_eq!(s.cursor_offset(), 2);
}

/// ops.c `adjust_cursor_eol()`, misc2.c `check_cursor_col()`. The place past
/// the end that `all` gives the cursor is the line break here.
#[test]
fn virtualedit_keeps_the_cursor_past_the_end() {
    for (value, at) in [("onemore", 3), ("all", 3), ("block", 2), ("insert", 2)] {
        for end in ["<Esc>", "v"] {
            let keys = format!(":set virtualedit={value}<CR>v${end}");
            assert_eq!(after(TEXT, &keys).cursor_offset(), at, "{keys}");
        }
    }
    for value in ["exclusive", "old", "inclusive"] {
        let keys = format!(":set selection={value}<CR>v$<Esc>");
        assert_eq!(after(TEXT, &keys).cursor_offset(), 2, "{keys}");
    }
}

/// `restart_edit` keeps the cursor past the end.
#[test]
fn insert_restarts_at_the_line_end() {
    for end in ["<Esc>", "v"] {
        let s = after(TEXT, &format!("i<C-o>v${end}X"));
        assert!(s.text().starts_with("abcX\n"), "{end}: {:?}", s.text());
    }
}

/// normal.c `nv_gv_cmd()` takes the real columns of `b_visual`.
#[test]
fn gv_selects_to_the_line_break_again() {
    for end in ["<Esc>", "v", "<C-\\><C-n>", ":<Esc>"] {
        let s = after(TEXT, &format!("v${end}gv"));
        let selection = s.session().selection_raw();
        assert_eq!(selection, Some((0, 3)), "{end}");
    }
    let s = after("ab|cdef\nxyz", "Vjygv");
    assert_eq!(s.session().selection_raw().map(|s| s.0), Some(2));
}

/// mark.c `getmark_buf_fnum()`.
#[test]
fn marks_of_a_linewise_area_are_the_line_ends() {
    const LINES: &str = "  ab|c def\n  ghijk\nlast";
    for end in [
        "<Esc>",
        "V",
        "<C-\\><C-n>",
        ":nohl<CR>",
        ":<Esc>",
        "y",
        "<C-g><Esc>",
    ] {
        let s = after(LINES, &format!("Vj{end}"));
        assert_eq!((s.mark('<'), s.mark('>')), (Some(0), Some(17)), "{end}");
        let who = InvocationContext::new(CallerId::Host, CapabilityTier::Mutating);
        let api = VimApi::from_session(s.session(), who);
        assert_eq!(
            (api.marks().get('<'), api.marks().get('>')),
            (Some(0), Some(17)),
            "{end}"
        );
        for (read, at) in [("`<lt>", 0), ("`>", 16), ("'<lt>", 2), ("'>", 12)] {
            let s = after(LINES, &format!("Vj{end}G{read}"));
            assert_eq!(s.cursor_offset(), at, "{end}{read}");
        }
        for (read, text) in [
            ("G0d`<lt>", "last"),
            ("gg0d`>", "k\nlast"),
            ("gg0v`>d", "last"),
            (":'<lt>,'>d<CR>", "last"),
        ] {
            let s = after(LINES, &format!("Vj{end}{read}"));
            assert_eq!(s.text(), text, "{end}{read}");
        }
    }
    // The columns of a charwise area are real.
    let s = after(LINES, "vj<Esc>");
    assert_eq!((s.mark('<'), s.mark('>')), (Some(4), Some(14)));
}

/// The end of the line is that of the text now.
#[test]
fn the_end_mark_follows_a_line_that_changes() {
    let s = after("a|bc\nxy", "V<Esc>Adef<Esc>");
    assert_eq!((s.mark('<'), s.mark('>')), (Some(0), Some(6)));
    let s = after("a|bc\nxy", "V<Esc>x");
    assert_eq!((s.mark('<'), s.mark('>')), (Some(0), Some(2)));
}

fn cursors(s: &TestSession) -> Vec<(usize, usize)> {
    let state = s.session().engine().state();
    let ranges = state.multi_cursor().selections().iter();
    ranges.map(|r| (r.anchor().get(), r.head().get())).collect()
}

fn each_at(heads: &[usize]) -> Vec<(usize, usize)> {
    heads.iter().map(|&at| (at, at)).collect()
}

/// Every cursor ends its own Visual, and leaves no anchor for the next one.
#[test]
fn every_cursor_steps_back_from_the_line_break() {
    for (text, select, heads) in [
        ("|1abc\n|2defgh\nij\n", "v$", &[2, 8][..]),
        ("a|1bc\nde|2fgh\ni|3j\nz\n", "v$", &[2, 8, 11]),
        ("a|1bc\nde|2fgh\ni|3j\nz\n", "V$", &[2, 8, 11]),
        ("|1ab\n|2日本\n|3c\n", "v$", &[1, 6, 10]),
        // One on a line break, the other not.
        ("a|1b\n|2defgh\n", "vl", &[1, 4]),
        ("|1abc\na|2b\n", "vl", &[1, 5]),
        ("|1abc\n|2defgh\n", "vlo", &[0, 4]),
    ] {
        for end in ends(select)
            .iter()
            .map(|(end, _)| end.as_str())
            .chain(["<C-w>s"])
        {
            let mut s = vim_mc(text).run_session();
            s.feed(&format!("{select}{end}"));
            let tag = format!("{text:?} {select}{end}");
            assert_eq!(s.mode(), Mode::Normal, "{tag}");
            assert_eq!(cursors(&s), each_at(heads), "{tag}");
            assert_eq!(s.cursor_offset(), heads[0], "{tag}");
        }
    }
}

#[test]
fn virtualedit_keeps_every_cursor_past_the_end() {
    let mut s = vim_mc("|1abc\n|2defgh\nij\n").run_session();
    s.feed(":set virtualedit=onemore<CR>v$<Esc>");
    assert_eq!(cursors(&s), each_at(&[3, 9]));
}

/// The area of a cursor that is not the primary one is not known, only its
/// cursor: `:` takes it off the line break, or to the line start for `V`.
#[test]
fn a_command_line_from_visual_ends_it_for_every_cursor() {
    const TWO: &str = "a|1bc\nde|2fgh\nij\n";
    const THREE: &str = "a|1bc\nde|2fgh\ni|3j\nz\n";
    for (text, select, heads) in [
        (TWO, "v$", &[1, 8][..]),
        (THREE, "v$", &[1, 8, 11]),
        (TWO, "vj", &[1, 11]),
        (TWO, "vl", &[1, 7]),
        (TWO, "V", &[0, 4]),
        (THREE, "V", &[0, 4, 10]),
    ] {
        for end in [":<Esc>", ":<C-\\><C-n>", ":nohl<CR>"] {
            let mut s = vim_mc(text).run_session();
            s.feed(&format!("{select}{end}"));
            assert_eq!(s.mode(), Mode::Normal, "{select}{end}");
            assert_eq!(s.cursor_offset(), heads[0], "{select}{end}");
            assert_eq!(cursors(&s), each_at(heads), "{text:?} {select}{end}");
        }
    }
}

fn host_drops_selection(s: &mut TestSession) {
    let effects = [vim_core::effects::Effect::ClearSelection];
    vim_core::execution::VimHost::apply_effects(s.session_mut().host_mut(), &effects);
}

/// `:` keeps the area it was typed on, whatever the host reports later.
#[test]
fn a_host_without_a_selection_ends_visual_the_same_way() {
    for select in ["lvj", "jlVk", "v$", "l<C-v>jl"] {
        for end in ["<Esc>", "nohl<CR>", "s/$/!/<CR>", "d<CR>"] {
            let state = |s: &mut TestSession| {
                let at = (s.mode(), s.cursor_offset(), curswant(s));
                let marks = (s.mark('<'), s.mark('>'), s.text().to_owned());
                s.feed("gv");
                (at, marks, s.session().selection_raw())
            };
            let expected = state(&mut after(TEXT, &format!("{select}:{end}")));
            let mut s = after(TEXT, &format!("{select}:"));
            host_drops_selection(&mut s);
            s.feed(end);
            assert_eq!(state(&mut s), expected, "{select}:{end}");
        }
    }
}

/// With no selection from the start, the area is the cursor.
#[test]
fn visual_without_a_selection_ends_at_the_cursor() {
    for (end, text) in [
        ("<Esc>", TEXT.replace('|', "")),
        ("d<CR>", "abc\n\nxyz\n".into()),
    ] {
        let mut s = after(TEXT, "lvj");
        host_drops_selection(&mut s);
        s.feed(&format!(":{end}"));
        assert_eq!(s.mode(), Mode::Normal, "{end}");
        assert_eq!(s.text(), text, "{end}");
        assert!(s.mark('<').is_some() && s.mark('>').is_some(), "{end}");
    }
}

/// The text can change while the command line is open.
#[test]
fn the_kept_area_stays_on_the_characters_of_a_new_text() {
    for (text, keys) in [("|xyz\nabc", "Gv$:"), ("a|bcde", "v$:"), ("ab|cd", "vh:")] {
        for end in ["<Esc>", "nohl<CR>"] {
            let mut s = after(text, keys);
            host_drops_selection(&mut s);
            // `set_text` leaves the cursor past the end until Visual ends.
            s.disable_invariants();
            s.session_mut().set_text("日本");
            s.feed(end);
            assert_eq!(s.mode(), Mode::Normal, "{keys}{end}");
            for at in [Some(s.cursor_offset()), s.mark('<'), s.mark('>')] {
                let at = at.expect("Visual ended");
                assert!("日本".is_char_boundary(at), "{keys}{end}: {at}");
            }
        }
    }
}
