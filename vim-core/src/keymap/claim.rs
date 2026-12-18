//! Which keys vim-core claims from a host, and why it holds keys.
//!
//! A host that has its own meaning for keys (typing, shortcuts) routes each
//! key once. [`KeyClaim`] says whether vim-core acts on a key in its current
//! state; [`KeyHold`] says why the engine takes every key for now.
//!
//! The Insert keys are matched with exact modifiers: `<C-p>` is claimed,
//! Ctrl+Shift+P and Ctrl+Alt+P are not. Shift on a symbol that needs it
//! (`<C-@>`, `<C-^>`) is allowed, since keyboards type those with Shift.

use super::{Key, KeyEvent, Modifiers};

/// Who acts on a key in the engine's current state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyClaim {
    /// vim-core acts on the key: the host passes it to the engine.
    Engine,
    /// vim-core does nothing with the key here: the host keeps it.
    Host,
    /// Insert mode with a host that types: the key types text and starts a
    /// longer Insert mapping. The host types it at once and notes it with
    /// [`VimEngine::note_host_prefix`](crate::execution::VimEngine::note_host_prefix);
    /// the next key asks
    /// [`VimEngine::resolve_host_prefix`](crate::execution::VimEngine::resolve_host_prefix)
    /// where it goes.
    Prefix,
}

/// Why the engine holds keys: while one is pending, every key goes to the
/// engine, and a key the host typed itself would land in the wrong place.
///
/// Every variant is listed, with a way to reach it, by the ratchet test in
/// `vim-core/tests/key_claims.rs`: a new state that holds keys joins this
/// enum and that list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KeyHold {
    /// The parser waits for more of a command: an operator's motion, the
    /// argument of `f`, `r`, `m`, `"`, `q` or `@`, a `g` or `z` prefix, or
    /// in Insert the argument of `<C-r>`, `<C-k>`, `<C-v>`, `<C-g>` or `<C-x>`.
    ParserArgument,
    /// `<C-o>` from Insert, Replace or Select: the one command it waits for,
    /// or the Visual mode that command started.
    OneShot,
    /// A command line waits for the register name after `<C-r>`.
    CommandLineRegister,
    /// A mapping's left-hand side is partly typed and waits for its next key
    /// or the timeout.
    PendingMapping,
    /// Keys wait in typeahead to run: a mapping's right-hand side, a macro,
    /// keys fed by the host, the Insert record that `.`, a count, `<C-a>` or
    /// `<C-r>.` types again, or the removal of a host-typed mapping prefix.
    Typeahead,
    /// A sticky `<C-w>` or `z` session takes the next key as its command.
    StickyPrefix,
    /// The host deferred a file request (a write, a read, a close or a
    /// buffer switch, see
    /// [`HostRequestKind::is_file_request`](crate::execution::HostRequestKind::is_file_request)):
    /// keys wait, typed ones and the rest of a mapping or macro, until the
    /// host answers it with `complete_request` or `cancel_request`, as Vim
    /// runs them only after the write.
    FileRequest,
}

/// The Escape-class keys: `<Esc>` with any modifiers, `<C-c>` and `<C-[>`,
/// as the keymap classifies them.
#[must_use]
pub(crate) fn is_escape_class(key: &KeyEvent) -> bool {
    key.key == Key::Escape || *key == KeyEvent::ctrl('c') || *key == KeyEvent::ctrl('[')
}

/// `<C-\>`, which starts `<C-\><C-n>` in every mode.
#[must_use]
pub(crate) fn is_ctrl_backslash(key: &KeyEvent) -> bool {
    *key == KeyEvent::ctrl('\\')
}

/// The keys of Vim's own Insert mode that a host which types text still
/// gives to vim-core: `<Esc>`, `<C-c>`, `<C-[>`, `<Insert>` and the Ctrl
/// commands, `<C-@>` among them (insert.txt `i_CTRL-@`). Ctrl+Space is
/// `<C-@>` only when the host sends it so: vim-core takes `Char(' ')` with
/// Ctrl as a key of its own, which the host keeps. `<C-h>`, `<C-i>`, `<C-j>`
/// and `<C-m>` are among them too: the engine types those.
#[must_use]
pub(crate) fn is_vim_insert_key(key: &KeyEvent) -> bool {
    if is_escape_class(key) || is_ctrl_backslash(key) {
        return true;
    }
    if key.key == Key::Insert && key.modifiers.is_empty() {
        return true;
    }
    matches!(
        key.exact_ctrl_char(),
        Some(
            'h' | 'j'
                | 'k'
                | 'm'
                | 'i'
                | 't'
                | 'd'
                | 'w'
                | 'u'
                | 'o'
                | 'a'
                | 'v'
                | 'r'
                | 'e'
                | 'y'
                | 'g'
                | 'x'
                | 'n'
                | 'p'
                | '^'
                | '6'
                | '@'
        )
    )
}

/// Keys to ask about when listing what a mode claims: the named keys and
/// Ctrl keys with the modifier sets hosts send. Printable characters are
/// left out.
#[must_use]
pub(crate) fn candidate_keys() -> Vec<KeyEvent> {
    const NAMED: [Key; 14] = [
        Key::Enter,
        Key::Escape,
        Key::Tab,
        Key::Backspace,
        Key::Delete,
        Key::Up,
        Key::Down,
        Key::Left,
        Key::Right,
        Key::Home,
        Key::End,
        Key::PageUp,
        Key::PageDown,
        Key::Insert,
    ];
    let mods = [
        Modifiers::NONE,
        Modifiers::SHIFT,
        Modifiers::CTRL,
        Modifiers::ALT,
        Modifiers::META,
        Modifiers::CTRL.union(Modifiers::SHIFT),
        Modifiers::CTRL.union(Modifiers::ALT),
        Modifiers::ALT.union(Modifiers::SHIFT),
    ];
    let mut keys = Vec::new();
    for key in NAMED.into_iter().chain((1..=12).map(Key::F)) {
        for m in mods {
            keys.push(KeyEvent::new(key, m));
        }
    }
    for c in ('a'..='z').chain(['@', '[', '\\', ']', '^', '_', '6', '?', ' ']) {
        for m in [
            Modifiers::CTRL,
            Modifiers::CTRL.union(Modifiers::SHIFT),
            Modifiers::CTRL.union(Modifiers::ALT),
        ] {
            keys.push(KeyEvent::new(Key::Char(c), m));
        }
    }
    keys
}
