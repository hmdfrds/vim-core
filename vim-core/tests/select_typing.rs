//! Keys in Select mode: Vim fakes an operator on the selection (normal.c
//! `normal_cmd()`, `nv_ctrlh()`), which `.` repeats. A typed key fakes a
//! `c` and goes back in the typeahead, so Insert mode types it once
//! (`ins_char_typebuf()`).

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::Mode;

fn run(text: &str, config: &str, keys: &str, native: bool) -> HostSession {
    let mut s = HostSession::new(text);
    s.set_shadow_text(text);
    s.engine_mut().set_native_insert(native);
    if !config.is_empty() {
        let _ = s.source_config(config);
    }
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key_host(key);
    }
    s
}

/// Each case, typed by the engine and with a host that types Insert keys
/// (the engine still types a key a replay or Select mode puts back).
fn check(text: &str, config: &str, keys: &str, want: &str, mode: Mode) {
    for native in [false, true] {
        let s = run(text, config, keys, native);
        assert_eq!(s.text(), want, "{keys} native={native}");
        assert_eq!(s.engine().mode(), mode, "{keys} native={native}");
    }
}

#[test]
fn a_printable_key_replaces_the_selection_once() {
    check("foo bar\n", "", "ve<C-g>x", "x bar\n", Mode::Insert);
    check("abc\n", "", "ghx", "xbc\n", Mode::Insert);
    check("foo bar\nbaz\n", "", "V<C-g>x", "x\nbaz\n", Mode::Insert);
    check(
        "ab\ncd\n",
        "",
        "<C-v>j<C-g>x<Esc>",
        "xb\nxd\n",
        Mode::Normal,
    );
}

#[test]
fn typing_goes_on_after_the_first_key() {
    check(
        "foo bar\n",
        "",
        "ve<C-g>xyz<Esc>",
        "xyz bar\n",
        Mode::Normal,
    );
}

#[test]
fn backspace_deletes_the_selection() {
    check("foo bar\n", "", "ve<C-g><BS>", " bar\n", Mode::Normal);
    check("foo bar\nbaz\n", "", "V<C-g><BS>", "baz\n", Mode::Normal);
    check("ab\ncd\n", "", "<C-v>j<C-g><BS>", "b\nd\n", Mode::Normal);
}

#[test]
fn dot_repeats_a_select_backspace() {
    check(
        "foo bar\nfoo bar\n",
        "",
        "ve<C-g><BS>j0.",
        " bar\n bar\n",
        Mode::Normal,
    );
    check("foo\nbar\nbaz\n", "", "V<C-g><BS>.", "baz\n", Mode::Normal);
}

#[test]
fn dot_repeats_select_typing() {
    check(
        "foo bar\nfoo bar\n",
        "",
        "ve<C-g>xy<Esc>j0.",
        "xy bar\nxy bar\n",
        Mode::Normal,
    );
    check("foo\nbar\n", "", "V<C-g>x<Esc>j.", "x\nx\n", Mode::Normal);
    check(
        "ab\ncd\nef\ngh\n",
        "",
        "<C-v>j<C-g>x<Esc>2j.",
        "xb\nxd\nxf\nxh\n",
        Mode::Normal,
    );
}

/// The key goes back remappable, so an Insert mapping applies to it.
#[test]
fn an_insert_mapping_applies_to_the_typed_key() {
    check(
        "foo bar\n",
        "inoremap x XY",
        "ve<C-g>x",
        "XY bar\n",
        Mode::Insert,
    );
}

/// A macro records the typed key once, and replays it once.
#[test]
fn a_macro_types_the_key_once() {
    check(
        "foo bar\nfoo bar\n",
        "",
        "qqve<C-g>x<Esc>j0q@q",
        "x bar\nx bar\n",
        Mode::Normal,
    );
    let s = run("foo bar\n", "", "qqve<C-g>x<Esc>q", false);
    let (macro_keys, _) = s.get_register('q').expect("q");
    assert_eq!(macro_keys.matches('x').count(), 1, "{macro_keys:?}");
}

/// `<CR>`, `<C-j>` and `<C-m>` replace the selection with a line break, as
/// a printable key does (normal.c `normal_cmd()`: NL, CAR and K_KENTER).
#[test]
fn enter_replaces_the_selection_with_a_line_break() {
    for enter in ["<CR>", "<C-j>", "<C-m>"] {
        check(
            "foo.bar\n",
            "",
            &format!("ve<C-g>{enter}<Esc>"),
            "\n.bar\n",
            Mode::Normal,
        );
    }
    check(
        "foo bar\nbaz\n",
        "",
        "V<C-g><CR><Esc>",
        "\n\nbaz\n",
        Mode::Normal,
    );
    // ops.c op_change(): the first line of the block shrank, so nothing is
    // copied to the others.
    check(
        "ab\ncd\n",
        "",
        "<C-v>j<C-g><CR><Esc>",
        "\nb\nd\n",
        Mode::Normal,
    );
    check(
        "foo.bar\nfoo.bar\n",
        "",
        "ve<C-g><CR><Esc>j.",
        "\n.bar\n\n.bar\n",
        Mode::Normal,
    );
}
