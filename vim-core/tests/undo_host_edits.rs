//! The undo node of an edit the host made: its time and its last Visual area.

use vim_core::execution::{ExternalEdit, ExternalEditKind, VimEngine, VimHost};
use vim_core::primitives::{NodeId, Range, UndoCursorStrategy};
use vim_core::state::NodeInfo;
use vim_test::prelude::*;

const TEXT: &str = "one\nt|wo\nthree four\nfive\n";

/// Bytes `start..end` are replaced by the text.
type Edit = (usize, usize, &'static str);

fn edit_of((start, end, text): Edit, kind: ExternalEditKind) -> ExternalEdit {
    let deleted = Range::new(Offset::new(start), Offset::new(end));
    ExternalEdit::new(deleted, text, Offset::new(start + text.len()), kind)
}

/// The host reports `edits` with `report`, makes them, the last one first, and
/// keeps the texts of the nodes that makes.
fn host_makes(s: &mut TestSession, edits: &[Edit], report: impl FnOnce(&mut VimEngine)) -> NodeId {
    const BEGIN: Effect = Effect::BeginUndoGroup {
        cursor_strategy: UndoCursorStrategy::FirstEdit,
    };
    let before = s.text().to_owned();
    let (engine, host) = s.session_mut().engine_and_host_mut();
    engine.set_shadow_text(before);
    report(engine);
    let cut = engine.take_last_force_committed_node();
    let node = engine.take_last_external_edit_node().expect("a node");
    let mut effects = Vec::new();
    effects.extend(cut.map(|node| Effect::EndUndoGroup {
        node_id: Some(node),
    }));
    effects.push(BEGIN);
    effects.extend(edits.iter().rev().map(|&(start, end, text)| {
        let range = Range::new(Offset::new(start), Offset::new(end));
        let text = text.into();
        Effect::Replace { range, text }
    }));
    effects.push(Effect::EndUndoGroup {
        node_id: Some(node),
    });
    effects.extend(cut.map(|_| BEGIN));
    VimHost::apply_effects(host, &effects);
    node
}

fn host_edit(s: &mut TestSession, edit: Edit) -> NodeId {
    host_makes(s, &[edit], |engine| {
        let _ = engine.apply_external_edit(edit_of(edit, ExternalEditKind::HostDrift));
    })
}

fn host_batch(s: &mut TestSession, edits: &[Edit]) -> NodeId {
    let deleted: Vec<String> = edits
        .iter()
        .map(|&(start, end, _)| s.text()[start..end].to_owned())
        .collect();
    host_makes(s, edits, |engine| {
        let deleted: Vec<&str> = deleted.iter().map(String::as_str).collect();
        let edits = edits
            .iter()
            .map(|&edit| edit_of(edit, ExternalEditKind::Refactor))
            .collect();
        let _ = engine.apply_external_edits_batch(edits, &deleted);
    })
}

/// An edit made while Insert goes on, which the session keeps the texts of.
fn edit_in_insert(s: &mut TestSession, edit: Edit, kind: ExternalEditKind) {
    let (start, end, text) = edit;
    let before = s.text().to_owned();
    let session = s.session_mut();
    session.set_shadow_text(before);
    session.apply_external_edit(start, end - start, text);
    let _ = session.notify_external_edit_host(edit_of(edit, kind));
}

fn current(s: &TestSession) -> NodeId {
    s.session().engine().undo_tree().current()
}

fn info(s: &TestSession, node: NodeId) -> NodeInfo {
    let tree = s.session().engine().undo_tree();
    tree.node_info(node).expect("a live node")
}

fn at(s: &mut TestSession, time: u64) -> &mut TestSession {
    s.session_mut().engine_mut().set_undo_timestamp(time);
    s
}

const TYPED: &str = "one\nwo\nthree four\nfive\n";
const EDITED: &str = "one\nwo\nthree four!\nfive\n";
const BATCHED: &str = "ONE\nwo\nthree four!\nFIVE\n";

/// A typed change, a host edit and a batch, at the times given.
fn three_changes(times: [u64; 3]) -> TestSession {
    let mut s = TestSession::new("one\n|two\nthree four\nfive\n");
    at(&mut s, times[0]).feed("x");
    assert_eq!(s.text(), TYPED);
    host_edit(at(&mut s, times[1]), (17, 17, "!"));
    assert_eq!(s.text(), EDITED);
    host_batch(at(&mut s, times[2]), &[(0, 3, "ONE"), (19, 23, "FIVE")]);
    assert_eq!(s.text(), BATCHED);
    s
}

/// undo.c `undo_time()`: the closest change to the time wanted, and going back
/// stops above it. The time counts from one second after the newest change
/// (`u_savecommon()`), or from that of the change undone last (`u_undoredo()`).
#[test]
fn navigation_by_time_goes_over_host_edits() {
    for (keys, text) in [
        (":earlier 100s<CR>", EDITED),
        (":earlier 900s<CR>", TYPED),
        (":earlier 5000s<CR>", "one\ntwo\nthree four\nfive\n"),
        (":undo 0<CR>:later 900s<CR>", EDITED),
        (":undo 0<CR>:later 2000s<CR>", BATCHED),
        (":earlier 900s<CR>:later 1000s<CR>", BATCHED),
    ] {
        let mut s = three_changes([1000, 2000, 3000]);
        at(&mut s, 4000).feed(keys);
        assert_eq!(s.text(), text, "{keys}");
    }
}

/// With no clock no change has a time, a host edit as little as a typed one.
#[test]
fn a_host_edit_has_no_time_without_a_clock() {
    let mut s = three_changes([0; 3]);
    s.feed(":earlier 5s<CR>");
    assert_eq!(s.text(), BATCHED);
    s.feed(":undo 0<CR>:later 5s<CR>");
    assert_eq!(s.text(), "one\ntwo\nthree four\nfive\n");
    let times: Vec<u64> = (1..=3)
        .map(|id| info(&s, NodeId::new(id)).timestamp())
        .collect();
    assert_eq!(times, [0; 3]);
}

/// The text typed before an edit that ends the Insert's group, the edit and
/// the text typed after it all have the time.
#[test]
fn an_edit_inside_an_insert_has_the_time() {
    let mut s = TestSession::new(TEXT);
    at(&mut s, 1000).feed("Anew");
    edit_in_insert(at(&mut s, 2000), (0, 3, "ONE"), ExternalEditKind::Refactor);
    at(&mut s, 3000).feed("er<Esc>");
    let times: Vec<u64> = (1..=3)
        .map(|id| info(&s, NodeId::new(id)).timestamp())
        .collect();
    assert_eq!(times, [2000, 2000, 3000]);

    let mut s = TestSession::new(TEXT);
    at(&mut s, 1000).feed("Anew");
    let batch = [(0, 3, "ONE"), (11, 16, "THREE")];
    let node = host_batch(at(&mut s, 2000), &batch);
    assert_eq!(info(&s, node).timestamp(), 2000);
}

/// The mode `gv` starts and the `(anchor, head)` it selects.
fn gv_area(s: &mut TestSession) -> (Mode, Option<(usize, usize)>) {
    s.feed("gv");
    let area = (s.mode(), s.session().selection_raw());
    s.feed("<Esc>");
    area
}

const WORD: (Mode, Option<(usize, usize)>) = (Mode::Visual(VisualType::Char), Some((4, 6)));
const BLOCK: (Mode, Option<(usize, usize)>) = (Mode::Visual(VisualType::Block), Some((0, 5)));

/// With `WORD` the last area before `changes` and `BLOCK` after them, each
/// undo and redo swaps them (undo.c `u_undoredo()`, `uh_visual`, which
/// `u_savecommon()` saves with every change).
fn swaps_the_visual_area(name: &str, steps: usize, changes: impl FnOnce(&mut TestSession)) {
    let mut s = TestSession::new(TEXT);
    s.feed("viw<Esc>4G");
    changes(&mut s);
    assert_eq!(s.mode(), Mode::Normal, "{name}");
    s.feed("gg0<C-v>jl<Esc>");
    let changed = s.text().to_owned();
    for _ in 0..steps {
        s.feed("u");
        assert_eq!(gv_area(&mut s), WORD, "{name}, undone");
    }
    assert_eq!(s.text(), "one\ntwo\nthree four\nfive\n", "{name}");
    s.feed(&"<C-r>".repeat(steps));
    assert_eq!(s.text(), changed, "{name}");
    assert_eq!(gv_area(&mut s), BLOCK, "{name}, redone");
}

#[test]
fn undo_and_redo_of_a_host_edit_restore_the_last_visual_area() {
    swaps_the_visual_area("typed", 1, |s| {
        s.feed("x");
    });
    swaps_the_visual_area("host edit", 1, |s| {
        host_edit(s, (19, 23, "FIVE"));
    });
    swaps_the_visual_area("batch", 1, |s| {
        host_batch(s, &[(8, 13, "THREE"), (19, 23, "FIVE")]);
    });
}

#[test]
fn undo_and_redo_of_an_edit_in_an_insert_restore_the_last_visual_area() {
    swaps_the_visual_area("completion", 1, |s| {
        s.feed("Aab");
        edit_in_insert(s, (23, 25, "abcd"), ExternalEditKind::Completion);
        s.feed("e<Esc>");
        assert_eq!(s.text(), "one\ntwo\nthree four\nfiveabcde\n");
    });
    swaps_the_visual_area("refactor", 3, |s| {
        s.feed("Aab");
        edit_in_insert(s, (8, 13, "THREE"), ExternalEditKind::Refactor);
        s.feed("cd<Esc>");
        assert_eq!(s.text(), "one\ntwo\nTHREE four\nfiveabcd\n");
    });
}

#[test]
fn undo_of_a_batch_in_an_insert_restores_the_last_visual_area() {
    swaps_the_visual_area("batch", 3, |s| {
        s.feed("Aab");
        host_batch(s, &[(8, 13, "THREE"), (14, 18, "FOUR")]);
        s.feed("cd<Esc>");
    });
}

/// The text typed after an edit that ended the Insert's group is a change with
/// its own marks (undo.c `u_undoredo()`, `uh_namedm`).
#[test]
fn undo_of_the_text_typed_after_an_edit_restores_a_local_mark() {
    let mut s = TestSession::new(TEXT);
    s.feed("4GmaA");
    edit_in_insert(&mut s, (0, 3, "zero"), ExternalEditKind::Refactor);
    s.feed("x<Esc>ggmau");
    assert_eq!(s.text(), "zero\ntwo\nthree four\nfive\n");
    assert_eq!(s.mark('a'), Some(21));
}

/// Both nodes of a change of two say so, before and after its undo.
#[test]
fn a_node_says_that_its_change_goes_on() {
    for keys in ["x:1m3<CR>", "xx:undojoin|normal x<CR>"] {
        let mut s = TestSession::new(TEXT);
        s.feed(keys);
        let second = current(&s);
        let first = info(&s, second).parent().expect("a parent");
        let before = info(&s, first).parent().expect("a change before");
        let check = |s: &TestSession, when: &str| {
            let of = |node| (info(s, node).joined(), info(s, node).goes_on());
            assert_eq!(of(before), (false, false), "{keys} {when}");
            assert_eq!(of(first), (false, true), "{keys} {when}");
            assert_eq!(of(second), (true, false), "{keys} {when}");
        };
        check(&s, "made");
        s.feed("u");
        assert_eq!(current(&s), before, "{keys}");
        check(&s, "undone");
        s.feed("<C-r>");
        assert_eq!(current(&s), second, "{keys}");
        check(&s, "redone");

        let host = host_edit(&mut s, (0, 0, "!"));
        check(&s, "with a host edit after it");
        assert!(!info(&s, host).joined() && !info(&s, host).goes_on());
        s.feed("u");
        assert_eq!(current(&s), second, "{keys}");
    }
}
