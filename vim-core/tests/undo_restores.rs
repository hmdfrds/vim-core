//! What an undo and a redo restore, and that a host which undid the text
//! itself gets the same from `apply_effect` as from a typed `u` or `<C-r>`.

use vim_core::primitives::{LastVisualInfo, NodeId, UndoNavStep};
use vim_test::prelude::*;

const TEXT: &str = "one\nt|wo\nthree four\nfive\n";

/// The nodes the last key's undo or redo names, in the order to apply them.
fn named_nodes(s: &TestSession) -> Vec<NodeId> {
    s.last_effects()
        .iter()
        .flat_map(|effect| match effect {
            Effect::Undo { steps, .. } | Effect::Redo { steps, .. } => steps.as_slice(),
            _ => &[],
        })
        .map(|step| step.node_id)
        .collect()
}

fn change_marks(s: &TestSession) -> [Option<usize>; 3] {
    ['[', ']', '.'].map(|name| s.mark(name))
}

/// The mode `gv` starts and the `(anchor, head)` it selects. Leaves Visual
/// again.
fn gv_area(s: &mut TestSession) -> (Mode, Option<(usize, usize)>) {
    s.feed("gv");
    let area = (s.mode(), s.session().selection_raw());
    s.feed("<Esc>");
    area
}

/// The host applies the text of each node, so the order is part of the
/// result: newest first for an undo, oldest first for a redo.
#[test]
fn undo_and_redo_name_the_nodes_in_the_order_to_apply() {
    let mut s = TestSession::new(TEXT);
    s.feed("xjxjx");
    let made: Vec<NodeId> = s
        .all_effects_flat()
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::EndUndoGroup { node_id } => *node_id,
            _ => None,
        })
        .collect();
    assert_eq!(made.len(), 3);
    let changed = s.text().to_owned();

    s.feed("3u");
    let newest_first: Vec<NodeId> = made.iter().rev().copied().collect();
    assert_eq!(named_nodes(&s), newest_first);
    assert_eq!(s.text(), "one\ntwo\nthree four\nfive\n");

    s.feed("3<C-r>");
    assert_eq!(named_nodes(&s), made);
    assert_eq!(s.text(), changed);
}

/// Undo and redo both put the cursor where it was when the change began
/// (undo.c `u_undoredo()`, `uh_cursor`). A redone delete of the last line
/// leaves it on the line above.
#[test]
fn undo_and_redo_restore_the_cursor() {
    for (keys, undone, redone) in [
        ("onew<Esc>", 5, 5),
        ("Onew<Esc>", 5, 5),
        ("Anew<Esc>", 6, 7),
        ("4Gdd", 20, 9),
    ] {
        let mut s = TestSession::new(TEXT);
        s.feed(keys).feed("G").feed("u");
        assert_eq!(s.cursor_offset(), undone, "{keys} undone");
        s.feed("gg").feed("<C-r>");
        assert_eq!(s.cursor_offset(), redone, "{keys} redone");
    }
}

/// `'[` and `'.` go to the start of the first changed line and `']` to the
/// start of the last one (undo.c `u_undoredo()`, change.c `changed_common()`):
/// one line before `<CR>` split it, and two after.
#[test]
fn undo_and_redo_restore_the_change_marks() {
    let mut s = TestSession::new(TEXT);
    let two_lines = [Some(4), Some(8), Some(4)];
    let last_line = [Some(19); 3];
    s.feed("gUj4Gx").feed("2u");
    assert_eq!(change_marks(&s), two_lines);
    s.feed("2<C-r>");
    assert_eq!(change_marks(&s), last_line);
    s.feed("2u<C-r>");
    assert_eq!(change_marks(&s), two_lines);

    let mut s = TestSession::new(TEXT);
    s.feed("Anew<CR>two<Esc>ggxu").feed("u");
    assert_eq!((s.mark('['), s.mark(']')), (Some(4), Some(4)));
    s.feed("<C-r>");
    assert_eq!(s.text(), "one\ntwonew\ntwo\nthree four\nfive\n");
    assert_eq!((s.mark('['), s.mark(']')), (Some(4), Some(11)));
}

/// With no lines put back, `']` is on the line after the deleted ones, as
/// `'[` is (undo.c `u_undoredo()`).
#[test]
fn redo_of_a_delete_marks_the_line_after_it() {
    let mut s = TestSession::new(TEXT);
    s.feed("dju<C-r>");
    assert_eq!(change_marks(&s), [Some(4); 3]);
}

/// An undone `o` leaves no line, and the marks are on the one below it (undo.c
/// `u_undoredo()`).
#[test]
fn undo_of_an_opened_line_marks_the_line_below() {
    let mut s = TestSession::new(TEXT);
    s.feed("onew<Esc>u");
    assert_eq!((s.mark('['), s.mark(']')), (Some(8), Some(8)));
    s.feed("<C-r>");
    assert_eq!((s.mark('['), s.mark(']')), (Some(8), Some(8)));
}

/// A mark set before the change is swapped with the one after it (undo.c
/// `u_undoredo()`, `uh_namedm`).
#[test]
fn undo_and_redo_restore_a_local_mark() {
    let mut s = TestSession::new(TEXT);
    s.feed("jllmakdd");
    assert_eq!(s.mark('a'), Some(7));
    s.feed("u");
    assert_eq!(s.mark('a'), Some(11));
    s.feed("<C-r>");
    assert_eq!(s.mark('a'), Some(7));
}

/// The redo deletes the marks of the lines it deletes (mark.c
/// `mark_adjust()`), and the undo saved none to bring back.
#[test]
fn redo_of_a_delete_deletes_the_mark_on_the_line() {
    let mut s = TestSession::new(TEXT);
    s.feed("madd");
    assert_eq!(s.mark('a'), None);
    s.feed("u<C-r>");
    assert_eq!(s.mark('a'), None);
}

/// The undo of `o` deletes the line and its mark, and the redo brings the mark
/// back (undo.c `u_undoredo()`, `uh_namedm`).
#[test]
fn undo_of_an_opened_line_deletes_its_mark() {
    let mut s = TestSession::new(TEXT);
    s.feed("onew<Esc>ma").feed("u");
    assert_eq!(s.mark('a'), None);
    s.feed("<C-r>");
    assert_eq!(s.mark('a'), Some(10));
}

/// A mark set after the undo stays on its line (mark.c `mark_adjust()`).
#[test]
fn redo_moves_a_new_mark_with_its_line() {
    let mut s = TestSession::new(TEXT);
    s.feed("ggddu").feed("gg0jma").feed("<C-r>");
    assert_eq!(s.mark('a'), Some(0));
    s.feed("gg0jmbu");
    assert_eq!(s.mark('b'), Some(8));
}

/// Two deletes in one change: the mark on a deleted line goes, and one below
/// them stays on its line.
#[test]
fn redo_of_a_global_delete_deletes_the_marks_on_its_lines() {
    let mut s = TestSession::new("|a1\nb\na2\nc\n");
    s.feed("ma:g/a/d<CR>")
        .feed("u")
        .feed("gg03jmb")
        .feed("<C-r>");
    assert_eq!(s.text(), "b\nc\n");
    assert_eq!(s.mark('a'), None);
    assert_eq!(s.mark('b'), Some(2));
}

/// The Visual area from before the change is swapped with the one after it
/// (undo.c `u_undoredo()`, `uh_visual`).
#[test]
fn undo_and_redo_restore_the_last_visual_area() {
    let mut s = TestSession::new(TEXT);
    s.feed("viw<Esc>jx").feed("gg0<C-v>jl<Esc>").feed("u");
    let word = (Mode::Visual(VisualType::Char), Some((4, 6)));
    assert_eq!(gv_area(&mut s), word);
    s.feed("<C-r>");
    let block = (Mode::Visual(VisualType::Block), Some((0, 5)));
    assert_eq!(gv_area(&mut s), block);
}

/// A change made with no Visual area before it leaves the one set since, on its
/// line, and keeps none itself (undo.c `u_undoredo()`,
/// "uh_visual.vi_start.lnum != 0", and mark.c `mark_adjust()`).
#[test]
fn a_change_without_a_visual_area_keeps_the_live_one() {
    let charwise = |start, end| (Mode::Visual(VisualType::Char), Some((start, end)));
    for (keys, area) in [
        ("xviw<Esc>u", charwise(4, 5)),
        ("xviw<Esc>u<C-r>", charwise(4, 5)),
        // The line of the area moves.
        ("x4Gviw<Esc>u", charwise(19, 22)),
        ("x4Gviw<Esc>u<C-r>", charwise(18, 21)),
        ("Onew<Esc>5Gviw<Esc>u", charwise(19, 22)),
        ("dd3Gviw<Esc>u<C-r>", charwise(15, 18)),
        // Set after the undo, so the redo has nothing older to bring back.
        ("xviw<Esc>u4Gviw<Esc><C-r>", charwise(18, 21)),
        ("xviw<Esc>u4Gviw<Esc><C-r>u", charwise(19, 22)),
        // Over several changes, and over changes of several nodes.
        ("xxxviw<Esc>3u", charwise(4, 4)),
        ("xxx4Gviw<Esc>g-g-g-", charwise(19, 22)),
        ("xxx4Gviw<Esc>:undo 0<CR>", charwise(19, 22)),
        ("xxx4Gviw<Esc>:undo 0<CR>:undo 2<CR>", charwise(17, 20)),
        ("x:undojoin|normal x<CR>4Gviw<Esc>u", charwise(19, 22)),
        ("x:undojoin|normal viwyx<CR>4Gviw<Esc>u", charwise(19, 22)),
        (
            "x:undojoin|normal viwyx<CR>4Gviw<Esc>u<C-r>",
            charwise(17, 20),
        ),
        (
            "x:undojoin|normal viwyx<CR>4GV<Esc>u",
            (Mode::Visual(VisualType::Line), Some((19, 19))),
        ),
        (":1m2<CR>4Gviw<Esc>u", charwise(19, 22)),
        // The line of the area is gone: the one below it.
        (
            "onew<Esc>V<Esc>u",
            (Mode::Visual(VisualType::Line), Some((8, 8))),
        ),
    ] {
        let mut s = TestSession::new(TEXT);
        s.feed(keys);
        assert_eq!(gv_area(&mut s), area, "{keys}");
    }
}

/// What a typed `u` or `<C-r>` leaves behind.
#[derive(Debug, PartialEq)]
struct Left {
    text: String,
    cursor: usize,
    current: NodeId,
    sequence: u64,
    change_marks: [Option<usize>; 3],
    local_mark: Option<usize>,
    visual_marks: [Option<usize>; 2],
    last_visual: Option<LastVisualInfo>,
    changelist: Option<(Vec<usize>, usize)>,
    jumplist: Option<(Vec<usize>, usize)>,
    selections: Vec<SelectionRange>,
    primary: usize,
}

fn left(s: &TestSession) -> Left {
    let state = s.session().engine().state();
    let selections = state.multi_cursor().selections();
    Left {
        text: s.text().to_owned(),
        cursor: s.cursor_offset(),
        current: state.undo_tree().current(),
        sequence: state.undo_tree().current_info().sequence(),
        change_marks: change_marks(s),
        local_mark: s.mark('a'),
        visual_marks: ['<', '>'].map(|name| s.mark(name)),
        last_visual: state.last_visual(),
        changelist: s.changelist(),
        jumplist: s.jumplist(),
        selections: selections.ranges().to_vec(),
        primary: selections.primary_index(),
    }
}

#[derive(Clone, Copy)]
enum Move {
    Undo,
    Redo,
}

/// The jump a typed `u` or `<C-r>` records before its undo (undo.c
/// `u_undoredo()`, `setpcmark()`). It is no part of the undo effect, and
/// `apply_effect` has no text to find a jump on the same line with.
fn host_pushes_jump(s: &mut TestSession) {
    let offset = Offset::new(s.cursor_offset());
    let text = s.text().to_owned();
    let engine = s.session_mut().engine_mut();
    let buffer = engine.state().current_buffer_id();
    engine
        .jump_list_mut()
        .push_checked(offset, buffer, |at| text[..at.get()].matches('\n').count());
    engine.marks_mut().set_previous_position(offset);
}

/// Undo or redo as a host does that owns the text: it reports its cursor,
/// applies the nodes the tree names, puts its cursor where the tree says, and
/// hands the engine the effect with no steps.
fn host_moves(s: &mut TestSession, to: Move, count: u32) {
    let cursor = s.cursor_offset();
    let (engine, host) = s.session_mut().engine_and_host_mut();
    engine.sync_primary_cursor(cursor);
    let mut tree = engine.undo_tree().clone();
    let mut marks = engine.state().marks().clone();
    let mut last_visual = engine.state().last_visual();
    let mut steps = Vec::new();
    let mut left = count;
    while left > 0 {
        let undone = tree.current();
        let (node_id, step) = match to {
            Move::Undo => (undone, tree.undo(&mut marks, &mut last_visual)),
            Move::Redo => {
                let step = tree.redo(&mut marks, &mut last_visual);
                (tree.current(), step)
            }
        };
        let step = step.expect("a node");
        steps.push(UndoNavStep {
            node_id,
            cursors: step.cursors().iter().copied().collect(),
        });
        // A change can take several nodes.
        left -= u32::from(!step.goes_on());
    }
    let effect = |steps| match to {
        Move::Undo => Effect::Undo { count, steps },
        Move::Redo => Effect::Redo { count, steps },
    };
    vim_core::execution::VimHost::apply_effects(host, &[effect(steps)]);
    engine.apply_effect(&effect(Vec::new()));
    let text = s.text().to_owned();
    s.session_mut().set_shadow_text(text);
}

/// Two sessions after the same keys: one to type in, one for the host.
fn pair(new: impl Fn() -> TestSession, keys: &str) -> (TestSession, TestSession) {
    let (mut typed, mut host) = (new(), new());
    typed.feed(keys);
    host.feed(keys);
    assert_eq!(left(&host), left(&typed));
    (typed, host)
}

#[test]
fn apply_effect_moves_like_typed_keys_on_a_line_of_changes() {
    let keys = "jmaviw<Esc>ggddGonew<Esc>ggV<Esc>G2g;";
    let (mut typed, mut host) = pair(|| TestSession::new(TEXT), keys);

    let before = left(&typed);
    typed.feed("u");
    host_pushes_jump(&mut host);
    host_moves(&mut host, Move::Undo, 1);
    assert_ne!(left(&typed), before);
    assert_eq!(left(&host), left(&typed));

    typed.feed("u");
    host_pushes_jump(&mut host);
    host_moves(&mut host, Move::Undo, 1);
    assert_eq!(left(&host), left(&typed));

    typed.feed("<C-r>");
    host_pushes_jump(&mut host);
    host_moves(&mut host, Move::Redo, 1);
    assert_eq!(left(&host), left(&typed));
}

/// One change of two nodes, by `:m` and by `:undojoin`.
#[test]
fn apply_effect_moves_like_typed_keys_over_joined_nodes() {
    for keys in ["x:1m3<CR>", "x:4m1<CR>", "Gkx:undojoin|normal 2Gx<CR>"] {
        let (mut typed, mut host) = pair(|| TestSession::new(TEXT), keys);
        for (key, to) in [("u", Move::Undo), ("<C-r>", Move::Redo), ("u", Move::Undo)] {
            typed.feed(key);
            host_pushes_jump(&mut host);
            host_moves(&mut host, to, 1);
            assert_eq!(left(&host), left(&typed), "{keys} {key}");
        }
    }
}

/// The change has no Visual area, and the live one stays.
#[test]
fn apply_effect_keeps_the_last_visual_area_as_typed_keys_do() {
    for keys in ["x4Gviw<Esc>", "x:undojoin|normal viwyx<CR>4Gviw<Esc>"] {
        let (mut typed, mut host) = pair(|| TestSession::new(TEXT), keys);
        for (key, to) in [("u", Move::Undo), ("<C-r>", Move::Redo), ("u", Move::Undo)] {
            typed.feed(key);
            host_pushes_jump(&mut host);
            host_moves(&mut host, to, 1);
            assert_eq!(left(&host), left(&typed), "{keys} {key}");
            assert!(left(&host).last_visual.is_some(), "{keys} {key}");
        }
    }
}

/// The host finds its way with `goto_sequence()`, and asks again after its
/// undo.
#[test]
fn apply_effect_moves_like_typed_keys_to_another_branch() {
    let keys = "jmaviw<Esc>ggddGonew<Esc>2uggxV<Esc>";
    let (mut typed, mut host) = pair(|| TestSession::new(TEXT), keys);

    typed.feed("u:undo 2<CR>");
    let tree = host.session_mut().engine_mut().undo_tree_mut();
    let (undo, redo, _) = tree.goto_sequence(2).expect("node 2");
    assert_eq!((undo, redo), (1, 2));
    host_pushes_jump(&mut host);
    host_moves(&mut host, Move::Undo, undo);
    let tree = host.session_mut().engine_mut().undo_tree_mut();
    let (undo, redo, _) = tree.goto_sequence(2).expect("node 2");
    assert_eq!((undo, redo), (0, 2));
    host_moves(&mut host, Move::Redo, redo);
    assert_eq!(left(&host).sequence, 2);
    assert_eq!(left(&host), left(&typed));
}

#[test]
fn apply_effect_moves_like_typed_keys_with_two_cursors() {
    let new = || TestSession::new_multi("|1one two\n|2three four\n");
    let (mut typed, mut host) = pair(new, "ciwX<Esc>w");
    let before = left(&typed);
    assert_eq!(before.selections.len(), 2);

    typed.feed("u");
    host_pushes_jump(&mut host);
    host_moves(&mut host, Move::Undo, 1);
    assert_ne!(left(&typed).selections, before.selections);
    assert_eq!(left(&typed).selections.len(), 2);
    assert_eq!(left(&host), left(&typed));

    typed.feed("<C-r>");
    host_pushes_jump(&mut host);
    host_moves(&mut host, Move::Redo, 1);
    assert_eq!(left(&host), left(&typed));
}

/// `:undo N` goes down the branch of change N (undo.c `undo_time()`).
#[test]
fn undo_n_reaches_a_change_on_another_branch() {
    let mut s = TestSession::new(TEXT);
    s.feed("xux:undo 1<CR>");
    assert_eq!(left(&s).sequence, 1);
}

/// The undo alone is not all of a typed `u`: a host that applies only it
/// records no jump.
#[test]
fn an_undo_effect_alone_records_no_jump() {
    let (mut typed, mut host) = pair(|| TestSession::new(TEXT), "xG");
    typed.feed("u");
    host_moves(&mut host, Move::Undo, 1);
    assert_eq!(typed.jumplist(), Some((vec![6, 24], 2)));
    assert_eq!(host.jumplist(), Some((vec![6], 1)));
}
