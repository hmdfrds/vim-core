//! Options a host owns: the editor gives their behaviour, so `:set` leaves
//! them alone.

use crate::errors::VimError;

/// The flags `'whichwrap'` takes (`:help 'whichwrap'`).
const WHICHWRAP_FLAGS: &str = "bshl<>~[]";

/// The options a host owns, and the `'whichwrap'` flags it owns.
///
/// `:set`, `:setlocal`, `:setglobal` and `:let &` skip an argument that
/// would change one, show one warning per command naming each, and go on
/// with the rest. A query still shows the value. The host's own writes
/// ([`VimEngine::set_option`](crate::execution::VimEngine::set_option) and
/// [`VimEngine::options_mut`](crate::execution::VimEngine::options_mut)) are
/// not checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostOwnedOptions {
    /// Full names.
    names: Vec<&'static str>,
    whichwrap_flags: Vec<char>,
}

impl HostOwnedOptions {
    /// No option owned.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            names: Vec::new(),
            whichwrap_flags: Vec::new(),
        }
    }

    /// Own the option `name`, by its full or short name: one of vim-core's,
    /// or one of Vim's that vim-core lacks.
    ///
    /// # Errors
    ///
    /// E518 for a name neither has.
    pub fn own(&mut self, name: &str) -> Result<(), VimError> {
        let full = crate::primitives::option_table::option_name(name)
            .full
            .ok_or_else(|| VimError::UnknownOptionArgument(name.into()))?;
        if !self.names.contains(&full) {
            self.names.push(full);
        }
        Ok(())
    }

    /// Own the `'whichwrap'` flag `flag`, such as `[`; the other flags stay
    /// vim-core's.
    ///
    /// # Errors
    ///
    /// E539 for a character `'whichwrap'` does not take.
    pub fn own_whichwrap_flag(&mut self, flag: char) -> Result<(), VimError> {
        if !WHICHWRAP_FLAGS.contains(flag) {
            return Err(VimError::OptionValue(
                format!("E539: Illegal character <{flag}>").into(),
            ));
        }
        if !self.whichwrap_flags.contains(&flag) {
            self.whichwrap_flags.push(flag);
        }
        Ok(())
    }

    /// Whether the host owns the option `name`, full or short.
    #[must_use]
    pub fn owns(&self, name: &str) -> bool {
        crate::primitives::option_table::option_name(name)
            .full
            .is_some_and(|full| self.names.contains(&full))
    }

    /// Whether the host owns the `'whichwrap'` flag `flag`.
    #[must_use]
    pub fn owns_whichwrap_flag(&self, flag: char) -> bool {
        self.whichwrap_flags.contains(&flag)
    }

    /// Whether the host owns nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.names.is_empty() && self.whichwrap_flags.is_empty()
    }

    pub(crate) fn whichwrap_flags(&self) -> &[char] {
        &self.whichwrap_flags
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_and_full_names_own_the_same_option() {
        let mut owned = HostOwnedOptions::new();
        owned.own("sts").unwrap();
        owned.own("cindent").unwrap();
        assert!(owned.owns("softtabstop"));
        assert!(owned.owns("cin"));
        assert!(!owned.owns("sw"));
    }

    #[test]
    fn unknown_names_and_flags_are_refused() {
        let mut owned = HostOwnedOptions::new();
        assert!(owned.own("nosuch").is_err());
        assert!(owned.own_whichwrap_flag('x').is_err());
        assert!(owned.is_empty());
    }
}
