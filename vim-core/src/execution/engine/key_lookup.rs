//! Which mappings the next key is looked up in, or whether it is read
//! without mapping.
//!
//! Vim getchar.c `handle_mapping()` looks a key up in misc2.c
//! `get_real_state()`: Visual or Select while Visual is active, else
//! Operator-pending while an operator waits for its motion. A command that
//! reads another key reads it with `no_mapping` (normal.c
//! `normal_cmd_get_more_chars()`, `normal_cmd()` for `<C-w>`, edit.c
//! `ins_reg()`, `ins_ctrl_g()`, `get_literal()`, `ins_digraph()`, ex_getln.c
//! `cmdline_paste()` and `cmdline_handle_ctrl_bsl()`).

use super::VimEngine;
use crate::grammar::InputState;
use crate::keymap::{Handler, Key, KeyEvent, MappingMode, Modifiers};
use crate::primitives::Mode;

impl VimEngine {
    /// The mode whose mappings `key` is looked up in now, or `None` when the
    /// engine reads it without mapping. Mapping lookup, `:sethandler` and
    /// key claims all read this, so a claim and the processing of the same
    /// key agree.
    pub(super) fn next_key_lookup(&self, key: KeyEvent) -> Option<Mode> {
        let mode = self.state.mode();
        let cmdline_register =
            mode == Mode::CommandLine && self.state.command_line().awaiting_register();
        lookup_mode(mode, self.parser.state(), cmdline_register, key)
    }

    /// [`next_key_lookup`](Self::next_key_lookup) as a mapping table.
    pub(super) fn next_key_mapping_mode(&self, key: KeyEvent) -> Option<MappingMode> {
        self.next_key_lookup(key).and_then(MappingMode::lookup_for)
    }

    /// The `:sethandler` handler [`process`](Self::process) applies to a
    /// typed `key` now, or `None` when it applies none: no handler is set
    /// for the mode the key is looked up in, or the key is read without
    /// mapping (the argument of `f`, `g`, `"`, `<C-r>` and the like).
    ///
    /// The mode is the one Vim reads mappings in: Operator-pending after an
    /// operator, Visual or Select by the selection, where an `x:` or `s:`
    /// handler comes before a `v:` one. A host that routes keys before it
    /// calls `process` asks this instead of reading
    /// [`handler_map`](Self::handler_map) by the mode. `Some(Handler::Host)`
    /// means `process` ignores the key; keys a mapping, a macro or
    /// `:normal` replays always run in the engine.
    #[must_use]
    pub fn handler_for_key(&self, key: KeyEvent) -> Option<Handler> {
        self.next_key_handler(key)
    }

    /// The `:sethandler` handler set for `key` in the table it is looked up
    /// in, an `x:` or `s:` one before a `v:` one.
    pub(super) fn next_key_handler(&self, key: KeyEvent) -> Option<Handler> {
        let mm = self.next_key_mapping_mode(key)?;
        self.handler_map.explicit(key, mm).or_else(|| {
            mm.shared_visual()
                .and_then(|v| self.handler_map.explicit(key, v))
        })
    }
}

/// Where a key typed in `mode` with the parser in `parser` is looked up:
/// `Some(mode)` for that mode's mappings, `None` for no mapping.
/// `cmdline_register` is a command line waiting for the register of `<C-r>`.
pub(super) fn lookup_mode(
    mode: Mode,
    parser: &InputState,
    cmdline_register: bool,
    key: KeyEvent,
) -> Option<Mode> {
    // getchar.c `handle_mapping()`: `no_zero_mapping` while a count is typed
    // (normal.c `normal_cmd()`), in every mode that takes a count.
    if key == KeyEvent::char('0') && parser.is_accumulating_count() {
        return None;
    }
    match mode {
        Mode::Normal | Mode::OperatorPending(_) => normal_lookup(mode, parser),
        Mode::Visual(_) | Mode::Select(_) => match parser {
            // Visual is active: an operator runs at once, never waits.
            InputState::Ready { .. } | InputState::Operator { .. } => Some(mode),
            _ => None,
        },
        Mode::Insert | Mode::Replace | Mode::VirtualReplace => match parser {
            InputState::AwaitingInsertRegister
            | InputState::AwaitingInsertRegisterLiterally { .. }
            | InputState::AwaitingInsertCtrlG
            | InputState::AwaitingInsertDigraph1
            | InputState::AwaitingInsertDigraph2 { .. }
            | InputState::InsertLiteral(_)
            | InputState::AwaitingCtrlBackslashN => None,
            // edit.c `ins_reg()`: `<C-r>=` reads the expression on a command line.
            InputState::AwaitingInsertExpression { .. } => Some(Mode::CommandLine),
            // getchar.c `handle_mapping()`: `at_ins_compl_key()`.
            InputState::AwaitingInsertCtrlX if is_ctrl_x_key(key) => None,
            _ => Some(mode),
        },
        Mode::CommandLine => {
            if cmdline_register || matches!(parser, InputState::AwaitingCtrlBackslashN) {
                None
            } else {
                Some(mode)
            }
        }
    }
}

const fn normal_lookup(mode: Mode, parser: &InputState) -> Option<Mode> {
    match parser {
        InputState::Ready { .. } => Some(match mode {
            Mode::OperatorPending(_) => mode,
            _ => Mode::Normal,
        }),
        InputState::Operator { operator, .. } => Some(Mode::OperatorPending(*operator)),
        _ => None,
    }
}

/// insexpand.c `vim_is_ctrl_x_key()` for `CTRL_X_NOT_DEFINED_YET`, with the
/// `<C-r>` it always takes.
fn is_ctrl_x_key(key: KeyEvent) -> bool {
    if key.key() == Key::Tab && key.modifiers.is_empty() {
        return true;
    }
    if key.as_char() == Some('s') {
        return true;
    }
    key.modifiers == Modifiers::CTRL
        && matches!(
            key.key(),
            Key::Char(
                'x' | 'y'
                    | 'e'
                    | 'l'
                    | 'f'
                    | ']'
                    | 'i'
                    | 'd'
                    | 'p'
                    | 'n'
                    | 't'
                    | 'v'
                    | 'q'
                    | 'u'
                    | 'o'
                    | 's'
                    | 'k'
                    | 'z'
                    | 'r'
            )
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grammar::input_state::RegisterPhase;
    use crate::grammar::types::{SeekDirection, TextObjectScope};
    use crate::grammar::{CharCommand, InsertLiteralState, MacroAwaitKind, MarkType};
    use crate::primitives::{Operator, VisualType};

    const N: Mode = Mode::Normal;
    const OP: Mode = Mode::OperatorPending(Operator::Delete);
    const V: Mode = Mode::Visual(VisualType::Char);

    fn every_state() -> Vec<(&'static str, InputState)> {
        use InputState as S;
        vec![
            (
                "Ready",
                S::Ready {
                    count: None,
                    register: None,
                },
            ),
            (
                "Ready count",
                S::Ready {
                    count: Some(2),
                    register: None,
                },
            ),
            (
                "AwaitingRegister",
                S::AwaitingRegister {
                    count: None,
                    phase: RegisterPhase::BeforeOperator,
                },
            ),
            (
                "Operator",
                S::Operator {
                    count: None,
                    register: None,
                    operator: Operator::Delete,
                    count2: None,
                    force_type: None,
                },
            ),
            (
                "Operator count2",
                S::Operator {
                    count: None,
                    register: None,
                    operator: Operator::Delete,
                    count2: Some(2),
                    force_type: None,
                },
            ),
            (
                "AwaitingChar",
                S::AwaitingChar {
                    count: None,
                    register: None,
                    operator: None,
                    char_command: CharCommand::FindForward,
                },
            ),
            (
                "AwaitingTextObject",
                S::AwaitingTextObject {
                    count: None,
                    register: None,
                    operator: Operator::Delete,
                    scope: TextObjectScope::Inner,
                    force_type: None,
                },
            ),
            (
                "AwaitingTextObjectWithModifier",
                S::AwaitingTextObjectWithModifier {
                    count: None,
                    register: None,
                    operator: Operator::Delete,
                    scope: TextObjectScope::Inner,
                    seek: SeekDirection::Next,
                },
            ),
            (
                "AwaitingVisualTextObjectWithModifier",
                S::AwaitingVisualTextObjectWithModifier {
                    count: None,
                    scope: TextObjectScope::Inner,
                    register: None,
                    seek: SeekDirection::Next,
                },
            ),
            (
                "AwaitingPrefix g",
                S::AwaitingPrefix {
                    count: None,
                    register: None,
                    prefix: 'g',
                    operator: None,
                    force_type: None,
                },
            ),
            (
                "AwaitingPrefix z",
                S::AwaitingPrefix {
                    count: None,
                    register: None,
                    prefix: 'z',
                    operator: None,
                    force_type: None,
                },
            ),
            (
                "AwaitingPrefix [",
                S::AwaitingPrefix {
                    count: None,
                    register: None,
                    prefix: '[',
                    operator: Some(Operator::Delete),
                    force_type: None,
                },
            ),
            (
                "AwaitingMark",
                S::AwaitingMark {
                    count: None,
                    mark_type: MarkType::Set,
                    operator: None,
                    register: None,
                },
            ),
            ("AwaitingInsertRegister", S::AwaitingInsertRegister),
            (
                "AwaitingInsertRegisterLiterally",
                S::AwaitingInsertRegisterLiterally { prefix: 'R' },
            ),
            (
                "AwaitingInsertExpression",
                S::AwaitingInsertExpression {
                    collected: crate::VimString::default(),
                },
            ),
            ("AwaitingInsertCtrlG", S::AwaitingInsertCtrlG),
            ("AwaitingInsertDigraph1", S::AwaitingInsertDigraph1),
            (
                "AwaitingInsertDigraph2",
                S::AwaitingInsertDigraph2 { c1: 'a' },
            ),
            ("AwaitingInsertCtrlX", S::AwaitingInsertCtrlX),
            (
                "InsertLiteral",
                S::InsertLiteral(InsertLiteralState::AwaitingFirst),
            ),
            (
                "AwaitingMacroRegister",
                S::AwaitingMacroRegister {
                    count: None,
                    kind: MacroAwaitKind::Record,
                },
            ),
            (
                "AwaitingVisualTextObject",
                S::AwaitingVisualTextObject {
                    count: None,
                    scope: TextObjectScope::Inner,
                    register: None,
                },
            ),
            (
                "AwaitingWindowCommand",
                S::AwaitingWindowCommand {
                    count: None,
                    register: None,
                },
            ),
            (
                "AwaitingSneakChar1",
                S::AwaitingSneakChar1 {
                    count: None,
                    register: None,
                    operator: None,
                    forward: true,
                },
            ),
            (
                "AwaitingSneakChar2",
                S::AwaitingSneakChar2 {
                    count: None,
                    register: None,
                    operator: None,
                    forward: true,
                    c1: 'a',
                },
            ),
            (
                "AwaitingVisualZPrefix",
                S::AwaitingVisualZPrefix { register: None },
            ),
            (
                "AwaitingSurroundChar",
                S::AwaitingSurroundChar {
                    count: None,
                    motion: None,
                    textobject: None,
                },
            ),
            ("AwaitingSurroundDeleteChar", S::AwaitingSurroundDeleteChar),
            ("AwaitingSurroundOldChar", S::AwaitingSurroundOldChar),
            (
                "AwaitingSurroundNewChar",
                S::AwaitingSurroundNewChar { old_char: 'a' },
            ),
            (
                "AwaitingComposingChars",
                S::AwaitingComposingChars {
                    grapheme: crate::VimString::default(),
                    count: None,
                    register: None,
                    operator: None,
                    char_command: CharCommand::FindForward,
                },
            ),
            ("AwaitingCtrlBackslashN", S::AwaitingCtrlBackslashN),
        ]
    }

    /// Every parser state in every mode against the table Vim reads.
    #[test]
    fn lookup_table_over_every_parser_state() {
        let x = KeyEvent::char('x');
        let insert_unmapped = [
            "AwaitingInsertRegister",
            "AwaitingInsertRegisterLiterally",
            "AwaitingInsertCtrlG",
            "AwaitingInsertDigraph1",
            "AwaitingInsertDigraph2",
            "InsertLiteral",
            "AwaitingCtrlBackslashN",
        ];
        let states = every_state();
        let names: Vec<&str> = states.iter().map(|s| s.0).collect();
        for (name, state) in &states {
            let normal = match *name {
                "Ready" | "Ready count" => Some(N),
                "Operator" | "Operator count2" => Some(OP),
                _ => None,
            };
            assert_eq!(lookup_mode(N, state, false, x), normal, "Normal, {name}");
            let op = if normal.is_some() { Some(OP) } else { None };
            assert_eq!(
                lookup_mode(OP, state, false, x),
                op,
                "OperatorPending, {name}"
            );

            let visual = matches!(
                *name,
                "Ready" | "Ready count" | "Operator" | "Operator count2"
            );
            for (m, table) in [
                (V, MappingMode::VisualOnly),
                (Mode::Visual(VisualType::Line), MappingMode::VisualOnly),
                (Mode::Visual(VisualType::Block), MappingMode::VisualOnly),
                (Mode::Select(VisualType::Char), MappingMode::SelectOnly),
                (Mode::Select(VisualType::Line), MappingMode::SelectOnly),
            ] {
                let want = if visual { Some(m) } else { None };
                assert_eq!(lookup_mode(m, state, false, x), want, "{m:?}, {name}");
                // map.c: `:xmap` is Visual, `:smap` Select; each table is
                // read together with the `:vmap` one.
                let got = lookup_mode(m, state, false, x).and_then(MappingMode::lookup_for);
                assert_eq!(got, want.map(|_| table), "{m:?}, {name}");
                assert_eq!(table.shared_visual(), Some(MappingMode::Visual));
            }

            for m in [Mode::Insert, Mode::Replace, Mode::VirtualReplace] {
                let want = if insert_unmapped.contains(name) {
                    None
                } else if *name == "AwaitingInsertExpression" {
                    Some(Mode::CommandLine)
                } else {
                    Some(m)
                };
                assert_eq!(lookup_mode(m, state, false, x), want, "{m:?}, {name}");
            }

            let cmdline = if *name == "AwaitingCtrlBackslashN" {
                None
            } else {
                Some(Mode::CommandLine)
            };
            assert_eq!(
                lookup_mode(Mode::CommandLine, state, false, x),
                cmdline,
                "Cmdline, {name}"
            );
            assert_eq!(
                lookup_mode(Mode::CommandLine, state, true, x),
                None,
                "Cmdline <C-r>, {name}"
            );
        }
        assert_eq!(
            names.len(),
            state_variant_count(),
            "a parser state is missing from the table"
        );
    }

    /// The `InputState` variants, counted from the source.
    fn state_variant_count() -> usize {
        let src = include_str!("../../grammar/input_state.rs");
        let body = src
            .split("pub enum InputState {")
            .nth(1)
            .and_then(|s| s.split("\n}\n").next())
            .unwrap_or("");
        let variants = body
            .lines()
            .filter(|l| {
                let t = l.strip_prefix("    ").unwrap_or("");
                t.chars().next().is_some_and(char::is_uppercase)
            })
            .count();
        // The table has extra rows for counts and prefixes.
        variants + 4
    }

    #[test]
    fn zero_in_a_count_is_not_mapped() {
        let zero = KeyEvent::char('0');
        let ready = InputState::Ready {
            count: None,
            register: None,
        };
        let counted = InputState::Ready {
            count: Some(1),
            register: None,
        };
        assert_eq!(lookup_mode(N, &ready, false, zero), Some(N));
        assert_eq!(lookup_mode(N, &counted, false, zero), None);
        let op = |count2| InputState::Operator {
            count: Some(2),
            register: None,
            operator: Operator::Delete,
            count2,
            force_type: None,
        };
        assert_eq!(lookup_mode(N, &op(None), false, zero), Some(OP));
        assert_eq!(lookup_mode(N, &op(Some(1)), false, zero), None);
        for m in [
            V,
            Mode::Visual(VisualType::Line),
            Mode::Visual(VisualType::Block),
            Mode::Select(VisualType::Char),
        ] {
            assert_eq!(lookup_mode(m, &ready, false, zero), Some(m), "{m:?}");
            assert_eq!(lookup_mode(m, &counted, false, zero), None, "{m:?}");
            let one = KeyEvent::char('1');
            assert_eq!(lookup_mode(m, &counted, false, one), Some(m), "{m:?}");
        }
    }

    #[test]
    fn ctrl_x_reads_its_own_keys_without_mapping() {
        let s = InputState::AwaitingInsertCtrlX;
        for k in [
            KeyEvent::ctrl('n'),
            KeyEvent::ctrl('l'),
            KeyEvent::ctrl('r'),
            KeyEvent::char('s'),
        ] {
            assert_eq!(lookup_mode(Mode::Insert, &s, false, k), None, "{k:?}");
        }
        for k in [KeyEvent::char('a'), KeyEvent::ctrl('a'), KeyEvent::escape()] {
            assert_eq!(
                lookup_mode(Mode::Insert, &s, false, k),
                Some(Mode::Insert),
                "{k:?}"
            );
        }
    }
}
