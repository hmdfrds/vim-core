//! Keys in Select mode: Vim fakes an operator on the selection (normal.c
//! `normal_cmd()`, `nv_ctrlh()`), which `.` repeats.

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
