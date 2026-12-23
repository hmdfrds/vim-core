//! Macros that record keys a host typed itself (`NativeInsert`): a key
//! Insert mode acts on is recorded as the key, the edit of any other key as
//! an edit made again where the replay's cursor is. Also the escapes that keep
//! typed text from replaying as a key name, the undo step of a replayed
//! text block, the shadow replay with host rules, and what a replay costs.

use std::collections::HashMap;
use std::sync::Mutex;

use vim_core::document::{Document, IndentProvider, IndentResult, Providers, RuleText};
use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, ConfigText, ExternalEdit, ExternalEditKind, HostCapability,
    HostCapabilitySet, HostRequest, HostResult, HostTypeOutcome, HostTypeRequest, ProcessResult,
    RequestDisposition, TrustAll, VimHost, VimSession,
};
use vim_core::keymap::{Key, KeyEvent, Modifiers};
use vim_core::primitives::{LineNumber, MotionType, NodeId, Offset, Position, Range, RegisterName};

/// A host indent rule: four spaces for a new line, two above, and the
/// text each rule read above was the host's up to where.
#[derive(Default)]
struct Indent {
    above: Mutex<Vec<(usize, usize)>>,
}

impl IndentProvider for Indent {
    fn indent_for_new_line(&self, _line: LineNumber) -> IndentResult {
        IndentResult::Simple {
            indent: "    ".into(),
            append: None,
        }
    }

    fn indent_for_line_above(&self, at: RuleText<'_>) -> Option<IndentResult> {
        if let Ok(mut seen) = self.above.lock() {
            seen.push((at.text.len(), at.host_equal_before));
        }
        Some(IndentResult::Simple {
            indent: "  ".into(),
            append: None,
        })
    }
}

/// A plain editor that types a key as its character, and keeps the text
/// before and after each undo node.
struct Pad {
    text: String,
    cursor: usize,
    caps: HostCapabilitySet,
    typed: Vec<KeyEvent>,
    undo_before: HashMap<NodeId, String>,
    undo_after: HashMap<NodeId, String>,
    open_group: Option<String>,
    /// The document version, moved by every text change, when the host
    /// reports one.
    version: Option<u64>,
    indent: Option<Indent>,
}

impl Pad {
    fn changed(&mut self) {
        if let Some(v) = self.version.as_mut() {
            *v += 1;
        }
    }

    fn edit(&mut self, from: usize, to: usize, with: &str, caret: usize) -> ExternalEdit {
        self.text.replace_range(from..to, with);
        self.changed();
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
            Key::Backspace if key.modifiers() == Modifiers::CTRL => {
                let start = self.text[..at].rfind([' ', '\n']).map_or(0, |i| i + 1);
                self.edit(start, at, "", start)
            }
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

    fn text_generation(&self) -> Option<u64> {
        self.version
    }
}

impl VimHost for Pad {
    fn capabilities(&self) -> HostCapabilitySet {
        self.caps
    }

    fn cursor_offset(&self) -> usize {
        self.cursor
    }

    fn providers(&self) -> Providers<'_> {
        match &self.indent {
            Some(indent) => Providers::new().with_indent(indent),
            None => Providers::new(),
        }
    }

    fn apply_effects(&mut self, effects: &[Effect]) {
        for effect in effects {
            if effect.is_text_mutation() {
                self.changed();
            }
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
                        self.undo_after.insert(*id, self.text.clone());
                    }
                    self.open_group = None;
                }
                Effect::Undo { steps, .. } => {
                    for step in steps {
                        if let Some(before) = self.undo_before.get(&step.node_id) {
                            self.text.clone_from(before);
                            self.changed();
                        }
                    }
                }
                Effect::Redo { steps, .. } => {
                    for step in steps {
                        if let Some(after) = self.undo_after.get(&step.node_id) {
                            self.text.clone_from(after);
                            self.changed();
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

    fn handle_request(&mut self, request: &HostRequest) -> RequestDisposition {
        if let HostRequest::EvaluateMapping { expression, .. } = request {
            return RequestDisposition::Completed(HostResult::Data {
                id: request.id(),
                data: expression.clone(),
                offset: None,
            });
        }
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
        undo_after: HashMap::new(),
        open_group: None,
        version: None,
        indent: None,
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
/// macro holds the key, and the host makes its word deletion again.
#[test]
fn a_macro_asks_the_host_for_its_word_deletion() {
    let mut s = typist("\ta\n\ta\n", 0);
    feed(&mut s, "qaA");
    host_types_str(&mut s, " foo bar");
    host_deletes_word(&mut s);
    host_types(&mut s, KeyEvent::char('x'));
    feed(&mut s, "<Esc>q");
    assert_eq!(text(&s), "\ta foo x\n\ta\n");
    assert_eq!(register(&s, 'a'), "A foo bar<C-BS>x\x1b");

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
    // a completion replaces the character before it there.
    s.host_mut().cursor = 2;
    let edit = ExternalEdit {
        kind: ExternalEditKind::Completion,
        ..s.host_mut().edit(1, 2, "XY", 3)
    };
    let _ = s.engine_mut().apply_external_edit_with_recording(edit, "b");
    feed(&mut s, "<Esc>q");
    assert_eq!(text(&s), "aXYcd\nabcd\n");
    assert_eq!(register(&s, 'a'), "A\x16\x16e-2:1:0:2:2:XY\x1b");
    feed(&mut s, "j0@a");
    assert_eq!(text(&s), "aXYcd\naXYcd\n");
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

fn config(s: &mut VimSession<Pad>, text: &str) {
    let _ = s
        .engine_mut()
        .source_script(ConfigText::new("", text), &mut TrustAll::new());
}

/// An undo in the host right after an engine edit puts the host back at
/// the version it had before the key. The engine compares the texts at
/// the next key anyway, so its copy of the text follows the undo.
#[test]
fn a_host_undo_after_an_engine_edit_is_seen() {
    let mut s = session("ab\n", 0, HostCapabilitySet::CORE);
    s.host_mut().version = Some(10);
    feed(&mut s, "x");
    assert_eq!(text(&s), "b\n");
    assert_eq!(s.host().version, Some(11));
    // Ctrl+Z in the host, which the engine is not told about.
    s.host_mut().text = "ab\n".to_owned();
    s.host_mut().version = Some(10);
    feed(&mut s, "l");
    assert_eq!(s.engine().shadow_text(), Some("ab\n"));
}

fn shadowed(text: &str, cursor: usize, caps: HostCapabilitySet, on: bool) -> VimSession<Pad> {
    let mut s = session(text, cursor, caps);
    s.engine_mut().set_shadow_execution(on);
    s
}

/// A shadow replay reaching a key the host types stops there: the key
/// and the rest are typed by the host, as without shadow replay.
#[test]
fn a_shadow_replay_leaves_host_typing_to_the_host() {
    let caps = HostCapabilitySet::CORE.with(HostCapability::HostTyping);
    for on in [false, true] {
        let mut s = shadowed("foo\n", 0, caps, on);
        config(&mut s, "nnoremap Q A(x<Esc>\n");
        feed(&mut s, "Q");
        assert_eq!(text(&s), "foo(x\n", "shadow {on}");
        assert_eq!(
            s.host().typed,
            [KeyEvent::char('('), KeyEvent::char('x')],
            "shadow {on}"
        );
        assert_eq!(s.engine().shadow_text(), Some("foo(x\n"));
    }
}

/// The keys of a shadow replay read the host's rules (`o` gets the
/// host's indent), and a rule never reads the host's document where the
/// replay changed it: past a change the host drains the rest live.
#[test]
fn a_shadow_replay_reads_host_rules_on_the_host_text() {
    for on in [false, true] {
        let mut s = shadowed("abc\ndef\n", 0, HostCapabilitySet::CORE, on);
        s.host_mut().indent = Some(Indent::default());
        config(&mut s, "nnoremap Q jox<Esc>\nnnoremap R xO<Esc>\n");
        feed(&mut s, "Q");
        assert_eq!(text(&s), "abc\ndef\n    x\n", "shadow {on}");
        feed(&mut s, "gg0R");
        assert_eq!(text(&s), "\nbc\ndef\n    x\n", "shadow {on}");
        let seen = s
            .host()
            .indent
            .as_ref()
            .and_then(|i| i.above.lock().ok().map(|v| v.clone()))
            .unwrap_or_default();
        assert!(!seen.is_empty(), "shadow {on}");
        assert!(
            seen.iter().all(|&(len, equal)| len == equal),
            "shadow {on}: {seen:?}"
        );
    }
}

/// `replayed` tells a pass that ran a mapping's keys from one that ran
/// only the key the host gave.
#[test]
fn a_result_says_whether_keys_were_replayed() {
    let mut s = session("\n", 0, HostCapabilitySet::CORE);
    config(&mut s, "inoremap <F2> ab\n");
    assert!(!s.process_key(KeyEvent::char('i')).replayed);
    assert!(!s.process_key(KeyEvent::char('x')).replayed);
    assert!(
        s.process_key(KeyEvent::new(Key::F(2), Modifiers::NONE))
            .replayed
    );
    assert_eq!(text(&s), "xab\n");
}

/// `typed` tells a host that follows what the user types whether the last
/// key that ran is one of theirs, also when the engine put it back.
#[test]
fn a_result_says_whether_the_user_typed_the_last_key() {
    fn last(s: &mut VimSession<Pad>, keys: &str) -> (bool, bool) {
        let mut result = ProcessResult::new(false);
        for key in parse_keys_from_string(keys) {
            result = s.process_key(key);
        }
        (result.typed, result.replayed)
    }
    for typing in [false, true] {
        for shadow in [false, true] {
            let mut caps = HostCapabilitySet::CORE;
            if typing {
                caps = caps.with(HostCapability::HostTyping);
            }
            let start = || {
                let mut s = session("\n", 0, caps);
                s.engine_mut().set_shadow_execution(shadow);
                config(
                    &mut s,
                    "inoremap <F2> ab\ninoremap <F3> a\ninoremap <F4> <Nop>\n\
                     inoremap jk <Esc>\ninoremap qw Q\ninoremap qwe E\n\
                     iabbrev tst testing\nset textwidth=10 formatoptions=t\n",
                );
                s
            };
            let tag = format!("typing {typing} shadow {shadow}");
            let check = |keys: &str, want: (bool, bool), after: &str| {
                let mut s = start();
                assert_eq!(last(&mut s, keys), want, "{keys}, {tag}");
                assert_eq!(text(&s), after, "{keys}, {tag}");
            };
            // (typed, replayed)
            check("ix", (true, false), "x\n");
            check("i<F2>", (false, true), "ab\n");
            check("i<F3>", (false, true), "a\n");
            check("i<F4>", (false, false), "\n");
            check("ij", (false, false), "\n");
            check("ijx", (true, true), "jx\n");
            // The engine puts the key back only when the host types.
            check("itst ", (true, typing), "testing \n");
            check("iaaaa bbbbb c", (true, typing), "aaaa bbbbb\nc\n");
            check("iab<Esc>.", (false, true), "aabb\n");
            check("qqaab<Esc>q@q", (false, true), "abab\n");
            // A macro's own put-backs are not the user's.
            let mut s = start();
            s.engine_mut().apply_effect(&Effect::set_register(
                RegisterName::new('a').unwrap(),
                "atst ",
                MotionType::CharWise,
            ));
            assert_eq!(last(&mut s, "@a"), (false, true), "@a, {tag}");
            assert_eq!(text(&s), "testing \n", "{tag}");

            // The wait for a longer mapping ends.
            let mut s = start();
            let _ = last(&mut s, "ij");
            let result = s.process_timeout();
            assert!(result.typed && result.replayed && result.consumed, "{tag}");
            assert_eq!(text(&s), "j\n");
            let result = s.process_timeout();
            assert!(!result.typed && !result.replayed && !result.consumed);
            let _ = last(&mut s, "qw");
            let result = s.process_timeout();
            assert!(!result.typed && result.replayed, "{tag}");
            assert_eq!(text(&s), "jQ\n");
        }
    }
}

/// A mapping of 200 keys drains with no copy of the whole text.
#[test]
fn a_long_mapping_drains_without_copying_the_text() {
    let mut s = session("x\n", 0, HostCapabilitySet::CORE);
    let rhs = "a".repeat(200);
    config(&mut s, &format!("inoremap <F2> {rhs}\n"));
    feed(&mut s, "i");
    let before = s.whole_text_copies();
    let _ = s.process_key(KeyEvent::new(Key::F(2), Modifiers::NONE));
    assert_eq!(text(&s), format!("{rhs}x\n"));
    assert_eq!(s.whole_text_copies() - before, 0);
}

/// A mapping's shadow replay that stops where the host types a key, in
/// Insert or in Normal, before or after an edit, leaves the host's undo
/// groups as the engine's: `u`, `<C-r>` and `.` after it give the text
/// they give without shadow replay, and `u` takes the mapping back.
#[test]
fn a_shadow_replay_that_stops_keeps_the_undo_groups() {
    let typing = HostCapabilitySet::CORE.with(HostCapability::HostTyping);
    let cases = [
        // Stops in Insert before any edit.
        ("nnoremap Q jAx<Esc>", "Q", typing, false),
        ("nnoremap Q jA(<Esc>", "Q", typing, false),
        ("nnoremap Q jIx<Esc>", "Q", typing, false),
        // Stops in Insert with its group open after an edit.
        ("nnoremap Q jox<Esc>", "Q", typing, false),
        // Stops in Insert after an edit in a group of its own.
        ("nnoremap Q xjAy<Esc>", "Q", typing, false),
        // Stops in Normal after an edit, and in Insert after `o`.
        ("nnoremap Q xjx", "Q", HostCapabilitySet::CORE, true),
        ("nnoremap Q jox<Esc>", "Q", HostCapabilitySet::CORE, true),
        // Starts in Insert, in the group the typed `a` opened.
        ("inoremap Q <Left>x<Esc>", "iaQ", typing, false),
        ("inoremap Q <Esc>jAx<Esc>", "iaQ", typing, false),
    ];
    for (map, start, caps, indent) in cases {
        let mut texts = Vec::new();
        for on in [false, true] {
            let mut s = shadowed("foo\nbar baz\nqux\n", 0, caps, on);
            if indent {
                s.host_mut().indent = Some(Indent::default());
            }
            config(&mut s, &format!("{map}\n"));
            let mut seen = Vec::new();
            for keys in [start, "u", "<C-r>", "u", "gg.", "u"] {
                feed(&mut s, keys);
                seen.push(text(&s).to_owned());
                assert_eq!(
                    s.engine().shadow_text(),
                    Some(text(&s)),
                    "{map} shadow {on} after {keys}"
                );
            }
            if start == "Q" && !map.contains("Q x") {
                assert_eq!(seen[1], "foo\nbar baz\nqux\n", "{map} shadow {on}");
            }
            assert_eq!(seen[2], seen[0], "{map} shadow {on}");
            texts.push(seen);
        }
        assert_eq!(texts[0], texts[1], "{map}");
    }
}

/// getchar.c `vgetorpeek()`: after 'timeoutlen' the mapping the keys complete
/// runs, an `<expr>` one like any other. This host answers an expression
/// with its text.
#[test]
fn an_expr_mapping_runs_after_a_timeout() {
    let mut s = session("\n", 0, HostCapabilitySet::CORE);
    config(&mut s, "inoremap <expr> j XY\ninoremap jk Z\n");
    for key in parse_keys_from_string("ij") {
        let _ = s.process_key(key);
    }
    assert_eq!(text(&s), "\n");
    let result = s.process_timeout();
    assert!(result.consumed && result.replayed && !result.typed);
    assert!(result.host_requests.is_empty());
    assert_eq!(text(&s), "XY\n");
    for key in parse_keys_from_string("jk<Esc>") {
        let _ = s.process_key(key);
    }
    assert_eq!(text(&s), "XYZ\n");
}
