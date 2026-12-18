//! Macros that record keys a host typed itself (`NativeInsert`): a key
//! Insert mode acts on is recorded as the key, the edit of any other key as
//! an edit made again where the replay's cursor is. Also the escapes that keep
//! typed text from replaying as a key name, and the undo step of a
//! replayed text block.

use std::collections::HashMap;

use vim_core::document::Document;
use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, ExternalEdit, ExternalEditKind, HostCapability, HostCapabilitySet,
    HostRequest, HostTypeOutcome, HostTypeRequest, RequestDisposition, VimHost, VimSession,
};
use vim_core::keymap::{Key, KeyEvent, Modifiers};
use vim_core::primitives::{MotionType, NodeId, Offset, Position, Range, RegisterName};

/// A plain editor that types a key as its character, and keeps the text
/// before each undo node.
struct Pad {
    text: String,
    cursor: usize,
    caps: HostCapabilitySet,
    typed: Vec<KeyEvent>,
    undo_before: HashMap<NodeId, String>,
    open_group: Option<String>,
}

impl Pad {
    fn edit(&mut self, from: usize, to: usize, with: &str, caret: usize) -> ExternalEdit {
        self.text.replace_range(from..to, with);
        self.cursor = caret;
        ExternalEdit::new(
            Range::new(Offset::new(from), Offset::new(to)),
            with,
            Offset::new(caret),
            ExternalEditKind::Typed,
        )
    }

    fn type_one(&mut self, key: KeyEvent) -> ExternalEdit {
        let at = self.cursor;
        match key.key() {
            Key::Char(c) => self.edit(at, at, &c.to_string(), at + c.len_utf8()),
            Key::Backspace => {
                let prev = self.text[..at]
                    .chars()
                    .next_back()
                    .map_or(0, char::len_utf8);
                self.edit(at - prev, at, "", at - prev)
            }
            Key::Tab => self.edit(at, at, "\t", at + 1),
            _ => unreachable!("the engine asks only for typing keys"),
        }
    }
}

impl Document for Pad {
    fn text(&self) -> &str {
        &self.text
    }

    fn line_count(&self) -> usize {
        self.text.matches('\n').count() + 1
    }

    fn offset_to_pos(&self, offset: Offset) -> Option<Position> {
        let off = offset.get();
        let prefix = self.text.get(..off)?;
        let line = prefix.matches('\n').count();
        let start = prefix.rfind('\n').map_or(0, |p| p + 1);
        Some(Position::from_raw(line, off - start))
    }

    fn pos_to_offset(&self, pos: Position) -> Option<Offset> {
        let mut offset = 0;
        for _ in 0..pos.line().get() {
            offset += self.text.get(offset..)?.find('\n')? + 1;
        }
        let end = self
            .text
            .get(offset..)?
            .find('\n')
            .map_or(self.text.len(), |i| offset + i);
        Some(Offset::new(offset + pos.col().get().min(end - offset)))
    }
}

impl VimHost for Pad {
    fn capabilities(&self) -> HostCapabilitySet {
        self.caps
    }

    fn cursor_offset(&self) -> usize {
        self.cursor
    }

    fn apply_effects(&mut self, effects: &[Effect]) {
        for effect in effects {
            match effect {
                Effect::Insert { offset, text } => self.text.insert_str(offset.get(), text),
                Effect::Delete { range } => {
                    self.text.drain(range.start().get()..range.end().get());
                }
                Effect::Replace { range, text } => {
                    self.text
                        .replace_range(range.start().get()..range.end().get(), text);
                }
                Effect::SetCursor { offset } => self.cursor = offset.get().min(self.text.len()),
                Effect::BeginUndoGroup { .. } => {
                    self.open_group.get_or_insert_with(|| self.text.clone());
                }
                Effect::EndUndoGroup { node_id } => {
                    if let (Some(id), Some(before)) = (node_id, self.open_group.take()) {
                        self.undo_before.entry(*id).or_insert(before);
                    }
                    self.open_group = None;
                }
                Effect::Undo { steps, .. } => {
                    for step in steps {
                        if let Some(before) = self.undo_before.get(&step.node_id) {
                            self.text.clone_from(before);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn record_internal_undo_node(&mut self, node_id: NodeId, text_before: &str) {
        self.undo_before
            .entry(node_id)
            .or_insert_with(|| text_before.to_owned());
    }

    fn handle_request(&mut self, _request: &HostRequest) -> RequestDisposition {
        RequestDisposition::Deferred
    }

    fn type_key(&mut self, request: &HostTypeRequest) -> HostTypeOutcome {
        match *request {
            HostTypeRequest::Key(key) => {
                self.typed.push(key);
                HostTypeOutcome::Typed(self.type_one(key))
            }
            _ => HostTypeOutcome::Unsupported,
        }
    }
}

fn session(text: &str, cursor: usize, caps: HostCapabilitySet) -> VimSession<Pad> {
    let mut s = VimSession::with_host(Pad {
        text: text.to_owned(),
        cursor,
        caps,
        typed: Vec::new(),
        undo_before: HashMap::new(),
        open_group: None,
    });
    s.engine_mut().set_shadow_text(text);
    s
}

/// An editor that types live and when a replay asks it to.
fn typist(text: &str, cursor: usize) -> VimSession<Pad> {
    session(
        text,
        cursor,
        HostCapabilitySet::CORE.with(HostCapability::HostTyping),
    )
}

fn feed(s: &mut VimSession<Pad>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key(key);
    }
}

/// The host types `key` live and reports the edit it made.
fn host_types(s: &mut VimSession<Pad>, key: KeyEvent) {
    let edit = s.host_mut().type_one(key);
    let _ = s.reconcile_typed_edit(edit, key);
}

fn host_types_str(s: &mut VimSession<Pad>, text: &str) {
    for c in text.chars() {
        host_types(s, KeyEvent::char(c));
    }
}

/// Ctrl+Backspace as the host does it: the word before the caret goes.
fn host_deletes_word(s: &mut VimSession<Pad>) {
    let at = s.host().cursor;
    let word = s.host().text[..at]
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric())
        .map(char::len_utf8)
        .sum::<usize>();
    let edit = s.host_mut().edit(at - word, at, "", at - word);
    let _ = s.reconcile_typed_edit(edit, KeyEvent::new(Key::Backspace, Modifiers::CTRL));
}

fn register(s: &VimSession<Pad>, name: char) -> String {
    s.engine()
        .state()
        .registers()
        .get(RegisterName::new(name).unwrap())
        .map(|c| c.text().to_owned())
        .unwrap_or_default()
}

fn text(s: &VimSession<Pad>) -> &str {
    &s.host().text
}

/// `qa`, `A`, ` foo bar` typed by the host, Ctrl+Backspace,
/// `x`, `<Esc>`, `q`, then `j0@a`. vim-core has no Ctrl+Backspace: the
/// macro holds the word deletion the host made, and makes it again.
#[test]
fn a_macro_makes_the_word_deletion_the_host_made() {
    let mut s = typist("\ta\n\ta\n", 0);
    feed(&mut s, "qaA");
    host_types_str(&mut s, " foo bar");
    host_deletes_word(&mut s);
    host_types(&mut s, KeyEvent::char('x'));
    feed(&mut s, "<Esc>q");
    assert_eq!(text(&s), "\ta foo x\n\ta\n");
    assert_eq!(register(&s, 'a'), "A foo bar\x16\x16e0:3:0:0:0:x\x1b");

    feed(&mut s, "j0@a");
    assert_eq!(text(&s), "\ta foo x\n\ta foo x\n");
    assert_eq!(s.engine().shadow_text(), Some(text(&s)));
}

/// A typed key is recorded as the key, and the replay asks the host to
/// type it again.
#[test]
fn typed_keys_are_recorded_as_keys() {
    let mut s = typist("x\nx\n", 0);
    feed(&mut s, "qaA");
    host_types_str(&mut s, "(y");
    host_types(&mut s, KeyEvent::backspace());
    feed(&mut s, "<Esc>q");
    assert_eq!(register(&s, 'a'), "A(y\x08\x1b");
    s.host_mut().typed.clear();
    feed(&mut s, "j@a");
    assert_eq!(text(&s), "x(\nx(\n");
    assert_eq!(
        s.host().typed,
        [
            KeyEvent::char('('),
            KeyEvent::char('y'),
            KeyEvent::backspace()
        ]
    );
}

/// An edit is recorded where it is from the cursor the replay will have:
/// a caret moved by nothing the macro holds does not count.
#[test]
fn an_edit_is_recorded_relative_to_the_replay_cursor() {
    let mut s = typist("abcd\nabcd\n", 0);
    feed(&mut s, "qaA");
    // The host's caret moves two characters left unseen by the macro, and
    // the host deletes the character before it there.
    s.host_mut().cursor = 2;
    let edit = s.host_mut().edit(1, 2, "", 1);
    let _ = s.reconcile_typed_edit(edit, KeyEvent::new(Key::Backspace, Modifiers::CTRL));
    feed(&mut s, "<Esc>q");
    assert_eq!(text(&s), "acd\nabcd\n");
    assert_eq!(register(&s, 'a'), "A\x16\x16e-2:1:0:0:0:\x1b");
    feed(&mut s, "j0@a");
    assert_eq!(text(&s), "acd\nacd\n");
}

/// A completion the host accepted is recorded as its edit, the typed
/// prefix it replaced included.
#[test]
fn an_accepted_completion_replays_as_its_edit() {
    let mut s = typist("\n\n", 0);
    feed(&mut s, "qai");
    host_types_str(&mut s, "pr");
    let edit = s.host_mut().edit(0, 2, "print()", 6);
    let edit = ExternalEdit {
        kind: ExternalEditKind::Completion,
        ..edit
    };
    let _ = s
        .engine_mut()
        .apply_external_edit_with_recording(edit, "pr");
    host_types(&mut s, KeyEvent::char('x'));
    feed(&mut s, "<Esc>q");
    assert_eq!(text(&s), "print(x)\n\n");
    assert_eq!(register(&s, 'a'), "ipr\x16\x16e0:2:0:6:7:print()x\x1b");
    feed(&mut s, "j0@a");
    assert_eq!(text(&s), "print(x)\nprint(x)\n");
}

/// Typed text that spells a key name replays as that text. Vim keeps
/// typed `<` literal in a register (getchar.c `get_recorded()`), so `<lt>`
/// marks it only where it would read as a key name.
#[test]
fn typed_key_names_replay_as_text() {
    let mut s = session("\n\n", 0, HostCapabilitySet::CORE);
    feed(&mut s, "qai");
    for c in "<CR> a<b".chars() {
        let _ = s.process_key(KeyEvent::char(c));
    }
    feed(&mut s, "<Esc>q");
    assert_eq!(text(&s), "<CR> a<b\n\n");
    assert_eq!(register(&s, 'a'), "i<lt>CR> a<b\x1b");
    feed(&mut s, "j@a");
    assert_eq!(text(&s), "<CR> a<b\n<CR> a<b\n");
}

/// A `<` the host typed is escaped the same way.
#[test]
fn host_typed_key_names_replay_as_text() {
    let mut s = typist("\n\n", 0);
    feed(&mut s, "qai");
    host_types_str(&mut s, "<Esc>");
    feed(&mut s, "<Esc>q");
    assert_eq!(register(&s, 'a'), "i<lt>Esc>\x1b");
    feed(&mut s, "j@a");
    assert_eq!(text(&s), "<Esc>\n<Esc>\n");
}

/// A macro holding a text block (an accepted completion recorded
/// before edit entries existed) is one undo step: the engine makes the
/// block, so its copy of the text stays the host's and no edit of its own
/// is found at the next key.
#[test]
fn a_replayed_text_block_is_one_undo_step() {
    let mut s = session("foo\n", 0, HostCapabilitySet::CORE);
    s.engine_mut().apply_effect(&Effect::set_register(
        RegisterName::new('a').unwrap(),
        "A\x16\x165:4:bar()\x1b",
        MotionType::CharWise,
    ));
    feed(&mut s, "@a");
    assert_eq!(text(&s), "foobar()\n");
    assert_eq!(s.engine().shadow_text(), Some(text(&s)));
    feed(&mut s, "u");
    assert_eq!(text(&s), "foo\n");
}

/// A text block replayed outside Insert is still inserted at the cursor.
#[test]
fn a_text_block_replays_in_normal_mode() {
    let mut s = session("foo\n", 1, HostCapabilitySet::CORE);
    s.engine_mut().apply_effect(&Effect::set_register(
        RegisterName::new('a').unwrap(),
        "\x16\x162:1:()",
        MotionType::CharWise,
    ));
    feed(&mut s, "@a");
    assert_eq!(text(&s), "f()oo\n");
    assert_eq!(s.host().cursor, 2);
}

/// Two Ctrl-V keys recorded in Insert replay as a literal Ctrl-V, not as
/// the start of a text block.
#[test]
fn ctrl_v_ctrl_v_replays_as_keys() {
    let mut s = session("\n\n", 0, HostCapabilitySet::CORE);
    feed(&mut s, "qai<C-v><C-v>12:<Esc>q");
    assert_eq!(register(&s, 'a'), "i\x16<C-v>12:\x1b");
    let live = text(&s).lines().next().unwrap_or_default().to_owned();
    feed(&mut s, "j@a");
    assert_eq!(text(&s), format!("{live}\n{live}\n"));
}
