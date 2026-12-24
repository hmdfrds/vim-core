//! The undo node of an edit the host made: its time.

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
