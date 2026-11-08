//! Closed folds in the viewport motions and at the end of a key.
//!
//! The fold model is the host's: the line that shows a fold (its header)
//! stays visible, and the fold is the hidden lines after it. Vim's values
//! below come from `normal.c` `nv_scroll` and `move.c` (`scrollup`,
//! `scrolldown`, `halfpage`, `cursor_correct`), which count a closed fold
//! as one line, with Vim's first fold line in the header's place.

use vim_core::document::{Document, FoldProvider, Providers};
use vim_core::effects::{Effect, InfoMessage};
use vim_core::execution::{
    parse_keys_from_string, ExternalEdit, ExternalEditKind, HostCapability, HostCapabilitySet,
    HostRequest, HostSession, RequestDisposition, ViewportInfo, VimHost, VimSession,
};
use vim_core::keymap::{Key, KeyEvent, Modifiers};
use vim_core::primitives::{
    Direction, LineNumber, Mode, Offset, OptionId, OptionValue, Position, Range, SearchDirection,
};

// ─────────────────────────────────────────────────────────────────────────────
// The 60-line fixture: line 1 shows a fold over lines 2 to 31, the window
// has 20 rows, so it shows lines 0, 1 and 32 to 49 from the top.
// ─────────────────────────────────────────────────────────────────────────────

fn sixty() -> String {
    (0..60).map(|i| format!("l{i:02}\n")).collect()
}

fn session(first_line: usize, so: usize) -> HostSession {
    let text = sixty();
    let mut s = HostSession::new(&text);
    s.set_viewport(ViewportInfo::new(first_line, 20, 80));
    s.set_fold_state(vec![(LineNumber::new(2), LineNumber::new(31))]);
    s.set_option(OptionId::ScrollOff, &OptionValue::Unsigned(so));
    s
}

fn at_line(s: &mut HostSession, line: usize) {
    s.set_cursor_offset(4 * line);
}

fn line(s: &HostSession) -> usize {
    s.text()[..s.cursor_offset()].matches('\n').count()
}

fn press(s: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        s.process_key_host(key);
    }
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(Key::Char(c), Modifiers::CTRL)
}

/// The top lines of the `ScrollTo` effects of the last key.
fn scrolled_to(s: &mut HostSession) -> Vec<usize> {
    let text = s.text().to_owned();
    s.take_captured_effects()
        .into_iter()
        .filter_map(|e| match e {
            Effect::ScrollTo { offset } => Some(text[..offset.get()].matches('\n').count()),
            _ => None,
        })
        .collect()
}

fn unfolds(s: &mut HostSession) -> Vec<usize> {
    s.take_captured_effects()
        .into_iter()
        .filter_map(|e| match e {
            Effect::UnfoldLine { line } => Some(line.get()),
            _ => None,
        })
        .collect()
}

/// Neovim `normal.c` `nv_scroll` with `so=0`: rows 0 to 19 show lines 0, 1
/// and 32 to 49, so `H` is 0, `M` (row 9) is 39 and `L` is 49.
#[test]
fn h_m_l_count_a_closed_fold_as_one_row() {
    for (keys, want) in [("H", 0), ("M", 39), ("L", 49), ("3H", 32), ("3L", 47)] {
        let mut s = session(0, 0);
        at_line(&mut s, 40);
        press(&mut s, keys);
        assert_eq!(line(&s), want, "{keys}");
    }
}

/// `L` with a count stops at the top line, and `H` at the bottom one
/// (`normal.c` `nv_scroll`, the fold branch).
#[test]
fn h_and_l_counts_stop_at_the_window_edges() {
    let mut s = session(0, 0);
    at_line(&mut s, 40);
    press(&mut s, "25H");
    assert_eq!(line(&s), 49);
    let mut s = session(0, 0);
    at_line(&mut s, 40);
    press(&mut s, "19L");
    assert_eq!(line(&s), 1);
    press(&mut s, "20L");
    assert_eq!(line(&s), 0);
}

/// `move.c` `scrollup`: with the fold's header on top, Ctrl-E puts the
/// line after the fold on top (Neovim: top 32).
#[test]
fn ctrl_e_scrolls_past_a_closed_fold_in_one_step() {
    let mut s = session(1, 0);
    at_line(&mut s, 40);
    s.take_captured_effects();
    s.process_key_host(ctrl('e'));
    assert_eq!(scrolled_to(&mut s), vec![32]);
    assert_eq!(line(&s), 40);
}

/// `move.c` `scrollup`: Ctrl-E from the top moves the cursor down to the
/// new top line, never into the fold.
#[test]
fn ctrl_e_moves_the_cursor_to_the_new_top_past_the_fold() {
    let mut s = session(0, 0);
    at_line(&mut s, 1);
    s.take_captured_effects();
    press(&mut s, "2<C-e>");
    assert_eq!(scrolled_to(&mut s), vec![32]);
    assert_eq!(line(&s), 32);
}

/// `move.c` `scrolldown`: Ctrl-Y from top 32 puts the header on top, and
/// the cursor on the old bottom line moves up to the new one.
#[test]
fn ctrl_y_scrolls_back_onto_the_header() {
    let mut s = session(32, 0);
    at_line(&mut s, 51);
    s.take_captured_effects();
    s.process_key_host(ctrl('y'));
    assert_eq!(scrolled_to(&mut s), vec![1]);
    assert_eq!(line(&s), 50);
}

/// `move.c` `halfpage`: Ctrl-D moves the top line ten times with the fold
/// as one step, to 40, and the cursor to the new top; Ctrl-U comes back.
#[test]
fn ctrl_d_and_ctrl_u_count_a_closed_fold_as_one_line() {
    let mut s = session(0, 0);
    at_line(&mut s, 0);
    s.take_captured_effects();
    s.process_key_host(ctrl('d'));
    assert_eq!(scrolled_to(&mut s), vec![40]);
    assert_eq!(line(&s), 40);

    s.set_viewport(ViewportInfo::new(40, 20, 80));
    s.process_key_host(ctrl('u'));
    assert_eq!(scrolled_to(&mut s), vec![0]);
    assert_eq!(line(&s), 0);
}

/// `move.c` `onepage` keeps two lines: from top 0 the line on the last row
/// is 49, so Ctrl-F puts 48 on top. Ctrl-B goes back past the fold, and
/// the cursor goes up as many lines.
#[test]
fn ctrl_f_and_ctrl_b_count_a_closed_fold_as_one_line() {
    let mut s = session(0, 0);
    at_line(&mut s, 0);
    s.take_captured_effects();
    s.process_key_host(ctrl('f'));
    assert_eq!(scrolled_to(&mut s), vec![48]);
    assert_eq!(line(&s), 48);

    s.set_viewport(ViewportInfo::new(48, 20, 80));
    at_line(&mut s, 50);
    s.process_key_host(ctrl('b'));
    assert_eq!(scrolled_to(&mut s), vec![0]);
    assert_eq!(line(&s), 32);
}

/// A host that knows its last fully visible line passes it, and `L` takes
/// it rather than counting rows.
#[test]
fn l_takes_the_last_line_the_host_gives() {
    let mut s = session(0, 0);
    s.set_viewport(ViewportInfo::new(0, 20, 80).with_last_line(45));
    at_line(&mut s, 40);
    press(&mut s, "L");
    assert_eq!(line(&s), 45);
}

/// `move.c` `cursor_correct`: `H` and `L` keep `'scrolloff'` rows from the
/// window's edges where the text goes on past them.
#[test]
fn h_and_l_keep_scrolloff() {
    // Top 32, no fold in the window: rows 32 to 51, text above and below.
    let mut s = session(32, 5);
    at_line(&mut s, 40);
    press(&mut s, "H");
    assert_eq!(line(&s), 37);
    press(&mut s, "L");
    assert_eq!(line(&s), 46);

    // The first line on top: no margin above, five rows below.
    let mut s = session(0, 5);
    at_line(&mut s, 40);
    press(&mut s, "H");
    assert_eq!(line(&s), 0);
    press(&mut s, "L");
    assert_eq!(line(&s), 44);
}

/// `move.c` `cursor_correct` counts the closed fold as one row of margin.
#[test]
fn scrolloff_counts_a_closed_fold_as_one_row() {
    let mut s = session(1, 3);
    at_line(&mut s, 45);
    press(&mut s, "H");
    assert_eq!(line(&s), 34);
}

/// `cursor_correct` runs only with no operator pending (`nv_scroll`):
/// `dH` deletes to the top line itself.
#[test]
fn an_operator_on_h_ignores_scrolloff() {
    let mut s = session(32, 5);
    at_line(&mut s, 34);
    press(&mut s, "dH");
    assert_eq!(s.line(32), Some("l35"));
}

/// `normal.c` `nv_down` and `nv_up` (`cursor_down`, `cursor_up`): `+` and
/// `-` count the closed fold as one line and land on its header.
#[test]
fn plus_and_minus_land_on_the_header() {
    let mut s = session(0, 0);
    at_line(&mut s, 0);
    press(&mut s, "+");
    assert_eq!(line(&s), 1);
    press(&mut s, "+");
    assert_eq!(line(&s), 32);
    press(&mut s, "-");
    assert_eq!(line(&s), 1);
    at_line(&mut s, 33);
    press(&mut s, "2-");
    assert_eq!(line(&s), 1);
    press(&mut s, "3<CR>");
    assert_eq!(line(&s), 34);
}

/// `j`, `k` and their counts land on the header, as `gj` and `gk` do with
/// wrapping on.
#[test]
fn vertical_moves_land_on_the_header() {
    let mut s = session(0, 0);
    at_line(&mut s, 0);
    press(&mut s, "j");
    assert_eq!(line(&s), 1);
    press(&mut s, "j");
    assert_eq!(line(&s), 32);
    press(&mut s, "2k");
    assert_eq!(line(&s), 0);
    press(&mut s, "3j");
    assert_eq!(line(&s), 33);

    s.set_display_line_state(80, 4);
    press(&mut s, "gk");
    assert_eq!(line(&s), 32);
    press(&mut s, "gk");
    assert_eq!(line(&s), 1);
    press(&mut s, "gj");
    assert_eq!(line(&s), 32);
}

// ─────────────────────────────────────────────────────────────────────────────
// The end of a key, in a session over the fixture
// ─────────────────────────────────────────────────────────────────────────────

/// Without `KeepHiddenTarget`, v0.10's landing: a search into the fold
/// leaves the cursor at the match and opens nothing.
#[test]
fn without_the_capability_no_fold_opens() {
    let mut s = session(0, 0);
    at_line(&mut s, 0);
    s.take_captured_effects();
    press(&mut s, "/l10<CR>");
    assert_eq!(line(&s), 10);
    assert!(unfolds(&mut s).is_empty());
}

/// With `KeepHiddenTarget`, the key that leaves the cursor in the fold
/// opens it when it ends; a vertical move never does.
#[test]
fn with_the_capability_the_key_end_opens_the_fold() {
    let mut s = session(0, 0);
    s.upgrade_capability(HostCapability::KeepHiddenTarget);
    at_line(&mut s, 0);
    press(&mut s, "jj");
    assert!(unfolds(&mut s).is_empty());
    assert_eq!(line(&s), 32);

    at_line(&mut s, 0);
    press(&mut s, "/l10");
    s.take_captured_effects();
    press(&mut s, "<CR>");
    assert_eq!(line(&s), 10);
    assert_eq!(unfolds(&mut s), vec![10]);

    at_line(&mut s, 0);
    press(&mut s, "15");
    s.take_captured_effects();
    press(&mut s, "G");
    assert_eq!(line(&s), 14);
    assert_eq!(unfolds(&mut s), vec![14]);
}

// ─────────────────────────────────────────────────────────────────────────────
// A model host: Godot's fold model, where opening a fold changes what the
// next key sees, and wrapped lines.
// ─────────────────────────────────────────────────────────────────────────────

struct Folds {
    /// Inclusive hidden ranges, sorted.
    hidden: Vec<(usize, usize)>,
    /// `(line, rows)` of wrapped lines.
    rows: Vec<(usize, usize)>,
}

impl FoldProvider for Folds {
    fn next_visible_line(&self, line: LineNumber, direction: Direction) -> LineNumber {
        let l = line.get();
        match self.hidden.iter().find(|&&(a, b)| a <= l && l <= b) {
            None => line,
            Some(&(a, b)) => {
                if direction.is_forward() {
                    LineNumber::new(b + 1)
                } else {
                    LineNumber::new(a.saturating_sub(1))
                }
            }
        }
    }

    fn is_folded(&self, line: LineNumber) -> bool {
        let l = line.get();
        self.hidden.iter().any(|&(a, b)| a <= l && l <= b)
    }

    fn screen_rows(&self, line: LineNumber) -> usize {
        self.rows
            .iter()
            .find(|&&(l, _)| l == line.get())
            .map_or(1, |&(_, rows)| rows)
    }
}

struct FoldHost {
    text: String,
    cursor: usize,
    viewport: ViewportInfo,
    folds: Folds,
    caps: HostCapabilitySet,
    unfolded: Vec<usize>,
}

impl FoldHost {
    fn new(text: &str, hidden: Vec<(usize, usize)>, keep: bool) -> Self {
        let caps = HostCapabilitySet::FULL.without(HostCapability::NativeInsert);
        Self {
            text: text.to_owned(),
            cursor: 0,
            viewport: ViewportInfo::new(0, 20, 80),
            folds: Folds {
                hidden,
                rows: Vec::new(),
            },
            caps: if keep {
                caps.with(HostCapability::KeepHiddenTarget)
            } else {
                caps
            },
            unfolded: Vec::new(),
        }
    }

    fn line_of(&self, offset: usize) -> usize {
        self.text[..offset.min(self.text.len())]
            .matches('\n')
            .count()
    }
}

impl Document for FoldHost {
    fn text(&self) -> &str {
        &self.text
    }

    fn line_count(&self) -> usize {
        self.text.matches('\n').count() + 1
    }

    fn offset_to_pos(&self, offset: Offset) -> Option<Position> {
        let off = offset.get();
        if off > self.text.len() {
            return None;
        }
        let line = self.line_of(off);
        let start = self.text[..off].rfind('\n').map_or(0, |p| p + 1);
        Some(Position::from_raw(line, off - start))
    }

    fn pos_to_offset(&self, pos: Position) -> Option<Offset> {
        let mut start = 0;
        for _ in 0..pos.line().get() {
            start += self.text[start..].find('\n')? + 1;
        }
        let end = self.text[start..]
            .find('\n')
            .map_or(self.text.len(), |i| start + i);
        Some(Offset::new((start + pos.col().get()).min(end)))
    }
}

impl VimHost for FoldHost {
    fn capabilities(&self) -> HostCapabilitySet {
        self.caps
    }

    fn cursor_offset(&self) -> usize {
        self.cursor
    }

    fn viewport(&self) -> ViewportInfo {
        self.viewport
    }

    fn providers(&self) -> Providers<'_> {
        Providers::new().with_fold(&self.folds)
    }

    fn apply_effects(&mut self, effects: &[Effect]) {
        for effect in effects {
            match effect {
                Effect::Insert { offset, text } => {
                    self.text.insert_str(offset.get(), text);
                }
                Effect::Delete { range } => {
                    self.text.drain(range.start().get()..range.end().get());
                }
                Effect::Replace { range, text } => {
                    self.text
                        .replace_range(range.start().get()..range.end().get(), text);
                }
                Effect::SetCursor { offset } => self.cursor = offset.get().min(self.text.len()),
                Effect::ScrollTo { offset } => {
                    self.viewport = ViewportInfo::new(self.line_of(offset.get()), 20, 80);
                }
                // Godot's `_unfold_line`: open the fold that hides the line,
                // or the one its header shows.
                Effect::UnfoldLine { line } => {
                    let l = line.get();
                    self.unfolded.push(l);
                    self.folds
                        .hidden
                        .retain(|&(a, b)| !(a <= l && l <= b) && a != l + 1);
                }
                _ => {}
            }
        }
    }

    fn handle_request(&mut self, _request: &HostRequest) -> RequestDisposition {
        RequestDisposition::Deferred
    }
}

fn model(text: &str, hidden: Vec<(usize, usize)>, keep: bool) -> VimSession<FoldHost> {
    VimSession::with_host(FoldHost::new(text, hidden, keep))
}

fn type_keys(s: &mut VimSession<FoldHost>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key(key);
    }
}

fn host_line(s: &VimSession<FoldHost>) -> usize {
    s.host().line_of(s.host().cursor)
}

const THREE_IN_A_FOLD: &str = "top\nheader {\n  foo a\n  foo b\n  foo c\n}\nend\n";

/// `fo-mapped-n`: three matches in one closed fold, `n` three times reaches
/// each. Each key that ends in the fold opens it, so the next search starts
/// at the match, where Vim (`search.c` `do_search`) would start a search in
/// a closed fold at its end and skip the other two.
#[test]
fn fo_mapped_n_reaches_every_match_in_a_closed_fold() {
    for mapped in [false, true] {
        let mut s = model(THREE_IN_A_FOLD, vec![(2, 4)], true);
        if mapped {
            type_keys(&mut s, ":nnoremap n nzz<CR>");
        }
        s.engine_mut()
            .set_search_pattern("foo", SearchDirection::Forward);
        let mut reached = Vec::new();
        for _ in 0..3 {
            type_keys(&mut s, "n");
            reached.push(host_line(&s));
        }
        assert_eq!(reached, vec![2, 3, 4], "mapped: {mapped}");
        assert_eq!(s.host().unfolded, vec![2], "mapped: {mapped}");
    }
}

/// Without the capability the fold stays closed after the first `n`, and
/// the next search starts past the fold, as v0.10 did.
#[test]
fn fo_mapped_n_without_the_capability_skips_the_fold() {
    let mut s = model(THREE_IN_A_FOLD, vec![(2, 4)], false);
    s.engine_mut()
        .set_search_pattern("foo", SearchDirection::Forward);
    type_keys(&mut s, "n");
    assert_eq!(host_line(&s), 2);
    type_keys(&mut s, "n");
    assert_eq!(host_line(&s), 2, "wraps back to the first match");
    assert!(s.host().unfolded.is_empty());
}

/// `nnoremap Q /foo<CR>x`: the search keeps its place in the fold for the
/// rest of the key, so `x` deletes at the match, and the fold opens when
/// the key ends. (Vim's `x` is `dl`, which `ops.c` `do_pending_operator`
/// widens to the whole closed fold; vim-core's `x` does not.)
#[test]
fn a_mapping_keeps_the_search_target_in_the_fold() {
    let mut s = model("top\nheader\n  a foo\n  b\nend\n", vec![(2, 3)], true);
    type_keys(&mut s, ":nnoremap Q /foo<lt>CR>x<CR>");
    type_keys(&mut s, "Q");
    assert_eq!(s.host().text, "top\nheader\n  a oo\n  b\nend\n");
    assert_eq!(host_line(&s), 2);
    assert_eq!(s.host().unfolded, vec![2]);
}

/// With `zo` in the mapping (Vim's advice in 'foldopen' for mappings), the
/// fold opens mid-key and the next key of the mapping sees it open.
#[test]
fn a_mapping_can_open_the_fold_itself() {
    let mut s = model("top\nheader\n  a foo\n  b\nend\n", vec![(2, 3)], true);
    type_keys(&mut s, ":nnoremap Q /foo<lt>CR>zodd<CR>");
    type_keys(&mut s, "Q");
    assert_eq!(s.host().text, "top\nheader\n  b\nend\n");
    assert_eq!(s.host().unfolded, vec![2]);
}

/// A wrapped line takes the rows `screen_rows` gives: with line 1 on three
/// rows and the fold after it, the 20 rows end at line 47.
#[test]
fn screen_rows_counts_wrapped_rows() {
    let text = sixty();
    let mut s = model(&text, vec![(2, 31)], false);
    s.host_mut().folds.rows = vec![(1, 3)];
    s.engine_mut()
        .set_option(OptionId::ScrollOff, &OptionValue::Unsigned(0));
    type_keys(&mut s, "L");
    assert_eq!(host_line(&s), 47);
    type_keys(&mut s, "M");
    assert_eq!(host_line(&s), 37);
}

// ─────────────────────────────────────────────────────────────────────────────
// `o` and `O` on a closed fold
// ─────────────────────────────────────────────────────────────────────────────

/// `normal.c` `n_opencmd`: `o` opens below a closed fold's last line and
/// `O` above its first, with the header standing for Vim's first fold line.
#[test]
fn o_and_open_around_a_closed_fold() {
    let text = "a\nh\nx\ny\nb\n";
    for (keys, at, want) in [
        ("o", 1, "a\nh\nx\ny\nN\nb\n"),
        ("o", 2, "a\nh\nx\ny\nN\nb\n"),
        ("O", 1, "a\nN\nh\nx\ny\nb\n"),
        ("O", 3, "a\nN\nh\nx\ny\nb\n"),
        ("o", 0, "a\nN\nh\nx\ny\nb\n"),
    ] {
        let mut s = model(text, vec![(2, 3)], false);
        s.host_mut().cursor = [0, 2, 4, 6, 8][at];
        type_keys(&mut s, keys);
        type_keys(&mut s, "N<Esc>");
        assert_eq!(s.host().text, want, "{keys} on line {at}");
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Insert mode
// ─────────────────────────────────────────────────────────────────────────────

/// Entering Insert on a hidden line opens its fold (`edit.c` `edit`,
/// `foldOpenCursor`), as the key ends.
#[test]
fn insert_on_a_hidden_line_opens_its_fold() {
    let mut s = model("a\nh\nx\ny\nb\n", vec![(2, 3)], true);
    s.host_mut().cursor = 4;
    type_keys(&mut s, "i");
    assert_eq!(s.mode(), Mode::Insert);
    assert_eq!(s.host().unfolded, vec![2]);
}

/// A change the host types in Insert mode on a hidden line opens its fold
/// (`edit.c` `stop_arrow`, `foldOpenCursor`: "Always open fold at the
/// cursor line when inserting something"); Godot's typing does not.
#[test]
fn a_host_typed_change_on_a_hidden_line_opens_its_fold() {
    for keep in [false, true] {
        let mut s = model("a\nh\nx\ny\nb\n", vec![(2, 3)], keep);
        s.host_mut().cursor = 2;
        type_keys(&mut s, "A");
        assert!(s.host().unfolded.is_empty());
        let before = s.host().text.clone();
        s.engine_mut().set_shadow_text(before);
        s.host_mut().text.insert(4, 'Z');
        s.host_mut().cursor = 5;
        let _ = s.notify_external_edit(ExternalEdit::new(
            Range::from_raw(4, 4),
            "Z",
            Offset::new(5),
            ExternalEditKind::Insert,
        ));
        let want: Vec<usize> = if keep { vec![2] } else { Vec::new() };
        assert_eq!(s.host().unfolded, want, "keep: {keep}");
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 'foldopen'
// ─────────────────────────────────────────────────────────────────────────────

/// `:set` stores and shows 'foldopen' with Vim's default, and nothing else
/// reads it.
#[test]
fn foldopen_is_stored_and_shown() {
    let mut s = HostSession::new("a\n");
    press(&mut s, ":set fdo?");
    s.take_captured_effects();
    press(&mut s, "<CR>");
    let shown: Vec<String> = s
        .take_captured_effects()
        .into_iter()
        .filter_map(|e| match e {
            Effect::ShowInfo {
                info: InfoMessage::Text(text),
            } => Some(text.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(
        shown,
        vec!["foldopen=block,hor,mark,percent,quickfix,search,tag,undo"]
    );
    press(&mut s, ":set foldopen=jump,search<CR>");
    press(&mut s, ":set fdo+=all<CR>");
    assert_eq!(s.options().foldopen(), "jump,search,all");
}
