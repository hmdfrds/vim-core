//! `:sethandler`.

use vim_core::execution::{parse_keys_from_string, HostSession};

fn press(session: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
}

/// A line without a key would set nothing, so it is an error.
#[test]
fn keyless_sethandler_is_an_error() {
    let mut s = HostSession::new("x\n");
    press(&mut s, ":sethandler i:vim<CR>");
    assert!(s.errmsg().is_some());
}
