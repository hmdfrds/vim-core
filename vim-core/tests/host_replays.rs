//! Replays of what a host typed: `.` and a macro change only the lines
//! their selection or key covers, whatever the lines' lengths. The model
//! host acts on the keys as Godot's CodeEdit does, live and when a replay
//! asks.

use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};
use vim_core::document::Document;
use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, ExternalEdit, ExternalEditKind, HostCapability, HostCapabilitySet,
    HostCursorCause, HostRequest, HostSession, HostTypeOutcome, HostTypeRequest,
    RequestDisposition, VimHost, VimSession,
};
use vim_core::keymap::{Key, KeyEvent, Modifiers};
use vim_core::primitives::{Mode, Offset, Position, Range, RegisterName};
use vim_core::state::SelectionEnd;

fn bounds(text: &str, at: usize) -> (usize, usize) {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    (start, end)
}

/// The offset `col` characters into the line that starts at `start`.
fn at_col(text: &str, start: usize, col: usize) -> usize {
    let (_, end) = bounds(text, start);
    text[start..end]
        .char_indices()
        .nth(col)
        .map_or(end, |(i, _)| start + i)
}

fn before(text: &str, at: usize) -> usize {
    text[..at]
        .chars()
        .next_back()
        .map_or(at, |c| at - c.len_utf8())
}

fn after(text: &str, at: usize) -> usize {
    text[at..].chars().next().map_or(at, |c| at + c.len_utf8())
}

fn word_left(text: &str, at: usize) -> usize {
    let mut to = at;
    while to > 0 && text[..to].ends_with(char::is_whitespace) {
        to = before(text, to);
    }
    while to > 0 && !text[..to].ends_with(char::is_whitespace) {
        to = before(text, to);
    }
    to
}

fn word_right(text: &str, at: usize) -> usize {
    let mut to = at;
    while text[to..].starts_with(char::is_whitespace) {
        to = after(text, to);
    }
    while to < text.len() && !text[to..].starts_with(char::is_whitespace) {
        to = after(text, to);
    }
    to
}

struct Editor {
    text: String,
    cursor: usize,
    /// Where the selection started.
    origin: Option<usize>,
    types: bool,
    requests: Vec<HostTypeRequest>,
    warnings: Vec<String>,
}

impl Editor {
    fn line_count(&self) -> usize {
        self.text.matches('\n').count() + 1
    }

    /// Where a caret key goes.
    fn caret_target(&self, key: KeyEvent) -> Option<usize> {
        let (text, at) = (&self.text, self.cursor);
        let (start, end) = bounds(text, at);
        let ctrl = key.modifiers().contains(Modifiers::CTRL);
        let col = text[start..at].chars().count();
        Some(match key.key() {
            Key::Left if ctrl => word_left(text, at),
            Key::Right if ctrl => word_right(text, at),
            Key::Left => before(text, at),
            Key::Right => after(text, at),
            Key::Up if start > 0 => at_col(text, bounds(text, start - 1).0, col),
            Key::Up => start,
            Key::Down if end < text.len() => at_col(text, end + 1, col),
            Key::Down | Key::End => end,
            Key::Home => {
                let line = &text[start..end];
                let first = start + line.len() - line.trim_start_matches(['\t', ' ']).len();
                if at == first {
                    start
                } else {
                    first
                }
            }
            _ => return None,
        })
    }

    fn splice(&mut self, from: usize, to: usize, with: &str) {
        self.text.replace_range(from..to, with);
        self.cursor = from + with.len();
    }

    /// Edit the text as Godot does for `key`.
    fn edit(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers().contains(Modifiers::CTRL);
        let shift = key.modifiers().contains(Modifiers::SHIFT);
        let selected = self
            .origin
            .take()
            .map(|o| (o.min(self.cursor), o.max(self.cursor)))
            .filter(|(a, b)| a < b);
        let at = self.cursor;
        let (start, end) = bounds(&self.text, at);
        match key.key() {
            Key::Char('k') if ctrl => {
                let (_, last) = bounds(&self.text, selected.map_or(at, |s| s.1));
                let (first, _) = bounds(&self.text, selected.map_or(at, |s| s.0));
                if last < self.text.len() {
                    self.splice(first, last + 1, "");
                } else {
                    self.splice(first.saturating_sub(1), last, "");
                }
            }
            Key::Char('d') if ctrl => {
                let line = format!("\n{}", &self.text[start..end]);
                self.text.insert_str(end, &line);
                self.cursor = at + line.len();
            }
            Key::Enter if ctrl => {
                if shift {
                    self.text.insert(start, '\n');
                    self.cursor = start;
                } else {
                    self.text.insert(end, '\n');
                    self.cursor = end + 1;
                }
            }
            Key::Tab => match selected {
                Some((from, to)) => {
                    let (first, _) = bounds(&self.text, from);
                    let mut lines = vec![first];
                    let covered = self.text[first..to].match_indices('\n');
                    lines.extend(covered.map(|(i, _)| first + i + 1).filter(|&l| l < to));
                    for line in lines.into_iter().rev() {
                        if !shift {
                            self.text.insert(line, '\t');
                            self.cursor += usize::from(line <= self.cursor);
                        } else if self.text[line..].starts_with('\t') {
                            self.text.remove(line);
                            self.cursor -= usize::from(line < self.cursor);
                        }
                    }
                }
                None if !shift => self.splice(at, at, "\t"),
                None if self.text[start..].starts_with('\t') => {
                    self.text.remove(start);
                    self.cursor -= usize::from(start < at);
                }
                None => {}
            },
            Key::Char('(') => {
                let (from, to) = selected.unwrap_or((at, at));
                let with = format!("({})", &self.text[from..to]);
                self.splice(from, to, &with);
                self.cursor -= 1;
            }
            Key::Char(')') if selected.is_none() && self.text[at..].starts_with(')') => {
                self.cursor = at + 1;
            }
            Key::Char(c) => {
                let (from, to) = selected.unwrap_or((at, at));
                self.splice(from, to, &c.to_string());
            }
            Key::Enter => {
                let (from, to) = selected.unwrap_or((at, at));
                self.splice(from, to, "\n");
            }
            Key::Backspace | Key::Delete => {
                let back = key.key() == Key::Backspace;
                let (from, to) = selected.unwrap_or_else(|| match (back, ctrl) {
                    (true, true) if at > start => (word_left(&self.text, at).max(start), at),
                    (true, _) => (before(&self.text, at), at),
                    (false, true) if at < end => (at, word_right(&self.text, at).min(end)),
                    (false, _) => (at, after(&self.text, at)),
                });
                self.splice(from, to, "");
            }
            _ => unreachable!("no rule for {key:?}"),
        }
    }

    /// [`edit`](Self::edit), as the one edit it made: the selection
    /// replaced, or the span that changed.
    fn reported(&mut self, key: KeyEvent) -> ExternalEdit {
        let old = self.text.clone();
        let selection = self
            .origin
            .map(|o| (o.min(self.cursor), o.max(self.cursor)))
            .filter(|(a, b)| a < b);
        self.edit(key);
        let new = &self.text;
        if let Some((from, to)) = selection {
            let tail = old.len() - to;
            if new.len() >= from + tail
                && new.starts_with(&old[..from])
                && new.ends_with(&old[to..])
                && key.key() != Key::Tab
            {
                return typed(from, to, &new[from..new.len() - tail], self.cursor);
            }
        }
        // As near the caret as the change allows.
        let mut suffix = 0;
        let room = (new.len() - self.cursor).min(old.len());
        for (a, b) in old.chars().rev().zip(new.chars().rev()) {
            if a != b || suffix + a.len_utf8() > room {
                break;
            }
            suffix += a.len_utf8();
        }
        let mut prefix = 0;
        let room = old.len().min(new.len()) - suffix;
        for (a, b) in old.chars().zip(new.chars()) {
            if a != b || prefix + a.len_utf8() > room {
                break;
            }
            prefix += a.len_utf8();
        }
        typed(
            prefix,
            old.len() - suffix,
            &new[prefix..new.len() - suffix],
            self.cursor,
        )
    }
}

fn typed(from: usize, to: usize, with: &str, caret: usize) -> ExternalEdit {
    ExternalEdit::new(
        Range::new(Offset::new(from), Offset::new(to)),
        with,
        Offset::new(caret),
        ExternalEditKind::Typed,
    )
}

impl Document for Editor {
    fn text(&self) -> &str {
        &self.text
    }

    fn line_count(&self) -> usize {
        Self::line_count(self)
    }

    fn offset_to_pos(&self, offset: Offset) -> Option<Position> {
        let prefix = self.text.get(..offset.get())?;
        let start = prefix.rfind('\n').map_or(0, |p| p + 1);
        Some(Position::from_raw(
            prefix.matches('\n').count(),
            offset.get() - start,
        ))
    }

    fn pos_to_offset(&self, pos: Position) -> Option<Offset> {
        let mut start = 0;
        for _ in 0..pos.line().get() {
            start += self.text.get(start..)?.find('\n')? + 1;
        }
        let (_, end) = bounds(&self.text, start);
        Some(Offset::new((start + pos.col().get()).min(end)))
    }
}

impl VimHost for Editor {
    fn capabilities(&self) -> HostCapabilitySet {
        HostCapabilitySet::CORE
            .with(HostCapability::HostTyping)
            .with(HostCapability::StatusMessages)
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
                Effect::ShowWarning { text } => self.warnings.push(text.to_string()),
                _ => {}
            }
        }
    }

    fn handle_request(&mut self, _request: &HostRequest) -> RequestDisposition {
        RequestDisposition::Deferred
    }

    fn type_key(&mut self, request: &HostTypeRequest) -> HostTypeOutcome {
        self.requests.push(request.clone());
        if !self.types {
            return HostTypeOutcome::Unsupported;
        }
        self.origin = None;
        if let HostTypeRequest::Selected { other_end, .. } = request {
            let mut to = self.cursor;
            let (n, step): (u32, fn(&str, usize) -> usize) = match *other_end {
                SelectionEnd::Before(n) => (n, before),
                SelectionEnd::After(n) => (n, after),
            };
            for _ in 0..n {
                to = step(&self.text, to);
            }
            self.origin = Some(to);
        }
        HostTypeOutcome::Typed(self.reported(request.key()))
    }
}

type Session = VimSession<Editor>;

fn editor(text: &str) -> Session {
    let mut s = VimSession::with_host(Editor {
        text: text.to_owned(),
        cursor: 0,
        origin: None,
        types: true,
        requests: Vec::new(),
        warnings: Vec::new(),
    });
    s.engine_mut().set_shadow_text(text);
    s
}

/// Press `keys`: in Insert mode the host acts on each key the engine does
/// not claim and reports it, else the engine runs it.
fn press(s: &mut Session, keys: &str) {
    for key in parse_keys_from_string(keys) {
        press_key(s, key);
    }
}

fn press_key(s: &mut Session, key: KeyEvent) {
    let host_acts = s.engine().mode() == Mode::Insert
        && !s.engine().holds_keys()
        && !s.engine().would_handle_key(key);
    if !host_acts {
        s.host_mut().origin = None;
        let _ = s.process_key(key);
        return;
    }
    if let Some(to) = s.host().caret_target(key) {
        let host = s.host_mut();
        let shift = key.modifiers().contains(Modifiers::SHIFT);
        let selection = host.origin.filter(|&o| o != host.cursor);
        let to = match (selection, key.key()) {
            (Some(o), Key::Left) if !shift => o.min(host.cursor),
            (Some(o), Key::Right) if !shift => o.max(host.cursor),
            _ => to,
        };
        host.origin = shift.then(|| host.origin.unwrap_or(host.cursor));
        host.cursor = to;
        let _ = s.apply_host_cursor(Offset::new(to), HostCursorCause::Key(key));
        return;
    }
    let host = s.host_mut();
    let selection = host
        .origin
        .map(|o| (o.min(host.cursor), o.max(host.cursor)))
        .filter(|(a, b)| a < b);
    let old = (host.text.clone(), host.cursor);
    let edit = host.reported(key);
    if (&host.text, host.cursor) == (&old.0, old.1) {
        return;
    }
    if let Some((from, to)) = selection {
        let range = Range::new(Offset::new(from), Offset::new(to));
        let _ = s
            .engine_mut()
            .reconcile_edit_over_selection(edit, key, range);
    } else {
        let _ = s.reconcile_typed_edit(edit, key);
    }
}

fn register(s: &Session, name: char) -> String {
    s.engine()
        .state()
        .registers()
        .get(RegisterName::new(name).unwrap())
        .map_or_else(String::new, |r| r.text().to_string())
}

/// `keys` pressed on `lines`, the text after.
fn after_keys(lines: &[&str], keys: &str) -> Vec<String> {
    let mut s = editor(&lines.join("\n"));
    press(&mut s, keys);
    assert_eq!(s.engine().mode(), Mode::Normal, "{keys}");
    assert_eq!(s.engine().shadow_text(), Some(s.host().text.as_str()));
    s.host().text.split('\n').map(str::to_owned).collect()
}

fn check(rows: &[(&[&str], &str, &[&str])]) {
    for (lines, keys, want) in rows {
        assert_eq!(after_keys(lines, keys), *want, "{keys} on {lines:?}");
    }
}

/// Up and Down after text the host typed keep the column it reached
/// (edit.c `ins_down()` with `w_curswant`), in a replay as live.
#[test]
fn a_replayed_down_keeps_the_column_typed_to() {
    check(&[
        (
            &["abcd", "abcdefgh", "ab", "abcdefgh"],
            "qaAx<Down>y<Esc>q3G0@a",
            &["abcdx", "abcdeyfgh", "abx", "abcydefgh"],
        ),
        (
            &["abcdefgh", "abcd", "abcdefgh", "ab"],
            "jqaAx<Up>y<Esc>q4G0@a",
            &["abcdeyfgh", "abcdx", "abcydefgh", "abx"],
        ),
        (
            &["abcd", "abcdefghij", "ab", "abcdefghij"],
            "qaA(<Down>y<Esc>q3G0@a",
            &["abcd()", "abcdeyfghij", "ab()", "abcydefghij"],
        ),
    ]);
}

/// curswant after an edit the host reports is that of the engine typing
/// the same key.
#[test]
fn curswant_after_a_host_edit_is_that_of_typing_it() {
    for (text, cursor, keys, edit) in [
        ("ab\ncdef\n", 0, "x", typed(2, 2, "x", 3)),
        ("ab\ncdef\n", 0, "<Tab>", typed(2, 2, "  ", 4)),
        ("ab\ncdef\n", 0, "<CR>", typed(2, 2, "\n", 3)),
        ("ab\ncdef\n", 0, "<BS>", typed(1, 2, "", 1)),
        ("ab\n\ncdef\n", 3, "<BS>", typed(2, 3, "", 2)),
        ("aé四\ncdef\n", 0, "é", typed(6, 6, "é", 8)),
        ("ab\ncdef\n", 0, "()<C-g>U<Left>", typed(2, 2, "()", 3)),
        ("ab\ncdef\n", 0, "<BS><BS>xy", typed(0, 2, "xy", 2)),
    ] {
        let mut engine = HostSession::new(text);
        engine.set_cursor_offset(cursor);
        for key in parse_keys_from_string(&format!("A{keys}")) {
            let _ = engine.process_key_host(key);
        }
        for kind in [ExternalEditKind::Typed, ExternalEditKind::Completion] {
            let mut host = editor(text);
            host.host_mut().cursor = cursor;
            press(&mut host, "A");
            let edit = ExternalEdit {
                kind,
                ..edit.clone()
            };
            let (from, to) = (edit.deleted.start().get(), edit.deleted.end().get());
            let inserted = edit.inserted.to_string();
            host.host_mut().splice(from, to, &inserted);
            host.host_mut().cursor = edit.caret_after.get();
            if kind == ExternalEditKind::Typed {
                let _ = host.reconcile_typed_edit(edit, parse_keys_from_string(keys)[0]);
            } else {
                let _ = host.engine_mut().apply_external_edit(edit);
            }
            assert_eq!(host.host().text, engine.text(), "{keys}");
            assert_eq!(
                host.engine().state().sticky_column(),
                engine.engine().state().sticky_column(),
                "{keys} {kind:?}"
            );
        }
    }
}

/// A macro makes a selection again from where its cursor is, in the live
/// direction and on as many lines: a short line gives what it has, and
/// `<S-End>` and `<S-Home>` go to the edge of the line they are on.
#[test]
fn a_macro_selects_on_its_own_lines() {
    check(&[
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaI<S-End>Z<Esc>jq@a@a",
            &["Z", "Z", "Z", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaI<S-End>Z<Esc>jq2@a",
            &["Z", "Z", "Z", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaA<S-Home>Z<Esc>jq@a@a",
            &["Z", "Z", "Z", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaA<S-Home>Z<Esc>jq2@a",
            &["Z", "Z", "Z", "keep me", "last one"],
        ),
        (
            &[
                "\tabcdef",
                "\t\tab",
                "\t0123456789012",
                "keep me",
                "last one",
            ],
            "qaA<S-Home>Z<Esc>jq@a@a",
            &["\tZ", "\t\tZ", "\tZ", "keep me", "last one"],
        ),
        (
            &[
                "\tabcdef",
                "\t\tab",
                "\t0123456789012",
                "keep me",
                "last one",
            ],
            "qaA<S-Home>Z<Esc>jq2@a",
            &["\tZ", "\t\tZ", "\tZ", "keep me", "last one"],
        ),
        (
            &[
                "\tabcdef",
                "\t\tab",
                "\t0123456789012",
                "keep me",
                "last one",
            ],
            "qaA<S-Home><S-Home>Z<Esc>jq@a@a",
            &["Z", "Z", "Z", "keep me", "last one"],
        ),
        (
            &[
                "\tabcdef",
                "\t\tab",
                "\t0123456789012",
                "keep me",
                "last one",
            ],
            "qaA<S-Home><S-Home>Z<Esc>jq2@a",
            &["Z", "Z", "Z", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaA<S-Left><S-Left><S-Left>Z<Esc>jq@a@a",
            &["abcdeZ", "Z", "0123456789Z", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaA<S-Left><S-Left><S-Left>Z<Esc>jq2@a",
            &["abcdeZ", "Z", "0123456789Z", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaI<S-Right><S-Right><S-Right>Z<Esc>jq@a@a",
            &["Zdefgh", "Z", "Z3456789012", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaI<S-Right><S-Right><S-Right>Z<Esc>jq2@a",
            &["Zdefgh", "Z", "Z3456789012", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaI<S-Right><S-Right><S-Right><Tab><Esc>jq@a@a",
            &[
                "\tabcdefgh",
                "\tab",
                "\t0123456789012",
                "keep me",
                "last one",
            ],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qaI<S-Right><S-Right><S-Right><Tab><Esc>jq2@a",
            &[
                "\tabcdefgh",
                "\tab",
                "\t0123456789012",
                "keep me",
                "last one",
            ],
        ),
        (
            &[
                "abcdefgh", "ABCDEFGH", "01234567", "x", "keep me", "last one",
            ],
            "llqai<S-Down>Z<Esc>q2G0ll@a",
            &["abZCDEFGH", "01Z", "keep me", "last one"],
        ),
        (
            &[
                "abcdefgh", "ABCDEFGH", "01234567", "x", "abcdefgh", "ABCDEFGH", "keep me",
                "last one",
            ],
            "llqai<S-Down>Z<Esc>j0llq2@a",
            &["abZCDEFGH", "01Z", "abZCDEFGH", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "11111111", "ABCDEFGH", "01234567", "abcdefghij"],
            "llqai<S-Down><S-Down>Z<Esc>q2G0ll@a",
            &["abZCDEFGH", "01Zcdefghij"],
        ),
        (&["abcdefgh", "ab"], "qaI<S-End>Z<Esc>qj0@a", &["Z", "Z"]),
        (
            &["ab", "abcdefgh", "keep me", "last one"],
            "jqaA<S-Left><S-Left><S-Left>Z<Esc>qk0@a",
            &["Z", "abcdeZ", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab"],
            "qaI<S-Right><S-Right><S-Right>Z<Esc>qj0@a",
            &["Zdefgh", "Z"],
        ),
        (
            &["abc", "", "abcdef", "keep me", "last one"],
            "qaI<S-End>Z<Esc>jq@a@a",
            &["Z", "Z", "Z", "keep me", "last one"],
        ),
        (
            &["abc", "", "abcdef", "keep me", "last one"],
            "qaI<S-Right><S-Right><Tab><Esc>jq@a@a",
            &["\tabc", "\t", "\tabcdef", "keep me", "last one"],
        ),
        (
            &["abcdef", "ab", "0123456789012", "keep me", "last one"],
            "qaI<S-Right><S-Right><S-Right><Del>x<Esc>jq@a@a",
            &["xdef", "x", "x3456789012", "keep me", "last one"],
        ),
        (
            &["abcdef", "ab", "0123456789012", "keep me", "last one"],
            "qaA<S-Left><S-Left><S-Left><BS>x<Esc>jq@a@a",
            &["abcx", "x", "0123456789x", "keep me", "last one"],
        ),
        (
            &["abcdef", "ab", "0123456789012", "keep me", "last one"],
            "qaA<S-Left><S-Left><S-Left>(<Esc>jq@a@a",
            &["abc(def)", "(ab)", "0123456789(012)", "keep me", "last one"],
        ),
        (
            &["abcdef", "ab", "0123456789012", "keep me", "last one"],
            "qaI<S-Right><S-Right><S-Right><C-BS>x<Esc>jq@a@a",
            &["xdef", "x", "x3456789012", "keep me", "last one"],
        ),
        (
            &["abc def", "a", "def longerword", "keep me", "last one"],
            "qaA<C-S-Left>Z<Esc>jq@a@a",
            &["abc Z", "Z", "def longerwZ", "keep me", "last one"],
        ),
        (
            &["abc def", "a", "longerword def", "keep me", "last one"],
            "qaI<C-S-Right>Z<Esc>jq@a@a",
            &["Z def", "Z", "Zgerword def", "keep me", "last one"],
        ),
    ]);
}

/// `.` selects forward from the cursor whatever the live direction, as Vim
/// repeats a Visual operator (ops.c `do_pending_operator()` with
/// `redo_VIsual`).
#[test]
fn dot_selects_forward_on_its_own_lines() {
    check(&[
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "I<S-End>Z<Esc>j0l.j04l.",
            &["Z", "aZ", "0123Z", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "A<S-Home>Z<Esc>j0l.j04l.",
            &["Z", "aZ", "0123Z2", "keep me", "last one"],
        ),
        (
            &[
                "\tabcdef",
                "\t\tab",
                "\t0123456789012",
                "keep me",
                "last one",
            ],
            "A<S-Home>Z<Esc>j$.j05l.",
            &["\tZ", "\t\taZ", "\t0123Z012", "keep me", "last one"],
        ),
        (
            &[
                "\tabcdef",
                "\t\tab",
                "\t0123456789012",
                "keep me",
                "last one",
            ],
            "A<S-Home><S-Home>Z<Esc>j$.j08l.",
            &["Z", "\t\taZ", "\t0123456Z", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "A<S-Left><S-Left><S-Left>Z<Esc>j0l.j04l.",
            &["abcdeZ", "aZ", "0123Z789012", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "I<S-Right><S-Right><S-Right>Z<Esc>j0l.j04l.",
            &["Zdefgh", "aZ", "0123Z789012", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "keep me", "last one"],
            "I<S-Right><S-Right><S-Right>Z<Esc>j0.",
            &["Zdefgh", "Z", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "I<S-Right><S-Right><S-Right><Tab><Esc>j0l.j04l.",
            &[
                "\tabcdefgh",
                "\tab",
                "\t0123456789012",
                "keep me",
                "last one",
            ],
        ),
        (
            &[
                "abcdefgh", "ABCDEFGH", "01234567", "xyzxyz", "keep me", "last one",
            ],
            "jlli<S-Up>Z<Esc>j04l.",
            &["abZCDEFGH", "0123Zzxyz", "keep me", "last one"],
        ),
        (
            &[
                "abcdefgh", "ABCDEFGH", "01234567", "x", "keep me", "last one",
            ],
            "lli<S-Down>Z<Esc>j04l.",
            &["abZCDEFGH", "0123Z", "keep me", "last one"],
        ),
        (
            &["abcdef", "ab", "0123456789012", "keep me", "last one"],
            "I<S-Right><S-Right><S-Right><Del>x<Esc>j0l.j04l.",
            &["xdef", "ax", "0123x789012", "keep me", "last one"],
        ),
        (
            &["abcdef", "ab", "0123456789012", "keep me", "last one"],
            "A<S-Left><S-Left><S-Left><BS>x<Esc>j0l.j04l.",
            &["abcx", "ax", "0123x789012", "keep me", "last one"],
        ),
        (
            &["abcdef", "ab", "0123456789012", "keep me", "last one"],
            "A<S-Left><S-Left><S-Left>(<Esc>j0l.j04l.",
            &["abc(def)", "a(b)", "0123(456)789012", "keep me", "last one"],
        ),
        (
            &["abcdef", "ab", "0123456789012", "keep me", "last one"],
            "I<S-Right><S-Right><S-Right><C-BS>x<Esc>j0l.j04l.",
            &["xdef", "ax", "0123x789012", "keep me", "last one"],
        ),
        (
            &["abcdef", "ab", "keep me", "last one"],
            "I<S-Right><S-Right><S-Right><CR>x<Esc>j0l.",
            &["", "xdef", "a", "x", "keep me", "last one"],
        ),
        (
            &["abc def", "a", "def longerword", "keep me", "last one"],
            "A<C-S-Left>Z<Esc>j0.j04l.",
            &["abc Z", "Z", "def Zgerword", "keep me", "last one"],
        ),
    ]);
}

/// A register and `.` hold the key the host typed, as Vim's register holds
/// typed keys (getchar.c `gotchars()`), also one Insert mode does not act
/// on: the host types it again on the replay's line.
#[test]
fn a_replay_types_the_hosts_own_keys_again() {
    check(&[
        (
            &["foo barbaz", "ab", "foo longerword", "keep me", "last one"],
            "qaA<C-BS>x<Esc>qj0@aj0@a",
            &["foo x", "x", "foo x", "keep me", "last one"],
        ),
        (
            &["foo barbaz", "ab", "foo longerword", "keep me", "last one"],
            "A<C-BS>x<Esc>j0.j0.",
            &["foo x", "x", "foo x", "keep me", "last one"],
        ),
        (
            &["barbaz foo", "ab", "longerword foo", "keep me", "last one"],
            "qaI<C-Del>x<Esc>qj0@aj0@a",
            &["x foo", "x", "x foo", "keep me", "last one"],
        ),
        (
            &["barbaz foo", "ab", "longerword foo", "keep me", "last one"],
            "I<C-Del>x<Esc>j0.j0.",
            &["x foo", "x", "x foo", "keep me", "last one"],
        ),
        (
            &["ab", "cd", "e", "fgh", "keep me", "last one"],
            "qaA<Del>x<Esc>qj0@a",
            &["abxcd", "exfgh", "keep me", "last one"],
        ),
        (
            &["ab", "cd", "e", "fgh", "keep me", "last one"],
            "A<Del>x<Esc>j0.",
            &["abxcd", "exfgh", "keep me", "last one"],
        ),
        (
            &["abcd", "a", "abcdef", "keep me", "last one"],
            "qaA<BS><BS><BS>x<Esc>qj0@a",
            &["ax", "abcdef", "keep me", "last one"],
        ),
        (
            &["abcd", "a", "abcdef", "keep me", "last one"],
            "A<BS><BS><BS>x<Esc>j0.",
            &["ax", "abcdef", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qai<C-CR>x<Esc>qj0l@aj0llllll@a",
            &[
                "abcdefgh",
                "x",
                "ab",
                "x",
                "0123456789012",
                "x",
                "keep me",
                "last one",
            ],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "i<C-CR>x<Esc>j0l.j0llllll.",
            &[
                "abcdefgh",
                "x",
                "ab",
                "x",
                "0123456789012",
                "x",
                "keep me",
                "last one",
            ],
        ),
        (
            &["abcdefgh", "ab", "0123456789012", "keep me", "last one"],
            "qai<C-S-CR>x<Esc>qjj0l@ajj0llllll@a",
            &[
                "x",
                "abcdefgh",
                "x",
                "ab",
                "x",
                "0123456789012",
                "keep me",
                "last one",
            ],
        ),
        (
            &[
                "abcdefgh",
                "ab",
                "cd",
                "0123456789012",
                "keep me",
                "last one",
            ],
            "qai<C-S-k><Esc>q0@a",
            &["cd", "0123456789012", "keep me", "last one"],
        ),
        (
            &[
                "abcdefgh",
                "ab",
                "cd",
                "0123456789012",
                "keep me",
                "last one",
            ],
            "i<C-S-k><Esc>0.",
            &["cd", "0123456789012", "keep me", "last one"],
        ),
        (
            &["abcdefgh", "ab", "keep me", "last one"],
            "qai<C-S-d><Esc>qjj0@a",
            &[
                "abcdefgh", "abcdefgh", "ab", "keep me", "keep me", "last one",
            ],
        ),
        (
            &["foo()", "foo", "foobar()", "keep me", "last one"],
            "4lqai)x<Esc>qj0lll@aj$@a",
            &["foo()x", "fo)xo", "foobar()x", "keep me", "last one"],
        ),
        (
            &["foo", "", "foobar", "keep me", "last one"],
            "qaA(x<Esc>qj0@aj0@a",
            &["foo(x)", "(x)", "foobar(x)", "keep me", "last one"],
        ),
    ]);
    let mut s = editor("foo bar\nab");
    press(&mut s, "qaA<C-BS><C-S-k><C-CR>x<Esc>q");
    assert_eq!(register(&s, 'a'), "A<C-BS><C-S-k><C-CR>x\x1b");
}

/// A host that does not type the key stops the replay with a message: the
/// text stays as typed so far, the rest of the keys is dropped, and an
/// Insert the replay opened ends.
#[test]
fn a_key_only_the_host_has_stops_a_replay_it_does_not_type() {
    for (keys, replay, last) in [
        ("Ay<C-BS>x<Esc>", ".", "keepy"),
        ("qaAy<C-BS>x<Esc>q", "@a", "keepy"),
        ("qaAy<C-S-k>x<Esc>q", "2@a", "keepy"),
        ("qaI<S-Right><C-CR>x<Esc>q", "@a", "keep"),
    ] {
        let mut s = editor("foo bar\nab\nkeep");
        press(&mut s, keys);
        let live = s.host().text.clone();
        s.host_mut().types = false;
        press(&mut s, &format!("G0{replay}"));
        let want = format!("{}{last}", live.strip_suffix("keep").unwrap());
        assert_eq!(s.host().text, want, "{keys}{replay}");
        assert_eq!(s.engine().mode(), Mode::Normal, "{keys}{replay}");
        assert!(!s.engine().has_pending_keys(), "{keys}{replay}");
        assert_eq!(s.host().warnings.len(), 1, "{:?}", s.host().warnings);
        assert!(s.host().warnings[0].contains("needs the host"));
    }
}

/// A line and a column in characters.
type Cell = (usize, usize);

fn cell(text: &str, at: usize) -> Cell {
    let start = bounds(text, at).0;
    (
        text[..at].matches('\n').count(),
        text[start..at].chars().count(),
    )
}

fn offset(text: &str, (line, col): Cell) -> usize {
    let mut start = 0;
    for _ in 0..line {
        start = bounds(text, start).1 + 1;
    }
    at_col(text, start, col)
}

/// Where a live move from `from` to `to`, the last key of it `last`, goes
/// from `at` in `text`.
fn moved(live: &str, from: Cell, to: Cell, last: &str, text: &str, at: Cell) -> Cell {
    let lines: Vec<Vec<char>> = text.split('\n').map(|l| l.chars().collect()).collect();
    let indent = |l: &[char]| {
        l.iter()
            .position(|c| !matches!(c, ' ' | '\t'))
            .unwrap_or(l.len())
    };
    let line = (at.0 + to.0).saturating_sub(from.0).min(lines.len() - 1);
    let len = lines[line].len();
    let live_line: Vec<char> = live.split('\n').nth(to.0).unwrap().chars().collect();
    let col = match last {
        "<S-End>" => len,
        "<S-Home>" if to.1 == indent(&live_line) => indent(&lines[line]),
        "<S-Home>" => 0,
        _ if from.0 == to.0 => (at.1 + to.1).saturating_sub(from.1),
        _ => to.1,
    };
    let target = (line, col.min(len));
    match to.0.cmp(&from.0) {
        std::cmp::Ordering::Less => target.min(at),
        std::cmp::Ordering::Equal => target,
        std::cmp::Ordering::Greater => target.max(at),
    }
}

const LINES: &[&str] = &[
    "",
    "a",
    "ab cd",
    "\tin dent",
    "\t",
    "  two é四 x",
    "éé四四",
    "a longer line of words",
];
const SELECT: &[&str] = &[
    "<S-Left>",
    "<S-Right>",
    "<S-Up>",
    "<S-Down>",
    "<S-Home>",
    "<S-End>",
    "<C-S-Left>",
    "<C-S-Right>",
];
const TYPED: &[&str] = &[
    "Z", "é", "(", "<BS>", "<Del>", "<CR>", "<Tab>", "<S-Tab>", "<C-BS>", "<C-S-k>", "<C-CR>",
];

proptest! {
    #![proptest_config(Config {
        cases: 3000,
        max_global_rejects: 6000,
        rng_seed: RngSeed::Fixed(16),
        failure_persistence: None,
        ..Config::default()
    })]

    /// A replay of a key typed over a selection does what the host does
    /// with that key over the selection the rule names on the replay's own
    /// lines, and changes nothing else.
    #[test]
    fn a_replayed_selection_is_the_rules(
        lines in prop::collection::vec(prop::sample::select(LINES), 2..7),
        start in (0..7usize, 0..12usize),
        again in (0..7usize, 0..12usize),
        enter in prop::sample::select(&["i", "a"][..]),
        select in prop::collection::vec(prop::sample::select(SELECT), 1..5),
        key in prop::sample::select(TYPED),
        dot in any::<bool>(),
        end in prop::sample::select(&["end", ""][..]),
    ) {
        let go = |(line, col): Cell| {
            let right = if col > 0 { format!("{col}l") } else { String::new() };
            format!("{}G0{right}", line + 1)
        };
        let text = format!("{}\n{end}", lines.join("\n"));
        let mut s = editor(&text);
        press(&mut s, &format!(":set noautoindent<CR>{}qa{enter}", go(start)));
        let from = cell(&text, s.host().cursor);
        press(&mut s, &select.concat());
        let to = cell(&text, s.host().cursor);
        prop_assume!(from != to);
        press(&mut s, key);
        // A key that changed nothing live is not reported.
        prop_assume!(s.host().text != text);
        press(&mut s, "<Esc>q");
        let last = *select.last().unwrap();

        let before = s.host().text.clone();
        prop_assume!(!before.is_empty());
        press(&mut s, &go(again));
        let mut at = s.host().cursor;
        // `.` inserts at the cursor: a caret move starts the record again as
        // `1i` (edit.c `stop_arrow()`).
        if enter == "a" && !dot && at < bounds(&before, at).1 {
            at = after(&before, at);
        }
        let at = cell(&before, at);
        let (origin, caret) = if dot {
            // Forward, whatever the live direction.
            let (first, end) = (from.min(to), from.max(to));
            let last = if to == end && last == "<S-End>" { last } else { "" };
            let other = moved(&text, first, end, last, &before, at);
            if to == first { (other, at) } else { (at, other) }
        } else {
            (at, moved(&text, from, to, last, &before, at))
        };
        let mut want = editor(&before);
        let want = want.host_mut();
        want.cursor = offset(&before, caret);
        want.origin = Some(offset(&before, origin));
        let key = parse_keys_from_string(key)[0];
        let deletes = matches!(key.key(), Key::Delete)
            || key == KeyEvent::backspace()
            || key == KeyEvent::new(Key::Backspace, Modifiers::CTRL);
        if origin != caret || !deletes {
            want.edit(key);
        }

        press(&mut s, if dot { "." } else { "@a" });
        let what = format!("{select:?} {key:?} {from:?}..{to:?} at {at:?} in {before:?}");
        prop_assert_eq!(&s.host().text, &want.text, "{}", what);
        prop_assert_eq!(s.engine().mode(), Mode::Normal);
        prop_assert_eq!(s.engine().shadow_text(), Some(s.host().text.as_str()));
        prop_assert!(s.host().warnings.is_empty(), "{:?}", s.host().warnings);
    }
}

/// Where an edit's side of `n` characters and `breaks` line breaks ends on
/// the replay's lines, from `at`: as many lines, stopped at the first and
/// last one, then at most `n` characters there, those next to the lines
/// between. It never turns back.
fn side(text: &str, at: usize, (n, breaks): (usize, usize), back: bool) -> usize {
    let lines: Vec<Vec<char>> = text.split('\n').map(|l| l.chars().collect()).collect();
    let (line, col) = cell(text, at);
    if breaks == 0 {
        let col = if back {
            col.saturating_sub(n)
        } else {
            (col + n).min(lines[line].len())
        };
        return offset(text, (line, col));
    }
    if back {
        let line = line.saturating_sub(breaks);
        let col = lines[line].len().saturating_sub(n);
        offset(text, (line, col)).min(at)
    } else {
        let line = (line + breaks).min(lines.len() - 1);
        offset(text, (line, n.min(lines[line].len()))).max(at)
    }
}

proptest! {
    #![proptest_config(Config {
        cases: 3000,
        max_global_rejects: 6000,
        rng_seed: RngSeed::Fixed(17),
        failure_persistence: None,
        ..Config::default()
    })]

    /// A replay of an edit the host made around the caret takes as many
    /// line breaks as live, and on the line it reaches no more characters
    /// than live.
    #[test]
    fn a_replayed_edit_that_joins_lines_is_the_rules(
        lines in prop::collection::vec(prop::sample::select(LINES), 2..8),
        start in (0..8usize, 0..12usize),
        again in (0..8usize, 0..12usize),
        back in 0..30usize,
        forward in 0..30usize,
        with in prop::sample::select(&["", "", "Z", "é\nb", "\n"][..]),
        caret_at_end in any::<bool>(),
        dot in any::<bool>(),
        twice in any::<bool>(),
        last in prop::sample::select(&["end", ""][..]),
    ) {
        let go = |(line, col): Cell| {
            let right = if col > 0 { format!("{col}l") } else { String::new() };
            format!("{}G0{right}", line + 1)
        };
        let text = format!("{}\n{last}", lines.join("\n"));
        let mut s = editor(&text);
        press(&mut s, ":sethandler <lt>C-x> i:host<CR>:set noautoindent<CR>");
        press(&mut s, &format!("{}qai", go(start)));
        let caret = s.host().cursor;
        let (mut from, mut to) = (caret, caret);
        for _ in 0..back {
            from = before(&text, from);
        }
        for _ in 0..forward {
            to = after(&text, to);
        }
        prop_assume!(from != to && text[from..to].contains('\n'));
        let caret_after = from + if caret_at_end { with.len() } else { 0 };
        let host = s.host_mut();
        host.splice(from, to, with);
        host.cursor = caret_after;
        let key = parse_keys_from_string("<C-x>")[0];
        let _ = s.reconcile_typed_edit(typed(from, to, with, caret_after), key);
        press(&mut s, "<Esc>q");

        let size = |part: &str, back: bool| {
            let reached = if back { part.split('\n').next() } else { part.rsplit('\n').next() };
            (reached.unwrap().chars().count(), part.matches('\n').count())
        };
        let (back, forward) = (size(&text[from..caret], true), size(&text[caret..to], false));
        for _ in 0..=usize::from(twice) {
            let before = s.host().text.clone();
            prop_assume!(!before.is_empty());
            press(&mut s, &go(again));
            let at = s.host().cursor;
            let (a, b) = (side(&before, at, back, true), side(&before, at, forward, false));
            let want = format!("{}{with}{}", &before[..a], &before[b..]);
            press(&mut s, if dot { "." } else { "@a" });
            let what = format!("{:?} at {caret} {with:?} at {at} in {before:?}", &text[from..to]);
            prop_assert_eq!(&s.host().text, &want, "{}", what);
            prop_assert_eq!(s.engine().mode(), Mode::Normal);
            prop_assert_eq!(s.engine().shadow_text(), Some(s.host().text.as_str()));
            prop_assert!(s.host().warnings.is_empty(), "{:?}", s.host().warnings);
        }
    }
}

/// A line the host cut (Godot's `<C-x>` without a selection) is one line on
/// the replay's lines too, whatever its length.
#[test]
fn a_replayed_line_cut_takes_one_line() {
    for (enter, replay) in [("i", "0."), ("qai", "0@a")] {
        let mut s = editor("abcdefgh\nab\ncd\n0123456789012");
        press(&mut s, ":sethandler <lt>C-x> i:host<CR>");
        press(&mut s, enter);
        s.host_mut().splice(0, 9, "");
        let key = parse_keys_from_string("<C-x>")[0];
        let _ = s.reconcile_typed_edit(typed(0, 9, "", 0), key);
        press(&mut s, "<Esc>");
        if replay == "0@a" {
            press(&mut s, "q");
        }
        press(&mut s, replay);
        assert_eq!(s.host().text, "cd\n0123456789012", "{replay}");
    }
}

/// The empty line after the last line break is a line the cut can end on.
#[test]
fn a_replayed_line_cut_above_the_empty_last_line() {
    for (enter, replay) in [("i", "j0."), ("qai", "j0@a")] {
        let mut s = editor("aa\nbb\ncc\n");
        press(&mut s, ":sethandler <lt>C-x> i:host<CR>");
        press(&mut s, enter);
        s.host_mut().splice(0, 3, "");
        let key = parse_keys_from_string("<C-x>")[0];
        let _ = s.reconcile_typed_edit(typed(0, 3, "", 0), key);
        press(&mut s, "<Esc>");
        if enter == "qai" {
            press(&mut s, "q");
        }
        press(&mut s, replay);
        assert_eq!(s.host().text, "bb\n", "{replay}");
    }
}

/// `<Del>` at a line's end joins the next line in a macro as it does live
/// (edit.c `ins_del()`); inside a line it takes one character.
#[test]
fn a_macro_joins_lines_with_del() {
    check(&[
        (
            &["ab", "cd", "ex", "fgh"],
            "qaA<Del>x<Esc>qj0@a",
            &["abxcd", "exxfgh"],
        ),
        (
            &["abc", "ab", "cd"],
            "qai<Del>x<Esc>qj0@a",
            &["xbc", "xb", "cd"],
        ),
        (&["abc", "ab", "cd"], "A<Del>x<Esc>j0.", &["abcxab", "cdx"]),
    ]);
}

/// Every way to replay asks the host for its own keys: a mapping,
/// `:normal`, a count, a register written by hand.
#[test]
fn every_replay_asks_the_host_for_its_own_keys() {
    check(&[
        (
            &["foo bar", "one two"],
            ":nnoremap gz Ax<lt>C-BS>y<lt>Esc><CR>jgz",
            &["foo bar", "one y"],
        ),
        (
            &["foo bar", "one two", "k"],
            "qaA<C-BS>x<Esc>q:2,3normal! @a<CR>",
            &["foo x", "one x", "x"],
        ),
        (
            &["foo bar", "one two"],
            "2A z<C-BS>y<Esc>j.",
            &["foo bar y y", "one two y y"],
        ),
        (
            &["foo bar", "one two"],
            "qaA<C-BS>x<Esc>qj2@a",
            &["foo x", "one x"],
        ),
    ]);
}

/// A mapping and `:normal` go on without a key the host does not type:
/// Vim inserts the name of a key without a rule and goes on (edit.c
/// `insert_special()`). The keys of a macro or `.` in a mapping still stop.
#[test]
fn a_mapping_goes_on_without_a_key_only_the_host_has() {
    for (setup, keys, want) in [
        (":inoremap gx foo<lt>F5>bar<CR>", "Agx<Esc>", "abfoobar"),
        (":imap gx foo<lt>F5>bar<CR>", "Agx<Esc>", "abfoobar"),
        (":nnoremap gz Ax<lt>C-BS>y<lt>Esc><CR>", "gz", "abxy"),
        (
            ":inoremap gx foo<lt>F5>bar<CR>",
            ":normal Agx<CR>",
            "abfoobar",
        ),
    ] {
        let mut s = editor("ab");
        press(&mut s, setup);
        s.host_mut().types = false;
        press(&mut s, keys);
        assert_eq!(s.host().text, want, "{setup} {keys}");
        assert_eq!(s.engine().mode(), Mode::Normal, "{setup} {keys}");
    }
    let mut s = editor("foo bar\nab");
    press(&mut s, "qaAx<C-BS>y<Esc>qj:nnoremap gz @a<CR>");
    s.host_mut().types = false;
    press(&mut s, "gz");
    assert_eq!(s.host().text, "foo y\nabx");
}

/// `:sethandler <key> i:vim` gives the key to Vim, which has no rule for it
/// in Insert mode: the host is not asked, and the replay stops.
#[test]
fn a_key_given_to_vim_is_not_asked_of_the_host() {
    let mut s = editor("foo bar\nab");
    press(&mut s, "qaAz<C-BS>x<Esc>qj");
    press(&mut s, ":sethandler <lt>C-BS> i:vim<CR>");
    press(&mut s, "@a");
    assert_eq!(s.host().text, "foo x\nabz");
    assert_eq!(
        s.host().requests,
        [HostTypeRequest::Key(KeyEvent::char('z'))]
    );
    assert_eq!(s.host().warnings.len(), 1);
    assert_eq!(s.engine().mode(), Mode::Normal);
}

/// An accepted completion is made again as its edit: it replaces the
/// prefix typed before it, never text on the line before.
#[test]
fn a_replayed_completion_stays_on_its_line() {
    let mut s = editor("x prin\nab\npr\nkeep");
    press(&mut s, "qaA");
    let edit = ExternalEdit {
        kind: ExternalEditKind::Completion,
        ..typed(2, 6, "print", 7)
    };
    s.host_mut().splice(2, 6, "print");
    let _ = s
        .engine_mut()
        .apply_external_edit_with_recording(edit, "prin");
    press(&mut s, "<Esc>qj0@aj.");
    assert_eq!(s.host().text, "x print\nprint\nprint\nkeep");
}
