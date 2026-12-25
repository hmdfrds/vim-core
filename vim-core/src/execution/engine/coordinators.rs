//! Sub-coordinator structs for [`VimEngine`].
//!
//! Each coordinator bundles a pair of tightly-coupled fields under a single
//! named concern, reducing the top-level [`VimEngine`] struct from 12 fields
//! to 9 while keeping each group's purpose explicit.
//!
//! Fields use `pub(in crate::execution::engine)` so all `impl VimEngine`
//! sub-modules (siblings in the `engine` module tree) can access them
//! directly without additional accessor boilerplate.

use super::macro_replay::MacroFrame;
use super::typeahead::{TypeaheadBuffer, TypeaheadFlags};
use crate::execution::host::{HostRequestId, HostRequestSequencer};
use crate::execution::HostRequest;
use crate::primitives::RegisterName;

/// Bundles host-request sequencing and the pending-request tracking map.
pub(super) struct HostCoordinator {
    /// Deterministic request-id generator.
    pub(in crate::execution::engine) sequencer: HostRequestSequencer,
    /// Outstanding host requests awaiting shell completion, keyed by ID
    /// for out-of-order completion.
    pub(in crate::execution::engine) pending: ahash::AHashMap<HostRequestId, HostRequest>,
    /// How many files run when the file of each `:source` a config left
    /// to the host runs, so that a file which sources itself through the
    /// host stops at Vim's depth.
    pub(in crate::execution::engine) source_depths: ahash::AHashMap<HostRequestId, u32>,
    /// The file requests the host deferred and has not answered: while
    /// one is open, keys wait.
    pub(in crate::execution::engine) deferred_files: Vec<HostRequestId>,
    /// Keys typed while a deferred file request was open, in order.
    pub(in crate::execution::engine) held_keys: std::collections::VecDeque<crate::keymap::KeyEvent>,
}

impl HostCoordinator {
    pub(super) fn new() -> Self {
        Self {
            sequencer: HostRequestSequencer::default(),
            pending: ahash::AHashMap::new(),
            source_depths: ahash::AHashMap::new(),
            deferred_files: Vec::new(),
            held_keys: std::collections::VecDeque::new(),
        }
    }
}

/// The primary cursor in a replay, before the host writes its own.
#[derive(Clone, Copy, Default)]
pub(super) struct OwnCursor {
    /// Several cursors became one and the host has not written its own since:
    /// the primary one is kept current and stands for the host cursor.
    pub(in crate::execution::engine) last: bool,
    /// Where the answer to a host request put the primary cursor, until the
    /// next key finds the text the answer changed.
    pub(in crate::execution::engine) answered: Option<crate::primitives::Offset>,
}

/// Unified key replay: typeahead buffer with per-key remap flags and
/// macro replay frame stack for nested `@{reg}` invocations.
#[derive(Clone)]
pub(super) struct TypeaheadCoordinator {
    /// Unified typeahead buffer with per-key remap flags and mapping resolution.
    pub(in crate::execution::engine) buffer: TypeaheadBuffer,
    /// Macro replay frame stack for nested `@{reg}` invocations.
    pub(in crate::execution::engine) macro_stack: Vec<MacroFrame>,
    /// Flags from the most recent `drain_next_key()` call.
    ///
    /// When `drain_next_key()` returns a key, its flags are stored here.
    /// The next `process()` call consumes them via `take_last_drained_flags()`
    /// to determine whether the key was user-typed or replayed, gating
    /// recording and `is_live_insert_input()` accordingly.
    ///
    /// Initialized to `empty()` (no drain has occurred). Reset to `empty()`
    /// after `take_last_drained_flags()` consumes them.
    pub(in crate::execution::engine) last_drained_flags: TypeaheadFlags,
    /// The tags of the key the last `drain_next_key()` gave, taken with
    /// its flags.
    pub(in crate::execution::engine) last_drained_tags: crate::primitives::Tags,
    /// What the primary cursor is while the host cursor is old.
    pub(in crate::execution::engine) own_cursor: OwnCursor,
    /// What the last drained key stands for, when that is not the key.
    pub(in crate::execution::engine) last_drained_stroke:
        Option<Box<super::insert_redo::ReplayStroke>>,
    /// The origin of the key being processed.
    pub(in crate::execution::engine) key_flags: super::typeahead::TypeaheadFlags,
    /// What the key being processed records instead of itself (an
    /// abbreviation's expansion).
    pub(in crate::execution::engine) stroke_note: Option<crate::state::InsertStroke>,
    /// The key being processed records nothing: it went back to the
    /// typeahead, which records it when it runs.
    pub(in crate::execution::engine) skip_stroke: bool,
    /// The key being processed is replayed: drained from the typeahead or
    /// given by a mapping, not typed.
    pub(in crate::execution::engine) key_drained: bool,
    /// A replay opened the Insert, and nothing has been typed in it since.
    pub(in crate::execution::engine) insert_opened_by_replay: bool,
    /// Running count of macro entries pumped during the current replay.
    pub(in crate::execution::engine) macro_effect_counter: usize,
    /// The Insert mapping prefix the host typed, while it waits.
    pub(in crate::execution::engine) host_prefix: Option<super::host_prefix::HostPrefix>,
    /// What the queued retract of a host-typed prefix restores.
    pub(in crate::execution::engine) retract_clean: Option<super::host_prefix::CleanSession>,
}

impl TypeaheadCoordinator {
    pub(super) fn new() -> Self {
        Self {
            buffer: TypeaheadBuffer::new(),
            macro_stack: Vec::new(),
            last_drained_flags: TypeaheadFlags::empty(),
            last_drained_tags: crate::primitives::Tags::new(),
            own_cursor: OwnCursor::default(),
            last_drained_stroke: None,
            key_flags: TypeaheadFlags::empty(),
            stroke_note: None,
            skip_stroke: false,
            key_drained: false,
            insert_opened_by_replay: false,
            macro_effect_counter: 0,
            host_prefix: None,
            retract_clean: None,
        }
    }
}

/// Macro recording state, separated from replay.
///
/// Recording is independent of the typeahead buffer and macro replay stack.
/// It just accumulates keystrokes into a register buffer while `q{reg}` is active.
#[derive(Clone)]
pub(super) struct RecordingState {
    /// In-progress macro recording `(register, keystrokes)`.
    pub(in crate::execution::engine) buffer: Option<(RegisterName, String)>,
    /// The buffer's length before the last key, when that key was recorded
    /// as it waited in a mapping prefix and has not run yet.
    pub(in crate::execution::engine) pending_tail: Option<usize>,
}

impl RecordingState {
    pub(super) const fn new() -> Self {
        Self {
            buffer: None,
            pending_tail: None,
        }
    }

    /// Drop the recording without storing it.
    pub(super) fn discard(&mut self) {
        self.buffer = None;
        self.pending_tail = None;
    }
}
