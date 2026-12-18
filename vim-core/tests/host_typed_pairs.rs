//! A host that closes pairs as it types: a count, `.` and a macro give
//! what typing the same keys live gives, whether the replay asks the host
//! to type (`HostTyping`) or the engine types with its auto-pairs set to
//! the host's.
//!
//! Vim types a count's rounds and a `.` from the redo buffer at the cursor
//! (edit.c `ins_esc()`, getchar.c `start_redo_ins()`): the text after the
//! cursor stays after it, so a round of `(x` typed between a pair lands
//! inside it.

use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, RngSeed};
use vim_core::document::Document;
use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, ExternalEdit, ExternalEditKind, HostCapability, HostCapabilitySet,
    HostRequest, HostTypeOutcome, HostTypeRequest, RequestDisposition, VimHost, VimSession,
};
use vim_core::keymap::{Key, KeyEvent};
use vim_core::primitives::{AutoPairs, Offset, Position, Range};
use vim_core::state::SelectionEnd;

const PAIRS: [(char, char); 5] = [('(', ')'), ('[', ']'), ('{', '}'), ('"', '"'), ('\'', '\'')];

/// The host's rules for closing a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rules {
    /// Always close an opener; step over a typed closer that is next.
    Always,
    /// The engine's auto-pair rules: close an opener only before a blank,
    /// a closer or the end of the line, a quote not next to a letter.
    Engine,
}

struct Pairing {
    text: String,
    cursor: usize,
    caps: HostCapabilitySet,
    rules: Rules,
    /// A `<BS>` was typed at the start of a line.
    joined: bool,
}

impl Pairing {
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

    fn closes(&self, open: char, close: char) -> bool {
        let at = self.cursor;
        let next = self.text.get(at..).and_then(|s| s.chars().next());
        let prev = self.text.get(..at).and_then(|s| s.chars().next_back());
        match self.rules {
            Rules::Always => true,
            Rules::Engine if open == close => {
                !prev.is_some_and(char::is_alphanumeric) && !next.is_some_and(char::is_alphanumeric)
            }
            Rules::Engine => match next {
                None => true,
                Some(c) => c.is_whitespace() || PAIRS.iter().any(|&(o, cl)| o != cl && cl == c),
            },
        }
    }

    fn type_one(&mut self, key: KeyEvent) -> ExternalEdit {
        let at = self.cursor;
        let next = self.text.get(at..).and_then(|s| s.chars().next());
        let prev = self.text.get(..at).and_then(|s| s.chars().next_back());
        match key.key() {
            Key::Char(c) => {
                if next == Some(c) && PAIRS.iter().any(|&(_, cl)| cl == c) {
                    return self.replace(at, at, "", at + c.len_utf8());
                }
                match PAIRS.iter().find(|&&(op, _)| op == c) {
                    Some(&(op, cl)) if self.closes(op, cl) => {
                        self.replace(at, at, &format!("{op}{cl}"), at + op.len_utf8())
                    }
                    _ => self.replace(at, at, &c.to_string(), at + c.len_utf8()),
                }
            }
            Key::Backspace => {
                let Some(p) = prev.filter(|&p| p != '\n') else {
                    self.joined = true;
                    return self.replace(at, at, "", at);
                };
                let pair = PAIRS.iter().any(|&(op, cl)| op == p && next == Some(cl));
                let end = if pair { at + 1 } else { at };
                self.replace(at - p.len_utf8(), end, "", at - p.len_utf8())
            }
            _ => unreachable!("the engine asks only for typing keys"),
        }
    }
}

impl Document for Pairing {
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

impl VimHost for Pairing {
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
                _ => {}
            }
        }
    }

    fn handle_request(&mut self, _request: &HostRequest) -> RequestDisposition {
        RequestDisposition::Deferred
    }

    fn type_key(&mut self, request: &HostTypeRequest) -> HostTypeOutcome {
        match *request {
            HostTypeRequest::Key(key) => HostTypeOutcome::Typed(self.type_one(key)),
            HostTypeRequest::Selected { other_end, key } => {
                let at = self.cursor;
                let (from, to) = match other_end {
                    SelectionEnd::Before(n) => (at - n as usize, at),
                    SelectionEnd::After(n) => (at, at + n as usize),
                };
                self.text.replace_range(from..to, "");
                self.cursor = from;
                let typed = self.type_one(key);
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

/// Who types a replay, and with which rules the host types live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Setup {
    /// The host types replays, closing every opener.
    HostAlways,
    /// The host types replays with the engine's rules, which the engine
    /// has too.
    HostEngineRules,
    /// The engine types replays, its auto-pairs the host's.
    EngineTypes,
}

impl Setup {
    const ALL: [Self; 3] = [Self::HostAlways, Self::HostEngineRules, Self::EngineTypes];

    fn rules(self) -> Rules {
        match self {
            Self::HostAlways => Rules::Always,
            Self::HostEngineRules | Self::EngineTypes => Rules::Engine,
        }
    }
}

fn session(setup: Setup, text: &str) -> VimSession<Pairing> {
    let caps = match setup {
        Setup::EngineTypes => HostCapabilitySet::CORE.with(HostCapability::NativeInsert),
        _ => HostCapabilitySet::CORE.with(HostCapability::HostTyping),
    };
    let mut s = VimSession::with_host(Pairing {
        text: text.to_owned(),
        cursor: 0,
        caps,
        rules: setup.rules(),
        joined: false,
    });
    if setup.rules() == Rules::Engine {
        s.engine_mut()
            .options_mut()
            .set_auto_pairs(Some(AutoPairs::default()));
    }
    s.engine_mut().set_shadow_text(text);
    s
}

fn feed(s: &mut VimSession<Pairing>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key(key);
    }
}

/// Type `keys` live as the host does: it types each key and reports the
/// edit.
fn type_live(s: &mut VimSession<Pairing>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let edit = s.host_mut().type_one(key);
        let _ = s.reconcile_typed_edit(edit, key);
    }
}

fn line(s: &VimSession<Pairing>, n: usize) -> String {
    s.host().text.split('\n').nth(n).unwrap_or("").to_owned()
}

/// `line_text` after `cmd`, then `keys` typed live `rounds` times, then
/// Esc. `None` when a `<BS>` reached the start of the line: the lines a
/// check compares differ in what is before them.
fn typed_live(setup: Setup, line_text: &str, cmd: &str, keys: &str, rounds: u32) -> Option<String> {
    let mut s = session(setup, &format!("{line_text}\n"));
    feed(&mut s, cmd);
    for _ in 0..rounds {
        type_live(&mut s, keys);
    }
    feed(&mut s, "<Esc>");
    (!s.host().joined).then(|| line(&s, 0))
}

fn counted(rounds: u32, cmd: &str) -> String {
    if rounds == 1 {
        cmd.to_owned()
    } else {
        format!("{rounds}{cmd}")
    }
}

/// `{rounds}{cmd}` with `keys` typed live, recorded in `q` on the first
/// line, then `@q` on the second and `.` on the third: each line as typing
/// the keys live `rounds` times makes it.
fn check(setup: Setup, line_text: &str, cmd: &str, keys: &str, rounds: u32) -> Result<(), String> {
    let Some(want) = typed_live(setup, line_text, cmd, keys, rounds) else {
        return Ok(());
    };
    let mut s = session(setup, &format!("{line_text}\n{line_text}\n{line_text}\n"));
    feed(&mut s, &format!("qq{}", counted(rounds, cmd)));
    type_live(&mut s, keys);
    feed(&mut s, "<Esc>j0q");
    let case = format!(
        "{setup:?} {line_text:?} {}{keys}<Esc>",
        counted(rounds, cmd)
    );
    let got = line(&s, 0);
    if got != want {
        return Err(format!("count: {case}: {got:?}, live {want:?}"));
    }
    feed(&mut s, "@q");
    let got = line(&s, 1);
    if got != want {
        return Err(format!("macro: {case}: {got:?}, live {want:?}"));
    }
    feed(&mut s, ".");
    let got = line(&s, 2);
    if got != want {
        return Err(format!("dot: {case}: {got:?}, live {want:?}"));
    }
    Ok(())
}

fn check_all(line_text: &str, cmd: &str, keys: &str) {
    for setup in Setup::ALL {
        for rounds in 1..=3 {
            if let Err(e) = check(setup, line_text, cmd, keys, rounds) {
                panic!("{e}");
            }
        }
    }
}

#[test]
fn a_count_types_its_rounds_inside_the_pair() {
    let mut s = session(Setup::HostAlways, "a\n");
    feed(&mut s, "2A");
    type_live(&mut s, "(x");
    feed(&mut s, "<Esc>");
    assert_eq!(s.host().text, "a(x(x))\n");
    check_all("a", "A", "(x");
}

#[test]
fn a_count_after_a_typed_closer() {
    let mut s = session(Setup::HostAlways, "a\n");
    feed(&mut s, "2A");
    type_live(&mut s, "(x)");
    feed(&mut s, "<Esc>");
    assert_eq!(s.host().text, "a(x)(x)\n");
    check_all("a", "A", "(x)");
    check_all("a", "A", "(x)y");
}

#[test]
fn nested_pairs() {
    check_all("a", "A", "([x");
    check_all("a", "A", "({x}");
    check_all("", "i", "[(\"x");
}

#[test]
fn text_after_the_caret() {
    check_all("ab", "i", "(x");
    check_all("ab", "a", "(x");
    check_all("a)", "i", "(x");
    check_all("a b", "a", "'x");
}

#[test]
fn a_backspace_between_a_pair() {
    check_all("a", "A", "(<BS>x");
    check_all("a", "A", "x(y<BS><BS>");
}

fn key_strategy() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "(", "[", "{", "\"", "'", ")", "]", "}", "x", " ", "<BS>",
    ])
}

fn config() -> Config {
    Config {
        cases: std::env::var("PROPTEST_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300),
        rng_seed: RngSeed::Fixed(0x9a1_25ed),
        failure_persistence: Some(Box::new(FileFailurePersistence::Off)),
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn replays_type_what_live_typing_does(
        keys in prop::collection::vec(key_strategy(), 1..6),
        line_text in prop::sample::select(vec!["", "a", "ab", "a)", "a b"]),
        cmd in prop::sample::select(vec!["A", "i", "a"]),
        setup in prop::sample::select(Setup::ALL.to_vec()),
        rounds in 1u32..=3,
    ) {
        let keys: String = keys.concat();
        if let Err(e) = check(setup, line_text, cmd, &keys, rounds) {
            prop_assert!(false, "{}", e);
        }
    }
}
