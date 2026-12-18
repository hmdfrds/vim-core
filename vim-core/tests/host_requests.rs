//! What the engine asks of its host: the write flag of `:x` and `:wq`,
//! window commands from Visual mode, and keys held behind a deferred file
//! request.

use vim_core::execution::{
    parse_keys_from_string, DeferredAction, HostRequest, HostRequestId, HostRequestKind,
    HostResult, HostSession, ProcessResult, WindowNavAction,
};
use vim_core::keymap::{KeyClaim, KeyEvent, KeyHold};
use vim_core::primitives::Mode;

/// Feed `keys`, collecting what every call returned.
fn type_keys(session: &mut HostSession, keys: &str) -> ProcessResult {
    let mut all = ProcessResult::new(true);
    for key in parse_keys_from_string(keys) {
        let result = session.process_key(key);
        all.host_requests.extend(result.host_requests);
        all.deferred_actions.extend(result.deferred_actions);
    }
    all
}

/// The `write` flag of the one `WriteQuit` request `keys` make.
fn write_flag(session: &mut HostSession, keys: &str) -> bool {
    let result = type_keys(session, keys);
    let flags: Vec<(bool, HostRequestId)> = result
        .host_requests
        .iter()
        .filter_map(|request| match request {
            HostRequest::WriteQuit { write, meta, .. } => Some((*write, meta.id)),
            _ => None,
        })
        .collect();
    assert_eq!(flags.len(), 1, "{keys}: {:?}", result.host_requests);
    let (write, id) = flags[0];
    // The host quits nothing here; the next keys must not wait for it.
    assert!(session.cancel_request(id).is_some());
    write
}

/// Vim ex_docmd.c `ex_exit()`: `:x` writes only when `curbufIsChanged()`.
#[test]
fn x_on_an_unmodified_buffer_does_not_write() {
    let mut session = HostSession::new("one\ntwo\n");
    assert!(!write_flag(&mut session, ":x<CR>"));
    let mut session = HostSession::new("one\ntwo\n");
    assert!(!write_flag(&mut session, ":xit<CR>"));
    // normal.c `nv_Zet()`: `ZZ` runs `:x`.
    let mut session = HostSession::new("one\ntwo\n");
    assert!(!write_flag(&mut session, "ZZ"));
}

/// Vim ex_docmd.c `ex_exit()`: a changed buffer is written, and one undone
/// back to its saved text is not changed any more.
#[test]
fn x_on_a_modified_buffer_writes() {
    let mut session = HostSession::new("one\ntwo\n");
    let _ = type_keys(&mut session, "x");
    assert!(write_flag(&mut session, ":x<CR>"));

    let mut session = HostSession::new("one\ntwo\n");
    let _ = type_keys(&mut session, "x");
    assert!(write_flag(&mut session, "ZZ"));

    let mut session = HostSession::new("one\ntwo\n");
    let _ = type_keys(&mut session, "iab");
    assert!(write_flag(&mut session, "<Esc>:x<CR>"));

    let mut session = HostSession::new("one\ntwo\n");
    let _ = type_keys(&mut session, "xu");
    assert!(!write_flag(&mut session, ":x<CR>"));
}

/// The save point the host marks is the text `:x` compares with.
#[test]
fn x_compares_with_the_last_save_point() {
    let mut session = HostSession::new("one\ntwo\n");
    let _ = type_keys(&mut session, "x");
    session.engine_mut().undo_tree_mut().mark_save();
    assert!(!write_flag(&mut session, ":x<CR>"));
    let _ = type_keys(&mut session, "x");
    assert!(write_flag(&mut session, ":x<CR>"));
    let _ = type_keys(&mut session, "u");
    assert!(!write_flag(&mut session, ":x<CR>"));
    let _ = type_keys(&mut session, "u");
    assert!(write_flag(&mut session, ":x<CR>"));
}

/// Vim ex_docmd.c `ex_exit()`: `:wq` writes even an unchanged buffer.
#[test]
fn wq_always_writes() {
    let mut session = HostSession::new("one\ntwo\n");
    assert!(write_flag(&mut session, ":wq<CR>"));
    let mut session = HostSession::new("one\ntwo\n");
    assert!(write_flag(&mut session, ":wq!<CR>"));
    let mut session = HostSession::new("one\ntwo\n");
    let _ = type_keys(&mut session, "x");
    assert!(write_flag(&mut session, ":wq<CR>"));
}

/// Vim window.c `do_window()` calls `reset_VIsual_and_resel()` before it
/// splits or closes, and `win_goto()` ends Visual when it enters another
/// buffer's window: the host gets the window command with Visual ended and
/// `'<`, `'>` set.
#[test]
fn visual_ctrl_w_ends_visual_before_the_window_command() {
    let cases = [
        ("vj<C-w>l", WindowNavAction::MoveRight),
        ("Vj<C-w>s", WindowNavAction::Split),
        ("<C-v>j<C-w>v", WindowNavAction::VSplit),
        ("vj<C-w>c", WindowNavAction::Close),
        ("vj<C-w>w", WindowNavAction::CycleNext),
    ];
    for (keys, action) in cases {
        let mut session = HostSession::new("one\ntwo\nthree\n");
        let _ = session.take_captured_effects();
        let result = type_keys(&mut session, keys);
        assert_eq!(session.mode(), Mode::Normal, "{keys}");
        assert_eq!(
            result.deferred_actions,
            vec![DeferredAction::WindowNav(action)],
            "{keys}"
        );
        assert_eq!(session.text(), "one\ntwo\nthree\n", "{keys}");
        assert_eq!(session.get_mark('<'), Some(0), "{keys}");
        assert!(session.get_mark('>').is_some_and(|m| m >= 4), "{keys}");
        let effects = session.take_captured_effects();
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, vim_core::effects::Effect::ClearSelection)),
            "{keys}: {effects:?}"
        );
    }
}

/// Vim window.c `do_window()`: resizing does not end Visual.
#[test]
fn visual_ctrl_w_resize_keeps_visual() {
    let mut session = HostSession::new("one\ntwo\nthree\n");
    let _ = type_keys(&mut session, "vj<C-w>+");
    assert!(session.mode().is_visual());
}

fn deferred_write(session: &mut HostSession, keys: &str) -> HostRequestId {
    let result = type_keys(session, keys);
    let writes: Vec<_> = result
        .host_requests
        .iter()
        .filter(|r| r.kind() == HostRequestKind::WriteFile)
        .map(HostRequest::id)
        .collect();
    assert_eq!(writes.len(), 1, "{:?}", result.host_requests);
    writes[0]
}

fn assert_held(session: &HostSession, text: &str) {
    assert_eq!(session.key_hold(), Some(KeyHold::FileRequest));
    assert!(session.holds_keys());
    assert_eq!(session.claim_key(KeyEvent::char('a')), KeyClaim::Engine);
    assert_eq!(session.claim_key(KeyEvent::ctrl('s')), KeyClaim::Engine);
    assert_eq!(session.text(), text);
}

/// Vim runs a write before the next key, typed or mapped: keys after a
/// deferred file request wait for its answer, then run in order.
#[test]
fn keys_wait_behind_a_deferred_write_until_complete_request() {
    let mut session = HostSession::new("one\n");
    let id = deferred_write(&mut session, ":w<CR>");
    let _ = type_keys(&mut session, "xp");
    assert_held(&session, "one\n");

    let result = session.complete_request(&HostResult::Success { id, message: None });
    assert!(result.host_requests.is_empty());
    assert_eq!(session.text(), "noe\n");
    assert_eq!(session.key_hold(), None);
    assert!(!session.holds_keys());
}

#[test]
fn keys_wait_behind_a_deferred_write_until_cancel_request() {
    let mut session = HostSession::new("one\n");
    let id = deferred_write(&mut session, ":w<CR>");
    let _ = type_keys(&mut session, "xp");
    assert_held(&session, "one\n");

    let result = session.cancel_request(id).expect("pending");
    assert!(result.host_requests.is_empty());
    assert_eq!(session.text(), "noe\n");
    assert_eq!(session.key_hold(), None);
    assert!(session.cancel_request(id).is_none());
}

/// The rest of a mapping waits too, and runs before the keys typed after it.
#[test]
fn a_mapping_resumes_after_its_write() {
    let mut session = HostSession::new("one\n");
    let _ = session.source_config("nnoremap Q :w<CR>x");
    let id = deferred_write(&mut session, "Q");
    let _ = type_keys(&mut session, "p");
    assert_held(&session, "one\n");
    let _ = session.complete_request(&HostResult::Success { id, message: None });
    assert_eq!(session.text(), "noe\n");
}

/// A held key that makes a file request holds the keys after it again.
#[test]
fn a_held_write_holds_the_keys_after_it() {
    let mut session = HostSession::new("one\n");
    let first = deferred_write(&mut session, ":w<CR>");
    let _ = type_keys(&mut session, "x:w<CR>p");
    let result = session.complete_request(&HostResult::Success {
        id: first,
        message: None,
    });
    let writes: Vec<_> = result
        .host_requests
        .iter()
        .filter(|r| r.kind() == HostRequestKind::WriteFile)
        .map(HostRequest::id)
        .collect();
    assert_eq!(writes.len(), 1, "{:?}", result.host_requests);
    let second = writes[0];
    assert_held(&session, "ne\n");
    let _ = session.complete_request(&HostResult::Success {
        id: second,
        message: None,
    });
    assert_eq!(session.text(), "noe\n");
}

/// Only file requests hold keys: a deferred `gd` does not.
#[test]
fn other_deferred_requests_do_not_hold_keys() {
    let mut session = HostSession::new("one two\n");
    let result = type_keys(&mut session, "gd");
    assert_eq!(result.host_requests.len(), 1);
    assert_eq!(session.key_hold(), None);
    let _ = type_keys(&mut session, "x");
    assert_eq!(session.text(), "ne two\n");
}

/// A reset ends the hold and drops the held keys: they were typed for the
/// state the reset threw away.
#[test]
fn a_reset_drops_the_held_keys() {
    for emergency in [false, true] {
        let mut session = HostSession::new("one\n");
        let _ = deferred_write(&mut session, ":w<CR>");
        let _ = type_keys(&mut session, "x");
        if emergency {
            session.engine_mut().emergency_reset();
        } else {
            session.engine_mut().reset();
        }
        assert_eq!(session.key_hold(), None);
        let _ = type_keys(&mut session, "x");
        assert_eq!(session.text(), "ne\n");
    }
}

/// A host that leaves the buffer drops what was typed for it; a late
/// answer then holds and runs nothing.
#[test]
fn discard_held_keys_ends_the_hold() {
    let mut session = HostSession::new("one\n");
    let id = deferred_write(&mut session, ":w<CR>");
    let _ = type_keys(&mut session, "xp");
    session.discard_held_keys();
    assert_eq!(session.key_hold(), None);
    assert!(!session.holds_keys());
    let _ = session.complete_request(&HostResult::Success { id, message: None });
    assert_eq!(session.text(), "one\n");
    let _ = type_keys(&mut session, "x");
    assert_eq!(session.text(), "ne\n");
}

/// A discard drops the rest of the mapping that made the write too.
#[test]
fn discard_held_keys_drops_the_rest_of_the_mapping() {
    let mut session = HostSession::new("one\ntwo\n");
    let _ = session.source_config("nnoremap Q :w<CR>dd");
    let id = deferred_write(&mut session, "Q");
    let _ = type_keys(&mut session, "xp");
    session.discard_held_keys();
    assert_eq!(session.key_hold(), None);
    assert!(!session.has_pending_keys());
    let _ = session.complete_request(&HostResult::Success { id, message: None });
    let _ = type_keys(&mut session, "j");
    assert_eq!(session.text(), "one\ntwo\n");
}

/// message.c `emsg_core()` calls `flush_buffers(FLUSH_MINIMAL)`: a failed
/// write drops the rest of the mapping, and the keys typed after it run.
#[test]
fn a_failed_write_drops_the_rest_of_its_mapping() {
    let mut session = HostSession::new("one\ntwo\n");
    let _ = session.source_config("nnoremap Q :w<CR>dd");
    let id = deferred_write(&mut session, "Q");
    let _ = type_keys(&mut session, "A!<Esc>");
    let _ = session.complete_request(&HostResult::Failure {
        id,
        error: "E212: Can't open file for writing".into(),
    });
    assert_eq!(session.text(), "one!\ntwo\n");
    assert_eq!(session.key_hold(), None);
}

#[derive(Default)]
struct Writes(usize);

impl vim_core::execution::HostCallbacks for Writes {
    fn write_file(&mut self, _path: &str, _text: &str) -> Result<(), String> {
        self.0 += 1;
        Ok(())
    }
    fn read_file(&self, path: &str) -> Result<String, String> {
        Err(path.to_owned())
    }
    fn quit(&mut self, _force: bool) {}
}

/// A host answering through callbacks runs every write of a mapping, then
/// the rest of it.
#[test]
fn callbacks_answer_every_write_of_a_mapping() {
    for n in [1, 5, 6, 7, 20] {
        let mut session = HostSession::new("one\n");
        let rhs = ":w f.txt<CR>".repeat(n);
        let _ = session.source_config(&format!("nnoremap Q {rhs}x"));
        let mut writes = Writes::default();
        let _ = session.process_key_with_callbacks(KeyEvent::char('Q'), &mut writes);
        assert_eq!(writes.0, n, "{n}");
        assert_eq!(session.text(), "ne\n", "{n}");
        assert_eq!(session.key_hold(), None, "{n}");
        assert_eq!(session.pending_request_count(), 0, "{n}");
    }
}

/// A write run from Insert `<C-o>` returns to Insert when it runs, not when
/// its answer comes (normal.c `normal_cmd()` restarts the Insert after the
/// command line); the keys typed meanwhile wait and are typed there.
#[test]
fn a_ctrl_o_write_returns_to_insert() {
    let mut session = HostSession::new("\n");
    let id = deferred_write(&mut session, "ifoo<C-o>:w<CR>");
    assert_eq!(session.mode(), vim_core::primitives::Mode::Insert);
    let _ = type_keys(&mut session, "x");
    assert_eq!(session.text(), "foo\n");
    let _ = session.complete_request(&HostResult::Success { id, message: None });
    assert_eq!(session.text(), "foox\n");
    assert_eq!(session.mode(), vim_core::primitives::Mode::Insert);
}

/// After a write from `<C-o>` and `<Esc>`, `.` types the Insert: the write
/// changed nothing, so the Insert stays the last change.
#[test]
fn dot_after_a_ctrl_o_write_types_the_insert() {
    let mut session = HostSession::new("\nabc\n");
    let id = deferred_write(&mut session, "ifoo<C-o>:w<CR>");
    let _ = session.complete_request(&HostResult::Success { id, message: None });
    let _ = type_keys(&mut session, "<Esc>j0.");
    assert_eq!(session.text(), "foo\nfooabc\n");
}
