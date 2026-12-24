//! Replays typed by a host that types with its own rules (`HostTyping`):
//! `.`, counts, macros and mapped Insert keys hand the keys the host types
//! live to `VimHost::type_key`.

use std::collections::HashMap;

use vim_core::document::{
    Document, HomeProvider, IndentProvider, IndentResult, Providers, RuleText,
};
use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, ConfigText, ExternalEdit, ExternalEditKind, HostCapability,
    HostCapabilitySet, HostCursorCause, HostRequest, HostTypeOutcome, HostTypeRequest,
    InputContext, MacroOutput, RequestDisposition, TrustAll, VimEngine, VimHost, VimSession,
};
use vim_core::keymap::{Key, KeyClaim, KeyEvent, KeyHold, Modifiers};
use vim_core::primitives::{
    LineNumber, Mode, NodeId, Offset, Position, Range, RegisterName, SelectionRange,
};
use vim_core::state::{InsertStroke, SelectionEnd};

/// How the model host answers a request.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Type,
    Unsupported,
    /// Type until this many requests were answered, then reject.
    RejectAfter(usize),
}

/// The indent rules of a code editor: Enter between `(` and `)` puts the
/// closer on a line of its own; after a `:` outside a comment it indents
/// one level more; otherwise it copies the indent.
struct EditorIndent;

fn line_bounds(text: &str, at: usize) -> (usize, usize) {
    let start = text
        .get(..at)
        .and_then(|s| s.rfind('\n'))
        .map_or(0, |i| i + 1);
    let end = text
        .get(at..)
        .and_then(|s| s.find('\n'))
        .map_or(text.len(), |i| at + i);
    (start, end)
}

fn indent_of(line: &str) -> &str {
    let n = line.len() - line.trim_start_matches(['\t', ' ']).len();
    line.get(..n).unwrap_or("")
}

impl IndentProvider for EditorIndent {
    fn indent_for_new_line(&self, _line: LineNumber) -> IndentResult {
        IndentResult::Simple {
            indent: "".into(),
            append: None,
        }
    }

    fn split_line(&self, at: RuleText<'_>) -> Option<IndentResult> {
        let (start, _) = line_bounds(at.text, at.cursor);
        let before = at.text.get(start..at.cursor).unwrap_or("");
        let after = at.text.get(at.cursor..).unwrap_or("");
        let base = indent_of(before);
        let comment = before.contains('#');
        let opener = CLOSERS
            .iter()
            .find(|&&(op, _)| op != '"' && before.ends_with(op));
        let opens = !comment && (before.ends_with(':') || opener.is_some());
        let indent = if opens {
            format!("{base}\t")
        } else {
            base.to_owned()
        };
        Some(if opener.is_some_and(|&(_, cl)| after.starts_with(cl)) {
            IndentResult::IndentOutdent {
                indent: indent.as_str().into(),
                append: None,
                closing_indent: base.into(),
            }
        } else {
            IndentResult::Simple {
                indent: indent.as_str().into(),
                append: None,
            }
        })
    }

    fn indent_for_line_above(&self, at: RuleText<'_>) -> Option<IndentResult> {
        let (start, end) = line_bounds(at.text, at.cursor);
        let line = at.text.get(start..end).unwrap_or("");
        Some(IndentResult::Simple {
            indent: format!("{}  ", indent_of(line)).as_str().into(),
            append: None,
        })
    }
}

/// Smart Home: the first non-blank, or column 0 when the caret is there.
struct SmartHome;

impl HomeProvider for SmartHome {
    fn home(&self, at: RuleText<'_>) -> Option<usize> {
        let (start, end) = line_bounds(at.text, at.cursor);
        let first = start + indent_of(at.text.get(start..end).unwrap_or("")).len();
        Some(if at.cursor == first { start } else { first })
    }
}

struct Editor {
    text: String,
    cursor: usize,
    caps: HostCapabilitySet,
    answer: Answer,
    requests: Vec<HostTypeRequest>,
    warnings: Vec<String>,
    indent: EditorIndent,
    home: SmartHome,
    providers: bool,
    /// The text before each undo node, and before the group open now.
    undo_before: HashMap<NodeId, String>,
    open_group: Option<String>,
    selection: Option<SelectionRange>,
    /// A key typed over a selection follows Godot: a bracket wraps it,
    /// `<BS>` deletes it alone.
    godot_selection: bool,
}

const CLOSERS: [(char, char); 4] = [('(', ')'), ('[', ']'), ('{', '}'), ('"', '"')];

impl Editor {
    fn in_comment(&self) -> bool {
        let (start, _) = line_bounds(&self.text, self.cursor);
        self.text
            .get(start..self.cursor)
            .is_some_and(|s| s.contains('#'))
    }

    fn replace(&mut self, from: usize, to: usize, with: &str, caret: usize) -> ExternalEdit {
        self.text.replace_range(from..to, with);
        self.cursor = caret;
        ExternalEdit::new(
            Range::new(Offset::new(from), Offset::new(to)),
            with,
            Offset::new(caret),
            ExternalEditKind::Typed,
        )
    }

    /// Godot's rules for `key` typed over `from..to`, as one edit.
    fn type_over(&mut self, from: usize, to: usize, key: KeyEvent) -> ExternalEdit {
        if key.key() == Key::Tab {
            return self.indent(from, to, key.modifiers().contains(Modifiers::SHIFT));
        }
        let selected = self.text[from..to].to_owned();
        let (with, caret) = match key.key() {
            Key::Char(c) => match CLOSERS.iter().find(|&&(op, _)| op == c) {
                Some(&(_, cl)) => (format!("{c}{selected}{cl}"), from + 1 + selected.len()),
                None => (c.to_string(), from + c.len_utf8()),
            },
            Key::Enter => ("\n".to_owned(), from + 1),
            Key::Backspace => (String::new(), from),
            _ => unreachable!("no selection rule for {key:?}"),
        };
        self.replace(from, to, &with, caret)
    }

    /// Godot's `do_indent()` and `do_unindent()` over a selection: a tab
    /// added to or taken from the start of each line it covers, the caret
    /// moving with its line.
    fn indent(&mut self, from: usize, to: usize, out: bool) -> ExternalEdit {
        let (first, _) = line_bounds(&self.text, from);
        let last = if to > from && self.text[..to].ends_with('\n') {
            to - 1
        } else {
            to
        };
        let (_, end) = line_bounds(&self.text, last);
        let old = &self.text[first..end];
        let mut new = String::new();
        let mut caret = self.cursor;
        let mut at = first;
        for line in old.split('\n') {
            if !new.is_empty() || at > first {
                new.push('\n');
            }
            if out {
                let kept = line.strip_prefix('\t').unwrap_or(line);
                if kept.len() < line.len() && at < self.cursor {
                    caret -= 1;
                }
                new.push_str(kept);
            } else {
                if at <= self.cursor {
                    caret += 1;
                }
                new.push('\t');
                new.push_str(line);
            }
            at += line.len() + 1;
        }
        self.replace(first, end, &new, caret)
    }

    /// The editor's Enter, by the same rule as its indent provider: between
    /// a pair the closer goes to a line of its own, the caret on the line
    /// between.
    fn enter(&mut self) -> ExternalEdit {
        let at = self.cursor;
        let text = self.text.clone();
        let rule = self.indent.split_line(RuleText::new(&text, at));
        let (with, caret) = match rule {
            Some(IndentResult::IndentOutdent {
                indent,
                closing_indent,
                ..
            }) => (
                format!("\n{indent}\n{closing_indent}"),
                at + 1 + indent.len(),
            ),
            Some(IndentResult::Simple { indent, .. }) => {
                (format!("\n{indent}"), at + 1 + indent.len())
            }
            _ => ("\n".to_owned(), at + 1),
        };
        self.replace(at, at, &with, caret)
    }

    /// The editor's typing rules for one key.
    fn type_one(&mut self, key: KeyEvent) -> ExternalEdit {
        let at = self.cursor;
        let next = self.text.get(at..).and_then(|s| s.chars().next());
        let prev = self.text.get(..at).and_then(|s| s.chars().next_back());
        match key.key() {
            Key::Char(c) => {
                if CLOSERS.iter().any(|&(_, cl)| cl == c) && next == Some(c) {
                    return self.replace(at, at, "", at + c.len_utf8());
                }
                let closer = CLOSERS.iter().find(|&&(op, _)| op == c).map(|&(_, cl)| cl);
                match closer.filter(|_| !self.in_comment()) {
                    Some(cl) => self.replace(at, at, &format!("{c}{cl}"), at + c.len_utf8()),
                    None => self.replace(at, at, &c.to_string(), at + c.len_utf8()),
                }
            }
            Key::Backspace => {
                let Some(p) = prev else {
                    return self.replace(at, at, "", at);
                };
                let pair = CLOSERS.iter().any(|&(op, cl)| op == p && next == Some(cl));
                let end = if pair { at + 1 } else { at };
                self.replace(at - p.len_utf8(), end, "", at - p.len_utf8())
            }
            Key::Tab if key.modifiers().contains(Modifiers::SHIFT) => {
                let (start, _) = line_bounds(&self.text, at);
                if self.text.get(start..start + 1) == Some("\t") {
                    self.replace(start, start + 1, "", at - 1)
                } else {
                    self.replace(at, at, "", at)
                }
            }
            Key::Tab => self.replace(at, at, "\t", at + 1),
            _ => unreachable!("the engine asks only for typing keys"),
        }
    }
}

impl Document for Editor {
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

impl VimHost for Editor {
    fn capabilities(&self) -> HostCapabilitySet {
        self.caps
    }

    fn cursor_offset(&self) -> usize {
        self.cursor
    }

    fn selection(&self) -> Option<SelectionRange> {
        self.selection
    }

    fn providers(&self) -> Providers<'_> {
        if self.providers {
            Providers::new()
                .with_indent(&self.indent)
                .with_home(&self.home)
        } else {
            Providers::new()
        }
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
                Effect::ShowWarning { text } => self.warnings.push(text.to_string()),
                Effect::SetSelection { anchor, head, .. } => {
                    self.selection = Some(SelectionRange::new(*anchor, *head));
                }
                Effect::ClearSelection => self.selection = None,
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
        self.requests.push(request.clone());
        match self.answer {
            Answer::Unsupported => return HostTypeOutcome::Unsupported,
            Answer::RejectAfter(n) if self.requests.len() > n => return HostTypeOutcome::Rejected,
            _ => {}
        }
        match *request {
            HostTypeRequest::Key(key) => HostTypeOutcome::Typed(self.type_one(key)),
            HostTypeRequest::Selected { other_end, key } => {
                let at = self.cursor;
                let (from, to) = match other_end {
                    SelectionEnd::Before(n) => (at - n as usize, at),
                    SelectionEnd::After(n) => (at, at + n as usize),
                };
                if self.godot_selection {
                    // The selecting keys moved the caret to the other end.
                    self.cursor = if at == from { to } else { from };
                    return HostTypeOutcome::Typed(self.type_over(from, to, key));
                }
                self.text.replace_range(from..to, "");
                self.cursor = from;
                let typed = self.type_one(key);
                // One edit for both, in the text before the selection went.
                let inserted = typed.inserted.to_string();
                HostTypeOutcome::Typed(ExternalEdit::new(
                    Range::new(Offset::new(from), Offset::new(to)),
                    inserted.as_str(),
                    typed.caret_after,
                    ExternalEditKind::Typed,
                ))
            }
            _ => unreachable!(),
        }
    }
}

fn model(text: &str, cursor: usize, caps: HostCapabilitySet) -> Editor {
    Editor {
        text: text.to_owned(),
        cursor,
        caps,
        answer: Answer::Type,
        requests: Vec::new(),
        warnings: Vec::new(),
        indent: EditorIndent,
        home: SmartHome,
        providers: false,
        undo_before: HashMap::new(),
        open_group: None,
        selection: None,
        godot_selection: false,
    }
}

fn editor(text: &str, cursor: usize) -> VimSession<Editor> {
    let mut s = VimSession::with_host(model(
        text,
        cursor,
        HostCapabilitySet::CORE
            .with(HostCapability::HostTyping)
            .with(HostCapability::StatusMessages),
    ));
    s.engine_mut().set_shadow_text(text);
    s
}

fn with_providers(text: &str, cursor: usize) -> VimSession<Editor> {
    let mut s = editor(text, cursor);
    s.host_mut().providers = true;
    s
}

fn feed(s: &mut VimSession<Editor>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key(key);
    }
}

fn config(s: &mut VimSession<Editor>, text: &str) {
    let _ = s
        .engine_mut()
        .source_script(ConfigText::new("", text), &mut TrustAll::new());
}

fn text(s: &VimSession<Editor>) -> &str {
    &s.host().text
}

fn requested(s: &VimSession<Editor>) -> Vec<String> {
    s.host()
        .requests
        .iter()
        .map(|r| match r {
            HostTypeRequest::Key(k) => k.to_vim_notation().into_owned(),
            HostTypeRequest::Selected { key, .. } => format!("sel:{}", key.to_vim_notation()),
            _ => unreachable!(),
        })
        .collect()
}

#[test]
fn host_typing_implies_native_insert() {
    let s = editor("", 0);
    assert!(s.capabilities().has(HostCapability::NativeInsert));
    assert!(s.engine().host_typing());
    assert!(!HostCapabilitySet::FULL.has(HostCapability::HostTyping));
}

/// A key the host gives the engine itself is typed by the engine: only
/// replays ask.
#[test]
fn a_key_given_by_the_host_is_typed_by_the_engine() {
    let mut s = editor("x\n", 1);
    feed(&mut s, "i(<Esc>");
    assert_eq!(text(&s), "x(\n");
    assert!(requested(&s).is_empty());
}

/// The macro types `(` through the host, whose rule closes it before `.`.
#[test]
fn a_macro_types_through_the_host() {
    let mut s = editor("\tfoo.bar()\n\tfoo.bar()\n", 0);
    feed(&mut s, "qqf.i(<Esc>j0q");
    assert_eq!(text(&s), "\tfoo(.bar()\n\tfoo.bar()\n");
    feed(&mut s, "@q");
    assert_eq!(text(&s), "\tfoo(.bar()\n\tfoo().bar()\n");
    assert_eq!(requested(&s), ["("]);
}

/// A `(` inside a comment gets no closer from the host on replay either.
#[test]
fn a_macro_in_a_comment_follows_the_host() {
    let mut s = editor("# a\n# a\n", 0);
    feed(&mut s, "qqA(x<Esc>j0q@q");
    assert_eq!(text(&s), "# a(x\n# a(x\n");
    assert_eq!(requested(&s), ["(", "x"]);
}

/// `.` replays the record through the host, and the record is not
/// recorded again.
#[test]
fn dot_types_through_the_host() {
    let mut s = editor("x\nx\nx\n", 0);
    feed(&mut s, "a(<Esc>j0.");
    assert_eq!(text(&s), "x(\nx()\nx\n");
    assert_eq!(
        s.engine().state().last_insert_strokes(),
        [InsertStroke::Key(KeyEvent::char('('))]
    );
    feed(&mut s, "j0.");
    assert_eq!(text(&s), "x(\nx()\nx()\n");
    assert_eq!(requested(&s), ["(", "("]);
}

/// The rounds of a count are typed by the host and recorded once.
#[test]
fn a_count_types_its_rounds_through_the_host() {
    let mut s = editor("\n", 0);
    feed(&mut s, "3ia<BS>b<Esc>");
    assert_eq!(text(&s), "bbb\n");
    assert_eq!(requested(&s), ["a", "<BS>", "b", "a", "<BS>", "b"]);
    feed(&mut s, "0.");
    assert_eq!(text(&s), "bbbbbb\n");
}

/// A mapped Insert key types its right-hand side through the host.
#[test]
fn a_mapping_types_through_the_host() {
    let mut s = editor("x\n", 1);
    config(&mut s, "inoremap <F2> (<Tab>\n");
    feed(&mut s, "i<F2>");
    assert_eq!(text(&s), "x(\t)\n");
    feed(&mut s, "<Esc>");
    assert_eq!(text(&s), "x(\t)\n");
    assert_eq!(requested(&s), ["(", "<Tab>"]);
}

/// `<S-Tab>` and `<S-BS>` go to the host; `<S-BS>` as `<BS>`.
#[test]
fn shift_tab_and_shift_backspace_go_to_the_host() {
    let mut s = editor("\tab\n", 0);
    config(&mut s, "inoremap <F2> x<S-BS><S-Tab>\n");
    feed(&mut s, "A<F2><Esc>");
    assert_eq!(requested(&s), ["x", "<BS>", "<S-Tab>"]);
    assert_eq!(text(&s), "ab\n");
}

/// `Unsupported`: the engine types the key with its own rules.
#[test]
fn unsupported_keys_are_typed_by_the_engine() {
    let mut s = editor("x\nx\n", 0);
    s.host_mut().answer = Answer::Unsupported;
    feed(&mut s, "a(y<Esc>j0.");
    assert_eq!(text(&s), "x(y\nx(y\n");
    assert_eq!(requested(&s), ["(", "y"]);
    assert_eq!(s.engine().mode(), Mode::Normal);
}

/// `Rejected` stops the drain: the text stays as typed so far, the keys
/// after it are dropped, and the host is told why.
#[test]
fn rejected_stops_the_replay() {
    let mut s = editor("\n\n", 0);
    feed(&mut s, "qqiab(c<Esc>jq");
    s.host_mut().answer = Answer::RejectAfter(2);
    feed(&mut s, "@q");
    assert_eq!(text(&s), "ab(c\nab\n");
    assert_eq!(requested(&s), ["a", "b", "("]);
    assert!(!s.has_pending_keys());
    assert_eq!(s.host().warnings.len(), 1);
    assert!(s.host().warnings[0].contains('('));
}

/// A `.` the host rejects keeps what it typed and still leaves Insert.
#[test]
fn rejected_dot_leaves_insert() {
    let mut s = editor("x\nx\n", 0);
    feed(&mut s, "aabc<Esc>j0");
    s.host_mut().answer = Answer::RejectAfter(1);
    feed(&mut s, ".");
    assert_eq!(text(&s), "xabc\nxa\n");
    assert_eq!(s.engine().mode(), Mode::Normal);
    assert_eq!(s.host().warnings.len(), 1);
    feed(&mut s, "0.");
    assert_eq!(s.engine().state().last_insert_strokes().len(), 3);
}

/// Replace mode types through the engine, live and in replay
/// (`Rabc<Esc>j.`).
#[test]
fn replace_asks_nothing() {
    let mut s = editor("xxxx\nxxxx\n", 0);
    feed(&mut s, "Rabc<Esc>j0.");
    assert_eq!(text(&s), "abcx\nabcx\n");
    assert!(requested(&s).is_empty());
}

/// Vim multi-cursor Insert types through the engine.
#[test]
fn vim_multi_cursor_asks_nothing() {
    let mut s = editor("foo bar foo\n", 0);
    config(&mut s, "inoremap <F2> (\n");
    feed(&mut s, "gbi<F2><Esc>");
    assert_eq!(text(&s), "(foo bar (foo\n");
    assert!(requested(&s).is_empty());
}

/// `:sethandler <key> i:vim` keeps the key with the engine in replays.
#[test]
fn sethandler_vim_keeps_replays_with_the_engine() {
    let mut s = editor("x\nx\n", 0);
    config(&mut s, "sethandler <Tab> i:vim\n");
    feed(&mut s, "a<Tab>y<Esc>j0.");
    assert_eq!(requested(&s), ["y"]);
    // The engine types the Tab with its own rules, as live.
    assert_eq!(text(&s), "x   y\nx   y\n");
}

/// Vim map.c `check_abbr()`: the abbreviation goes in, then the character
/// that completed it is typed after it, here by the host.
#[test]
fn an_abbreviation_trigger_is_typed_after_the_expansion() {
    let mut s = editor("\n\n", 0);
    config(&mut s, "iabbrev teh the\n");
    feed(&mut s, "i teh(x<Esc>");
    assert_eq!(text(&s), " the(x)\n\n");
    assert_eq!(requested(&s), ["("]);
    feed(&mut s, "j0.");
    assert_eq!(text(&s), " the(x)\n the(x)\n");
    // The host is asked for the `(` again, as for every key it types.
    assert_eq!(requested(&s), ["(", "<Space>", "t", "e", "h", "(", "x"]);
}

/// A character past `'textwidth'`: the engine breaks the line, then the
/// host types the character on the new line.
#[test]
fn a_textwidth_character_is_typed_after_the_break() {
    let mut s = editor("\n", 0);
    config(&mut s, "set textwidth=10 formatoptions=t\n");
    feed(&mut s, "iaaaa bbbbb(<Esc>");
    assert_eq!(text(&s), "aaaa\nbbbbb()\n");
    assert_eq!(requested(&s), ["("]);
}

/// Feed `keys` one at a time, checking after each that the engine's copy of
/// the text is the host's: an engine edit applied to it twice would show
/// as drift on the next key.
fn feed_in_step(s: &mut VimSession<Editor>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key(key);
        assert_eq!(
            s.engine().shadow_text(),
            Some(text(s)),
            "after {}",
            key.to_vim_notation()
        );
    }
}

/// An abbreviation the engine expands while the host types leaves one undo
/// step: the Insert (undo.c `u_savecommon()` runs once per change).
#[test]
fn an_abbreviation_keeps_the_text_copy_and_one_undo_step() {
    let mut s = editor("\n", 0);
    config(&mut s, "iabbrev tst testing\n");
    let changes = s.engine().undo_tree().snapshot().change_count;
    feed_in_step(&mut s, "a");
    type_live(&mut s, "tst");
    feed_in_step(&mut s, " ");
    type_live(&mut s, "x");
    feed_in_step(&mut s, "<Esc>");
    assert_eq!(text(&s), "testing x\n");
    assert!(s.host().warnings.is_empty(), "{:?}", s.host().warnings);
    assert_eq!(s.engine().undo_tree().snapshot().change_count, changes + 1);
    feed_in_step(&mut s, "u");
    assert_eq!(text(&s), "\n");
}

/// A `'textwidth'` break the engine makes while the host types: the same.
#[test]
fn a_textwidth_break_keeps_the_text_copy_and_one_undo_step() {
    let mut s = editor("\n", 0);
    config(&mut s, "set textwidth=10 formatoptions=t\n");
    let changes = s.engine().undo_tree().snapshot().change_count;
    feed_in_step(&mut s, "i");
    type_live(&mut s, "aaaa bbbbb  ");
    feed_in_step(&mut s, "c");
    type_live(&mut s, "c");
    feed_in_step(&mut s, "<Esc>");
    assert_eq!(text(&s), "aaaa bbbbb\ncc\n");
    assert!(s.host().warnings.is_empty(), "{:?}", s.host().warnings);
    assert_eq!(s.engine().undo_tree().snapshot().change_count, changes + 1);
    feed_in_step(&mut s, "u");
    assert_eq!(text(&s), "\n");
}

/// `.` that makes a host's recorded edit itself, with a host that types
/// live but not replays: one undo step for each change.
#[test]
fn a_replayed_edit_keeps_the_text_copy_and_one_undo_step() {
    let mut s = VimSession::with_host(model(
        "a\na\n",
        0,
        HostCapabilitySet::CORE.with(HostCapability::NativeInsert),
    ));
    s.engine_mut().set_shadow_text("a\na\n");
    let changes = s.engine().undo_tree().snapshot().change_count;
    feed_in_step(&mut s, "A");
    type_live(&mut s, "(x");
    feed_in_step(&mut s, "<Esc>j0.");
    assert_eq!(text(&s), "a(x)\na(x)\n");
    assert!(requested(&s).is_empty());
    assert_eq!(s.engine().undo_tree().snapshot().change_count, changes + 2);
    feed_in_step(&mut s, "u");
    assert_eq!(text(&s), "a(x)\na\n");
}

/// Another plugin's edit, not typed, at `at` (from the caret) inside an
/// Insert.
fn external_insert(s: &mut VimSession<Editor>, at: isize, inserted: &str) {
    let caret = s.host().cursor;
    let offset = caret.checked_add_signed(at).expect("offset");
    let after = if offset <= caret {
        caret + inserted.len()
    } else {
        caret
    };
    s.host_mut().text.insert_str(offset, inserted);
    s.host_mut().cursor = after;
    let _ = s.notify_external_edit(ExternalEdit::new(
        Range::new(Offset::new(offset), Offset::new(offset)),
        inserted,
        Offset::new(after),
        ExternalEditKind::HostNotified,
    ));
}

/// Vim has no edit from outside inside an Insert. As the engine typing the
/// keys does, `.` types every key typed in it, around another plugin's
/// edit before, at and after the caret; with a host that types replays as
/// well, which is asked for each key again.
#[test]
fn an_external_edit_inside_insert_keeps_the_record() {
    for (at, first) in [(-1isize, "axZZywb"), (0, "axyZZwb"), (1, "axywbZZ")] {
        for host_types in [false, true] {
            let mut s = editor("ab\nab\n", 0);
            feed(&mut s, "a");
            if host_types {
                type_live(&mut s, "xy");
            } else {
                feed(&mut s, "xy");
            }
            external_insert(&mut s, at, "ZZ");
            if host_types {
                type_live(&mut s, "w");
            } else {
                feed(&mut s, "w");
            }
            feed(&mut s, "<Esc>");
            assert_eq!(
                text(&s),
                format!("{first}\nab\n"),
                "at={at} host={host_types}"
            );
            feed(&mut s, "j$.");
            assert_eq!(
                text(&s),
                format!("{first}\nabxyw\n"),
                "at={at} host={host_types}"
            );
            if host_types {
                assert_eq!(requested(&s), ["x", "y", "w"], "at={at}");
            }
        }
    }
}

/// The host accepts a completion on `key`: it inserts `rest` at the caret
/// and reports that as the key's edit.
fn accept(s: &mut VimSession<Editor>, key: KeyEvent, rest: &str) {
    let at = s.host().cursor;
    let edit = s.host_mut().replace(at, at, rest, at + rest.len());
    let _ = s.reconcile_typed_edit(edit, key);
}

/// A completion a commit character accepts (`.` after `fo` giving
/// `foobar.`) is made again as its text; a `(` the host closes stays the
/// key.
#[test]
fn a_completion_a_commit_character_accepts_replays_as_its_text() {
    let mut s = editor("x\nx\n", 0);
    feed(&mut s, "A");
    type_live(&mut s, "fo");
    accept(&mut s, KeyEvent::char('.'), "obar.");
    type_live(&mut s, "(");
    feed(&mut s, "<Esc>j.");
    assert_eq!(text(&s), "xfoobar.()\nxfoobar.()\n");
    assert_eq!(requested(&s), ["f", "o", "("]);
}

/// A completion the host accepts on `<Tab>` or `<CR>` is not what typing
/// the key makes: `.`, a count and a macro make the accepted text again,
/// and the host is asked only for the keys it typed.
#[test]
fn a_completion_accepted_by_a_key_replays_as_its_text() {
    for key in [KeyEvent::new(Key::Tab, Modifiers::NONE), KeyEvent::enter()] {
        let name = key.to_vim_notation().into_owned();
        let mut s = editor("x\nx\n", 0);
        feed(&mut s, "A");
        type_live(&mut s, "fo");
        accept(&mut s, key, "obar");
        feed(&mut s, "<Esc>j.");
        assert_eq!(text(&s), "xfoobar\nxfoobar\n", "{name}");
        assert_eq!(requested(&s), ["f", "o"], "{name}");

        let mut s = editor("x\n", 0);
        feed(&mut s, "2A");
        type_live(&mut s, "fo");
        accept(&mut s, key, "obar");
        feed(&mut s, "<Esc>");
        assert_eq!(text(&s), "xfoobarfoobar\n", "{name}");

        let mut s = editor("x\nx\n", 0);
        feed(&mut s, "qqA");
        type_live(&mut s, "fo");
        accept(&mut s, key, "obar");
        feed(&mut s, "<Esc>j0q@q");
        assert_eq!(text(&s), "xfoobar\nxfoobar\n", "{name}");
    }
}

/// A completion that replaced the word's rest after the caret (`fo|x`
/// accepted as `foobar`) deletes that rest again only up to the line's
/// end: `.`, `<C-a>` and a macro on a blank line or at the end of a line
/// keep the line break.
#[test]
fn a_merged_accept_replays_within_the_line() {
    for (replay, from, want) in [
        ("j.", "x\n\nab\n", "foobar\nfoobar\nab\n"),
        ("jA<C-a><Esc>", "x\nzz\nab\n", "foobar\nzzfoobar\nab\n"),
        ("j.", "x\nzz\nab\n", "foobar\nzfoobar\nab\n"),
        ("j@q", "x\n\nab\n", "foobar\nfoobar\nab\n"),
    ] {
        let mut s = editor(from, 0);
        let record = replay.contains('@');
        feed(&mut s, if record { "qqi" } else { "i" });
        type_live(&mut s, "fo");
        let edit = s.host_mut().replace(0, 3, "foobar", 6);
        let _ = s.reconcile_typed_edit(edit, KeyEvent::new(Key::Tab, Modifiers::NONE));
        feed(&mut s, if record { "<Esc>q" } else { "<Esc>" });
        feed(&mut s, replay);
        assert_eq!(text(&s), want, "{replay} on {from:?}");
    }
}

/// A count stops at the first key the host rejects: no round after it asks
/// again, and the Insert ends with what was typed.
#[test]
fn a_count_stops_at_the_first_rejected_key() {
    for typed in [0, 1] {
        let mut s = editor("a\n", 0);
        feed(&mut s, "3A");
        type_live(&mut s, "(x");
        s.host_mut().answer = Answer::RejectAfter(typed);
        feed(&mut s, "<Esc>");
        assert_eq!(requested(&s).len(), typed + 1, "after {typed}");
        assert_eq!(s.engine().mode(), Mode::Normal);
        assert_eq!(s.host().warnings.len(), 1, "{:?}", s.host().warnings);
    }
    for replay in [".", "3.", "@q"] {
        let mut s = editor("a\nb\n", 0);
        feed(&mut s, "qq2A");
        type_live(&mut s, "(x");
        feed(&mut s, "<Esc>j0q");
        let before = requested(&s).len();
        s.host_mut().answer = Answer::RejectAfter(before);
        feed(&mut s, replay);
        assert_eq!(
            requested(&s).len(),
            before + 1,
            "{replay}: {:?}",
            requested(&s)
        );
        assert_eq!(s.engine().mode(), Mode::Normal, "{replay}");
    }
}

/// A key typed over a selection is replayed by the host over the same
/// selection.
#[test]
fn a_selected_stroke_is_typed_by_the_host() {
    let mut s = editor("foo bar\nfoo bar\n", 0);
    feed(&mut s, "i");
    {
        let (engine, host) = s.engine_and_host_mut();
        // The host typed `(` over `foo`, selected from the caret forward.
        host.text.replace_range(0..3, "(");
        host.cursor = 1;
        let _ = engine.reconcile_selected_edit(
            ExternalEdit::new(
                Range::new(Offset::new(0), Offset::new(3)),
                "(",
                Offset::new(1),
                ExternalEditKind::Typed,
            ),
            KeyEvent::char('('),
        );
    }
    feed(&mut s, "<Esc>j0.");
    assert_eq!(requested(&s), ["sel:("]);
    assert_eq!(text(&s), "( bar\n() bar\n");
}

/// The host selects `back` characters before its caret (`<S-Left>`) and
/// types `key` over them with Godot's rules.
fn select_and_type(s: &mut VimSession<Editor>, back: usize, key: KeyEvent) {
    select_by(s, -isize::try_from(back).unwrap_or(0), key);
}

/// The host moves its caret to `to` with Shift held (`shift_key`), as
/// Godot does, and reports the move: the selection runs from where the
/// caret was.
fn shift_to(s: &mut VimSession<Editor>, to: usize, shift_key: Key) -> (usize, usize) {
    let at = s.host().cursor;
    s.host_mut().cursor = to;
    let _ = s.apply_host_cursor(
        Offset::new(to),
        HostCursorCause::Key(KeyEvent::new(shift_key, Modifiers::SHIFT)),
    );
    (at.min(to), at.max(to))
}

/// The host selects `by` characters from its caret with `<S-Left>` (back)
/// or `<S-Right>` and types `key` over them with Godot's rules.
fn select_by(s: &mut VimSession<Editor>, by: isize, key: KeyEvent) {
    let to = s.host().cursor.saturating_add_signed(by);
    let shift_key = if by < 0 { Key::Left } else { Key::Right };
    let (from, end) = shift_to(s, to, shift_key);
    let (engine, host) = s.engine_and_host_mut();
    let edit = host.type_over(from, end, key);
    let _ = engine.reconcile_selected_edit(edit, key);
}

/// A macro records a key typed over a selection as that key over a
/// selection of the same extent from the cursor, not as the text it made,
/// as a register holds the keys typed (getchar.c `gotchars()`):
/// `@q` selects as many characters from where its cursor is and the host
/// types the key there, wrapping the word for `(`.
#[test]
fn a_macro_types_a_selected_key_over_its_selection() {
    let lines = "\tfoo bar\n\tbaz bar\n\tquux bar\n\tab bar\n";
    for (key, live, replays) in [
        (
            "(",
            "\t(foo) bar",
            ["\t(baz) bar", "\tq(uux) bar", "(\tab) bar"],
        ),
        ("x", "\tx bar", ["\tx bar", "\tqx bar", "x bar"]),
        ("<BS>", "\t bar", ["\t bar", "\tq bar", " bar"]),
        ("<CR>", "\t\n bar", ["\t\n bar", "\tq\n bar", "\n bar"]),
    ] {
        let key = parse_keys_from_string(key)[0];
        let name = key.to_vim_notation().into_owned();
        let mut s = editor(lines, 0);
        s.host_mut().godot_selection = true;
        // The engine types `<CR>`, which the host does not.
        config(&mut s, "set noautoindent\n");
        feed(&mut s, "qq0ea");
        select_and_type(&mut s, 3, key);
        feed(&mut s, "<Esc>q");
        for _ in replays {
            feed(&mut s, "/bar<CR>j0@q");
        }
        let want = format!("{live}\n{}\n", replays.join("\n"));
        assert_eq!(text(&s), want, "{name}");
        let asked = requested(&s);
        let host_types = key != KeyEvent::enter();
        assert_eq!(
            asked.len(),
            if host_types { 3 } else { 0 },
            "{name}: {asked:?}"
        );
    }
    // A host that cannot type then: the engine deletes the selection and
    // types the key.
    let mut s = editor("\tfoo bar\n\tbaz bar\n", 0);
    s.host_mut().godot_selection = true;
    feed(&mut s, "qq0ea");
    select_and_type(&mut s, 3, KeyEvent::char('x'));
    feed(&mut s, "<Esc>jq");
    s.host_mut().answer = Answer::Unsupported;
    feed(&mut s, "@q");
    assert_eq!(text(&s), "\tx bar\n\tx bar\n");
}

/// The macro entry moves the cursor to where the host's Shift moves left
/// the caret before the host selects: `@q` selects back from the end of
/// the word it reached after `<S-Left>`, forward from its start after
/// `<S-Right>`, through the host and with the engine typing.
#[test]
fn a_macro_selects_from_where_the_shift_moves_left_the_caret() {
    for (keys, by, want) in [
        ("0ea", -3, "\t(foo) bar\n\tb(azz) bar\n"),
        ("0wi", 3, "\t(foo) bar\n\t(baz)z bar\n"),
    ] {
        for answer in [Answer::Type, Answer::Unsupported] {
            let mut s = editor("\tfoo bar\n\tbazz bar\n", 0);
            s.host_mut().godot_selection = true;
            feed(&mut s, &format!("qq{keys}"));
            select_by(&mut s, by, KeyEvent::char('('));
            feed(&mut s, "<Esc>jq");
            assert_eq!(text(&s).lines().next(), Some("\t(foo) bar"), "{keys}");
            s.host_mut().answer = answer;
            feed(&mut s, "@q");
            if answer == Answer::Type {
                assert_eq!(text(&s), want, "{keys}");
            } else {
                // The engine deletes the same selection and types `(`.
                let engine_want = want.replace("(azz)", "(").replace("(baz)", "(");
                assert_eq!(text(&s), engine_want, "{keys} engine");
            }
        }
    }
}

/// The host selects from its caret to `to` (`<S-Down>`) and types `key`
/// over the selection with Godot's rules, reporting the selection with the
/// edit.
fn select_to_and_type(s: &mut VimSession<Editor>, to: usize, key: KeyEvent) {
    let (from, end) = shift_to(s, to, Key::Down);
    let (engine, host) = s.engine_and_host_mut();
    let edit = host.type_over(from, end, key);
    let selection = Range::new(Offset::new(from), Offset::new(end));
    let _ = engine.reconcile_edit_over_selection(edit, key, selection);
}

/// `<Tab>` and `<S-Tab>` over a selection indent or dedent the lines it
/// covers, an edit beyond the selection: `.` and a macro type the key
/// through the host over a selection of as many lines, `.` from the cursor
/// forward and the macro in the live direction, so the lines the replay's
/// selection covers change.
#[test]
fn tab_over_a_selection_indents_its_lines_again() {
    let tab = KeyEvent::new(Key::Tab, Modifiers::NONE);
    let shift_tab = KeyEvent::new(Key::Tab, Modifiers::SHIFT);
    for (key, from, live, replayed) in [
        (
            tab,
            "\ta\n\tb\n\tc\n\td\n",
            "\t\ta\n\t\tb\n\tc\n\td\n",
            "\t\ta\n\t\tb\n\t\tc\n\t\td\n",
        ),
        (
            shift_tab,
            "\t\ta\n\t\tb\n\t\tc\n\t\td\n",
            "\ta\n\tb\n\t\tc\n\t\td\n",
            "\ta\n\tb\n\tc\n\td\n",
        ),
    ] {
        let name = key.to_vim_notation().into_owned();
        for replay in [".", "@q"] {
            let mut s = editor(from, 0);
            s.host_mut().godot_selection = true;
            feed(&mut s, if replay == "." { "A" } else { "qqA" });
            let below = s.host().cursor + 3;
            select_to_and_type(&mut s, below, key);
            assert_eq!(text(&s), live, "{name} live");
            feed(&mut s, if replay == "." { "<Esc>j$" } else { "<Esc>jq" });
            feed(&mut s, replay);
            assert_eq!(text(&s), replayed, "{name} {replay}");
            assert_eq!(requested(&s), [format!("sel:{name}")], "{name} {replay}");
            feed(&mut s, "uu");
            assert_eq!(text(&s), from, "{name} {replay} undone");
        }
    }
}

/// When the host cannot type the replay, the engine shifts the lines the
/// selection covers as `>` and `<` do (one 'shiftwidth', laid out with
/// 'tabstop' and 'expandtab'), as `<Tab>` and `<S-Tab>` did live: no line
/// is deleted. A key whose live edit reached beyond its selection and is
/// no indent stops the replay with a message.
#[test]
fn an_engine_typed_tab_over_a_selection_shifts_its_lines() {
    let tab = KeyEvent::new(Key::Tab, Modifiers::NONE);
    let shift_tab = KeyEvent::new(Key::Tab, Modifiers::SHIFT);
    for (key, opts, from, replayed) in [
        (
            tab,
            "set shiftwidth=8 tabstop=8 noexpandtab\n",
            "\ta\n\tb\n\tc\n\td\n\te\n",
            "\t\ta\n\t\tb\n\t\tc\n\t\td\n\te\n",
        ),
        (
            shift_tab,
            "set shiftwidth=8 tabstop=8 noexpandtab\n",
            "\t\ta\n\t\tb\n\t\tc\n\t\td\n\t\te\n",
            "\ta\n\tb\n\tc\n\td\n\t\te\n",
        ),
        (
            tab,
            "set shiftwidth=2 tabstop=8 expandtab\n",
            "\ta\n\tb\n\tc\n\td\n\te\n",
            "\t\ta\n\t\tb\n          c\n          d\n\te\n",
        ),
    ] {
        let name = format!("{} {opts:?}", key.to_vim_notation());
        for replay in [".", "@q"] {
            let mut s = editor(from, 0);
            s.host_mut().godot_selection = true;
            config(&mut s, opts);
            feed(&mut s, if replay == "." { "A" } else { "qqA" });
            let below = s.host().cursor + 3;
            select_to_and_type(&mut s, below, key);
            feed(&mut s, if replay == "." { "<Esc>j$" } else { "<Esc>jq" });
            s.host_mut().answer = Answer::Unsupported;
            feed(&mut s, replay);
            assert_eq!(text(&s), replayed, "{name} {replay}");
            assert_eq!(s.engine().mode(), Mode::Normal, "{name} {replay}");
        }
    }

    let mut s = editor("ab\ncd\nef\ngh\n", 0);
    feed(&mut s, "qqa");
    {
        // A host rule that turns `x` over `b` into an edit of both lines.
        let (engine, host) = s.engine_and_host_mut();
        let edit = host.replace(0, 5, "axb\nXd", 2);
        let selection = Range::new(Offset::new(1), Offset::new(2));
        let _ = engine.reconcile_edit_over_selection(edit, KeyEvent::char('x'), selection);
    }
    feed(&mut s, "<Esc>jj0q");
    s.host_mut().answer = Answer::Unsupported;
    feed(&mut s, "@q");
    assert_eq!(text(&s), "axb\nXd\nef\ngh\n");
    assert_eq!(s.engine().mode(), Mode::Normal);
    assert!(
        s.host()
            .warnings
            .iter()
            .any(|w| w.contains("needs the host")),
        "{:?}",
        s.host().warnings
    );
}

/// A Tab whose indent edit stays inside the selection is an indent too:
/// a host that reports the smallest diff (a tab inserted at a selection
/// starting in column 0), or whole lines selected from column 0 to the end
/// of the last line. The engine replay shifts the lines and deletes
/// nothing.
#[test]
fn a_tab_edit_inside_its_selection_still_shifts_lines() {
    let start = "xx\nyy\nzz\nww\nuu\nvv\n";
    let opts = "set shiftwidth=8 tabstop=8 noexpandtab\n";
    // The smallest diff: `\t` inserted before `xx`, selected with `<S-End>`.
    let mut s = editor(start, 0);
    config(&mut s, opts);
    feed(&mut s, "qqi");
    let (from, end) = shift_to(&mut s, 2, Key::End);
    {
        let (engine, host) = s.engine_and_host_mut();
        let edit = host.replace(0, 0, "\t", 3);
        let selection = Range::new(Offset::new(from), Offset::new(end));
        let tab = KeyEvent::new(Key::Tab, Modifiers::NONE);
        let _ = engine.reconcile_edit_over_selection(edit, tab, selection);
    }
    feed(&mut s, "<Esc>jjj0q");
    assert_eq!(text(&s), "\txx\nyy\nzz\nww\nuu\nvv\n");
    s.host_mut().answer = Answer::Unsupported;
    feed(&mut s, "@q");
    assert_eq!(text(&s), "\txx\nyy\nzz\n\tww\nuu\nvv\n", "smallest diff");

    // Whole lines: the host's edit is the selection.
    let mut s = editor(start, 0);
    config(&mut s, opts);
    s.host_mut().godot_selection = true;
    feed(&mut s, "qqi");
    select_to_and_type(&mut s, 5, KeyEvent::new(Key::Tab, Modifiers::NONE));
    feed(&mut s, "<Esc>jj0q");
    assert_eq!(text(&s), "\txx\n\tyy\nzz\nww\nuu\nvv\n");
    s.host_mut().answer = Answer::Unsupported;
    feed(&mut s, "@q");
    assert_eq!(text(&s), "\txx\n\tyy\nzz\n\tww\n\tuu\nvv\n", "whole lines");
}

// ── The host's Enter, `O` and Home ──────────────────────────────────────

/// Enter between `(` and `)` opens three lines, as the host's own Enter.
#[test]
fn enter_splits_the_line_with_the_host_rule() {
    let mut s = with_providers("foo()", 4);
    feed(&mut s, "i<CR>y");
    assert_eq!(text(&s), "foo(\n\ty\n)");
    assert_eq!(s.host().cursor, 7);
}

/// `.` replays Enter between a pair with the host's rule.
#[test]
fn dot_replays_enter_with_the_host_rule() {
    let mut s = with_providers("foo()\nbar()", 4);
    feed(&mut s, "i<CR>y<Esc>jj0f).");
    assert_eq!(text(&s), "foo(\n\ty\n)\nbar(\n\ty\n)");
}

/// A macro's `(` and Enter both follow the host: the closer, then the
/// closer's own line.
#[test]
fn a_macro_types_a_pair_and_enter_through_the_host() {
    let mut s = with_providers("\tfoo\n\tfoo\n", 0);
    feed(&mut s, "qqA(<CR>y<Esc>jq");
    assert_eq!(text(&s), "\tfoo(\n\t\ty\n\tfoo\n");
    feed(&mut s, "@q");
    assert_eq!(text(&s), "\tfoo(\n\t\ty\n\tfoo(\n\t\ty\n\t)\n");
}

/// An Enter the host types is recorded as `<CR>` when its edit is what
/// Enter makes: a line break and an indent, between a pair also the
/// closer's line. `.`, a count and a macro type `<CR>` again with the
/// host's indent rule at the line they reach, as Vim's redo buffer holds
/// the key and `open_line()` (change.c) indents for the new line.
#[test]
fn a_host_enter_replays_with_the_indent_of_its_line() {
    for (live, motion, ins, then, want) in [
        ("\tf()", "0f(", "a", "\t\tg()", "\t\tg(\n\t\t\tx\n\t\t)"),
        ("\tf[]", "0f[", "a", "\t\tg[]", "\t\tg[\n\t\t\tx\n\t\t]"),
        ("\tf{}", "0f{", "a", "\t\tg{}", "\t\tg{\n\t\t\tx\n\t\t}"),
        ("\tif a:", "", "A", "\t\tif b:", "\t\tif b:\n\t\t\tx"),
        ("\tfoo", "", "A", "\t\tbar", "\t\tbar\n\t\tx"),
    ] {
        let start = format!("{live}\n{then}\n");
        let enter_x = |s: &mut VimSession<Editor>| {
            let edit = s.host_mut().enter();
            let _ = s.reconcile_typed_edit(edit, KeyEvent::enter());
            type_live(s, "x");
        };
        let typed = |rounds: usize| {
            let mut s = with_providers(&start, 0);
            feed(&mut s, &format!("{motion}{ins}"));
            for _ in 0..rounds {
                enter_x(&mut s);
            }
            feed(&mut s, "<Esc>");
            text(&s).to_owned()
        };
        let once = typed(1);
        let live_part = once.strip_suffix(&format!("{then}\n")).unwrap_or(&once);
        let replayed = format!("{live_part}{want}\n");
        let word: String = then
            .trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == ' ')
            .collect();
        let to_then = format!("/{word}<CR>");

        let mut s = with_providers(&start, 0);
        feed(&mut s, &format!("{motion}{ins}"));
        enter_x(&mut s);
        feed(&mut s, &format!("<Esc>{to_then}{motion}."));
        assert_eq!(text(&s), replayed, "{live:?} .");

        let mut s = with_providers(&start, 0);
        feed(&mut s, &format!("{motion}2{ins}"));
        enter_x(&mut s);
        feed(&mut s, "<Esc>");
        assert_eq!(text(&s), typed(2), "{live:?} count");

        let mut s = with_providers(&start, 0);
        feed(&mut s, &format!("qq{motion}{ins}"));
        enter_x(&mut s);
        feed(&mut s, &format!("<Esc>q{to_then}@q"));
        assert_eq!(text(&s), replayed, "{live:?} @q");

        // A host that types live but not replays: the engine types `<CR>`.
        let mut s = VimSession::with_host(model(
            &start,
            0,
            HostCapabilitySet::CORE.with(HostCapability::NativeInsert),
        ));
        s.engine_mut().set_shadow_text(&start);
        s.host_mut().providers = true;
        feed(&mut s, &format!("{motion}{ins}"));
        let edit = s.host_mut().enter();
        let _ = s.reconcile_typed_edit(edit, KeyEvent::enter());
        let edit = s.host_mut().type_one(KeyEvent::char('x'));
        let _ = s.reconcile_typed_edit(edit, KeyEvent::char('x'));
        feed(&mut s, &format!("<Esc>{to_then}{motion}."));
        assert_eq!(text(&s), replayed, "{live:?} . engine");
    }
}

/// A host with `NativeInsert` alone is never asked: the engine types
/// replays.
#[test]
fn native_insert_alone_asks_nothing() {
    let mut s = VimSession::with_host(model(
        "x\nx\n",
        0,
        HostCapabilitySet::CORE.with(HostCapability::NativeInsert),
    ));
    s.engine_mut().set_shadow_text("x\nx\n");
    feed(&mut s, "a(<Esc>j0.");
    assert_eq!(text(&s), "x(\nx(\n");
    assert!(requested(&s).is_empty());
}

/// The host rule strips no blank around the break.
#[test]
fn the_host_split_strips_nothing() {
    let mut s = with_providers("ab   cd", 2);
    feed(&mut s, "i<CR>");
    assert_eq!(text(&s), "ab\n   cd");
    assert_eq!(s.host().cursor, 3);
}

/// A macro's Enter after a comment that ends with `:` copies the indent
/// only, as the host's Enter does.
#[test]
fn a_macro_enter_after_a_comment_follows_the_host() {
    let mut s = with_providers("\t# TODO:\n\t# TODO:\n", 0);
    feed(&mut s, "qqA<CR>x<Esc>jq@q");
    assert_eq!(text(&s), "\t# TODO:\n\tx\n\t# TODO:\n\tx\n");
}

/// `O` takes the host's indent for the line above.
#[test]
fn open_above_takes_the_host_indent() {
    let mut s = with_providers("\tfoo\n", 1);
    feed(&mut s, "Ox<Esc>");
    assert_eq!(text(&s), "\t  x\n\tfoo\n");
}

/// A replayed `<Home>` goes where the host's Home goes: the first
/// non-blank, then column 0.
#[test]
fn home_follows_the_host() {
    let mut s = with_providers("\t\tfoo", 5);
    config(&mut s, "inoremap <F2> <Home>\n");
    feed(&mut s, "A<F2>");
    assert_eq!(s.host().cursor, 2);
    feed(&mut s, "<F2>");
    assert_eq!(s.host().cursor, 0);
    feed(&mut s, "<F2>");
    assert_eq!(s.host().cursor, 2);
}

/// Without a Home provider, `<Home>` is Vim's column 0.
#[test]
fn home_stays_vim_without_a_provider() {
    let mut s = editor("\t\tfoo", 5);
    feed(&mut s, "A<Home>");
    assert_eq!(s.host().cursor, 0);
}

/// `<Esc>` right after the host's Enter or `O` takes its indent away, as
/// Vim's `stop_insert()` does for any indent `open_line()` gave (edit.c).
#[test]
fn esc_takes_an_unused_host_indent_away() {
    let mut s = with_providers("foo()", 4);
    feed(&mut s, "i<CR><Esc>");
    assert_eq!(text(&s), "foo(\n\n)");

    let mut s = with_providers("\tfoo\n", 1);
    feed(&mut s, "O<Esc>");
    assert_eq!(text(&s), "\n\tfoo\n");

    // A typed character ends it, a Backspace after it does not bring it
    // back (insertchar()).
    let mut s = with_providers("\tfoo:\n", 5);
    feed(&mut s, "a<CR>x<BS><Esc>");
    assert_eq!(text(&s), "\tfoo:\n\t\t\n");
}

/// The same for an Enter the host typed live that split a pair: the
/// caret's line counts, not the closer's.
#[test]
fn esc_takes_away_the_indent_of_a_live_host_split() {
    let mut s = editor("foo()", 4);
    feed(&mut s, "i");
    let edit = s.host_mut().replace(4, 4, "\n\t\n", 6);
    let _ = s.reconcile_typed_edit(edit, KeyEvent::new(Key::Enter, Modifiers::NONE));
    feed(&mut s, "<Esc>");
    assert_eq!(text(&s), "foo(\n\n)");
}

/// A replayed Backspace is the host's alone: no 'smarttab' step on top,
/// with the option on or off.
#[test]
fn a_replayed_backspace_ignores_smarttab() {
    for (opt, live) in [("smarttab", "    x"), ("nosmarttab", "       x")] {
        let mut s = editor("        x\n        x\n", 0);
        config(&mut s, &format!("set sw=4 expandtab {opt}\n"));
        feed(&mut s, "I<BS><Esc>j.");
        assert_eq!(text(&s), format!("{live}\n       x\n"), "{opt}");
        assert_eq!(requested(&s), ["<BS>"], "{opt}");
    }
}

/// With several cursors a macro and `.` type through the engine, each
/// cursor with its own Insert state.
#[test]
fn several_cursors_replay_with_the_engine() {
    let mut s = editor("x\nfoo bar foo\n", 0);
    feed(&mut s, "qqi(<Esc>qj0gb@q");
    assert_eq!(text(&s), "(x\n(foo bar (foo\n");
    feed(&mut s, ".");
    assert_eq!(text(&s), "(x\n((foo bar ((foo\n");
    assert!(requested(&s).is_empty());
}

/// Type `keys` live the way the host does: it types each key, reports the
/// edit and records the key in a macro being recorded.
fn type_live(s: &mut VimSession<Editor>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let edit = s.host_mut().type_one(key);
        let _ = s.reconcile_typed_edit(edit, key);
    }
}

fn undo_nodes(s: &VimSession<Editor>) -> usize {
    s.engine().state().undo_tree().node_count()
}

/// The keys a host types after Insert `<C-o>` and its command are one undo
/// step (edit.c `edit()` restarting the Insert), apart from the command's
/// and from what was typed before.
#[test]
fn host_typed_keys_after_ctrl_o_are_one_undo_step() {
    let mut s = editor("abc\n", 1);
    feed(&mut s, "i");
    type_live(&mut s, "foo");
    feed(&mut s, "<C-o>x");
    let nodes = undo_nodes(&s);
    type_live(&mut s, "bar");
    feed(&mut s, "<Esc>");
    assert_eq!(text(&s), "afoobarc\n");
    assert_eq!(undo_nodes(&s), nodes + 1);
    for want in ["afooc\n", "afoobc\n", "abc\n"] {
        feed(&mut s, "u");
        assert_eq!(text(&s), want);
        assert_eq!(s.engine().shadow_text(), Some(want));
    }
}

/// A key the host typed itself is the user's; an edit it made for no key
/// is not.
#[test]
fn a_result_says_the_user_typed_a_live_key() {
    let mut s = editor("abc\n", 1);
    feed(&mut s, "i");
    let key = KeyEvent::char('x');
    let edit = s.host_mut().type_one(key);
    let result = s.reconcile_typed_edit(edit, key);
    assert!(result.typed && !result.replayed);
    let edit = s.host_mut().type_one(key);
    let result = s.notify_external_edit(edit);
    assert!(!result.typed && !result.replayed);
}

/// A macro the host rejects leaves the Insert it opened, at its first, a
/// middle and its last key: one warning, and what it typed is one undo
/// step.
#[test]
fn a_rejected_macro_leaves_insert() {
    for (n, typed) in [(0, ""), (1, "a"), (2, "ab")] {
        let mut s = editor("\n\n", 0);
        feed(&mut s, "qqiabc<Esc>jq");
        let nodes = undo_nodes(&s);
        s.host_mut().answer = Answer::RejectAfter(n);
        feed(&mut s, "@q");
        assert_eq!(text(&s), format!("abc\n{typed}\n"), "{n}");
        assert_eq!(s.engine().mode(), Mode::Normal, "{n}");
        assert_eq!(s.host().warnings.len(), 1, "{n}");
        assert!(!s.has_pending_keys());
        if n > 0 {
            assert_eq!(undo_nodes(&s), nodes + 1, "{n}");
            feed(&mut s, "u");
            assert_eq!(text(&s), "abc\n\n", "{n}");
        }
    }
}

/// `2@q` rejected in its second run: Normal mode, both runs one undo step.
#[test]
fn a_rejected_second_run_leaves_insert() {
    let mut s = editor("\n\n\n", 0);
    feed(&mut s, "qqiabc<Esc>jq");
    let nodes = undo_nodes(&s);
    s.host_mut().answer = Answer::RejectAfter(4);
    feed(&mut s, "2@q");
    assert_eq!(text(&s), "abc\nabc\na\n");
    assert_eq!(s.engine().mode(), Mode::Normal);
    assert_eq!(s.host().warnings.len(), 1);
    assert_eq!(undo_nodes(&s), nodes + 1);
    feed(&mut s, "u");
    assert_eq!(text(&s), "abc\n\n\n");
}

/// A macro that runs a `.` the host rejects leaves Insert once.
#[test]
fn a_rejected_dot_in_a_macro_leaves_insert() {
    let mut s = editor("\n\n\n", 0);
    feed(&mut s, "iab<Esc>qqj.q");
    assert_eq!(text(&s), "ab\nab\n\n");
    s.host_mut().answer = Answer::RejectAfter(3);
    feed(&mut s, "@q");
    assert_eq!(text(&s), "ab\nab\na\n");
    assert_eq!(s.engine().mode(), Mode::Normal);
    assert_eq!(s.host().warnings.len(), 1);
}

/// A replay that started in Insert (an Insert mapping) stays in Insert
/// when rejected, and typing goes on; a Normal mapping that opened the
/// Insert leaves it.
#[test]
fn a_rejected_mapping_ends_in_the_mode_it_started_in() {
    let mut s = editor("\n", 0);
    config(&mut s, "inoremap <F2> ab\n");
    s.host_mut().answer = Answer::RejectAfter(1);
    feed(&mut s, "i<F2>");
    assert_eq!(text(&s), "a\n");
    assert_eq!(s.engine().mode(), Mode::Insert);
    assert_eq!(s.host().warnings.len(), 1);
    feed(&mut s, "x<Esc>");
    assert_eq!(text(&s), "ax\n");
    assert_eq!(s.engine().mode(), Mode::Normal);

    let mut s = editor("\n", 0);
    config(&mut s, "nnoremap <F3> iab<Esc>\n");
    s.host_mut().answer = Answer::RejectAfter(1);
    feed(&mut s, "<F3>");
    assert_eq!(text(&s), "a\n");
    assert_eq!(s.engine().mode(), Mode::Normal);

    // Insert opened by a Normal mapping, then typed in: an Insert mapping
    // rejected after that started in Insert.
    let mut s = editor("\n", 0);
    config(&mut s, "nnoremap <F3> i\ninoremap <F2> bc\n");
    feed(&mut s, "<F3>");
    type_live(&mut s, "a");
    s.host_mut().answer = Answer::RejectAfter(1);
    feed(&mut s, "<F2>");
    assert_eq!(text(&s), "ab\n");
    assert_eq!(s.engine().mode(), Mode::Insert);
}

/// `.` and a macro both ask the host to type the `(` it answered with `()`
/// again, as Vim types the redo buffer again with its own rules.
#[test]
fn dot_and_a_macro_ask_the_host_again() {
    let mut s = editor("x\nx\n# x\n", 0);
    feed(&mut s, "qqa");
    type_live(&mut s, "(");
    feed(&mut s, "<Esc>j0q");
    assert_eq!(text(&s), "x()\nx\n# x\n");
    assert_eq!(
        s.engine().state().last_insert_strokes(),
        [InsertStroke::Key(KeyEvent::char('('))]
    );
    feed(&mut s, ".");
    assert_eq!(text(&s), "x()\nx()\n# x\n");
    assert_eq!(requested(&s), ["("]);
    // In a comment the host closes nothing, and `.` follows it.
    feed(&mut s, "j$.");
    assert_eq!(text(&s), "x()\nx()\n# x(\n");
    assert_eq!(requested(&s), ["(", "("]);
    feed(&mut s, "k0@q");
    assert_eq!(text(&s), "x()\nx()()\n# x(\n");
    assert_eq!(requested(&s), ["(", "(", "("]);
}

/// A count asks the host for each key of each round, so a quote typed
/// where the host closed one steps over it, as typing it again does.
#[test]
fn a_count_asks_the_host_for_a_closed_quote() {
    let mut s = editor("a\n", 0);
    feed(&mut s, "2A");
    type_live(&mut s, "\"x");
    feed(&mut s, "<Esc>");
    assert_eq!(text(&s), "a\"x\"x\n");
    assert_eq!(requested(&s), ["\"", "x"]);
}

/// A key typed in Select mode is put back after the selection is deleted
/// (normal.c `normal_cmd()`), and the host types it with its own rules.
#[test]
fn a_select_key_is_typed_by_the_host() {
    let mut s = editor("foo bar\nfoo bar\n", 0);
    feed(&mut s, "ve<C-g>(");
    assert_eq!(text(&s), "() bar\nfoo bar\n");
    assert_eq!(requested(&s), ["("]);
    feed(&mut s, "<Esc>j0.");
    assert_eq!(text(&s), "() bar\n() bar\n");
    assert_eq!(requested(&s), ["(", "("]);
}

/// An engine used without a session: the host applies the effects and
/// drains the keys itself.
struct Direct {
    engine: VimEngine,
    host: Editor,
}

impl Direct {
    fn new(text: &str) -> Self {
        let mut engine = VimEngine::new();
        engine.set_native_insert(true);
        engine.set_host_typing(true);
        engine.set_shadow_text(text);
        Self {
            engine,
            host: model(text, 0, HostCapabilitySet::CORE),
        }
    }

    fn key(&mut self, key: KeyEvent) -> Option<HostTypeRequest> {
        let ctx = InputContext::new(&self.host, self.host.cursor).validate_clamped();
        let response = self.engine.process(key, ctx);
        self.host.apply_effects(response.effects());
        response.host_type_request().cloned()
    }

    fn keys(&mut self, keys: &str) {
        for key in parse_keys_from_string(keys) {
            let _ = self.key(key);
        }
    }

    /// Run the pending keys until one is left for the host.
    fn drain(&mut self) -> Option<HostTypeRequest> {
        while let Some(MacroOutput::Key(key)) = self.engine.drain_next_key() {
            if let Some(request) = self.key(key) {
                return Some(request);
            }
        }
        None
    }

    fn answer(&mut self, outcome: HostTypeOutcome) -> bool {
        let response = self.engine.complete_host_typing(outcome);
        self.host.apply_effects(response.effects());
        response.consumed()
    }
}

/// `reset()` drops a request still waiting: a late answer does nothing.
#[test]
fn reset_drops_a_waiting_request() {
    let mut d = Direct::new("\n\n");
    d.keys("qqiab<Esc>jq@q");
    assert_eq!(d.drain(), Some(HostTypeRequest::Key(KeyEvent::char('a'))));
    d.engine.reset();
    assert!(!d.answer(HostTypeOutcome::Rejected));
    assert!(d.host.warnings.is_empty());
}

/// A key processed before the answer: the engine types the waiting key,
/// the replay goes on, and the key runs after it. A late answer does
/// nothing.
#[test]
fn a_key_before_the_answer_lets_the_engine_type_the_waiting_one() {
    let mut d = Direct::new("\n\nz\n");
    d.keys("qqiab<Esc>jq@q");
    assert_eq!(d.drain(), Some(HostTypeRequest::Key(KeyEvent::char('a'))));
    assert_eq!(d.key(KeyEvent::char('x')), None);
    assert!(!d.answer(HostTypeOutcome::Rejected));
    assert_eq!(d.drain(), Some(HostTypeRequest::Key(KeyEvent::char('b'))));
    let edit = d.host.type_one(KeyEvent::char('b'));
    assert!(d.answer(HostTypeOutcome::Typed(edit)));
    assert_eq!(d.drain(), None);
    assert_eq!(d.host.text, "ab\nab\n\n");
    assert_eq!(d.engine.mode(), Mode::Normal);
}

/// The same while the host is asked for a key only it can type: the replay
/// stops with a message, and the key typed since runs after it.
#[test]
fn a_key_before_the_answer_for_the_hosts_own_key_is_kept() {
    let mut d = Direct::new("ab\nz\n");
    d.keys("qqA<C-BS>c<Esc>jq@q");
    let word_back = KeyEvent::new(Key::Backspace, Modifiers::CTRL);
    assert_eq!(d.drain(), Some(HostTypeRequest::Key(word_back)));
    assert_eq!(d.key(KeyEvent::char('x')), None);
    assert_eq!(d.drain(), None);
    assert_eq!(d.host.warnings.len(), 1);
    assert_eq!(d.host.text, "abc\n\n");
    assert_eq!(d.engine.mode(), Mode::Normal);
}

/// `<C-t>` belongs to the Insert's undo step and to its `.`, as in Vim
/// (edit.c `ins_shift()`), so the host is asked for the `c` after it.
#[test]
fn ctrl_t_stays_in_the_insert() {
    let mut s = editor("x\nx\n", 0);
    let before = undo_nodes(&s);
    feed(&mut s, "i");
    type_live(&mut s, "ab");
    feed(&mut s, "<C-t>");
    type_live(&mut s, "c");
    feed(&mut s, "<Esc>");
    assert_eq!(text(&s), "    abcx\nx\n");
    assert_eq!(undo_nodes(&s), before + 1);
    feed(&mut s, "j0.");
    assert_eq!(text(&s), "    abcx\n    abcx\n");
    assert_eq!(requested(&s), ["a", "b", "c"]);
    assert_eq!(undo_nodes(&s), before + 2);
}

/// The same for `<C-d>`.
#[test]
fn ctrl_d_stays_in_the_insert() {
    let mut s = editor("\t\tx\n\t\tx\n", 2);
    let before = undo_nodes(&s);
    feed(&mut s, "i");
    type_live(&mut s, "ab");
    feed(&mut s, "<C-d>");
    type_live(&mut s, "c");
    feed(&mut s, "<Esc>");
    assert_eq!(text(&s), "    abcx\n\t\tx\n");
    assert_eq!(undo_nodes(&s), before + 1);
    feed(&mut s, "jfx.");
    assert_eq!(text(&s), "    abcx\n    abcx\n");
    assert_eq!(requested(&s), ["a", "b", "c"]);
}

/// The host acts on a caret key and reports it: an arrow moves one
/// character or drops the selection at one of its ends, as code editors
/// do.
fn caret_key(s: &mut VimSession<Editor>, name: &str) {
    let key = parse_keys_from_string(name)[0];
    let host = s.host_mut();
    let (at, text) = (host.cursor, host.text.clone());
    let (start, end) = line_bounds(&text, at);
    let on_line = |line: usize| {
        let (from, to) = line_bounds(&text, line);
        (from + (at - start)).min(to)
    };
    let selection = host.selection.take().map(|s| {
        let (a, b) = (s.anchor().get(), s.head().get());
        (a, a.min(b), a.max(b))
    });
    let ctrl = key.modifiers().contains(Modifiers::CTRL);
    let shift = key.modifiers().contains(Modifiers::SHIFT);
    let to = match (key.key(), selection) {
        (Key::Left, Some((_, from, _))) if !ctrl && !shift => from,
        (Key::Right, Some((_, _, to))) if !ctrl && !shift => to,
        (Key::Left, _) if ctrl => text[..at]
            .trim_end()
            .rfind([' ', '\t', '\n'])
            .map_or(0, |i| i + 1),
        (Key::Right, _) if ctrl => text[at..].find(' ').map_or(end, |i| at + i + 1),
        (Key::Left, _) => at.saturating_sub(1),
        (Key::Right, _) => (at + 1).min(text.len()),
        (Key::Home, _) => start,
        (Key::End, _) => end,
        (Key::Up | Key::PageUp, _) if start > 0 => on_line(start - 1),
        (Key::Down | Key::PageDown, _) if end + 1 < text.len() => on_line(end + 1),
        _ => at,
    };
    host.cursor = to;
    if shift {
        let from = selection.map_or(at, |(a, _, _)| a);
        host.selection = Some(SelectionRange::new(Offset::new(from), Offset::new(to)));
    }
    let _ = s.apply_host_cursor(Offset::new(to), HostCursorCause::Key(key));
}

/// Type `keys` as the host acts on them in Insert: a caret key through
/// [`caret_key`], any other through [`type_live`].
/// The Insert of a `:normal` ends when its keys run out (getchar.c
/// `vgetorpeek()` returns `<Esc>`), also where the host types the keys.
#[test]
fn a_normal_ends_its_insert_where_the_host_types() {
    for answer in [Answer::Type, Answer::Unsupported] {
        for (keys, want, nodes) in [
            (":norm A(x<CR>", "foo(x)\nbar", 1),
            (":norm A(x<CR>j.", "foo(x)\nbar(x)", 2),
            (":%norm A;<CR>", "foo;\nbar;", 1),
            ("ia<C-o>:norm A;<CR>b<Esc>", "afoob;\nbar", 3),
            ("qq:norm A;<CR>jq@q", "foo;\nbar;", 2),
        ] {
            let mut s = editor("foo\nbar", 0);
            s.host_mut().answer = answer;
            let before = undo_nodes(&s);
            feed_in_step(&mut s, keys);
            // Only a host that types adds its closer.
            let want = match answer {
                Answer::Type => want.to_owned(),
                _ => want.replace(')', ""),
            };
            assert_eq!(text(&s), want, "{keys}");
            assert_eq!(undo_nodes(&s) - before, nodes, "{keys}");
            assert_eq!(s.engine().mode(), Mode::Normal, "{keys}");
            feed_in_step(&mut s, "9u");
            assert_eq!(text(&s), "foo\nbar", "{keys}9u");
        }
    }
}

fn insert_live(s: &mut VimSession<Editor>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let name = key.to_vim_notation().into_owned();
        if matches!(key.key(), Key::Char(_)) {
            type_live(s, &name);
        } else {
            caret_key(s, &name);
        }
    }
}

fn register(s: &VimSession<Editor>, name: char) -> String {
    let name = RegisterName::new(name).unwrap();
    s.engine()
        .state()
        .registers()
        .get(name)
        .map_or_else(String::new, |r| r.text().to_string())
}

/// A caret key the host moved the caret for is in the register once, and a
/// replay on another line types where the live keys did, as a register
/// holds every typed key (getchar.c `gotchars()`). The host types the
/// replayed characters, or the engine does.
#[test]
fn a_macro_keeps_the_caret_keys_the_host_moved() {
    let lines = "aa bb\ncc dd\nee ff\ngg hh\n";
    for (enter, keys, live, replayed) in [
        ("A", "<Left>x", "aa bxb\ncc dd\n", "aa bxb\ncc dxd\n"),
        ("I", "<Right>x", "axa bb\ncc dd\n", "axa bb\ncxc dd\n"),
        (
            "A",
            "y<Left><Left>x",
            "aa bxby\ncc dd\n",
            "aa bxby\ncc dxdy\n",
        ),
        ("A", "<Home>x", "xaa bb\ncc dd\n", "xaa bb\nxcc dd\n"),
        ("I", "<End>x", "aa bbx\ncc dd\n", "aa bbx\ncc ddx\n"),
        ("A", "<C-Left>x", "aa xbb\ncc dd\n", "aa xbb\ncc xdd\n"),
        ("I", "<C-Right>x", "aa xbb\ncc dd\n", "aa xbb\ncc xdd\n"),
        (
            "I",
            "p<Right>q<End>r",
            "paqa bbr\ncc dd\n",
            "paqa bbr\npcqc ddr\n",
        ),
    ] {
        for answer in [Answer::Type, Answer::Unsupported] {
            let mut s = editor(lines, 0);
            feed(&mut s, &format!("qq{enter}"));
            insert_live(&mut s, keys);
            feed(&mut s, "<Esc>q");
            assert_eq!(register(&s, 'q'), format!("{enter}{keys}\x1b"));
            assert!(text(&s).starts_with(live), "{keys}: {:?}", text(&s));
            s.host_mut().answer = answer;
            feed(&mut s, "j@q");
            assert!(text(&s).starts_with(replayed), "{keys}: {:?}", text(&s));
            feed(&mut s, "u");
            assert!(text(&s).starts_with(live), "{keys} undone");
        }
    }
    // Vertical keys, and a count.
    let mut s = editor(lines, 0);
    feed(&mut s, "qqI");
    insert_live(&mut s, "x<Down>y");
    feed(&mut s, "<Esc>q");
    assert_eq!(register(&s, 'q'), "Ix<Down>y\x1b");
    assert_eq!(text(&s), "xaa bb\ncyc dd\nee ff\ngg hh\n");
    feed(&mut s, "2@q");
    assert_eq!(text(&s), "xaa bb\nxcyc dd\nxeye ff\ngyg hh\n");
    let mut s = editor(lines, 12);
    feed(&mut s, "qqA");
    insert_live(&mut s, "<Up>x");
    feed(&mut s, "<Esc>q");
    assert_eq!(register(&s, 'q'), "A<Up>x\x1b");
    feed(&mut s, "@q");
    assert_eq!(text(&s), "aa bbx\ncc ddx\nee ff\ngg hh\n");
    for key in ["<PageUp>", "<PageDown>"] {
        let mut s = editor(lines, 6);
        feed(&mut s, "qqI");
        insert_live(&mut s, key);
        feed(&mut s, "<Esc>q");
        assert_eq!(register(&s, 'q'), format!("I{key}\x1b"));
    }
}

/// A key that moved nothing can be reported too, with the caret where it
/// is: it is recorded, and moves in a replay that has room.
#[test]
fn a_macro_keeps_a_caret_key_that_moved_nothing() {
    let mut s = editor("aa\nbb\ncc\n", 0);
    feed(&mut s, "qqI");
    insert_live(&mut s, "<Up>x");
    feed(&mut s, "<Esc>q");
    assert_eq!(register(&s, 'q'), "I<Up>x\x1b");
    assert_eq!(text(&s), "xaa\nbb\ncc\n");
    feed(&mut s, "jj@q");
    assert_eq!(text(&s), "xaa\nxbb\ncc\n");
}

/// A Shift move is a selection in the host and a word or page move in Vim,
/// so the register holds no `<S-Left>`: the macro jumps to where the keys
/// left the caret before what is typed next, also when an arrow only
/// dropped the selection.
#[test]
fn a_shift_move_with_nothing_typed_over_it_is_a_jump() {
    for (enter, keys, entry, live, replayed) in [
        (
            "A",
            "<S-Left><S-Left><Left>x",
            "\x16\x16e-2:0:0:0:0:x",
            "abxcd",
            "efgxhi",
        ),
        (
            "A",
            "<S-Left><S-Left><Left><Left>x",
            "\x16\x16e-2:0:0:0:0:<Left>x",
            "axbcd",
            "efxghi",
        ),
        ("A", "<S-Left><S-Left><Right>x", "x", "abcdx", "efghix"),
        (
            "A",
            "<S-Left><S-Left><Home>x",
            "\x16\x16e-2:0:0:0:0:<Home>x",
            "xabcd",
            "xefghi",
        ),
        (
            "A",
            "<S-Left><S-Left><End>x",
            "\x16\x16e-2:0:0:0:0:<End>x",
            "abcdx",
            "efghix",
        ),
        (
            "I",
            "<S-Right><S-Right><Right>x",
            "\x16\x16e2:0:0:0:0:x",
            "abxcd",
            "efxghi",
        ),
        ("A", "<S-Left><S-Right>x", "x", "abcdx", "efghix"),
        (
            "A",
            "y<S-Left><S-Left><Left>x",
            "y\x16\x16e-2:0:0:0:0:x",
            "abcxdy",
            "efghxiy",
        ),
    ] {
        for answer in [Answer::Type, Answer::Unsupported] {
            let mut s = editor("abcd\nefghi\n", 0);
            feed(&mut s, &format!("qq{enter}"));
            insert_live(&mut s, keys);
            feed(&mut s, "<Esc>q");
            assert_eq!(register(&s, 'q'), format!("{enter}{entry}\x1b"), "{keys}");
            assert_eq!(text(&s), format!("{live}\nefghi\n"), "{keys}");
            s.host_mut().answer = answer;
            feed(&mut s, "j@q");
            assert_eq!(text(&s), format!("{live}\n{replayed}\n"), "{keys}");
            feed(&mut s, "u");
            assert_eq!(text(&s), format!("{live}\nefghi\n"), "{keys} undone");
        }
    }
    // `<Esc>` right after the move: the replay's cursor ends there too.
    let mut s = editor("abcd\nefghi\n", 0);
    feed(&mut s, "qqA");
    insert_live(&mut s, "<S-Left><S-Left>");
    feed(&mut s, "<Esc>xqj@q");
    assert_eq!(text(&s), "acd\nefhi\n");
}

/// A character with Ctrl, Alt or Meta that moved the host's caret is no
/// text: a replay of the key would delete (`<C-u>`, `<C-w>`) or insert
/// (`<C-a>`). It is a jump, as other host moves are.
#[test]
fn a_chord_that_moved_the_caret_is_a_jump() {
    for name in [
        "<C-u>", "<C-w>", "<C-a>", "<C-y>", "<C-b>", "<C-l>", "<M-x>", "<D-x>",
    ] {
        let mut s = editor("abcd\nefghi\n", 0);
        feed(&mut s, "qqA");
        type_live(&mut s, "y");
        let to = s.host().cursor - 3;
        s.host_mut().cursor = to;
        let key = parse_keys_from_string(name)[0];
        let _ = s.apply_host_cursor(Offset::new(to), HostCursorCause::Key(key));
        type_live(&mut s, "x");
        feed(&mut s, "<Esc>q");
        assert_eq!(register(&s, 'q'), "Ay\x16\x16e-3:0:0:0:0:x\x1b", "{name}");
        assert_eq!(text(&s), "abxcdy\nefghi\n", "{name}");
        feed(&mut s, "j@q");
        assert_eq!(text(&s), "abxcdy\nefgxhiy\n", "{name}");
    }
}

/// One entry for each typed key: `<C-g>U<Left>`, a step over a closer
/// reported either way, a mapping's keys and the keys of a replay.
#[test]
fn a_caret_key_is_recorded_once() {
    let mut s = editor("ab\ncd\n", 0);
    feed(&mut s, "qqA<C-g>U");
    insert_live(&mut s, "<Left>x");
    feed(&mut s, "<Esc>q");
    assert_eq!(register(&s, 'q'), "A\x07U<Left>x\x1b");

    // The host steps over its closer, reported as an edit or as a move.
    for as_edit in [true, false] {
        let mut s = editor("ab\ncd\n", 0);
        feed(&mut s, "qqA");
        type_live(&mut s, "(x");
        if as_edit {
            type_live(&mut s, ")");
        } else {
            let to = s.host().cursor + 1;
            s.host_mut().cursor = to;
            let cause = HostCursorCause::Key(KeyEvent::char(')'));
            let _ = s.apply_host_cursor(Offset::new(to), cause);
        }
        type_live(&mut s, "y");
        feed(&mut s, "<Esc>q");
        assert_eq!(register(&s, 'q'), "A(x)y\x1b", "as edit {as_edit}");
        feed(&mut s, "j@q");
        assert_eq!(text(&s), "ab(x)y\ncd(x)y\n", "as edit {as_edit}");
    }

    let mut s = editor("ab\ncd\n", 0);
    config(&mut s, "inoremap <F2> <Left>\n");
    feed(&mut s, "qqA<F2>");
    type_live(&mut s, "x");
    feed(&mut s, "<Esc>q");
    assert_eq!(register(&s, 'q'), "A<F2>x\x1b");
    feed(&mut s, "qwj@qq");
    assert_eq!(register(&s, 'w'), "j@q");
    assert_eq!(text(&s), "axb\ncxd\n");
}

/// The key that ends a `<C-x>` or `<C-\>` wait is typed by the host, once,
/// and the host types the next one itself (insexpand.c `set_ctrl_x_mode()`,
/// edit.c `edit()`).
#[test]
fn a_key_that_ends_a_wait_is_typed_by_the_host() {
    for wait in ["<C-x>", "<C-\\>"] {
        let mut s = editor("\n\n", 0);
        feed(&mut s, "qqi");
        feed(&mut s, wait);
        assert!(s.engine().key_hold().is_some(), "{wait}");
        feed(&mut s, "(");
        assert_eq!(s.engine().key_hold(), None, "{wait}");
        assert_eq!(text(&s), "()\n\n", "{wait}");
        assert_eq!(requested(&s), ["("], "{wait}");
        type_live(&mut s, "x");
        feed(&mut s, "<Esc>q");
        assert_eq!(text(&s), "(x)\n\n", "{wait}");
        let ctrl = if wait == "<C-x>" { "\x18" } else { wait };
        assert_eq!(register(&s, 'q'), format!("i{ctrl}(x\x1b"), "{wait}");
        assert_eq!(s.engine().state().last_insert_strokes().len(), 2, "{wait}");
        feed(&mut s, "j0@q");
        assert_eq!(text(&s), "(x)\n(x)\n", "{wait}");
        assert_eq!(s.engine().mode(), Mode::Normal, "{wait}");
        feed(&mut s, "u");
        assert_eq!(text(&s), "(x)\n\n", "{wait}");
        feed(&mut s, "u");
        assert_eq!(text(&s), "\n\n", "{wait}");
    }
}

/// An unknown key after `<C-g>` is used up, by the engine (edit.c
/// `ins_ctrl_g()`), and the host types the next one itself.
#[test]
fn an_unknown_key_after_ctrl_g_is_not_typed() {
    let mut s = editor("\n", 0);
    feed(&mut s, "i<C-g>");
    let result = s.process_key(KeyEvent::char('h'));
    assert!(result.consumed);
    assert_eq!(s.engine().key_hold(), None);
    type_live(&mut s, "ello");
    assert_eq!(text(&s), "ello\n");
    assert!(requested(&s).is_empty());
}

/// The key that ends the wait completes an abbreviation as any key.
#[test]
fn a_key_that_ends_a_wait_completes_an_abbreviation() {
    let mut s = editor("\n", 0);
    config(&mut s, "iabbrev teh the\n");
    feed(&mut s, "i");
    type_live(&mut s, "teh");
    feed(&mut s, "<C-x>(");
    assert_eq!(text(&s), "the()\n");
    assert_eq!(requested(&s), ["("]);
}

/// A host without typing requests: the engine types the key.
#[test]
fn a_key_that_ends_a_wait_is_typed_by_the_engine() {
    let mut s = VimSession::with_host(model(
        "\n",
        0,
        HostCapabilitySet::CORE.with(HostCapability::NativeInsert),
    ));
    s.engine_mut().set_shadow_text("\n");
    feed(&mut s, "i<C-x>h");
    assert_eq!(s.engine().key_hold(), None);
    type_live(&mut s, "e");
    assert_eq!(text(&s), "he\n");
}

/// `<C-\><C-n>` is the engine's, and ends the text the host typed as one
/// undo step (edit.c `edit()`, `goto doESCkey`).
#[test]
fn ctrl_backslash_ctrl_n_ends_the_insert_of_the_host() {
    for exit in ['n', 'g'] {
        let mut s = editor("\n", 0);
        feed(&mut s, "3i");
        type_live(&mut s, "he");
        assert_eq!(s.engine().claim_key(KeyEvent::ctrl('\\')), KeyClaim::Engine);
        feed(&mut s, "<C-\\>");
        assert_eq!(s.engine().key_hold(), Some(KeyHold::ParserArgument));
        assert_eq!(s.engine().claim_key(KeyEvent::ctrl(exit)), KeyClaim::Engine);
        assert!(s.process_key(KeyEvent::ctrl(exit)).consumed);
        assert_eq!(s.engine().key_hold(), None);
        assert_eq!((text(&s), s.engine().mode()), ("he\n", Mode::Normal));
        assert!(requested(&s).is_empty());
        feed(&mut s, "xu");
        assert_eq!(text(&s), "he\n");
        feed(&mut s, "u");
        assert_eq!(text(&s), "\n");
    }
}
