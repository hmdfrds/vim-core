//! Select-mode execution helpers for [`VimEngine`].
//!
//! Handles select-mode replace (type-to-replace) and operator (delete/change)
//! by routing through the visual operator-selection pipeline.

use super::typeahead::{TypeaheadEntry, TypeaheadFlags};
use super::VimEngine;
use crate::document::Document;
use crate::execution::response::Response;
use crate::execution::{InputContext, Validated};
use crate::grammar::Command;
use crate::keymap::KeyEvent;
use crate::primitives::Mode;

impl VimEngine {
    /// Execute a select mode action by routing through the operator-selection pipeline.
    ///
    /// Select mode actions reuse the visual operator infrastructure:
    /// - SelectReplace → `OperatorSelection { operator: Change }` (delete + Insert mode)
    /// - SelectDelete → `OperatorSelection { operator: Delete }` (delete + Normal mode)
    ///
    /// The mode must be temporarily set to Visual so the operator-selection pipeline
    /// can resolve the selection range correctly (it checks `mode.is_visual()`).
    pub(in crate::execution::engine) fn execute_select_operator<D: Document>(
        &mut self,
        command: Command,
        ctx: InputContext<'_, D, Validated>,
    ) -> Response {
        // The operator-selection pipeline requires Visual mode to resolve the selection.
        // Select mode has the same selection, so temporarily switch.
        let original_mode = self.state.mode();
        if let Mode::Select(vt) = original_mode {
            self.state.set_mode(Mode::Visual(vt));
        }

        // Reset parser for operator-selection (same as process_pipeline_result does)
        self.parser.reset();
        // The parser never saw the operator Select mode fakes, so it is
        // recorded for `.` here, as Vim's redo buffer gets the `c` or `x`.
        self.parser.record_for_repeat(command.clone());

        match self.execute_effect_plan(command, false, ctx) {
            Ok(response) => response,
            Err(ref err) => self.handle_pipeline_error(err),
        }
    }

    /// Select mode type-to-replace: delete the selection and enter Insert
    /// as `c` does, then put `key` back in the typeahead to be typed there.
    ///
    /// normal.c `normal_cmd()` fakes a `c` and puts the typed key back with
    /// `ins_char_typebuf()`, so Insert mode types it: mapped, recorded for
    /// `.` and typed at every cursor, by the host when it types replays.
    pub(in crate::execution::engine) fn execute_select_replace<D: Document>(
        &mut self,
        key: KeyEvent,
        ctx: InputContext<'_, D, Validated>,
    ) -> Response {
        let response = self.execute_select_operator(
            Command::OperatorSelection {
                operator: crate::grammar::types::Operator::Change,
                register: None,
            },
            ctx,
        );
        if self.state.mode().is_insert() {
            let flags = self.typeahead.key_flags - TypeaheadFlags::TYPED;
            let tags = self.run_tags.key.clone();
            self.typeahead
                .buffer
                .inject_front([TypeaheadEntry::tagged(key, flags, tags)]);
        }
        response
    }
}
