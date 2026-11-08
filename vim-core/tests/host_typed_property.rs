//! A host that types and moves its caret in Insert mode itself, reporting
//! each edit with `reconcile_typed_edit` and each caret move with
//! `apply_host_cursor`, leaves the engine where typing the same keys does.
//!
//! The model host makes the edits and caret moves the engine makes for the
//! key, so the two sessions start every step equal; what is compared is the
//! engine state the report leaves behind: the text, caret and mode after
//! later engine keys (`.`, `u`, Esc), the marks and the change list.

use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, RngSeed};
use vim_core::execution::{ExternalEdit, ExternalEditKind, HostCursorCause, HostSession};
use vim_core::keymap::{Key, KeyEvent, Modifiers};
use vim_core::primitives::{MarkName, Mode, Offset, Range};

const TEXT: &str = "ab cd\n\tef gh\n\nxyz w\n";

#[derive(Debug, Clone, Copy)]
enum Step {
    /// A key the engine runs in both sessions.
    Engine(KeyEvent),
    /// In Insert mode the host types it in the second session; otherwise
    /// the engine runs it in both.
    Typed(KeyEvent),
    /// In Insert mode the host moves its caret for it in the second
    /// session; otherwise the engine runs it in both.
    Moved(KeyEvent),
}

fn plain(k: Key) -> KeyEvent {
    KeyEvent::new(k, Modifiers::NONE)
}

/// `<C-w>` and `<C-u>` are left out: after an arrow key or a backspace past
/// the insert start the engine still deletes back to where the insert was
/// entered, while a host-moved caret starts the insert again, as Vim's
/// `stop_arrow()` and `ins_bs()` move `Insstart` (edit.c). So is `q`: in
/// Normal mode it records a macro, and a typed edit does not add its key to
/// the recording.
fn step() -> impl Strategy<Value = Step> {
    let engine = prop_oneof![
        Just(plain(Key::Escape)),
        Just(KeyEvent::char('i')),
        Just(KeyEvent::char('a')),
        Just(KeyEvent::char('A')),
        Just(KeyEvent::char('I')),
        Just(KeyEvent::char('o')),
        Just(KeyEvent::char('O')),
        Just(KeyEvent::char('2')),
        Just(KeyEvent::char('h')),
        Just(KeyEvent::char('j')),
        Just(KeyEvent::char('k')),
        Just(KeyEvent::char('l')),
        Just(KeyEvent::char('w')),
        Just(KeyEvent::char('x')),
        Just(KeyEvent::char('.')),
        Just(KeyEvent::char('u')),
    ]
    .prop_map(Step::Engine);
    let typed = prop_oneof![
        Just(KeyEvent::char('p')),
        Just(KeyEvent::char('e')),
        Just(KeyEvent::char(' ')),
        Just(KeyEvent::char('(')),
        Just(KeyEvent::char('é')),
        Just(plain(Key::Enter)),
        Just(plain(Key::Tab)),
        Just(plain(Key::Backspace)),
        Just(plain(Key::Delete)),
    ]
    .prop_map(Step::Typed);
    let moved = prop_oneof![
        Just(plain(Key::Left)),
        Just(plain(Key::Right)),
        Just(plain(Key::Up)),
        Just(plain(Key::Down)),
        Just(plain(Key::Home)),
        Just(plain(Key::End)),
    ]
    .prop_map(Step::Moved);
    prop_oneof![3 => engine, 5 => typed, 2 => moved]
}

fn session(native: bool) -> HostSession {
    let mut s = HostSession::new(TEXT);
    s.set_shadow_text(TEXT);
    s.engine_mut().set_native_insert(native);
    s
}

/// What the two sessions must agree on.
fn observed(s: &HostSession) -> String {
    let state = s.engine().state();
    let mark = |m: MarkName| state.marks().get(m).map(|m| m.offset().get());
    format!(
        "text={:?} cursor={} mode={:?} [={:?} ]={:?} .={:?} ^={:?} changes={:?}",
        s.text(),
        s.cursor_offset(),
        s.engine().mode(),
        mark(MarkName::CHANGE_START),
        mark(MarkName::CHANGE_END),
        mark(MarkName::LAST_CHANGE),
        mark(MarkName::INSERT_STOP),
        state.changelist().entries(),
    )
}

/// The host moves its caret to `caret` for `key`. A key that moves
/// nothing has no move to report; the host gives it to the engine.
fn host_move(host: &mut HostSession, caret: usize, key: KeyEvent) {
    if caret == host.cursor_offset() {
        host.process_key_host(key);
    } else {
        let _ = host.apply_host_cursor_host(caret, HostCursorCause::Key(key));
    }
}

fn run(steps: &[Step]) -> Result<(), TestCaseError> {
    let mut engine = session(false);
    let mut host = session(true);
    for (n, &step) in steps.iter().enumerate() {
        let in_insert = host.engine().mode() == Mode::Insert;
        match step {
            Step::Typed(key) if in_insert => {
                let before = engine.text().to_owned();
                let entry = engine
                    .engine()
                    .state()
                    .insert_state()
                    .and_then(|is| is.entry_offset())
                    .map_or(0, Offset::get);
                let response = engine.process_key_host(key);
                let caret = engine.cursor_offset();
                // A backspace over several characters (an expanded tab)
                // ends the run: the engine's own path drops one character
                // from its repeat text for it, so the engine-typed session
                // is no reference from here.
                let deleted: usize = response
                    .edits()
                    .iter()
                    .map(|e| {
                        before
                            .get(e.offset..e.offset + e.delete)
                            .map_or(0, |d| d.chars().count())
                    })
                    .sum();
                if key.key() == Key::Backspace && deleted > 1 {
                    return Ok(());
                }
                // So does a backspace before the insert start: the engine
                // keeps the start, where Vim moves it back (edit.c
                // `ins_bs()`) and a reported edit moves it.
                if key.key() == Key::Backspace && response.edits().iter().any(|e| e.offset < entry)
                {
                    return Ok(());
                }
                // So does a key the engine answers with several edits (an
                // Enter that also removes blanks): the engine adjusts marks
                // for them in one pass over the text before the key, while
                // a host reports one edit after another.
                if response.edits().len() > 1 {
                    return Ok(());
                }
                // The edits are in the coordinates of the text before the
                // key, in order; each lands after the ones before it moved
                // the text.
                let edits = response.edits().to_vec();
                let mut shift = 0isize;
                for (i, edit) in edits.iter().enumerate() {
                    let offset = edit.offset.saturating_add_signed(shift);
                    shift += edit.insert.len() as isize - edit.delete as isize;
                    let at = if i + 1 == edits.len() {
                        caret
                    } else {
                        offset + edit.insert.len()
                    };
                    host.apply_external_edit(offset, edit.delete, &edit.insert);
                    host.set_cursor_offset(at);
                    let _ = host.reconcile_typed_edit_host(
                        ExternalEdit::new(
                            Range::new(Offset::new(offset), Offset::new(offset + edit.delete)),
                            edit.insert.clone(),
                            Offset::new(at),
                            ExternalEditKind::Typed,
                        ),
                        key,
                    );
                }
                if edits.is_empty() {
                    host_move(&mut host, caret, key);
                }
            }
            Step::Moved(key) if in_insert => {
                engine.process_key_host(key);
                host_move(&mut host, engine.cursor_offset(), key);
            }
            Step::Engine(key) | Step::Typed(key) | Step::Moved(key) => {
                engine.process_key_host(key);
                host.process_key_host(key);
            }
        }
        prop_assert_eq!(
            observed(&host),
            observed(&engine),
            "after step {} ({:?}) of {:?}",
            n,
            step,
            &steps[..=n]
        );
    }
    Ok(())
}

fn config() -> Config {
    Config {
        cases: std::env::var("PROPTEST_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(2000),
        rng_seed: RngSeed::Fixed(0x5eed_7e57),
        failure_persistence: Some(Box::new(FileFailurePersistence::Off)),
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn host_typing_leaves_the_engine_where_engine_typing_does(
        steps in prop::collection::vec(step(), 1..40)
    ) {
        run(&steps)?;
    }
}
