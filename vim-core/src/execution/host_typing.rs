//! Keys a replay hands to a host that types them with its own rules.
//!
//! With [`HostCapability::HostTyping`](crate::execution::HostCapability::HostTyping)
//! the host types Insert keys live, and a replay (`.`, a count, a macro, a
//! mapping's right-hand side, `:normal`) asks it to type them again the same
//! way: a key whose live route is the host's ends the engine's work on that
//! key with a [`HostTypeRequest`]. The host answers with a
//! [`HostTypeOutcome`] through
//! [`VimEngine::complete_host_typing`](crate::execution::VimEngine::complete_host_typing);
//! [`VimSession`](crate::execution::VimSession) does both through
//! [`VimHost::type_key`](crate::execution::VimHost::type_key).
//!
//! A replayed key went through the key hold and `'langmap'` when it was
//! typed, so a replay applies neither again. Printable characters, `<BS>`,
//! `<Tab>`, `<S-Tab>`, keys typed over a selection and keys Insert mode
//! does not act on (`<C-BS>`, a line command of the editor) are asked:
//! `:sethandler <key> i:host` on another key (Enter, for example) gives it
//! to the host live and changes nothing in a replay. A `.`, a count and a
//! macro all ask again for the keys the host typed, also one it answered
//! with more than itself (`(` giving `()`), as Vim types its redo buffer
//! again with its own rules: each replay makes what typing the same keys
//! there makes. An answer that is not what typing the key makes (a
//! completion the host accepted on `<Tab>`) is made again as that edit.

use crate::execution::ExternalEdit;
use crate::keymap::KeyEvent;
use crate::state::SelectionEnd;

/// A key the host is asked to type with its own rules.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostTypeRequest {
    /// Type the key at the caret: a printable character, `<BS>`, `<Tab>`,
    /// `<S-Tab>`, or any key Insert mode does not act on, as the host
    /// reported it with
    /// [`reconcile_typed_edit`](crate::execution::VimEngine::reconcile_typed_edit).
    Key(KeyEvent),
    /// Select from the caret to `other_end`, then type `key` over the
    /// selection.
    Selected {
        /// The other end of the selection, from the caret.
        other_end: SelectionEnd,
        /// The key typed over it.
        key: KeyEvent,
    },
}

impl HostTypeRequest {
    /// The key to type.
    #[must_use]
    pub const fn key(&self) -> KeyEvent {
        match self {
            Self::Key(key) | Self::Selected { key, .. } => *key,
        }
    }
}

/// How the host answered a [`HostTypeRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostTypeOutcome {
    /// The host typed the key: the edit it made and the caret it left, as
    /// for [`VimEngine::reconcile_typed_edit`](crate::execution::VimEngine::reconcile_typed_edit).
    /// An edit that inserts and deletes nothing reports a caret that only
    /// moved.
    Typed(ExternalEdit),
    /// The host cannot type now (no focus, read-only, a composition open),
    /// or not this key: the engine types it with its own rules. It has none
    /// for a key Insert mode does not act on: the replay of a macro or `.`
    /// stops as for [`Rejected`](Self::Rejected), a mapping and `:normal` go
    /// on without the key.
    Unsupported,
    /// The host delivered the key and nothing took it: the replay stops
    /// with a message, the text left as typed so far. A replay that opened
    /// the Insert (`.`, a count, a macro, `:normal`, a Normal or Visual
    /// mapping) leaves it as `<Esc>` would, its other keys dropped; one that started in Insert (an
    /// Insert mapping) stays in Insert.
    Rejected,
}
