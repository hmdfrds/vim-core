//! Which keys the engine claims from a host, and when it holds every key.
//!
//! A host with its own typing and shortcuts asks before each key.
//! [`VimEngine::claim_key`] reads the tables the engine dispatches from (the
//! core keymap, the Insert grammar, the command-line keys), so a claimed key
//! is one the engine acts on and a key it leaves to the host does nothing in
//! the engine. [`VimEngine::key_hold`] names the state that makes the engine
//! take every key for now.

use super::VimEngine;
use crate::commands::insert::wrap;
use crate::grammar::{Command, GrammarResult, InputState, InsertKind, Parser};
use crate::keymap::{
    is_ctrl_backslash, is_escape_class, is_vim_insert_key, Handler, Key, KeyClaim, KeyClass,
    KeyEvent, KeyHold,
};
use crate::mode::{command_line_step, CommandLineAction, CommandLineStep};
use crate::primitives::{AbbrevMode, Mode};
use crate::state::InsertState;

impl VimEngine {
    /// Who acts on `key` in the engine's current state.
    ///
    /// `Engine` when the engine acts on the key: a command, a motion, a key a
    /// mapping starts with, any key while [`key_hold`](Self::key_hold) holds,
    /// or a key `:sethandler` gives to Vim. `Host` when the engine would
    /// ignore it, or `:sethandler` gives it to the host.
    ///
    /// In Insert mode with [`native_insert`](Self::native_insert) the host
    /// types: the engine claims only Vim's own Insert keys (`<Esc>`,
    /// `<Insert>`, and the Ctrl commands with exactly Ctrl held), and every
    /// key while Vim multi-cursor, Visual-block insert or a bracketed paste
    /// is active. A key that types text and starts a longer Insert mapping,
    /// without being one itself, is `Prefix` (`Engine` with
    /// [`engine_held_prefixes`](Self::engine_held_prefixes)). Replace and
    /// Virtual Replace claim every key they act on.
    ///
    /// Without the document, an abbreviation or `'textwidth'` break the key
    /// would cause is not seen; [`claim_key_at`](Self::claim_key_at) sees
    /// both.
    #[must_use]
    pub fn claim_key(&self, key: KeyEvent) -> KeyClaim {
        self.claim(key, None)
    }

    /// [`claim_key`](Self::claim_key) for a host that types, with the
    /// document `text` and the `cursor` the key would type at: a key the
    /// host would type goes to the engine when it completes an abbreviation
    /// or when `'textwidth'` formatting would break the line.
    #[must_use]
    pub fn claim_key_at(&self, key: KeyEvent, text: &str, cursor: usize) -> KeyClaim {
        self.claim(key, Some((text, cursor)))
    }

    /// Whether the engine would do something with this key: any claim but
    /// `Host`.
    #[must_use]
    pub fn would_handle_key(&self, key: KeyEvent) -> bool {
        self.claim_key(key) != KeyClaim::Host
    }

    /// Why the engine holds every key now, or `None` when it does not.
    ///
    /// While a hold is pending, a key the host types or acts on itself
    /// would land before the keys the engine still has to run, or would
    /// break the command waiting for it.
    #[must_use]
    pub fn key_hold(&self) -> Option<KeyHold> {
        if !self.host.deferred_files.is_empty() {
            return Some(KeyHold::FileRequest);
        }
        if self.sticky_session.is_some() {
            return Some(KeyHold::StickyPrefix);
        }
        if parser_holds(self.parser.state()) {
            return Some(KeyHold::ParserArgument);
        }
        if self.state.return_to().is_some() {
            return Some(KeyHold::OneShot);
        }
        if self.state.mode() == Mode::CommandLine && self.state.command_line().awaiting_register() {
            return Some(KeyHold::CommandLineRegister);
        }
        if self.has_pending_mapping() {
            return Some(KeyHold::PendingMapping);
        }
        if self.has_pending_keys() {
            return Some(KeyHold::Typeahead);
        }
        None
    }

    /// Whether the engine holds every key now: [`key_hold`](Self::key_hold)
    /// is set.
    #[must_use]
    pub fn holds_keys(&self) -> bool {
        self.key_hold().is_some()
    }

    /// Whether typing `key` at `cursor` in `text` would make `'textwidth'`
    /// formatting break the line, by `'formatoptions'` and the comment
    /// leader as when the engine types it.
    #[must_use]
    pub fn would_format(&self, key: KeyEvent, text: &str, cursor: usize) -> bool {
        let mode = self.state.mode();
        if !matches!(mode, Mode::Insert | Mode::Replace) {
            return false;
        }
        let Some(c) = typed_char(&key).filter(|&c| c != '\n') else {
            return false;
        };
        if self.state.insert_state().is_some_and(InsertState::pasting) {
            return false;
        }
        let policy = wrap::FormatPolicy::from_options(&self.resolved_options);
        let start = self
            .state
            .insert_state()
            .and_then(InsertState::insert_start);
        wrap::would_format(text, cursor, c, mode == Mode::Replace, &policy, start)
    }

    fn claim(&self, key: KeyEvent, doc: Option<(&str, usize)>) -> KeyClaim {
        let mode = self.state.mode();
        match self.next_key_handler(key) {
            Some(Handler::Host) => return KeyClaim::Host,
            Some(Handler::Vim) => return KeyClaim::Engine,
            None => {}
        }
        if matches!(key.key(), Key::PasteStart | Key::PasteEnd) {
            return KeyClaim::Engine;
        }
        let key = self.apply_langmap_and_normalize(key, true);
        if self.holds_keys() {
            return KeyClaim::Engine;
        }
        let mapped = self.could_start_mapping(key);
        match mode {
            Mode::Normal | Mode::Visual(_) | Mode::OperatorPending(_) => engine_if(
                mapped
                    || is_ctrl_backslash(&key)
                    || self.keymap.classify_core(key, mode) != KeyClass::Unknown,
            ),
            Mode::Select(_) => engine_if(mapped || self.select_acts(key, mode)),
            Mode::CommandLine => engine_if(mapped || command_line_acts(key)),
            Mode::Replace | Mode::VirtualReplace => engine_if(mapped || insert_acts(&key)),
            Mode::Insert if !self.native_insert => engine_if(mapped || insert_acts(&key)),
            Mode::Insert => self.host_typing_claim(key, mapped, doc),
        }
    }

    /// Insert mode where the host types.
    pub(super) fn host_typing_claim(
        &self,
        key: KeyEvent,
        mapped: bool,
        doc: Option<(&str, usize)>,
    ) -> KeyClaim {
        if is_vim_insert_key(&key) {
            return KeyClaim::Engine;
        }
        let acts = insert_acts(&key);
        if acts && self.engine_types() {
            return KeyClaim::Engine;
        }
        if typed_char(&key).is_none() {
            return engine_if(mapped);
        }
        if let Some((text, cursor)) = doc {
            if self.completes_abbreviation(&key, text, cursor)
                || self.would_format(key, text, cursor)
            {
                return KeyClaim::Engine;
            }
        }
        if !mapped {
            KeyClaim::Host
        } else if !self.engine_held_prefixes && self.waits_for_more(&[key]) {
            KeyClaim::Prefix
        } else {
            KeyClaim::Engine
        }
    }

    /// Vim multi-cursor, Visual-block insert and bracketed paste type
    /// through the engine. So does the last cursor of several, until the host
    /// has it.
    pub(super) fn engine_types(&self) -> bool {
        self.state.multi_cursor().is_active()
            || self.typeahead.own_cursor.last
            || self
                .state
                .insert_state()
                .is_some_and(|is| is.pasting() || is.block_insert().is_some())
    }

    /// Vim edit.c `echeck_abbr()`: the word before the cursor, typed since
    /// the insert started when on that line, completes an abbreviation.
    fn completes_abbreviation(&self, key: &KeyEvent, text: &str, cursor: usize) -> bool {
        let Some(c) = typed_char(key) else {
            return false;
        };
        if self.abbrev_table.is_empty() || !text.is_char_boundary(cursor) {
            return false;
        }
        let line_start = crate::commands::helpers::line_start_for_offset(text, cursor);
        let from = self
            .state
            .insert_state()
            .and_then(InsertState::entry_offset)
            .map(crate::primitives::Offset::get)
            .filter(|&e| e >= line_start && text.is_char_boundary(e))
            .unwrap_or(line_start)
            .min(cursor);
        let Some(before) = text.get(from..cursor) else {
            return false;
        };
        let words = self.options.word_char_set();
        self.abbrev_table
            .try_expand(c, before, AbbrevMode::Insert, &|ch| words.contains(ch))
            .is_some()
    }

    /// The Select mode handler's keys, then the Visual table it hands the
    /// rest to.
    fn select_acts(&self, key: KeyEvent, mode: Mode) -> bool {
        is_escape_class(&key)
            || key == KeyEvent::ctrl('g')
            || matches!(key.key(), Key::Backspace | Key::Delete)
            || is_ctrl_backslash(&key)
            || key.as_char().is_some_and(|c| c >= ' ')
            || self.keymap.classify_core(key, mode) != KeyClass::Unknown
    }
}

const fn engine_if(claimed: bool) -> KeyClaim {
    if claimed {
        KeyClaim::Engine
    } else {
        KeyClaim::Host
    }
}

/// Every state but a bare `Ready` waits for more of a command; a count or
/// register typed before a command waits too.
pub(super) const fn parser_holds(state: &InputState) -> bool {
    match state {
        InputState::Ready { count, register } => count.is_some() || register.is_some(),
        _ => true,
    }
}

/// Whether the Insert grammar, with the parser ready, acts on the key.
pub(super) fn insert_acts(key: &KeyEvent) -> bool {
    is_escape_class(key)
        || is_ctrl_backslash(key)
        || !matches!(Parser::insert_key(key), GrammarResult::Invalid)
}

/// The character Insert mode types for the key: a printable character,
/// `<CR>` or `<Tab>`, or `None` for any other key.
pub(super) fn typed_char(key: &KeyEvent) -> Option<char> {
    match Parser::insert_key(key) {
        GrammarResult::Execute(Command::Insert(InsertKind::Char { char })) => Some(char),
        _ => None,
    }
}

/// Whether a command line acts on the key.
fn command_line_acts(key: KeyEvent) -> bool {
    !matches!(
        command_line_step(key, false),
        CommandLineStep::Key(CommandLineAction::Ignore)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::engine::parse_keys_from_string;
    use crate::execution::InputContext;
    use crate::keymap::{candidate_keys, Modifiers};
    use crate::primitives::VisualType;
    use crate::test_utils::SimpleDocument;

    fn engine_after(keys: &str) -> VimEngine {
        let mut engine = VimEngine::new();
        feed(&mut engine, keys);
        engine
    }

    fn feed(engine: &mut VimEngine, keys: &str) {
        let doc = SimpleDocument::new("abc def\nghi jkl\n");
        for key in parse_keys_from_string(keys) {
            let ctx = InputContext::new(&doc, 0).validate_clamped();
            let _ = engine.process(key, ctx);
        }
    }

    fn native(keys: &str) -> VimEngine {
        let mut engine = VimEngine::new();
        engine.set_native_insert(true);
        feed(&mut engine, keys);
        engine
    }

    /// The candidate keys the engine claims, in Vim notation.
    fn claimed(engine: &VimEngine) -> Vec<String> {
        let mut keys: Vec<String> = candidate_keys()
            .into_iter()
            .filter(|&k| engine.claim_key(k) == KeyClaim::Engine)
            .map(|k| k.to_vim_notation().into_owned())
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }

    fn sorted(keys: &[&str]) -> Vec<String> {
        let mut keys: Vec<String> = keys.iter().map(|k| (*k).to_owned()).collect();
        keys.sort();
        keys
    }

    fn key(notation: &str) -> KeyEvent {
        parse_keys_from_string(notation)[0]
    }

    const ESCAPES: [&str; 10] = [
        "<Esc>",
        "<S-Esc>",
        "<C-Esc>",
        "<M-Esc>",
        "<D-Esc>",
        "<C-S-Esc>",
        "<C-M-Esc>",
        "<M-S-Esc>",
        "<C-c>",
        "<C-[>",
    ];

    // ── Normal, Visual, Operator-pending: the core keymap ───────────────

    #[test]
    fn normal_claims_its_commands() {
        let engine = VimEngine::new();
        for c in "hjklwWeEbBdcyxXpPuUiIaAoOvVrRsSnN0123456789".chars() {
            assert_eq!(engine.claim_key(KeyEvent::char(c)), KeyClaim::Engine, "{c}");
        }
        for c in "abcdefgimnopruvwxy[".chars() {
            assert_eq!(
                engine.claim_key(KeyEvent::ctrl(c)),
                KeyClaim::Engine,
                "<C-{c}>"
            );
        }
        assert_eq!(engine.claim_key(KeyEvent::ctrl('\\')), KeyClaim::Engine);
        assert_eq!(engine.claim_key(KeyEvent::escape()), KeyClaim::Engine);
    }

    #[test]
    fn normal_leaves_other_keys_to_the_host() {
        let engine = VimEngine::new();
        for c in "klqstz".chars() {
            assert_eq!(
                engine.claim_key(KeyEvent::ctrl(c)),
                KeyClaim::Host,
                "<C-{c}>"
            );
        }
        for c in 'a'..='z' {
            let shifted = KeyEvent::new(Key::Char(c), Modifiers::CTRL | Modifiers::SHIFT);
            assert_eq!(engine.claim_key(shifted), KeyClaim::Host, "<C-S-{c}>");
        }
        for k in ["<F5>", "<M-Up>", "<C-Home>"] {
            assert_eq!(engine.claim_key(key(k)), KeyClaim::Host, "{k}");
        }
    }

    #[test]
    fn normal_claims_a_key_a_mapping_starts_with() {
        let mut engine = VimEngine::new();
        assert_eq!(engine.claim_key(KeyEvent::ctrl('s')), KeyClaim::Host);
        let _ = engine.source_config_str("nnoremap <C-s> :w<CR>\n");
        assert_eq!(engine.claim_key(KeyEvent::ctrl('s')), KeyClaim::Engine);
    }

    #[test]
    fn visual_claims_its_commands() {
        let engine = engine_after("v");
        assert_eq!(engine.mode(), Mode::Visual(VisualType::Char));
        for k in ["<C-g>", "S", "o", "<Esc>", "<C-\\>", "j", "iw"] {
            assert_eq!(engine.claim_key(key(k)), KeyClaim::Engine, "{k}");
        }
        assert_eq!(engine.claim_key(key("<C-s>")), KeyClaim::Host);
    }

    #[test]
    fn operator_pending_claims_motions() {
        let mut engine = VimEngine::new();
        engine.set_mode(Mode::OperatorPending(crate::primitives::Operator::Delete));
        for k in ["w", "j", "i", "a", "<Esc>"] {
            assert_eq!(engine.claim_key(key(k)), KeyClaim::Engine, "{k}");
        }
        assert_eq!(engine.claim_key(key("<C-s>")), KeyClaim::Host);
    }

    #[test]
    fn select_claims_typing_and_the_visual_table() {
        let engine = engine_after("v<C-g>");
        assert!(matches!(engine.mode(), Mode::Select(_)));
        for k in ["a", "<BS>", "<Del>", "<Esc>", "<C-g>", "<C-\\>", "<Right>"] {
            assert_eq!(engine.claim_key(key(k)), KeyClaim::Engine, "{k}");
        }
        assert_eq!(engine.claim_key(key("<C-s>")), KeyClaim::Host);
    }

    // ── Insert, Replace ─────────────────────────────────────────────────

    /// Every key the Insert grammar acts on, with exact modifiers.
    fn insert_table() -> Vec<String> {
        let mut keys = vec![
            "<Tab>",
            "<S-Tab>",
            "<CR>",
            "<S-CR>",
            "<BS>",
            "<S-BS>",
            "<Del>",
            "<Insert>",
            "<Up>",
            "<Down>",
            "<Left>",
            "<Right>",
            "<Home>",
            "<End>",
            "<PageUp>",
            "<PageDown>",
            "<S-Left>",
            "<S-Right>",
            "<S-Up>",
            "<S-Down>",
            "<C-Left>",
            "<C-Right>",
            "<C-\\>",
            "<C-@>",
            "<C-S-@>",
            "<C-^>",
            "<C-S-^>",
            "<C-6>",
            "<C-S-6>",
        ];
        keys.extend(ESCAPES);
        let ctrl: Vec<String> = "hjkmitdwuoavreygxnp"
            .chars()
            .map(|c| format!("<C-{c}>"))
            .collect();
        let mut all = sorted(&keys);
        all.extend(ctrl);
        all.sort();
        all
    }

    #[test]
    fn insert_claims_exactly_the_grammar_keys() {
        let engine = engine_after("i");
        assert_eq!(claimed(&engine), insert_table());
        assert_eq!(engine.claim_key(KeyEvent::char('a')), KeyClaim::Engine);
        assert_eq!(
            engine.claim_key(KeyEvent::char('\u{4E16}')),
            KeyClaim::Engine
        );
    }

    #[test]
    fn replace_claims_every_key_it_acts_on() {
        for (keys, mode) in [("R", Mode::Replace), ("gR", Mode::VirtualReplace)] {
            let engine = native(keys);
            assert_eq!(engine.mode(), mode);
            assert_eq!(claimed(&engine), insert_table(), "{keys}");
            assert_eq!(
                engine.claim_key(KeyEvent::char('x')),
                KeyClaim::Engine,
                "{keys}"
            );
            assert_eq!(
                engine.claim_key(KeyEvent::enter()),
                KeyClaim::Engine,
                "{keys}"
            );
        }
    }

    #[test]
    fn host_typing_insert_claims_only_vim_keys() {
        let engine = native("i");
        let mut expected = sorted(&ESCAPES);
        expected.extend(sorted(&[
            "<Insert>", "<C-\\>", "<C-@>", "<C-S-@>", "<C-^>", "<C-S-^>", "<C-6>", "<C-S-6>",
        ]));
        expected.extend("hjkmitdwuoavreygxnp".chars().map(|c| format!("<C-{c}>")));
        expected.sort();
        assert_eq!(claimed(&engine), expected);
        for c in ['a', ' ', '\u{4E16}', '\u{00E9}'] {
            assert_eq!(engine.claim_key(KeyEvent::char(c)), KeyClaim::Host, "{c}");
        }
    }

    #[test]
    fn host_typing_insert_prefix_of_a_mapping() {
        let mut engine = native("i");
        let _ =
            engine.source_config_str("inoremap jk <Esc>\ninoremap <Tab>x y\ninoremap <BS><BS> z\n");
        assert_eq!(engine.claim_key(KeyEvent::char('j')), KeyClaim::Prefix);
        assert_eq!(engine.claim_key(KeyEvent::char('k')), KeyClaim::Host);
        assert_eq!(engine.claim_key(KeyEvent::tab()), KeyClaim::Prefix);
        assert_eq!(engine.claim_key(KeyEvent::backspace()), KeyClaim::Engine);
    }

    #[test]
    fn host_typing_insert_paste_types_through_the_engine() {
        let mut engine = native("i");
        let paste = KeyEvent::new(Key::PasteStart, Modifiers::NONE);
        assert_eq!(engine.claim_key(paste), KeyClaim::Engine);
        feed(&mut engine, "<PasteStart>");
        assert_eq!(engine.claim_key(KeyEvent::char('a')), KeyClaim::Engine);
        assert_eq!(engine.claim_key(KeyEvent::backspace()), KeyClaim::Engine);
        assert_eq!(engine.claim_key(key("<F5>")), KeyClaim::Host);
    }

    /// The Insert and Replace handlers ignore exactly the keys the table
    /// leaves to the host.
    #[test]
    fn insert_dispatch_agrees_with_the_table() {
        let doc = SimpleDocument::new("abc def\nghi jkl\n");
        for start in ["i", "R"] {
            for k in candidate_keys() {
                let mut engine = engine_after(start);
                let claim = engine.claim_key(k);
                let ctx = InputContext::new(&doc, 0).validate_clamped();
                let kind = engine.process(k, ctx).kind();
                assert_eq!(
                    claim == KeyClaim::Host,
                    kind == crate::execution::ResponseKind::Ignored,
                    "{start} {}",
                    k.to_vim_notation()
                );
            }
        }
    }

    // ── Command-line ────────────────────────────────────────────────────

    #[test]
    fn command_line_claims_its_editing_keys() {
        let engine = engine_after(":");
        assert_eq!(engine.mode(), Mode::CommandLine);
        let mut expected = sorted(&[
            "<CR>",
            "<S-CR>",
            "<C-CR>",
            "<M-CR>",
            "<D-CR>",
            "<C-S-CR>",
            "<C-M-CR>",
            "<M-S-CR>",
            "<BS>",
            "<S-BS>",
            "<C-BS>",
            "<M-BS>",
            "<D-BS>",
            "<C-S-BS>",
            "<C-M-BS>",
            "<M-S-BS>",
            "<Del>",
            "<S-Del>",
            "<C-Del>",
            "<M-Del>",
            "<D-Del>",
            "<C-S-Del>",
            "<C-M-Del>",
            "<M-S-Del>",
            "<Tab>",
            "<S-Tab>",
            "<C-Tab>",
            "<M-Tab>",
            "<D-Tab>",
            "<C-S-Tab>",
            "<C-M-Tab>",
            "<M-S-Tab>",
            "<Left>",
            "<Right>",
            "<S-Left>",
            "<S-Right>",
            "<C-Left>",
            "<C-Right>",
            "<C-S-Left>",
            "<C-S-Right>",
            "<Home>",
            "<End>",
            "<Up>",
            "<Down>",
            "<S-Home>",
            "<S-End>",
            "<S-Up>",
            "<S-Down>",
            "<C-\\>",
            "<C-c>",
            "<C-[>",
        ]);
        expected.extend(sorted(&ESCAPES[..8]));
        expected.extend("wukhrfdbe".chars().map(|c| format!("<C-{c}>")));
        expected.sort();
        expected.dedup();
        assert_eq!(claimed(&engine), expected);
        assert_eq!(engine.claim_key(KeyEvent::char('a')), KeyClaim::Engine);
    }

    // ── Pending states hold every key ───────────────────────────────────

    #[test]
    fn pending_states_claim_every_key() {
        for (keys, hold) in [
            ("d", KeyHold::ParserArgument),
            ("3", KeyHold::ParserArgument),
            ("\"", KeyHold::ParserArgument),
            ("\"a", KeyHold::ParserArgument),
            ("f", KeyHold::ParserArgument),
            ("t", KeyHold::ParserArgument),
            ("r", KeyHold::ParserArgument),
            ("m", KeyHold::ParserArgument),
            ("g", KeyHold::ParserArgument),
            ("q", KeyHold::ParserArgument),
            ("<C-\\>", KeyHold::ParserArgument),
            ("i<C-r>", KeyHold::ParserArgument),
            ("i<C-r><C-r>", KeyHold::ParserArgument),
            ("i<C-k>", KeyHold::ParserArgument),
            ("i<C-k>a", KeyHold::ParserArgument),
            ("i<C-v>", KeyHold::ParserArgument),
            ("i<C-v>1", KeyHold::ParserArgument),
            ("i<C-g>", KeyHold::ParserArgument),
            ("i<C-x>", KeyHold::ParserArgument),
            ("i<C-o>", KeyHold::OneShot),
            ("R<C-o>", KeyHold::OneShot),
            ("i<C-o>v", KeyHold::OneShot),
            (":<C-r>", KeyHold::CommandLineRegister),
        ] {
            let engine = native(keys);
            assert_eq!(engine.key_hold(), Some(hold), "{keys}");
            assert!(engine.holds_keys(), "{keys}");
            for k in candidate_keys()
                .into_iter()
                .chain([KeyEvent::char('a'), KeyEvent::enter()])
            {
                assert_eq!(
                    engine.claim_key(k),
                    KeyClaim::Engine,
                    "{keys} {}",
                    k.to_vim_notation()
                );
            }
        }
    }

    #[test]
    fn ready_states_hold_nothing() {
        for keys in [
            "", "i", "R", "v", ":", "3j", "\"ayy", "i<C-o>l", "i<C-r>a", "i<C-k>a:",
        ] {
            assert_eq!(native(keys).key_hold(), None, "{keys}");
        }
    }

    // ── :sethandler ─────────────────────────────────────────────────────

    #[test]
    fn sethandler_decides_before_the_tables() {
        let mut engine = native("i");
        let _ = engine.source_config_str("sethandler <Tab> i:vim\nsethandler <C-w> i:host\n");
        assert_eq!(engine.claim_key(KeyEvent::tab()), KeyClaim::Engine);
        assert_eq!(engine.claim_key(KeyEvent::ctrl('w')), KeyClaim::Host);
        // edit.c ins_reg(): the register name is read without mapping, so
        // without :sethandler too.
        feed(&mut engine, "<C-r>");
        assert_eq!(engine.claim_key(KeyEvent::ctrl('w')), KeyClaim::Engine);
    }

    // ── 'langremap' ─────────────────────────────────────────────────────

    #[test]
    fn claims_apply_langmap_to_a_typed_key() {
        // LANGMAP_ADJUST() translates a typed key whatever 'langremap' says.
        let mut engine = VimEngine::new();
        let cyrillic_o = KeyEvent::char('\u{043E}');
        assert_eq!(engine.claim_key(cyrillic_o), KeyClaim::Host);
        let _ = engine.source_config_str("set langmap=\u{043E}j nolangremap\n");
        assert_eq!(engine.claim_key(cyrillic_o), KeyClaim::Engine);
    }
}
