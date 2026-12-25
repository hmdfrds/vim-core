//! Mappings, macros and `:normal` with several cursors, on a host that writes
//! its cursors only when all keys of a call have run.

use vim_core::document::Document;
use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, HostCapability, HostCapabilitySet, HostRequest, HostResult,
    HostTypeOutcome, HostTypeRequest, InputContext, MacroOutput, MultiCursorContext, OwnedDocument,
    RequestDisposition, VimHost, VimSession,
};
use vim_core::keymap::{KeyClaim, KeyEvent};
use vim_core::primitives::{
    MotionType, Offset, Position, RegisterContent, RegisterName, SelectionRange,
};
use vim_core::state::MultiCursorCommand;

/// With several cursors its own stay on their line and column until
/// [`write_cursors`]. A lone one follows the effects.
struct LateHost {
    text: String,
    cursor: (usize, usize),
    area: Option<SelectionRange>,
    several: bool,
    capabilities: HostCapabilitySet,
    asked_to_type: usize,
    open_groups: usize,
    undo: Vec<String>,
    redo: Vec<String>,
}

impl LateHost {
    fn at(&self, offset: usize) -> (usize, usize) {
        let before = &self.text[..offset.min(self.text.len())];
        let start = before.rfind('\n').map_or(0, |at| at + 1);
        (before.matches('\n').count(), before.len() - start)
    }

    fn place(&mut self, offset: usize) {
        self.cursor = self.at(offset);
    }
}

impl Document for LateHost {
    fn text(&self) -> &str {
        &self.text
    }

    fn line_count(&self) -> usize {
        self.text.matches('\n').count() + 1
    }

    fn offset_to_pos(&self, offset: Offset) -> Option<Position> {
        let (line, col) = self.at(offset.get());
        (offset.get() <= self.text.len()).then(|| Position::from_raw(line, col))
    }

    fn pos_to_offset(&self, pos: Position) -> Option<Offset> {
        let mut start = 0;
        for (row, line) in self.text.split('\n').enumerate() {
            if row == pos.line().get() {
                return Some(Offset::new(start + pos.col().get().min(line.len())));
            }
            start += line.len() + 1;
        }
        None
    }
}

impl VimHost for LateHost {
    fn capabilities(&self) -> HostCapabilitySet {
        self.capabilities
    }

    fn cursor_offset(&self) -> usize {
        let (line, col) = self.cursor;
        self.pos_to_offset(Position::from_raw(line, col))
            .map_or(self.text.len(), Offset::get)
    }

    fn selection(&self) -> Option<SelectionRange> {
        self.area
    }

    fn apply_effects(&mut self, effects: &[Effect]) {
        for effect in effects {
            match effect {
                Effect::Insert { offset, text } => self.text.insert_str(offset.get(), text),
                Effect::Delete { range } => {
                    self.text.drain(range.start().get()..range.end().get());
                }
                Effect::Replace { range, text } => self
                    .text
                    .replace_range(range.start().get()..range.end().get(), text),
                Effect::SetCursor { offset } if !self.several => self.place(offset.get()),
                Effect::SetSelection { anchor, head, .. } if !self.several => {
                    self.area = Some(SelectionRange::new(*anchor, *head));
                }
                Effect::ClearSelection => self.area = None,
                Effect::BeginUndoGroup { .. } => {
                    if self.open_groups == 0 {
                        self.undo.push(self.text.clone());
                    }
                    self.open_groups += 1;
                }
                Effect::EndUndoGroup { .. } => self.open_groups -= 1,
                Effect::Undo { .. } => {
                    let before = self.undo.pop().unwrap();
                    self.redo.push(std::mem::replace(&mut self.text, before));
                }
                Effect::Redo { .. } => {
                    let after = self.redo.pop().unwrap();
                    self.undo.push(std::mem::replace(&mut self.text, after));
                }
                _ => {}
            }
        }
    }

    /// `:.!shorten` leaves two short rows, with no word to the engine. `:.!f` gives a line and puts the cursor on its fourth character.
    fn handle_request(&mut self, request: &HostRequest) -> RequestDisposition {
        let HostRequest::FilterDocumentRange { range, .. } = request else {
            return RequestDisposition::Unsupported;
        };
        if format!("{request:?}").contains("shorten") {
            self.text = "é\né".to_owned();
            return RequestDisposition::Completed(HostResult::Success {
                id: request.id(),
                message: None,
            });
        }
        let last = range.end().get() == self.text.len();
        let replacement = if last { "FILTER" } else { "FILTER\n" };
        let at = range.start().get() + 3;
        if !self.several {
            self.place(at);
        }
        RequestDisposition::Completed(HostResult::FilteredRange {
            id: request.id(),
            replacement: replacement.into(),
            cursor_offset: Some(at),
            stderr: None,
            mark_dot_offset: None,
        })
    }

    fn type_key(&mut self, _request: &HostTypeRequest) -> HostTypeOutcome {
        self.asked_to_type += 1;
        HostTypeOutcome::Rejected
    }
}

type Session = VimSession<LateHost>;

/// The cursors go into the host: the primary one's head, with its area.
fn write_cursors(session: &mut Session) {
    let cursors = session.engine().state().multi_cursor();
    let (active, primary) = (cursors.is_active(), *cursors.selections().primary());
    let visual = session.engine().mode().is_visual_or_select();
    let host = session.host_mut();
    if active || host.several {
        host.place(primary.head().get());
        host.area = visual.then_some(primary);
    }
    host.several = active;
}

fn keys(session: &mut Session, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key(key);
        write_cursors(session);
    }
}

/// A session with a cursor at each `|`, the one numbered `primary` primary,
/// after the commands in `setup`.
fn session(marked: &str, primary: usize, setup: &str) -> Session {
    typing_session(marked, primary, setup, false)
}

fn typing_session(marked: &str, primary: usize, setup: &str, host_types: bool) -> Session {
    let at: Vec<usize> = marked
        .match_indices('|')
        .enumerate()
        .map(|(i, (offset, _))| offset - i)
        .collect();
    let mut capabilities = HostCapabilitySet::CORE
        .with(HostCapability::CommandLine)
        .with(HostCapability::Shell);
    if host_types {
        capabilities = capabilities.with(HostCapability::HostTyping);
    }
    let mut session = VimSession::with_host(LateHost {
        text: marked.replace('|', ""),
        cursor: (0, 0),
        area: None,
        several: false,
        capabilities,
        asked_to_type: 0,
        open_groups: 0,
        undo: Vec::new(),
        redo: Vec::new(),
    });
    if host_types {
        session.engine_mut().set_native_insert(true);
        let text = session.host().text.clone();
        session.engine_mut().set_shadow_text(text);
    }
    for (name, keys) in [('q', "lx"), ('w', "lix\u{1b}l"), ('r', "xy")] {
        let name = RegisterName::new(name).unwrap();
        let registers = session.engine_mut().registers_mut();
        registers.set(name, RegisterContent::new(keys, MotionType::CharWise));
    }
    keys(&mut session, setup);
    session.host_mut().place(at[primary]);
    session.engine_mut().sync_primary_cursor(at[primary]);
    for (i, &offset) in at.iter().enumerate() {
        if i != primary {
            add_cursor(&mut session, offset);
        }
    }
    write_cursors(&mut session);
    session
}

fn add_cursor(session: &mut Session, offset: usize) {
    let text = session.host().text.clone();
    let ctx = MultiCursorContext {
        text: &text,
        search_pattern: None,
        line_count: text.lines().count(),
    };
    session
        .engine_mut()
        .execute_multi_cursor(&MultiCursorCommand::AddCursor(Offset::new(offset)), &ctx)
        .unwrap();
}

/// The text with a `|` at each cursor.
fn marked(session: &Session) -> String {
    let cursors = session.engine().state().multi_cursor();
    let mut at: Vec<usize> = if cursors.is_active() {
        let heads = cursors.selections().iter();
        heads.map(|range| range.head().get()).collect()
    } else {
        vec![session.host().cursor_offset()]
    };
    at.sort_unstable();
    let mut text = session.host().text.clone();
    for offset in at.into_iter().rev() {
        text.insert(offset, '|');
    }
    text
}

const TWO: &str = "|abcdef\nabcdef\n|abcdef\nabcdef";
const THREE: &str = "|abcdef\nabcdef\n|abcdef\n|abcdef";

/// `row` at each cursor of [`TWO`] and [`THREE`], whichever is primary.
#[track_caller]
fn each_cursor(setup: &str, typed: &str, row: &str) {
    for start in [TWO, THREE] {
        let expected = start.replace("|abcdef", row);
        for primary in 0..start.matches('|').count() {
            for host_types in [false, true] {
                let mut session = typing_session(start, primary, setup, host_types);
                keys(&mut session, typed);
                let got = marked(&session);
                assert_eq!(got, expected, "{setup} {typed}, primary {primary}");
                assert_eq!(session.host().asked_to_type, 0, "{setup} {typed}");
            }
        }
    }
}

#[test]
fn a_mapping_runs_at_every_cursor() {
    each_cursor(":nnoremap Q lx<CR>", "Q", "a|cdef");
    each_cursor(":nnoremap Q llxhx<CR>", "Q", "a|def");
    each_cursor(":nnoremap Q lx<CR>", "2Q", "ab|def");
}

#[test]
fn a_mapping_with_visual_runs_at_every_cursor() {
    each_cursor(":nnoremap Q vld<CR>", "Q", "|cdef");
    each_cursor(":nnoremap Q lvly$p<CR>", "Q", "abcdefb|c");
    each_cursor(":xnoremap Q lld<CR>", "vQ", "|def");
}

#[test]
fn a_mapping_with_insert_runs_at_every_cursor() {
    each_cursor(":nnoremap Q lix<lt>Esc>l<CR>", "Q", "ax|bcdef");
    each_cursor(":nnoremap Q lixyz<lt>BS><lt>Esc>x<CR>", "Q", "ax|bcdef");
    each_cursor(":nnoremap Q $axy<lt>Esc>x<CR>", "Q", "abcdef|x");
    each_cursor(":nnoremap Q lsx<lt>Esc>lx<CR>", "Q", "ax|def");
    each_cursor(":inoremap Q xy<lt>Left>z<CR>", "iQ", "xz|yabcdef");
    each_cursor(":inoremap Q <lt>Right><lt>Del>x<CR>", "iQ", "ax|cdef");
}

#[test]
fn a_mapping_with_replace_runs_at_every_cursor() {
    each_cursor(":nnoremap Q lRxy<lt>Esc>x<CR>", "Q", "ax|def");
    each_cursor(":nnoremap Q lRxy<lt>BS>z<lt>Esc>l<CR>", "Q", "axz|def");
}

#[test]
fn an_abbreviation_does_not_expand_with_several_cursors() {
    each_cursor(
        ":inoreabbrev ab long<CR>:nnoremap Q liab <lt>Esc>l<CR>",
        "Q",
        "aab |bcdef",
    );
}

#[test]
fn a_register_put_in_insert_by_a_mapping_goes_to_every_cursor() {
    each_cursor(":nnoremap Q li<lt>C-r>r<lt>Esc>l<CR>", "Q", "axy|bcdef");
}

#[test]
fn a_command_from_insert_in_a_mapping_runs_at_every_cursor() {
    each_cursor(":nnoremap Q li<lt>C-o>lx<lt>Esc>l<CR>", "Q", "abx|cdef");
    each_cursor(":inoremap Q <lt>C-o>l<lt>C-o>x<CR>", "iQ", "a|cdef");
}

#[test]
fn a_macro_runs_at_every_cursor() {
    each_cursor("", "@q", "a|cdef");
    each_cursor("", "2@q", "ac|ef");
    each_cursor("", "@w", "ax|bcdef");
}

#[test]
fn a_recorded_macro_runs_at_every_cursor() {
    each_cursor("", "qqlxq0@q", "a|def");
}

#[test]
fn normal_runs_at_every_cursor() {
    each_cursor("", ":normal lx<CR>", "a|cdef");
    each_cursor(":nnoremap Q :normal lx<lt>CR>x<CR>", "Q", "a|def");
}

#[test]
fn keys_of_a_prefix_that_is_no_mapping_run_at_every_cursor() {
    each_cursor(":nnoremap lxQ dd<CR>", "lxx", "a|def");
    each_cursor(":inoremap xyQ dd<CR>", "ixyz", "xyz|abcdef");
}

#[test]
fn a_prefix_that_times_out_runs_at_every_cursor() {
    for primary in 0..2 {
        let mut session = session(TWO, primary, ":nnoremap lxQ dd<CR>");
        keys(&mut session, "lx");
        let _ = session.process_timeout();
        write_cursors(&mut session);
        assert_eq!(marked(&session), "a|cdef\nabcdef\na|cdef\nabcdef");
    }
}

#[test]
fn a_mapping_that_ends_the_other_cursors_goes_on_at_the_primary_one() {
    for (mapping, row) in [
        ("l<lt>Esc>x", "a|cdef"),
        ("l<lt>Esc>lx", "ab|def"),
        ("l<lt>Esc>lxhx", "a|def"),
        ("l<lt>Esc>vld", "a|def"),
        ("l<lt>Esc>lvlohd", "a|ef"),
        ("l<lt>Esc>vl", "ab|cdef"),
        ("l<lt>Esc>lix<lt>Esc>l", "abx|cdef"),
        ("l<lt>Esc>lix<lt>Left>y", "aby|xcdef"),
        ("l<lt>Esc>lRx<lt>Esc>l", "abx|def"),
        ("l<lt>Esc>l:normal lx<lt>CR>x", "abc|f"),
        ("l<lt>Esc>lxu", "ab|cdef"),
        ("l<lt>Esc>lxu<lt>C-r>x", "ab|ef"),
        ("l<lt>Esc>l", "ab|cdef"),
        ("l<lt>Esc>lx0u", "ab|cdef"),
        ("l<lt>Esc>Ax<lt>Esc>u", "abcde|f"),
        ("l<lt>Esc>:.!f<lt>CR>x", "FIL|ER"),
    ] {
        for primary in 0..2 {
            for host_types in [false, true] {
                let setup = format!(":nnoremap Q {mapping}<CR>");
                let mut session = typing_session(TWO, primary, &setup, host_types);
                keys(&mut session, "Q");
                let mut rows = ["abcdef"; 4];
                rows[primary * 2] = row;
                let got = marked(&session);
                assert_eq!(got, rows.join("\n"), "{mapping}, primary {primary}");
                assert_eq!(session.host().asked_to_type, 0, "{mapping}");
            }
        }
    }
}

#[test]
fn cursors_that_merge_in_a_mapping_go_on_as_one() {
    for primary in 0..2 {
        let mut session = session(TWO, primary, ":nnoremap Q gglxjx<CR>");
        keys(&mut session, "Q");
        assert_eq!(marked(&session), "acdef\na|cdef\nabcdef\nabcdef");
    }
}

#[test]
fn a_typed_key_starts_where_the_host_moved_the_primary_cursor() {
    for (setup, typed, expected) in [
        ("", "x", "abc|ef\nabcdef\n|bcdef\nabcdef"),
        (":nnoremap Q lx<CR>", "Q", "abcd|f\nabcdef\na|cdef\nabcdef"),
        ("", "ix", "abcx|def\nabcdef\nx|abcdef\nabcdef"),
    ] {
        let mut session = session(TWO, 0, setup);
        session.host_mut().place(3);
        keys(&mut session, typed);
        assert_eq!(marked(&session), expected, "{typed}");
    }
}

#[test]
fn typed_and_mapped_text_goes_where_the_host_moved_the_primary_cursor() {
    for (setup, typed) in [("", "xy"), (":inoremap Q xy<CR>", "Q")] {
        let mut session = session(TWO, 0, setup);
        keys(&mut session, "i");
        session.host_mut().place(3);
        keys(&mut session, typed);
        assert_eq!(
            marked(&session),
            "abcxy|def\nabcdef\nxy|abcdef\nabcdef",
            "{typed}"
        );
    }
}

#[test]
fn a_mapping_that_starts_the_cursors_goes_on_at_all_of_them() {
    let mut session = session("|foo a\nbar\nfoo b", 0, ":nnoremap Q gblx<CR>");
    keys(&mut session, "Q");
    assert_eq!(marked(&session), "f|o a\nbar\nf|o b");
}

#[test]
fn a_mapping_puts_text_after_the_end_of_the_last_line() {
    for primary in 0..2 {
        let mut session = session("|abc\n|", primary, ":nnoremap Q axy<lt>Esc>x<CR>");
        keys(&mut session, "Q");
        assert_eq!(marked(&session), "ax|bc\n|x", "primary {primary}");
    }
}

#[test]
fn a_mapping_goes_on_where_the_host_answered_a_request() {
    for primary in 0..2 {
        for shadow in [false, true] {
            let setup = ":nnoremap Q l:.!f<lt>CR>x<CR>";
            let mut session = typing_session(TWO, primary, setup, shadow);
            keys(&mut session, "Q");
            let mut rows = ["a|cdef", "abcdef", "a|cdef", "abcdef"];
            rows[primary * 2] = "FIL|ER";
            assert_eq!(marked(&session), rows.join("\n"), "primary {primary}");
        }
    }
}

#[test]
fn a_mapping_goes_on_at_a_character_when_the_host_changed_the_text() {
    let mut session = session(TWO, 0, ":nnoremap Q l<lt>Esc>:.!shorten<lt>CR>x<CR>");
    keys(&mut session, "Q");
    assert_eq!(marked(&session), "|\né");
}

#[test]
fn the_host_types_in_a_mapping_with_one_cursor() {
    let mut session = typing_session("|abcdef", 0, ":nnoremap Q ix<CR>", true);
    keys(&mut session, "Q");
    assert_eq!(session.host().asked_to_type, 1);
}

#[test]
fn the_host_types_again_after_a_mapping_that_left_one_cursor() {
    let mut session = typing_session(TWO, 1, ":nnoremap Q l<lt>Esc>i<CR>", true);
    keys(&mut session, "Q");
    let typed = KeyEvent::char('x');
    assert_eq!(session.claim_key(typed), KeyClaim::Host);
}

#[test]
fn one_cursor_follows_the_host_in_the_middle_of_a_mapping() {
    for start in ["|abcdef", "|ab|cdef"] {
        let mut session = session(start, 0, ":nnoremap Q lxx<CR>");
        let document = &OwnedDocument::new("abcdef".to_owned());
        let at = |cursor| InputContext::new(document, cursor).validate().unwrap();
        let engine = session.engine_mut();
        let _ = engine.process(KeyEvent::escape(), at(0));
        let _ = engine.process(KeyEvent::char('Q'), at(0));
        let Some(MacroOutput::Key(next)) = engine.drain_next_key() else {
            panic!("no key")
        };
        let response = engine.process(next, at(4));
        let mut effects = response.effects().iter();
        assert!(
            effects.any(|effect| matches!(
                effect,
                Effect::Delete { range } if range.start() == Offset::new(4)
            )),
            "{start}: {:?}",
            response.effects()
        );
    }
}

/// The rows from a cursor to the start of the text are one area, with the
/// cursor at its start.
#[test]
fn a_move_to_the_start_of_the_text_keeps_the_merged_area_backward() {
    for primary in 0..2 {
        let mut session = session("abcdef\nab|cdef\nabcdef\nab|cdef\nabcdef", primary, "");
        keys(&mut session, "vgg");
        assert_eq!(session.host().cursor, (0, 2), "primary {primary}");
        keys(&mut session, "j");
        assert_eq!(session.host().cursor, (1, 2), "primary {primary}");
        keys(&mut session, "d");
        assert_eq!(marked(&session), "abcdef\nab|def\nabcdef");
    }
}

#[test]
fn a_cursor_already_at_the_start_does_not_turn_the_merged_area() {
    for primary in 0..2 {
        let mut session = session("|abcdef\nabcdef\n|abcdef", primary, "");
        keys(&mut session, "vgg");
        assert_eq!(session.host().cursor, (0, 0), "primary {primary}");
        keys(&mut session, "jd");
        assert_eq!(marked(&session), "abcdef\n|bcdef");
    }
}

#[test]
fn cursors_on_one_of_the_last_lines_end_together_when_it_goes() {
    for (start, after) in [
        ("ééé\n\n|gh|i é\nm|n", "ééé\n|"),
        ("ab\n|c|de\nfg|h", "a|b"),
    ] {
        for primary in 0..3 {
            let mut session = session(start, primary, "");
            keys(&mut session, "dd");
            assert_eq!(marked(&session), after, "primary {primary}");
        }
    }
}

#[test]
fn a_repeated_change_runs_where_the_text_before_had_a_longer_character() {
    for primary in [0, 1] {
        let mut session = session("|ab é\n|cd é", primary, "");
        keys(&mut session, "cwx<Esc>u.");
        assert_eq!(marked(&session), "|x é\n|x é", "primary {primary}");
    }
}

#[test]
fn a_cursor_on_text_another_one_deletes_goes_with_it() {
    for primary in [0, 1] {
        let mut session = session("ab|é|def", primary, "");
        keys(&mut session, "D");
        assert_eq!(marked(&session), "a|b", "primary {primary}");
    }
}

#[test]
fn a_tilde_on_an_empty_line_is_no_undo_step() {
    let mut session = session("|ab\n\n", 0, "");
    keys(&mut session, "xj~u");
    assert_eq!(marked(&session), "|ab\n\n");
}
