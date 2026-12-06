//! `:sethandler` hands typed keys to the host; replayed keys stay Vim's.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::MotionType;

fn session(text: &str, config: &str) -> HostSession {
    let mut session = HostSession::new(text);
    let _ = session.source_config(config);
    session
}

fn press(session: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
}

#[test]
fn typed_key_goes_to_the_host() {
    let mut s = session("1\n", "sethandler <C-a> n:host");
    press(&mut s, "<C-a>");
    assert_eq!(s.text(), "1\n");
}

#[test]
fn mapped_key_runs_in_vim() {
    let mut s = session("1\n", "sethandler <C-a> n:host\nnnoremap Q <C-a>");
    press(&mut s, "Q");
    assert_eq!(s.text(), "2\n");
}

#[test]
fn macro_key_runs_in_vim() {
    let mut s = session("1\n", "sethandler <C-a> n:host");
    s.set_register('a', "\u{1}", MotionType::CharWise);
    press(&mut s, "@a");
    assert_eq!(s.text(), "2\n");
}

/// A line without a key would set nothing, so it is an error.
#[test]
fn keyless_sethandler_is_an_error() {
    let mut s = HostSession::new("x\n");
    press(&mut s, ":sethandler i:vim<CR>");
    assert!(s.errmsg().is_some());
}
