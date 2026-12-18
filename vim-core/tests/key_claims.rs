//! Key claims and holds through a host session that types in Insert mode.

use vim_core::execution::{
    parse_keys_from_string, HostSession, InputContext, OwnedDocument, VimEngine,
};
use vim_core::keymap::{KeyClaim, KeyEvent, KeyHold};
use vim_core::primitives::StickyTarget;

fn session(text: &str, config: &str, keys: &str) -> HostSession {
    let mut session = HostSession::new(text);
    if !config.is_empty() {
        let _ = session.source_config(config);
    }
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
    session.engine_mut().set_native_insert(true);
    session
}

/// One way to reach each hold, by name.
fn hold_scenarios() -> Vec<(&'static str, HostSession)> {
    let mut typeahead = session("abc\n", "", "");
    typeahead.feed_keys("ihello", false);
    let mut sticky = HostSession::new("a\nb\nc\n");
    sticky
        .engine_mut()
        .set_sticky_prefixes(&[StickyTarget::ZPrefix]);
    for key in parse_keys_from_string("zz") {
        let _ = sticky.process_key_host(key);
    }
    vec![
        ("ParserArgument", session("abc\n", "", "d")),
        ("OneShot", session("abc\n", "", "i<C-o>")),
        ("CommandLineRegister", session("abc\n", "", ":<C-r>")),
        (
            "PendingMapping",
            session("abc\n", "inoremap jk <Esc>", "ij"),
        ),
        ("Typeahead", typeahead),
        ("StickyPrefix", sticky),
        ("FileRequest", session("abc\n", "", ":w<CR>")),
    ]
}

/// Holds a bare engine reaches when the host feeds it key by key and
/// drains nothing: a host session drains typeahead inside each key.
fn engine_hold_scenarios() -> Vec<(&'static str, VimEngine)> {
    let doc = OwnedDocument::new("abc\n");
    let mut replay = VimEngine::new();
    for key in parse_keys_from_string("ix<Esc>.") {
        let ctx = InputContext::new(&doc, 0).validate_clamped();
        let _ = replay.process(key, ctx);
    }
    vec![("Typeahead", replay)]
}

/// The `KeyHold` variants, read from the source.
fn hold_variants() -> Vec<String> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/keymap/claim.rs");
    let source = std::fs::read_to_string(path).expect("claim.rs");
    let body = source
        .split("pub enum KeyHold {")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("KeyHold body");
    body.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with("//") && !l.is_empty())
        .map(|l| l.trim_end_matches(',').to_owned())
        .collect()
}

/// Every state that holds keys is a `KeyHold` variant, and each variant has
/// a scenario here that reaches it: a new hold joins both.
#[test]
fn every_hold_is_listed_and_reached() {
    let scenarios = hold_scenarios();
    let engines = engine_hold_scenarios();
    let mut listed: Vec<String> = scenarios
        .iter()
        .map(|(n, _)| *n)
        .chain(engines.iter().map(|(n, _)| *n))
        .map(str::to_owned)
        .collect();
    listed.sort();
    listed.dedup();
    let mut variants = hold_variants();
    variants.sort();
    assert_eq!(listed, variants);
    for (name, session) in &scenarios {
        let hold = session.key_hold();
        assert_eq!(hold.map(|h| format!("{h:?}")).as_deref(), Some(*name));
        assert!(session.holds_keys(), "{name}");
        for key in [KeyEvent::char('a'), KeyEvent::enter(), KeyEvent::ctrl('s')] {
            assert_eq!(session.claim_key(key), KeyClaim::Engine, "{name}");
        }
    }
    for (name, engine) in &engines {
        let hold = engine.key_hold();
        assert_eq!(hold.map(|h| format!("{h:?}")).as_deref(), Some(*name));
        for key in [KeyEvent::char('a'), KeyEvent::enter(), KeyEvent::ctrl('s')] {
            assert_eq!(engine.claim_key(key), KeyClaim::Engine, "{name}");
        }
    }
}

#[test]
fn an_idle_session_holds_nothing() {
    for keys in ["", "i", "ihello", "i<C-o>l", ":"] {
        let session = session("abc\n", "", keys);
        assert_eq!(session.key_hold(), None, "{keys}");
        assert!(!session.holds_keys(), "{keys}");
    }
    let session = session("abc\n", "", "d<Esc>");
    assert_eq!(session.key_hold(), None);
}

#[test]
fn a_hold_is_not_a_prefix() {
    let session = session("abc\n", "inoremap jk <Esc>", "i");
    assert_eq!(session.claim_key(KeyEvent::char('j')), KeyClaim::Prefix);
    let session = session_after(session, "j");
    assert_eq!(session.key_hold(), Some(KeyHold::PendingMapping));
    assert_eq!(session.claim_key(KeyEvent::char('k')), KeyClaim::Engine);
}

fn session_after(mut session: HostSession, keys: &str) -> HostSession {
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
    session
}

/// Vim textformat.c `internal_format()`: a non-blank typed past
/// 'textwidth' breaks the line, a blank does not.
#[test]
fn would_format_past_textwidth() {
    let session = session("aaaa bbbbb", "set tw=10 fo=t", "A");
    assert!(session.would_format(KeyEvent::char('c')));
    assert!(!session.would_format(KeyEvent::char(' ')));
    assert_eq!(session.claim_key(KeyEvent::char('c')), KeyClaim::Engine);
    assert_eq!(session.claim_key(KeyEvent::char(' ')), KeyClaim::Host);
    let short = session_with_text("aaaa", "set tw=10 fo=t");
    assert!(!short.would_format(KeyEvent::char('c')));
    assert_eq!(short.claim_key(KeyEvent::char('c')), KeyClaim::Host);
    let off = session_with_text("aaaa bbbbb", "set tw=0");
    assert!(!off.would_format(KeyEvent::char('c')));
}

/// Vim edit.c `insertchar()`: Replace mode formats only a character that
/// goes past the end of the line, not one that overwrites.
#[test]
fn replace_formats_only_past_the_end() {
    let overwrite = session("aaaa bbbbbbb", "set tw=10 fo=t", "$R");
    assert!(!overwrite.would_format(KeyEvent::char('c')));
    let append = session_after(overwrite, "x");
    assert!(append.would_format(KeyEvent::char('c')));
}

fn session_with_text(text: &str, config: &str) -> HostSession {
    session(text, config, "A")
}

/// Vim edit.c `echeck_abbr()`: a non-keyword character after an
/// abbreviation typed in this insert expands it.
#[test]
fn abbreviation_trigger_goes_to_the_engine() {
    let mut session = HostSession::new("\n");
    let _ = session.source_config("iabbrev teh the");
    for key in parse_keys_from_string("iteh") {
        let _ = session.process_key_host(key);
    }
    session.engine_mut().set_native_insert(true);
    assert_eq!(session.claim_key(KeyEvent::char(' ')), KeyClaim::Engine);
    assert_eq!(session.claim_key(KeyEvent::enter()), KeyClaim::Engine);
    assert_eq!(session.claim_key(KeyEvent::char('x')), KeyClaim::Host);
}

/// Vim edit.c `echeck_abbr()` passes `Insstart.col` as the first column the
/// word may start at, so a word typed before the insert does not expand.
#[test]
fn abbreviation_before_the_insert_start_stays_with_the_host() {
    let session = session("teh\n", "iabbrev teh the", "A");
    assert_eq!(session.claim_key(KeyEvent::char(' ')), KeyClaim::Host);
}

#[test]
fn block_insert_and_extra_cursors_type_through_the_engine() {
    let session = session("ab\ncd\n", "", "<C-v>jI");
    assert_eq!(session.claim_key(KeyEvent::char('x')), KeyClaim::Engine);
    assert_eq!(session.claim_key(KeyEvent::backspace()), KeyClaim::Engine);

    let mut session = HostSession::new("ab\ncd\n");
    session.add_cursor(3).expect("cursor");
    let session = session_after(session, "i");
    let mut session = session;
    session.engine_mut().set_native_insert(true);
    assert_eq!(session.claim_key(KeyEvent::char('x')), KeyClaim::Engine);
}

#[test]
fn host_typing_insert_leaves_typing_keys_to_the_host() {
    let session = session("abc\n", "", "i");
    for key in [
        KeyEvent::char('x'),
        KeyEvent::enter(),
        KeyEvent::tab(),
        KeyEvent::backspace(),
        KeyEvent::left(),
    ] {
        assert_eq!(session.claim_key(key), KeyClaim::Host, "{key}");
        assert!(!session.would_handle_key(key), "{key}");
    }
    for key in [KeyEvent::escape(), KeyEvent::ctrl('w'), KeyEvent::ctrl('o')] {
        assert_eq!(session.claim_key(key), KeyClaim::Engine, "{key}");
    }
}

/// `<C-@>` is Vim's own Insert key (insert.txt `i_CTRL-@`: insert the last
/// inserted text and stop Insert), so a host that types gives it to the
/// engine, also as Ctrl+Shift+2: the claim, `would_handle_key`, the key
/// interest set and `handler_for_key` agree, and `:sethandler` gives it
/// back to the host.
#[test]
fn ctrl_at_is_a_vim_insert_key() {
    let shifted = KeyEvent::new(
        vim_core::keymap::Key::Char('@'),
        vim_core::keymap::Modifiers::CTRL | vim_core::keymap::Modifiers::SHIFT,
    );
    let mut s = session("abc\n", "", "Axy<Esc>0A");
    for key in [KeyEvent::ctrl('@'), shifted] {
        assert_eq!(s.claim_key(key), KeyClaim::Engine, "{key}");
        assert!(s.would_handle_key(key), "{key}");
        assert_eq!(s.engine().handler_for_key(key), None, "{key}");
    }
    let interest = s.engine().compute_key_interest();
    assert!(interest.insert.contains(&"<C-@>".to_owned()));
    let _ = s.process_key_host(KeyEvent::ctrl('@'));
    assert_eq!(s.text(), "abcxyxy\n");
    assert_eq!(s.engine().mode(), vim_core::primitives::Mode::Normal);

    // The handler of `<C-@>` covers Ctrl+Shift+@ too, which the claim
    // takes as the same key.
    let s = session("abc\n", "sethandler <C-@> i:host", "Axy<Esc>0A");
    for key in [KeyEvent::ctrl('@'), shifted] {
        assert_eq!(s.claim_key(key), KeyClaim::Host, "{key}");
        assert!(!s.would_handle_key(key), "{key}");
        assert_eq!(
            s.engine().handler_for_key(key),
            Some(vim_core::keymap::Handler::Host),
            "{key}"
        );
    }
    let interest = s.engine().compute_key_interest();
    assert!(!interest.insert.contains(&"<C-@>".to_owned()));
}
