//! Per-key, per-mode handler delegation (`:sethandler`).
//!
//! Each key can be delegated to either `Vim` or `Host` on a per-mode basis.
//! When a key's handler is `Host`, the engine returns `Ignored` and the host
//! handles it natively.
//!
//! # Example
//!
//! ```ignore
//! // Ctrl-A: Vim handles it in normal mode, host in insert mode
//! handler_map.set(KeyEvent::ctrl('a'), MappingMode::Normal, Handler::Vim);
//! handler_map.set(KeyEvent::ctrl('a'), MappingMode::Insert, Handler::Host);
//! ```

use super::{KeyEvent, MappingMode, Modifiers};
use ahash::AHashMap;

/// Who handles a particular key in a particular mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Handler {
    /// The Vim engine handles this key (default).
    #[default]
    Vim,
    /// The host editor handles this key natively.
    /// The engine will return `ResponseKind::Ignored`.
    Host,
}

/// Per-key, per-mode handler delegation map.
///
/// Sparse storage: only keys with explicit handler assignments are stored,
/// an explicit `Vim` included. Keys not in the map default to `Handler::Vim`.
#[derive(Debug, Clone, Default)]
pub struct HandlerMap {
    /// (key, mode) → handler
    entries: AHashMap<(KeyEvent, MappingMode), Handler>,
}

impl HandlerMap {
    /// Create an empty handler map (all keys default to Vim).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the handler for a key in a specific mode.
    ///
    /// An explicit `Vim` is kept, so [`explicit`](Self::explicit) can tell it
    /// from a key nobody set; [`remove`](Self::remove) goes back to unset.
    /// A [`Visual`](MappingMode::Visual) handler covers Visual and Select
    /// mode, so it replaces the `VisualOnly` and `SelectOnly` ones.
    pub fn set(&mut self, key: KeyEvent, mode: MappingMode, handler: Handler) {
        if mode == MappingMode::Visual {
            self.entries.remove(&(key, MappingMode::VisualOnly));
            self.entries.remove(&(key, MappingMode::SelectOnly));
        }
        self.entries.insert((key, mode), handler);
    }

    /// The handler set for a key in a mode, or `None` when nothing set it.
    #[must_use]
    pub fn explicit(&self, key: KeyEvent, mode: MappingMode) -> Option<Handler> {
        self.entries.get(&(key, mode)).copied().or_else(|| {
            // Ctrl+Shift on any key but an ASCII letter is the Ctrl key
            // (`<C-S-@>` for `<C-@>`), as the Insert key claim matches it.
            let ctrl = KeyEvent::new(key.key, Modifiers::CTRL);
            (key != ctrl && key.exact_ctrl_char().is_some())
                .then(|| self.entries.get(&(ctrl, mode)).copied())
                .flatten()
        })
    }

    /// Set the handler for a key across all modes at once.
    pub fn set_all_modes(&mut self, key: KeyEvent, handler: Handler) {
        for mm in MappingMode::ALL {
            self.set(key, mm, handler);
        }
    }

    /// Get the handler for a key in a specific mode.
    ///
    /// Returns `Handler::Vim` for keys not explicitly set.
    #[must_use]
    pub fn get(&self, key: KeyEvent, mode: MappingMode) -> Handler {
        self.explicit(key, mode).unwrap_or(Handler::Vim)
    }

    /// Check if a key is handled by the host in the given mode.
    #[must_use]
    pub fn is_host_handled(&self, key: KeyEvent, mode: MappingMode) -> bool {
        self.get(key, mode) == Handler::Host
    }

    /// Remove handler assignment for a key in a specific mode (reverts to Vim).
    pub fn remove(&mut self, key: KeyEvent, mode: MappingMode) {
        self.entries.remove(&(key, mode));
    }

    /// Remove all handler assignments for a key across all modes.
    pub fn remove_all_modes(&mut self, key: KeyEvent) {
        for mm in MappingMode::ALL {
            self.entries.remove(&(key, mm));
        }
    }

    /// Clear all handler assignments.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Check if there are any explicit handler assignments.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of explicit handler assignments.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_shift_on_a_symbol_follows_its_ctrl_key() {
        let mut map = HandlerMap::new();
        map.set(KeyEvent::ctrl('@'), MappingMode::Insert, Handler::Host);
        let shifted = KeyEvent::new(
            super::super::Key::Char('@'),
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        assert_eq!(
            map.explicit(shifted, MappingMode::Insert),
            Some(Handler::Host)
        );
        map.set(shifted, MappingMode::Insert, Handler::Vim);
        assert_eq!(
            map.explicit(shifted, MappingMode::Insert),
            Some(Handler::Vim)
        );
        let letter = KeyEvent::new(
            super::super::Key::Char('p'),
            Modifiers::CTRL | Modifiers::SHIFT,
        );
        map.set(KeyEvent::ctrl('p'), MappingMode::Insert, Handler::Host);
        assert_eq!(map.explicit(letter, MappingMode::Insert), None);
    }

    #[test]
    fn default_is_vim() {
        let map = HandlerMap::new();
        assert_eq!(
            map.get(KeyEvent::ctrl('a'), MappingMode::Normal),
            Handler::Vim
        );
        assert!(!map.is_host_handled(KeyEvent::ctrl('a'), MappingMode::Normal));
    }

    #[test]
    fn set_host_handler() {
        let mut map = HandlerMap::new();
        map.set(KeyEvent::ctrl('a'), MappingMode::Insert, Handler::Host);

        assert!(map.is_host_handled(KeyEvent::ctrl('a'), MappingMode::Insert));
        assert!(!map.is_host_handled(KeyEvent::ctrl('a'), MappingMode::Normal));
    }

    #[test]
    fn set_vim_is_explicit() {
        let mut map = HandlerMap::new();
        let key = KeyEvent::ctrl('a');
        assert_eq!(map.explicit(key, MappingMode::Normal), None);
        map.set(key, MappingMode::Normal, Handler::Host);
        map.set(key, MappingMode::Normal, Handler::Vim);
        assert_eq!(map.explicit(key, MappingMode::Normal), Some(Handler::Vim));
        assert_eq!(map.get(key, MappingMode::Normal), Handler::Vim);
        assert_eq!(map.len(), 1);
        map.remove(key, MappingMode::Normal);
        assert_eq!(map.explicit(key, MappingMode::Normal), None);
    }

    #[test]
    fn set_all_modes() {
        let mut map = HandlerMap::new();
        map.set_all_modes(KeyEvent::ctrl('c'), Handler::Host);

        for mm in MappingMode::ALL {
            assert!(map.is_host_handled(KeyEvent::ctrl('c'), mm));
        }
    }

    #[test]
    fn per_mode_override() {
        let mut map = HandlerMap::new();
        // Ctrl-A: host in insert, vim in normal
        map.set(KeyEvent::ctrl('a'), MappingMode::Normal, Handler::Vim);
        map.set(KeyEvent::ctrl('a'), MappingMode::Insert, Handler::Host);

        assert!(!map.is_host_handled(KeyEvent::ctrl('a'), MappingMode::Normal));
        assert!(map.is_host_handled(KeyEvent::ctrl('a'), MappingMode::Insert));
    }

    #[test]
    fn remove_reverts_to_vim() {
        let mut map = HandlerMap::new();
        map.set(KeyEvent::ctrl('a'), MappingMode::Normal, Handler::Host);
        map.remove(KeyEvent::ctrl('a'), MappingMode::Normal);

        assert!(!map.is_host_handled(KeyEvent::ctrl('a'), MappingMode::Normal));
        assert!(map.is_empty());
    }

    #[test]
    fn remove_all_modes_clears_key() {
        let mut map = HandlerMap::new();
        map.set_all_modes(KeyEvent::ctrl('c'), Handler::Host);
        assert_eq!(map.len(), MappingMode::COUNT);

        map.remove_all_modes(KeyEvent::ctrl('c'));
        assert!(map.is_empty());
    }

    #[test]
    fn clear_empties_map() {
        let mut map = HandlerMap::new();
        map.set(KeyEvent::ctrl('a'), MappingMode::Normal, Handler::Host);
        map.set(KeyEvent::ctrl('b'), MappingMode::Insert, Handler::Host);

        map.clear();
        assert!(map.is_empty());
    }
}
