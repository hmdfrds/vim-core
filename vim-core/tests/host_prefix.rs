//! Insert mapping prefixes the host types at once (`KeyClaim::Prefix`),
//! taken back when the mapping completes, and the engine-held prefixes a
//! host can choose instead.

use vim_core::execution::{ExternalEdit, ExternalEditKind, HostCursorCause, HostSession};
use vim_core::keymap::{Key, KeyClaim, KeyEvent, Modifiers};
use vim_core::primitives::{MarkName, Mode, Offset, Range};
use vim_core::state::InsertStroke;

fn session(text: &str, config: &str) -> HostSession {
    let mut s = HostSession::new(text);
    s.set_shadow_text(text);
    let _ = s.source_config(config);
    s.engine_mut().set_native_insert(true);
    s
}

fn esc() -> KeyEvent {
    KeyEvent::new(Key::Escape, Modifiers::NONE)
}

/// The host types `key` at its caret, as Godot does: `(` also closes the
/// pair, with the caret between.
fn host_types(s: &mut HostSession, key: KeyEvent) {
    let Key::Char(c) = key.key() else {
        panic!("not a typing key: {key:?}");
    };
    let at = s.cursor_offset();
    let text = if c == '(' {
        "()".to_owned()
    } else {
        c.to_string()
    };
    let caret = at + c.len_utf8();
    s.apply_external_edit(at, 0, &text);
    s.set_cursor_offset(caret);
    let _ = s.reconcile_typed_edit_host(
        ExternalEdit::new(
            Range::new(Offset::new(at), Offset::new(at)),
            text,
            Offset::new(caret),
            ExternalEditKind::Typed,
        ),
        key,
    );
}

/// One key routed as a host that types routes it, with the claim it got.
fn route(s: &mut HostSession, key: KeyEvent) -> KeyClaim {
    let claim = if s.engine().has_host_prefix() {
        s.engine_mut().resolve_host_prefix(key)
    } else {
        s.claim_key(key)
    };
    match claim {
        KeyClaim::Prefix => {
            assert!(s.engine_mut().note_host_prefix(key), "{key:?}");
            host_types(s, key);
        }
        KeyClaim::Host => host_types(s, key),
        _ => {
            let _ = s.process_key_host(key);
        }
    }
    claim
}

fn type_keys(s: &mut HostSession, keys: &str) -> Vec<KeyClaim> {
    keys.chars().map(|c| route(s, KeyEvent::char(c))).collect()
}

fn normal(s: &mut HostSession, keys: &str) {
    for c in keys.chars() {
        let _ = s.process_key_host(KeyEvent::char(c));
    }
}

fn last_inserted(s: &HostSession) -> String {
    s.engine().state().last_inserted_text().to_owned()
}

const JK: &str = "inoremap jk <Esc>";

/// `j` then `x`: the host types both, and `.` repeats both.
#[test]
fn et_jx() {
    let mut s = session("a\nb\n", JK);
    normal(&mut s, "i");
    assert_eq!(type_keys(&mut s, "jx"), [KeyClaim::Prefix, KeyClaim::Host]);
    assert_eq!(s.text(), "jxa\nb\n");
    assert!(!s.engine().has_host_prefix());
    let _ = s.process_key_host(esc());
    assert_eq!(last_inserted(&s), "jx");
    normal(&mut s, "j0.");
    assert_eq!(s.text(), "jxa\njxb\n");
}

/// `ij`, a host undo of the `j`, then `x`: the undone `j` is not in `.`.
#[test]
fn et_jx_undo() {
    let mut s = session("a\nb\n", JK);
    normal(&mut s, "i");
    type_keys(&mut s, "j");
    s.apply_external_edit(0, 1, "");
    s.set_cursor_offset(0);
    let _ = s.notify_external_edit_host(ExternalEdit::new(
        Range::new(Offset::new(0), Offset::new(1)),
        "",
        Offset::new(0),
        ExternalEditKind::HostNotified,
    ));
    assert!(!s.engine().has_host_prefix());
    assert!(!s.engine().has_pending_mapping());
    assert_eq!(strokes(&s), []);
    assert_eq!(type_keys(&mut s, "x"), [KeyClaim::Host]);
    let _ = s.process_key_host(esc());
    assert_eq!(s.text(), "xa\nb\n");
    normal(&mut s, "j0.");
    assert_eq!(s.text(), "xa\nxb\n");
}

/// A host undo of the waiting `j` reported as a typed edit drops the
/// prefix and records nothing: the undone `j` is not in `.`, and neither
/// is its deletion. A session that had changed nothing before the `j` has
/// changed nothing again (edit.c `stop_arrow()`, undo.c `u_save()`: Vim
/// saves for undo only when Insert changes text).
#[test]
fn et_jx_undo_typed() {
    let mut s = session("a\nb\n", JK);
    normal(&mut s, "i");
    let changed = |s: &HostSession| {
        (
            s.engine().state().marks().get(MarkName::LAST_CHANGE),
            s.engine().state().changelist().len(),
        )
    };
    let before = changed(&s);
    type_keys(&mut s, "j");
    s.apply_external_edit(0, 1, "");
    s.set_cursor_offset(0);
    let _ = s.notify_external_edit_host(ExternalEdit::new(
        Range::new(Offset::new(0), Offset::new(1)),
        "",
        Offset::new(0),
        ExternalEditKind::Typed,
    ));
    assert!(!s.engine().has_host_prefix());
    assert!(!s.engine().has_pending_mapping());
    assert_eq!(strokes(&s), []);
    assert_eq!(changed(&s), before);
    assert_eq!(type_keys(&mut s, "x"), [KeyClaim::Host]);
    let _ = s.process_key_host(esc());
    assert_eq!(s.text(), "xa\nb\n");
    assert_eq!(last_inserted(&s), "x");
    normal(&mut s, "j0.");
    assert_eq!(s.text(), "xa\nxb\n");
    normal(&mut s, "uu");
    assert_eq!(s.text(), "a\nb\n");
}

/// `jk` runs the mapping: the typed `j` is taken back and nothing of it
/// stays, in the text, in `.` or in the undo step.
#[test]
fn et_jk_retract() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    assert_eq!(
        type_keys(&mut s, "jk"),
        [KeyClaim::Prefix, KeyClaim::Engine]
    );
    assert_eq!(s.mode(), Mode::Normal);
    assert_eq!(s.text(), "abc\n");
    assert!(!s.engine().has_pending_keys());
    assert_eq!(last_inserted(&s), "");
    normal(&mut s, ".");
    assert_eq!(s.text(), "abc\n");
    normal(&mut s, "u");
    assert_eq!(s.text(), "abc\n");
}

fn strokes(s: &HostSession) -> Vec<InsertStroke> {
    s.engine()
        .state()
        .insert_state()
        .map(|is| is.record().strokes().to_vec())
        .unwrap_or_default()
}

/// The strokes of a waiting prefix stay out of the Insert record until it
/// resolves.
#[test]
fn provisional_strokes_wait_for_the_resolution() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    assert_eq!(strokes(&s), []);
    type_keys(&mut s, "x");
    assert_eq!(
        strokes(&s),
        [
            InsertStroke::Key(KeyEvent::char('j')),
            InsertStroke::Key(KeyEvent::char('x'))
        ]
    );
}

/// The retract joins the Insert undo step: one `u` undoes the session.
#[test]
fn the_retract_is_in_the_insert_undo_step() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    type_keys(&mut s, "xjk");
    assert_eq!(s.text(), "abcx\n");
    normal(&mut s, "u");
    assert_eq!(s.text(), "abc\n");
}

/// What an Insert session left behind: mark `'.`, the changelist, then
/// the text after `u`.
fn session_trace(s: &mut HostSession) -> (Option<usize>, Vec<Vec<usize>>, String) {
    let dot = s
        .engine()
        .state()
        .marks()
        .get(MarkName::LAST_CHANGE)
        .map(|m| m.offset().get());
    let changes = s
        .engine()
        .state()
        .changelist()
        .entries()
        .iter()
        .map(|e| e.iter().map(|o| o.get()).collect())
        .collect();
    normal(s, "u");
    (dot, changes, s.text().to_owned())
}

/// A session whose only text was the retracted prefix leaves nothing,
/// as when the engine holds `j`: Vim saves for undo only when Insert
/// changes text (edit.c `stop_arrow()`, undo.c `u_save()`).
#[test]
fn a_retracted_session_leaves_no_undo_step() {
    let mut held = session("abc\n", JK);
    held.engine_mut().set_native_insert(false);
    normal(&mut held, "xAjk");
    assert_eq!(held.mode(), Mode::Normal);

    let mut typed = session("abc\n", JK);
    normal(&mut typed, "x");
    normal(&mut typed, "A");
    type_keys(&mut typed, "jk");
    assert_eq!(typed.mode(), Mode::Normal);
    assert_eq!(typed.text(), "bc\n");

    let held = session_trace(&mut held);
    assert_eq!(held.2, "abc\n");
    assert_eq!(session_trace(&mut typed), held);
}

/// `jjk`: the second `j` breaks the first prefix, which stays typed, and
/// starts its own, which `k` takes back.
#[test]
fn et_jj() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    assert_eq!(
        type_keys(&mut s, "jjk"),
        [KeyClaim::Prefix, KeyClaim::Prefix, KeyClaim::Engine]
    );
    assert_eq!(s.mode(), Mode::Normal);
    assert_eq!(s.text(), "abcj\n");
    assert_eq!(last_inserted(&s), "j");
}

/// `inoremap (( x`: the host types `(` as a closed pair, and the retract
/// removes both characters before the mapping types `x`.
#[test]
fn et_prefix_pair() {
    let mut s = session("ab\n", "inoremap (( x");
    normal(&mut s, "A");
    assert_eq!(
        type_keys(&mut s, "(("),
        [KeyClaim::Prefix, KeyClaim::Engine]
    );
    assert_eq!(s.text(), "abx\n");
    assert_eq!(s.cursor_offset(), 3);
    assert_eq!(s.mode(), Mode::Insert);
    let _ = s.process_key_host(esc());
    assert_eq!(last_inserted(&s), "x");
}

/// The mapping times out: the typed `j` stays, once, and `.` repeats it.
#[test]
fn et_prefix_timeout() {
    let mut s = session("a\nb\n", JK);
    normal(&mut s, "i");
    type_keys(&mut s, "j");
    assert!(s.engine().pending_timeout_ms().is_some());
    let _ = s.resolve_timeout();
    assert!(!s.engine().has_host_prefix());
    assert_eq!(s.text(), "ja\nb\n");
    assert_eq!(type_keys(&mut s, "k"), [KeyClaim::Host]);
    let _ = s.process_key_host(esc());
    assert_eq!(last_inserted(&s), "jk");
    normal(&mut s, "j0.");
    assert_eq!(s.text(), "jka\njkb\n");
}

/// The typed text is not where the caret is: the retract is unsafe, so
/// `j` stays and the mapping runs after it.
#[test]
fn failed_retract_commits() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    assert_eq!(s.text(), "abcj\n");
    s.set_cursor_offset(0);
    assert_eq!(type_keys(&mut s, "k"), [KeyClaim::Engine]);
    assert_eq!(s.mode(), Mode::Normal);
    assert_eq!(s.text(), "abcj\n");
    assert_eq!(last_inserted(&s), "j");
}

/// A host-typed prefix that times out types nothing: its text is there.
#[test]
fn timeout_emits_nothing_for_host_typed() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    s.engine_mut().resolve_timeout();
    assert!(!s.engine().has_pending_mapping());
    assert!(!s.engine().has_pending_keys());
    assert!(s.engine_mut().drain_next_key().is_none());
    assert_eq!(s.text(), "abcj\n");
}

/// A longer mapping keeps the host typing: `jkl` takes back both keys.
#[test]
fn a_longer_mapping_continues_the_prefix() {
    let mut s = session("abc\n", "inoremap jkl X");
    normal(&mut s, "A");
    assert_eq!(
        type_keys(&mut s, "jkl"),
        [KeyClaim::Prefix, KeyClaim::Prefix, KeyClaim::Engine]
    );
    assert_eq!(s.text(), "abcX\n");
    let _ = s.process_key_host(esc());
    assert_eq!(last_inserted(&s), "X");
}

/// One chain at a time: a key that does not continue the prefix is not
/// noted.
#[test]
fn one_prefix_chain_at_a_time() {
    let mut s = session("abc\n", "inoremap jk <Esc>\ninoremap xy z");
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    assert!(!s.engine_mut().note_host_prefix(KeyEvent::char('x')));
    assert!(s.engine().has_host_prefix());
}

/// A key that is a mapping itself, besides starting a longer one, is held
/// by the engine as before.
#[test]
fn an_ambiguous_key_is_held_by_the_engine() {
    let s = session("abc\n", "inoremap j J\ninoremap jk <Esc>");
    let mut s = s;
    normal(&mut s, "A");
    assert_eq!(s.claim_key(KeyEvent::char('j')), KeyClaim::Engine);
}

/// A caret the host moved for a cause the engine cannot tell keeps the
/// prefix as typed.
#[test]
fn a_host_caret_move_commits() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    let _ = s.apply_host_cursor_host(4, HostCursorCause::Other);
    assert!(!s.engine().has_host_prefix());
    assert_eq!(type_keys(&mut s, "k"), [KeyClaim::Host]);
    assert_eq!(s.text(), "abcjk\n");
}

/// The host commits the prefix itself for a key it routes elsewhere.
#[test]
fn the_host_commits_for_its_own_key() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    s.engine_mut().commit_host_prefix();
    assert!(!s.engine().has_pending_mapping());
    let _ = s.process_key_host(esc());
    assert_eq!(last_inserted(&s), "j");
}

/// An edit of the host's that is not the noted key's, and removes none of
/// the typed text, keeps the prefix as typed.
#[test]
fn a_foreign_edit_commits() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    s.apply_external_edit(0, 0, "Z");
    s.set_cursor_offset(5);
    let _ = s.notify_external_edit_host(ExternalEdit::new(
        Range::new(Offset::new(0), Offset::new(0)),
        "Z",
        Offset::new(5),
        ExternalEditKind::HostNotified,
    ));
    assert!(!s.engine().has_host_prefix());
    assert!(!s.engine().has_pending_mapping());
    assert_eq!(strokes(&s), [InsertStroke::Key(KeyEvent::char('j'))]);
    assert_eq!(type_keys(&mut s, "k"), [KeyClaim::Host]);
    assert_eq!(s.text(), "Zabcjk\n");
}

/// A key the host keeps (`:sethandler`) resolves as `Host` and keeps the
/// prefix as typed.
#[test]
fn a_key_the_host_keeps_commits() {
    let mut s = session("abc\n", "inoremap jk <Esc>\nsethandler <C-n> i:host");
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    assert_eq!(
        s.engine_mut().resolve_host_prefix(KeyEvent::ctrl('n')),
        KeyClaim::Host
    );
    assert!(!s.engine().has_host_prefix());
    assert!(!s.engine().has_pending_mapping());
    assert_eq!(strokes(&s), [InsertStroke::Key(KeyEvent::char('j'))]);
}

/// A host leaving the buffer resolves the timeout, then sends `<Esc>`:
/// `j` is typed once and `.` repeats it.
#[test]
fn detach_keeps_the_prefix_once() {
    let mut s = session("a\nb\n", JK);
    normal(&mut s, "i");
    type_keys(&mut s, "j");
    let _ = s.resolve_timeout();
    let _ = s.process_key_host(esc());
    assert_eq!(s.mode(), Mode::Normal);
    assert_eq!(s.text(), "ja\nb\n");
    assert_eq!(last_inserted(&s), "j");
    normal(&mut s, "j0.");
    assert_eq!(s.text(), "ja\njb\n");
}

/// Switching to engine-held prefixes keeps a waiting prefix as typed.
#[test]
fn switching_to_engine_held_commits() {
    let mut s = session("abc\n", JK);
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    s.engine_mut().set_engine_held_prefixes(true);
    assert!(!s.engine().has_host_prefix());
    assert!(!s.engine().has_pending_mapping());
    assert_eq!(strokes(&s), [InsertStroke::Key(KeyEvent::char('j'))]);
    assert_eq!(s.claim_key(KeyEvent::char('j')), KeyClaim::Engine);
    assert_eq!(s.text(), "abcj\n");
}

/// A macro records the typed keys: `jk` replays through the engine, which
/// holds `j`, so `@q` types nothing.
#[test]
fn a_macro_records_the_keys() {
    let mut s = session("abc\nabc\n", JK);
    normal(&mut s, "qq");
    normal(&mut s, "A");
    type_keys(&mut s, "jk");
    normal(&mut s, "q");
    assert_eq!(s.get_register('q').map(|(t, _)| t).as_deref(), Some("Ajk"));
    normal(&mut s, "j@q");
    assert_eq!(s.text(), "abc\nabc\n");
    assert_eq!(s.mode(), Mode::Normal);
}

// ── Engine-held prefixes ─────────────────────────────────────────────

fn held(text: &str) -> HostSession {
    let mut s = session(text, JK);
    s.engine_mut().set_engine_held_prefixes(true);
    s
}

#[test]
fn engine_held_jk_runs_the_mapping_with_nothing_typed() {
    let mut s = held("abc\n");
    normal(&mut s, "A");
    assert_eq!(type_keys(&mut s, "j"), [KeyClaim::Engine]);
    assert_eq!(s.text(), "abc\n");
    assert!(s.engine().has_pending_mapping());
    assert_eq!(type_keys(&mut s, "k"), [KeyClaim::Engine]);
    assert_eq!(s.text(), "abc\n");
    assert_eq!(s.mode(), Mode::Normal);
}

#[test]
fn engine_held_jx_types_jx() {
    let mut s = held("abc\n");
    normal(&mut s, "A");
    assert_eq!(
        type_keys(&mut s, "jx"),
        [KeyClaim::Engine, KeyClaim::Engine]
    );
    assert_eq!(s.text(), "abcjx\n");
    let _ = s.process_key_host(esc());
    assert_eq!(last_inserted(&s), "jx");
}

#[test]
fn engine_held_timeout_types_j() {
    let mut s = held("abc\n");
    normal(&mut s, "A");
    type_keys(&mut s, "j");
    assert_eq!(s.text(), "abc\n");
    let _ = s.resolve_timeout();
    assert_eq!(s.text(), "abcj\n");
    assert_eq!(s.mode(), Mode::Insert);
}

/// `jjk`: the second `j` starts the mapping again after the first breaks
/// it, as with the host typing (`et_jj`). Vim getchar.c
/// `handle_mapping()` takes only the first key unmapped and looks up the
/// rest again.
#[test]
fn engine_held_jjk_runs_the_mapping_on_the_second_j() {
    let mut s = held("abc\n");
    normal(&mut s, "qqA");
    type_keys(&mut s, "jjk");
    assert_eq!(s.text(), "abcj\n");
    assert_eq!(s.mode(), Mode::Normal);
    assert_eq!(last_inserted(&s), "j");
    normal(&mut s, "q");
    assert_eq!(s.get_register('q').map(|(t, _)| t).as_deref(), Some("Ajjk"));
}

/// Vim getchar.c `gotchars()` records the keys a mapping took, `j` too.
#[test]
fn engine_held_macro_records_the_prefix() {
    let mut s = held("abc\n");
    normal(&mut s, "qq");
    normal(&mut s, "A");
    type_keys(&mut s, "jk");
    normal(&mut s, "q");
    assert_eq!(s.get_register('q').map(|(t, _)| t).as_deref(), Some("Ajk"));
}
