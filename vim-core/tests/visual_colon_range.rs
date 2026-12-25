//! The range of a command line opened with `:` from Visual, or with a count:
//! ops.c `op_colon()` and normal.c `nv_colon()` type it into the line, and
//! what stands there on Enter is what runs.

use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, HostRequest, HostSession, InputContext, SubstitutePreviewState,
    VimEngine,
};
use vim_test::prelude::*;

const TEXT: &str = "one a\ntwo a\nthree a\nfour a\nfive a\nsix a";

struct Ran {
    session: HostSession,
    error: Option<String>,
    preview: Option<SubstitutePreviewState>,
    requests: Vec<HostRequest>,
}

impl Ran {
    fn lines(&self) -> String {
        self.session.text().replace('\n', "|")
    }

    fn last_line(&self) -> Option<String> {
        self.session.get_register(':').map(|(text, _)| text)
    }
}

fn press(session: HostSession, keys: &str) -> Ran {
    let mut ran = Ran {
        session,
        error: None,
        preview: None,
        requests: Vec::new(),
    };
    for key in parse_keys_from_string(keys) {
        let response = ran.session.process_key_host(key);
        ran.preview = response.substitute_preview.or(ran.preview);
        ran.requests.extend(response.host_requests);
        if ran.session.errmsg().is_some() {
            ran.error = ran.session.errmsg().map(Into::into);
        }
    }
    ran
}

fn run(keys: &str) -> Ran {
    press(HostSession::new(TEXT).with_auto_handle_defaults(true), keys)
}

/// `keys` leave these lines, without an error.
fn leaves(cases: &[(&str, &str)]) {
    for (keys, lines) in cases {
        let ran = run(keys);
        assert_eq!(
            (ran.lines().as_str(), ran.error.as_deref()),
            (*lines, None),
            "{keys}"
        );
        assert_eq!(ran.session.mode(), Mode::Normal, "{keys}");
    }
}

/// ops.c `do_pending_operator()`: `:` ends Visual with the cursor at the
/// start of the area, in the first column after `V`.
#[test]
fn without_the_range_the_line_of_the_cursor_is_the_default() {
    leaves(&[
        ("jVj:<C-u>d<CR>", "one a|three a|four a|five a|six a"),
        ("jVjo:<C-u>d<CR>", "one a|three a|four a|five a|six a"),
        ("jjVk:<C-u>d<CR>", "one a|three a|four a|five a|six a"),
        ("jlvj:<C-u>d<CR>", "one a|three a|four a|five a|six a"),
        ("jl<C-v>jl:<C-u>d<CR>", "one a|three a|four a|five a|six a"),
        (
            "jlVj:<C-u>normal! x<CR>",
            "one a|wo a|three a|four a|five a|six a",
        ),
        (
            "jlvj:<C-u>normal! x<CR>",
            "one a|to a|three a|four a|five a|six a",
        ),
        (
            "jll<C-v>jh:<C-u>normal! x<CR>",
            "one a|to a|three a|four a|five a|six a",
        ),
        ("jVj:<C-u>m$<CR>", "one a|three a|four a|five a|six a|two a"),
        (
            "jVj:<C-u>g/a/s/a/X/<CR>",
            "one X|two X|three X|four X|five X|six X",
        ),
        ("jVj:<C-u>d|s/a/X/<CR>", "one a|three X|four a|five a|six a"),
    ]);
}

#[test]
fn a_range_of_its_own_is_the_range() {
    leaves(&[
        ("jVj:<C-u>1d<CR>", "two a|three a|four a|five a|six a"),
        (
            "jVj:<C-u>%s/a/X/<CR>",
            "one X|two X|three X|four X|five X|six X",
        ),
        ("jVj:<C-u>.,$d<CR>", "one a"),
        ("jVj:<C-u>+1d<CR>", "one a|two a|four a|five a|six a"),
        ("jVj:<C-u>/five/d<CR>", "one a|two a|three a|four a|six a"),
        ("jVj:<C-u>'<lt>,'>d<CR>", "one a|four a|five a|six a"),
        ("jVj:<C-u>*d<CR>", "one a|four a|five a|six a"),
    ]);
}

#[test]
fn the_range_in_the_line_is_the_area() {
    leaves(&[
        ("jVj:d<CR>", "one a|four a|five a|six a"),
        ("jVjo:s/a/X/<CR>", "one a|two X|three X|four a|five a|six a"),
        ("jvj:normal! x<CR>", "one a|wo a|hree a|four a|five a|six a"),
        ("Vj:!sort<Esc>jVjd", "one a|four a|five a|six a"),
        ("GVk:d<CR>", "one a|two a|three a|four a"),
    ]);
}

/// ex_docmd.c `get_address()`: a number after a mark is added to it, and
/// `parse_command_modifiers()` moves `'<,'>` behind the modifiers.
#[test]
fn the_range_edited_in_place_runs_as_it_stands() {
    leaves(&[
        (
            "jVj:<Home>sil <CR>",
            "one a|two a|three a|four a|five a|six a",
        ),
        ("jVj:<Home>sil <End>d<CR>", "one a|four a|five a|six a"),
        (
            "jVj:<C-b>keepj sil! <End>d<CR>",
            "one a|four a|five a|six a",
        ),
        ("jVj:<C-b>  <C-e>d<CR>", "one a|four a|five a|six a"),
        ("jVj:sil d<CR>", "one a|four a|five a|six a"),
        (
            "jVj:keepp s/a/X/<CR>",
            "one a|two X|three X|four a|five a|six a",
        ),
        ("jVj:<BS><BS>5d<CR>", "one a|six a"),
        ("jVj:<BS><BS><BS>d<CR>", "one a|three a|four a|five a|six a"),
        // ex_getln.c `cmdline_erase_chars()`: all of it is one word.
        ("jVj:<C-w>1d<CR>", "two a|three a|four a|five a|six a"),
        ("jVj:<C-w>d<CR>", "one a|three a|four a|five a|six a"),
        ("jVj:sil d|s/a/X/<CR>", "one a|four X|five a|six a"),
        ("jVj:1d<CR>", "one a|five a|six a"),
        ("jVj:+1d<CR>", "one a|five a|six a"),
    ]);
}

/// normal.c `nv_colon()`: a count is `.,.+N-1` in the line, and Visual
/// ignores it.
#[test]
fn a_count_types_a_range_in_normal() {
    leaves(&[
        ("j3:d<CR>", "one a|five a|six a"),
        ("j3:<C-u>d<CR>", "one a|three a|four a|five a|six a"),
        ("j1:d<CR>", "one a|three a|four a|five a|six a"),
        ("jVj4:d<CR>", "one a|four a|five a|six a"),
        ("jVj4:<C-u>d<CR>", "one a|three a|four a|five a|six a"),
        (
            ":nnoremap q :<lt>C-u>d<lt>CR><CR>j3q",
            "one a|three a|four a|five a|six a",
        ),
        (":nnoremap q :d<lt>CR><CR>j3q", "one a|five a|six a"),
    ]);
    for (keys, line) in [
        ("3:", ".,.+2"),
        ("1:", "."),
        (":", ""),
        ("12:", ".,.+11"),
        ("V3:", "'<,'>"),
    ] {
        let ran = run(keys);
        assert_eq!(
            ran.session.engine().state().command_line().input(),
            line,
            "{keys}"
        );
    }
    let ran = run("j9:d<CR>");
    assert_eq!(ran.lines(), TEXT.replace('\n', "|"));
    assert!(ran.error.is_some_and(|error| error.starts_with("E16")));
}

#[test]
fn the_last_line_and_the_history_hold_the_line_as_typed() {
    for (keys, line) in [
        ("jVj:<C-u>s/a/X/<CR>", "s/a/X/"),
        ("jVj:s/a/X/<CR>", "'<,'>s/a/X/"),
        ("jVj:<C-b>  <C-e>s/a/X/<CR>", "  '<,'>s/a/X/"),
        ("j2:s/a/X/<CR>", ".,.+1s/a/X/"),
    ] {
        let ran = run(keys);
        assert_eq!(ran.last_line().as_deref(), Some(line), "{keys}");
        let ran = run(&format!("{keys}:<Up>"));
        assert_eq!(
            ran.session.engine().state().command_line().input(),
            line,
            "{keys}"
        );
    }
}

/// register.c `do_execreg()`: `@:` in Visual types `:`, so the line gets the
/// range, once. The keys are not typed, so the last line stays.
#[test]
fn at_colon_repeats_the_line() {
    leaves(&[
        (
            "jVj:<C-u>s/a/X/<CR>j@:",
            "one a|two X|three X|four a|five a|six a",
        ),
        (
            "jVj:<C-u>s/a/X/<CR>jVj@:",
            "one a|two X|three X|four X|five a|six a",
        ),
        (
            "jVj:s/a/X/<CR>jVj@:",
            "one a|two X|three X|four X|five X|six a",
        ),
    ]);
    let ran = run("jVj:<C-u>s/a/X/<CR>jVj@:");
    assert_eq!(ran.last_line().as_deref(), Some("s/a/X/"));
}

#[test]
fn the_area_is_kept_whatever_the_line_says() {
    leaves(&[
        ("jVj:<C-u>noh<CR>gvd", "one a|four a|five a|six a"),
        (
            "jVj:<C-u>noh<CR>G:'<lt>,'>d<CR>",
            "one a|four a|five a|six a",
        ),
        ("jVj:<C-u><CR>gvd", "one a|four a|five a|six a"),
    ]);
}

#[test]
fn a_mapping_runs_its_line_from_every_source_of_keys() {
    const MAP: &str = ":xnoremap q :<lt>C-u>d<lt>CR><CR>";
    for (keys, lines) in [
        (format!("{MAP}jVjq"), "one a|three a|four a|five a|six a"),
        // `.` repeats the `x`: `:` is not a change it knows.
        (format!("{MAP}jxVjq."), "one a|hree a|four a|five a|six a"),
        (format!("{MAP}jqaVjqq@a"), "one a|four a|five a|six a"),
        (
            format!("{MAP}j:normal Vjq<CR>"),
            "one a|three a|four a|five a|six a",
        ),
        (
            ":xnoremap q :<lt>C-u>normal! x<lt>CR><CR>jlvjq".into(),
            "one a|to a|three a|four a|five a|six a",
        ),
    ] {
        leaves(&[(&keys, lines)]);
    }
}

/// normal.c `nv_colon()` runs `<Cmd>` without ending Visual.
#[test]
fn a_cmd_mapping_has_no_range_and_keeps_visual() {
    let ran = run(":xnoremap q <lt>Cmd>s/a/X/<lt>CR><CR>jVjq");
    assert_eq!(ran.lines(), "one a|two a|three X|four a|five a|six a");
    assert_eq!(ran.session.mode(), Mode::Visual(VisualType::Line));
}

#[test]
fn several_cursors_run_the_line_at_the_first() {
    for keys in ["Vj:<C-u>s/a/X/<CR>", "Vjq"] {
        let mut session = run(":xnoremap q :<lt>C-u>s/a/X/<lt>CR><CR>").session;
        session.set_cursor_offset(6);
        session.add_cursor(20).unwrap();
        let ran = press(session, keys);
        assert_eq!(
            ran.lines(),
            "one a|two X|three a|four a|five a|six a",
            "{keys}"
        );
    }
}

/// ex_docmd.c `do_one_cmd()`: a command without `EX_RANGE` refuses one.
#[test]
fn a_command_without_a_range_refuses_the_area() {
    for command in ["set ic", "noh", "map x y", "undolist", "echo 1", "sil noh"] {
        let ran = run(&format!("jVj:{command}<CR>"));
        assert_eq!(
            ran.error.as_deref(),
            Some("E481: No range allowed"),
            "{command}"
        );
        assert_eq!(ran.lines(), TEXT.replace('\n', "|"), "{command}");
        let ran = run(&format!("jVj:<C-u>{command}<CR>"));
        assert_eq!(ran.error, None, "{command}");
    }
    let ran = run("jVj:sil! noh<CR>");
    assert_eq!(ran.error, None);
    for line in ["'alet mapleader=\",\"", "1,1nnoremap y Z", "3set ic"] {
        let ran = run(&format!("majV<Esc>:{line}<CR>"));
        assert_eq!(
            ran.error.as_deref(),
            Some("E481: No range allowed"),
            "{line}"
        );
    }
}

/// ex_docmd.c `ex_read()` reads below the last line of the range.
#[test]
fn read_goes_below_the_range() {
    for (keys, after) in [
        ("jVj:r x<CR>", Some(3)),
        ("jVj:<C-u>r x<CR>", None),
        ("jVj:<C-u>0r x<CR>", Some(0)),
        ("jVj:<C-u>$r x<CR>", Some(6)),
        ("j2:r x<CR>", Some(3)),
    ] {
        let ran = press(HostSession::new(TEXT), keys);
        let read = ran.requests.iter().find_map(|request| match request {
            HostRequest::ReadFile { after_line, .. } => Some(*after_line),
            _ => None,
        });
        assert_eq!(read, Some(after), "{keys}");
    }
}

/// The lines whose matches the last preview of `keys` shows, from 1.
fn previewed(keys: &str) -> Vec<usize> {
    let ran = run(&format!(":set inccommand=nosplit<CR>{keys}"));
    let Some(SubstitutePreviewState::Matches(matches)) = ran.preview else {
        return Vec::new();
    };
    matches
        .iter()
        .map(|m| TEXT[..m.match_start().get()].matches('\n').count() + 1)
        .collect()
}

#[test]
fn the_preview_shows_the_lines_the_command_changes() {
    for (keys, lines) in [
        ("jVj:s/a/X", vec![2, 3]),
        ("jVjo:s/a/X", vec![2, 3]),
        ("jVj:<C-u>s/a/X", vec![2]),
        ("jvjj:<C-u>s/a/X", vec![2]),
        ("jVj:<C-u>%s/a/X", vec![1, 2, 3, 4, 5, 6]),
        ("jVj:<C-u>.,'>s/a/X", vec![2, 3]),
        ("j3:s/a/X", vec![2, 3, 4]),
        ("jmajj:'as/a/X", vec![2]),
    ] {
        assert_eq!(previewed(keys), lines, "{keys}");
    }
}

#[test]
fn a_command_name_completes_after_the_range() {
    for keys in ["Vj:nohl<Tab>", "3:nohl<Tab>", "Vj:<C-u>nohl<Tab>"] {
        let ran = run(keys);
        let input = ran
            .session
            .engine()
            .state()
            .command_line()
            .input()
            .to_owned();
        assert!(input.ends_with("nohlsearch"), "{keys}: {input}");
    }
}

/// A line of the host's own has only the range the host writes in it.
#[test]
fn a_line_the_host_runs_from_visual_has_the_range_it_says() {
    let doc = vim_core::test_utils::SimpleDocument::new(TEXT);
    let area = SelectionRange::new(Offset::new(6), Offset::new(14));
    for (line, deleted) in [("d", 12), ("'<,'>d", 20)] {
        for submit in [false, true] {
            let mut engine = VimEngine::new();
            for key in parse_keys_from_string("Vj") {
                let _ = engine.process(key, InputContext::new(&doc, 6).validate_clamped());
            }
            let ctx = InputContext::new(&doc, 14)
                .validate_clamped()
                .with_selection(area);
            let response = if submit {
                engine.submit_command_line_text(line, ctx)
            } else {
                engine.execute_ex(line, ctx)
            };
            let ranges: Vec<_> = response
                .effects()
                .iter()
                .filter_map(|effect| match effect {
                    Effect::Delete { range, .. } => Some((range.start().get(), range.end().get())),
                    _ => None,
                })
                .collect();
            assert_eq!(ranges, [(6, deleted)], "{line}");
        }
    }
}
