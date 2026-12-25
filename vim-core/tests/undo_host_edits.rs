//! The undo node of an edit the host made: its time, its last Visual area, and
//! where its undo leaves things when it stands for part of a Vim change.

use vim_core::execution::{ExternalEdit, ExternalEditKind, VimEngine, VimHost};
use vim_core::primitives::{
    LastVisualInfo, MarkName, NodeId, Range, UndoCursorStrategy, UndoNavStep,
};
use vim_core::state::NodeInfo;
use vim_test::prelude::*;

const TEXT: &str = "one\nt|wo\nthree four\nfive\n";

/// Bytes `start..end` are replaced by the text.
type Edit<'a> = (usize, usize, &'a str);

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

fn host_edit_for(s: &mut TestSession, edit: Edit, node: NodeId) -> NodeId {
    host_makes(s, &[edit], |engine| {
        let _ = engine.apply_external_edit_for(edit_of(edit, ExternalEditKind::HostDrift), node);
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

/// The first area of the buffer is set when Visual ends, after the edit in it.
#[test]
fn undo_of_a_host_edit_in_visual_keeps_the_area() {
    let mut s = TestSession::new(TEXT);
    s.feed("viw");
    host_edit(&mut s, (19, 19, "# "));
    s.feed("<Esc>u");
    assert_eq!(s.text(), "one\ntwo\nthree four\nfive\n");
    assert_eq!(gv_area(&mut s), WORD);
    s.feed("<C-r>");
    assert_eq!(gv_area(&mut s), WORD);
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

/// The host tells the selection it has, then makes the edit.
fn host_edit_in_visual(s: &mut TestSession, edit: Edit) -> NodeId {
    let selection = selected(s);
    host_makes(s, &[edit], |engine| {
        engine.set_selection_before_edit(selection);
        let _ = engine.apply_external_edit(edit_of(edit, ExternalEditKind::HostDrift));
    })
}

fn selected(s: &TestSession) -> SelectionRange {
    let (anchor, head) = s.session().selection_raw().expect("a selection");
    SelectionRange::new(Offset::new(anchor), Offset::new(head))
}

fn host_selects(s: &mut TestSession, anchor: usize, head: usize) {
    let (anchor, head) = (Offset::new(anchor), Offset::new(head));
    let shape = vim_core::primitives::SelectionShape::Char;
    let effects = [
        Effect::SetCursor { offset: head },
        Effect::SetSelection {
            anchor,
            head,
            shape,
        },
    ];
    VimHost::apply_effects(s.session_mut().host_mut(), &effects);
}

fn visual_marks(s: &TestSession) -> [Option<usize>; 2] {
    ['<', '>'].map(|name| s.mark(name))
}

const AREAS: &str = "zero\n\tone t|wo three\nfour five six\nseven\n";

/// The host makes the change of a typed operator: the undo and the redo leave
/// the marks and what `gv` selects as those of the operator do (ops.c
/// `do_pending_operator()`, undo.c `u_undoredo()`).
#[test]
fn a_host_edit_in_visual_is_undone_as_an_operator() {
    for select in [
        "viw", "vj", "vbb", "Vj", "Vk", "<C-v>ll", "0<C-v>jl", "<C-v>j$",
    ] {
        for older in ["", "ggviw<Esc>2G06l"] {
            let start = || {
                let mut s = TestSession::new(AREAS);
                // `$` and `<Esc>` leave the cursor on the line break.
                s.disable_invariants();
                s.feed(older).feed(select);
                s
            };
            let tag = format!("{older:?} {select}");
            let (mut typed, mut host) = (start(), start());
            assert_eq!(selected(&host), selected(&typed), "{tag}");
            typed.feed("U");
            let (start, end, new_end) = changed(host.text(), typed.text());
            let upper = typed.text()[start..new_end].to_owned();
            host_edit_in_visual(&mut host, (start, end, &upper));
            assert_eq!(host.mode(), typed_mode(select), "{tag}: Visual goes on");
            host.feed("<Esc>");
            // Visual ends after the edit, and with it these are set.
            let left = visual_marks(&host);

            for key in ["u", "<C-r>", "u"] {
                typed.feed(key);
                host.feed(key);
                assert_eq!(host.text(), typed.text(), "{tag} {key}");
                let expected = if key == "u" {
                    visual_marks(&typed)
                } else {
                    left
                };
                assert_eq!(visual_marks(&host), expected, "{tag} {key}");
            }
            assert_eq!(gv_area(&mut host), gv_area(&mut typed), "{tag}");
        }
    }
}

/// The changed bytes: start, end in `old`, end in `new`.
fn changed(old: &str, new: &str) -> (usize, usize, usize) {
    let same = |(a, b): &(u8, u8)| a == b;
    let start = old.bytes().zip(new.bytes()).take_while(same).count();
    let tail = old.bytes().rev().zip(new.bytes().rev());
    let tail = tail.take_while(same).count();
    (start, old.len() - tail, new.len() - tail)
}

fn typed_mode(select: &str) -> Mode {
    let mut s = TestSession::new(AREAS);
    s.feed(select);
    s.mode()
}

/// The area is the one on the text before the edit, wherever the edit is.
#[test]
fn undo_of_a_host_edit_in_visual_restores_the_area_before_it() {
    let edits: [(&str, &[Edit]); 9] = [
        ("before it on the line", &[(6, 6, "# ")]),
        ("inside", &[(11, 12, "xyz")]),
        ("at its start", &[(10, 10, "é")]),
        ("after it on the line", &[(19, 19, " end")]),
        ("a line above", &[(0, 0, "new\n")]),
        ("the line above goes", &[(0, 5, "")]),
        ("its line goes", &[(5, 20, "")]),
        ("a batch around it", &[(6, 6, "#"), (20, 20, "#")]),
        ("no text", &[(3, 3, "")]),
    ];
    for select in ["viw", "vb", "vj", "vk", "V", "Vk", "<C-v>jl", "<C-v>j$"] {
        // `$` and `<Esc>` leave the cursor on the line break.
        let mut s = TestSession::new(AREAS);
        s.disable_invariants();
        s.feed(select).feed("~u");
        let typed = (visual_marks(&s), gv_area(&mut s));
        for (name, edits) in edits {
            let mut s = TestSession::new(AREAS);
            s.disable_invariants();
            s.feed("Gviw<Esc>2G06l").feed(select);
            let selection = selected(&s);
            host_makes(&mut s, edits, |engine| {
                engine.set_selection_before_edit(selection);
                let edits = edits
                    .iter()
                    .map(|&edit| edit_of(edit, ExternalEditKind::Refactor))
                    .collect();
                let _ = engine.apply_external_edits_batch(edits, &["", ""]);
            });
            // The host's selection after the edit is not the area.
            host_selects(&mut s, 0, 0);
            s.feed("<Esc>u");
            let undone = (visual_marks(&s), gv_area(&mut s));
            assert_eq!(undone, typed, "{select}, {name}");
        }
    }
}

/// The cursor goes back to the end it was on, in a block too (normal.c
/// `nv_gv_cmd()`: "tpos = curbuf->b_visual.vi_end").
#[test]
fn undo_of_a_host_edit_keeps_the_direction_of_the_area() {
    for select in ["vb", "Vk", "<C-v>k"] {
        let mut s = TestSession::new(AREAS);
        s.feed(select);
        let cursor_line = s.cursor_line_col().0;
        host_edit_in_visual(&mut s, (20, 20, "#"));
        s.feed("<Esc>uGgv");
        assert_eq!(s.cursor_line_col().0, cursor_line, "{select}");
        let start = s.mark('<').expect("a mark");
        assert!(s.cursor_offset() <= start.max(5), "{select}");
    }
}

/// `viw` on `beta`, then the host comments the line out: the selection moves
/// with the text, and the undo brings back the one from before.
#[test]
fn undo_and_redo_of_a_comment_put_before_the_area() {
    let mut s = TestSession::new("\tvar alpha = 1\n\tvar |beta = alpha + 2");
    s.feed("viw");
    let before = selected(&s);
    host_edit_in_visual(&mut s, (16, 16, "#"));
    let (anchor, head) = (before.anchor().get() + 1, before.head().get() + 1);
    host_selects(&mut s, anchor, head);
    s.feed("<Esc>u");
    let old = (before.anchor().get(), before.head().get());
    assert_eq!(visual_marks(&s), [Some(old.0), Some(old.1)]);
    s.feed("<C-r>");
    assert_eq!(visual_marks(&s), [Some(anchor), Some(head)]);
    s.feed("u");
    let charwise = Mode::Visual(VisualType::Char);
    assert_eq!(gv_area(&mut s), (charwise, Some(old)));
}

#[test]
fn undo_of_a_host_edit_in_visual_restores_the_newer_area() {
    let mut s = TestSession::new("one\n\tvar |beta = 2\nthree\nfour\n");
    s.feed("4Gviw<Esc>2G05lviw");
    host_edit_in_visual(&mut s, (5, 5, "#"));
    // While Visual goes on, `gv` changes to the area before it.
    let live = s.session().engine().state().last_visual();
    assert_eq!(live.map(LastVisualInfo::columns), Some(3));
    assert_eq!(visual_marks(&s), [Some(25), Some(28)]);
    s.feed("<Esc>u");
    let charwise = Mode::Visual(VisualType::Char);
    assert_eq!(gv_area(&mut s), (charwise, Some((9, 12))));
}

#[test]
fn every_kind_of_host_edit_takes_the_area() {
    type Report = fn(&mut VimEngine, ExternalEdit);
    let reports: [(&str, Report); 4] = [
        ("plain", |e, edit| drop(e.apply_external_edit(edit))),
        ("part of a node", |e, edit| {
            drop(e.apply_external_edit_for(edit, NodeId::new(1)));
        }),
        ("recording", |e, edit| {
            drop(e.apply_external_edit_with_recording(edit, ""));
        }),
        ("batch", |e, edit| {
            let last = edit_of((23, 23, "!"), ExternalEditKind::HostDrift);
            drop(e.apply_external_edits_batch(vec![edit, last], &["", ""]));
        }),
    ];
    for (name, report) in reports {
        let mut s = TestSession::new(TEXT);
        s.feed("xu4Gviw<Esc>2G0viw");
        let selection = selected(&s);
        let edits: &[Edit] = if name == "batch" {
            &[(0, 0, "# "), (23, 23, "!")]
        } else {
            &[(0, 0, "# ")]
        };
        host_makes(&mut s, edits, |engine| {
            engine.set_selection_before_edit(selection);
            report(engine, edit_of((0, 0, "# "), ExternalEditKind::HostDrift));
        });
        s.feed("<Esc>u");
        assert_eq!(gv_area(&mut s), WORD, "{name}");
    }
}

/// In Select the area is the same, and `gv` starts Visual.
#[test]
fn undo_of_a_host_edit_in_select_restores_the_area() {
    let mut s = TestSession::new(TEXT);
    s.feed("4Gviw<Esc>2G0viw<C-g>");
    assert_eq!(s.mode(), Mode::Select(VisualType::Char));
    host_edit_in_visual(&mut s, (0, 0, "# "));
    s.feed("<Esc>u");
    assert_eq!(gv_area(&mut s), WORD);
}

/// A selection told and then dropped by `drop_it`: the undo of the edit after
/// it restores the live area.
fn takes_nothing(name: &str, drop_it: impl FnOnce(&mut TestSession, SelectionRange)) {
    let mut s = TestSession::new(TEXT);
    // It ends in a Visual mode the host has no selection for.
    s.disable_invariants();
    s.feed("4Gviw<Esc>2G0viw");
    let text = s.text().to_owned();
    s.session_mut().engine_mut().set_shadow_text(text);
    let told = SelectionRange::new(Offset::new(9), Offset::new(11));
    drop_it(&mut s, told);
    // Not with a key, which drops it too.
    let engine = s.session_mut().engine_mut();
    engine.set_mode(Mode::Visual(VisualType::Char));
    let live = visual_marks(&s);
    let edit = edit_of((0, 0, "# "), ExternalEditKind::HostDrift);
    let _ = s.session_mut().engine_mut().apply_external_edit(edit);
    assert_eq!(marks_after_undo(&mut s), live, "{name} left it");
}

#[test]
fn a_selection_told_is_dropped_when_it_is_stale() {
    fn tell(s: &mut TestSession, selection: SelectionRange) {
        let text = s.text().to_owned();
        let engine = s.session_mut().engine_mut();
        engine.set_shadow_text(text);
        engine.set_selection_before_edit(selection);
    }
    fn report(s: &mut TestSession, edits: Vec<ExternalEdit>) {
        let deleted = vec![""; edits.len()];
        let engine = s.session_mut().engine_mut();
        let _ = engine.apply_external_edits_batch(edits, &deleted);
    }
    let nothing = |at| edit_of((at, at, ""), ExternalEditKind::HostDrift);

    takes_nothing("nothing told", |_, _| {});
    takes_nothing("a key", |s, selection| {
        tell(s, selection);
        s.feed("l");
    });
    takes_nothing("a key held behind a file request", |s, selection| {
        s.feed("<Esc>:w<CR>");
        tell(s, selection);
        s.feed("l");
        assert!(s.session().holds_keys());
    });
    takes_nothing("an edit of no text", |s, selection| {
        tell(s, selection);
        report(s, vec![nothing(0)]);
    });
    takes_nothing("a batch of no text", |s, selection| {
        tell(s, selection);
        report(s, vec![nothing(0), nothing(9)]);
    });
    takes_nothing("a batch of no edits", |s, selection| {
        tell(s, selection);
        report(s, Vec::new());
    });
    takes_nothing("another text", |s, selection| {
        tell(s, selection);
        let text = s.text().to_owned();
        s.session_mut().engine_mut().set_shadow_text(text);
    });
    takes_nothing("a caret the host reports", |s, selection| {
        tell(s, selection);
        let _ = s
            .session_mut()
            .apply_host_cursor(Offset::new(5), vim_core::execution::HostCursorCause::Other);
    });
    takes_nothing("a click", |s, selection| {
        tell(s, selection);
        let _ = s.session_mut().process_click(5);
    });
    takes_nothing("a drag", |s, selection| {
        tell(s, selection);
        let shape = vim_core::primitives::SelectionShape::Char;
        let _ = s.session_mut().process_mouse_selection(5, 6, shape);
    });
    takes_nothing("a host result", |s, selection| {
        tell(s, selection);
        let id = vim_core::execution::HostRequestId::new(99);
        let result = vim_core::execution::HostResult::Success { id, message: None };
        let _ = s.session_mut().engine_mut().complete_host_request(&result);
    });
    takes_nothing("a reset", |s, selection| {
        tell(s, selection);
        s.session_mut().engine_mut().reset();
    });
    takes_nothing("an edit in Normal", |s, selection| {
        s.feed("<Esc>4Gviw<Esc>2G0");
        tell(s, selection);
        report(s, vec![nothing(0)]);
    });
}

#[test]
fn a_selection_told_is_dropped_with_the_buffer() {
    takes_nothing("a buffer left and entered", |s, selection| {
        let engine = s.session_mut().engine_mut();
        let state = engine.on_buffer_leave(4);
        engine.set_selection_before_edit(selection);
        engine.on_buffer_enter(state);
    });
    takes_nothing("a buffer left", |s, selection| {
        let engine = s.session_mut().engine_mut();
        engine.set_selection_before_edit(selection);
        let state = engine.on_buffer_leave(4);
        // Not `on_buffer_enter()`, which drops it too.
        engine.marks_mut().set_buffer_marks(state.marks);
    });
}

/// Outside Visual a selection told is not used, by the edit itself.
#[test]
fn a_selection_told_in_normal_is_not_used() {
    let mut s = TestSession::new(TEXT);
    s.feed("4Gviw<Esc>2G0");
    let selection = SelectionRange::new(Offset::new(4), Offset::new(6));
    host_makes(&mut s, &[(0, 0, "# ")], |engine| {
        engine.set_selection_before_edit(selection);
        let edit = edit_of((0, 0, "# "), ExternalEditKind::HostDrift);
        let _ = engine.apply_external_edit(edit);
    });
    s.feed("u");
    let charwise = Mode::Visual(VisualType::Char);
    assert_eq!(gv_area(&mut s), (charwise, Some((19, 22))));
}

/// Several cursors: the engine keeps the selections itself.
#[test]
fn undo_of_a_host_edit_with_several_cursors_restores_the_primary_area() {
    for told in [false, true] {
        let mut s = TestSession::new_multi("|1beta one\n|2gamma two\n");
        s.feed("viw");
        host_makes(&mut s, &[(8, 8, "!")], |engine| {
            if told {
                let other = SelectionRange::new(Offset::new(5), Offset::new(7));
                engine.set_selection_before_edit(other);
            }
            let edit = edit_of((8, 8, "!"), ExternalEditKind::HostDrift);
            let _ = engine.apply_external_edit(edit);
        });
        let marks = marks_after_undo(&mut s);
        let area = if told { (5, 7) } else { (0, 3) };
        assert_eq!(marks, [Some(area.0), Some(area.1)], "told {told}");
    }
}

/// An edit nobody reported, found at the next key.
#[test]
fn undo_of_an_edit_found_at_a_key_restores_the_primary_area() {
    let mut s = TestSession::new_multi("|1beta one\n|2gamma two\n");
    s.feed("viw");
    let text = s.text().to_owned();
    s.session_mut().set_shadow_text(text);
    s.session_mut().apply_external_edit(8, 0, "!");
    s.feed("o");
    assert_eq!(marks_after_undo(&mut s), [Some(0), Some(3)]);
}

/// The primary selection is the one at the edit, not at the last key.
#[test]
fn a_key_leaves_no_selection_for_the_next_edit() {
    let mut s = TestSession::new_multi("|1beta one\n|2gamma two\n");
    let text = s.text().to_owned();
    s.session_mut().engine_mut().set_shadow_text(text);
    s.feed("viw");
    let edit = edit_of((8, 8, "!"), ExternalEditKind::HostDrift);
    let _ = s.session_mut().engine_mut().apply_external_edit(edit);
    assert_eq!(marks_after_undo(&mut s), [Some(0), Some(3)]);
}

fn marks_after_undo(s: &mut TestSession) -> [Option<usize>; 2] {
    let engine = s.session_mut().engine_mut();
    let mut marks = engine.state().marks().clone();
    let mut area = engine.state().last_visual();
    let tree = engine.undo_tree_mut();
    tree.undo(&mut marks, &mut area).expect("a node");
    ['<', '>'].map(|name| {
        let name = MarkName::new(name).expect("a mark");
        marks.get(name).map(|mark| mark.offset().get())
    })
}

/// Offsets go to a character of the text before the edit, as the cursor of
/// `InputContext::validate_clamped()` does.
#[test]
fn a_selection_told_is_clamped() {
    let text = "aé日b\nç\n";
    for shape in ["v", "V", "<C-v>"] {
        for anchor in (0..14).chain([Offset::MAX.get()]) {
            for head in (0..14).chain([Offset::MAX.get()]) {
                let mut s = TestSession::new(&format!("|{text}"));
                s.feed(shape);
                let told = SelectionRange::new(Offset::new(anchor), Offset::new(head));
                host_makes(&mut s, &[(1, 3, "")], |engine| {
                    engine.set_selection_before_edit(told);
                    let edit = edit_of((1, 3, ""), ExternalEditKind::HostDrift);
                    let _ = engine.apply_external_edit(edit);
                });
                let [start, end] = marks_after_undo(&mut s).map(|mark| mark.expect("a mark"));
                assert!(start <= end && end <= text.len());
                assert!(text.is_char_boundary(start) && text.is_char_boundary(end));
                s.feed("<Esc>ugv<Esc>");
            }
        }
    }
}

/// What an undo restores.
#[derive(Debug, PartialEq)]
struct Restored {
    text: String,
    cursor: usize,
    /// With more than one cursor, their selections and the primary one.
    cursors: Option<(Vec<SelectionRange>, usize)>,
    mode: Mode,
    change_marks: [Option<usize>; 3],
    local_marks: [Option<usize>; 2],
    visual_marks: [Option<usize>; 2],
    last_visual: Option<LastVisualInfo>,
}

fn restored(s: &TestSession) -> Restored {
    let state = s.session().engine().state();
    let selections = state.multi_cursor().selections();
    Restored {
        text: s.text().to_owned(),
        cursor: s.cursor_offset(),
        cursors: (selections.len() > 1)
            .then(|| (selections.ranges().to_vec(), selections.primary_index())),
        mode: s.mode(),
        change_marks: ['[', ']', '.'].map(|name| s.mark(name)),
        local_marks: ['a', 'b'].map(|name| s.mark(name)),
        visual_marks: ['<', '>'].map(|name| s.mark(name)),
        last_visual: state.last_visual(),
    }
}

/// A change and the two parts a host's undo cuts it in.
struct Split {
    keys: &'static str,
    kept: Edit<'static>,
    rest: Edit<'static>,
    /// `'[`, `']` and `'.` after the undo of the parts, where they differ.
    marks: Option<[Option<usize>; 3]>,
}

const SPLITS: [Split; 5] = [
    Split {
        keys: "oabc<Esc>",
        kept: (8, 8, "ab\n"),
        rest: (10, 10, "c"),
        marks: Some([Some(8); 3]),
    },
    Split {
        keys: "ciwx<Esc>",
        kept: (4, 7, ""),
        rest: (4, 4, "x"),
        marks: None,
    },
    // The kept part starts behind the change.
    Split {
        keys: "ciwtwx<Esc>",
        kept: (6, 7, ""),
        rest: (6, 6, "x"),
        marks: None,
    },
    Split {
        keys: "3Gdd",
        kept: (8, 13, ""),
        rest: (8, 14, ""),
        marks: None,
    },
    Split {
        keys: "0<C-v>jcXY<Esc>",
        kept: (4, 5, "XY"),
        rest: (9, 10, "XY"),
        marks: Some([Some(4); 3]),
    },
];

/// `u` `u` over the two parts of a change does what `u` over the change does,
/// but for the marks `split` names. `']` is on the last line of the kept part,
/// the only one its undo changes. The `'.` of an undone `o` is on the line
/// above it, where undo.c `u_undoredo()` has the line below, as the part has.
fn check_split(new: impl Fn() -> TestSession, split: &Split) {
    let mut whole = new();
    whole.feed(split.keys);
    let changed = whole.text().to_owned();
    let node = current(&whole);
    whole.feed("u");
    let mut whole = restored(&whole);

    let mut s = new();
    s.feed(split.keys).feed("u");
    let kept = host_edit_for(&mut s, split.kept, node);
    let rest = host_edit(&mut s, split.rest);
    assert_eq!(s.text(), changed, "{}", split.keys);
    assert_eq!(info(&s, rest).parent(), Some(kept));
    assert!(!info(&s, kept).goes_on() && !info(&s, rest).joined());
    s.feed("uu");
    let parts = restored(&s);
    if let Some(marks) = split.marks {
        assert_ne!(whole.change_marks, marks, "{}", split.keys);
        whole.change_marks = marks;
    }
    assert_eq!(parts, whole, "{}", split.keys);
    s.feed("<C-r><C-r>");
    assert_eq!(s.text(), changed, "{}", split.keys);
}

fn single() -> TestSession {
    let mut s = TestSession::new(TEXT);
    s.feed("4GmaggjlmbviwV<Esc>2G0l");
    s
}

#[test]
fn undo_of_the_parts_is_the_undo_of_the_change() {
    for split in &SPLITS {
        check_split(single, split);
    }
}

#[test]
fn undo_of_the_parts_is_the_undo_of_the_change_with_two_cursors() {
    let new = || TestSession::new_multi("o|1ne\nt|2wo\n");
    let split = Split {
        keys: "x",
        kept: (1, 2, ""),
        rest: (4, 5, ""),
        marks: Some([Some(0); 3]),
    };
    assert_eq!(new().cursor_count(), 2);
    check_split(new, &split);
    let split = Split {
        keys: "ciwonk<Esc>",
        kept: (2, 3, "k"),
        rest: (4, 7, "onk"),
        marks: Some([Some(0); 3]),
    };
    check_split(new, &split);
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

/// A host edit is no part of the change before it, and ends a `:undojoin`.
#[test]
fn a_host_edit_after_undojoin_is_a_change_of_its_own() {
    for undone in [false, true] {
        let mut s = TestSession::new(TEXT);
        s.feed("xoabc<Esc>:undojoin<CR>");
        let node = current(&s);
        if undone {
            host_undoes(&mut s);
        }
        let before = current(&s);
        let host = if undone {
            host_edit_for(&mut s, (7, 7, "ab\n"), node)
        } else {
            host_edit(&mut s, (7, 7, "ab\n"))
        };
        assert!(!info(&s, host).joined(), "undone {undone}");
        assert!(!info(&s, before).goes_on(), "undone {undone}");
        s.feed("ggx");
        assert_ne!(current(&s), host, "undone {undone}");
        assert!(!info(&s, current(&s)).joined(), "undone {undone}");
        s.feed("uu");
        assert_eq!(current(&s), before, "undone {undone}");
    }
}

/// The host's own undo of one node, also inside a change.
fn host_undoes(s: &mut TestSession) {
    let node_id = current(s);
    let (engine, host) = s.session_mut().engine_and_host_mut();
    let mut marks = engine.state().marks().clone();
    let mut last_visual = engine.state().last_visual();
    let tree = engine.undo_tree_mut();
    let step = tree.undo(&mut marks, &mut last_visual).expect("a node");
    let steps = vec![UndoNavStep {
        node_id,
        cursors: step.cursors().iter().copied().collect(),
    }];
    VimHost::apply_effects(host, &[Effect::Undo { count: 1, steps }]);
}

/// Where the undo of an edit at 8 leaves the cursor: 5 with the rule of an
/// `o` typed there, 8 with its own.
fn undo_of_part_of(s: &mut TestSession, node: NodeId) -> usize {
    let made = host_edit_for(s, (8, 8, "ab\n"), node);
    assert!(!info(s, made).joined() && !info(s, made).goes_on());
    let parent = info(s, made).parent().expect("a parent");
    s.feed("u");
    assert_eq!(current(s), parent);
    s.cursor_offset()
}

#[test]
fn part_of_a_node_that_does_not_fit_is_an_edit_of_its_own() {
    let mut s = TestSession::new(TEXT);
    s.feed("oabc<Esc>u");
    assert_eq!(undo_of_part_of(&mut s, NodeId::new(1)), 5, "a child");
    // The kept part can be cut again.
    assert_eq!(undo_of_part_of(&mut s, NodeId::new(2)), 5, "a kept part");
    assert_eq!(undo_of_part_of(&mut s, NodeId::ROOT), 8, "the current node");
    assert_eq!(undo_of_part_of(&mut s, NodeId::new(99)), 8, "no node");

    let mut s = TestSession::new(TEXT);
    s.feed("oabc<Esc>");
    let node = current(&s);
    assert_eq!(undo_of_part_of(&mut s, node), 8, "the node is not undone");

    let mut s = TestSession::new(TEXT);
    s.feed("oabc<Esc>:undojoin|normal x<CR>u");
    let node = NodeId::new(1);
    assert!(info(&s, node).goes_on());
    assert_eq!(undo_of_part_of(&mut s, node), 8, "its change goes on");
}

/// The Insert's group ends before the edit, which is then not made on the text
/// the node was.
#[test]
fn part_of_a_node_with_a_group_open_is_an_edit_of_its_own() {
    let mut s = TestSession::new(TEXT);
    s.feed("oabc<Esc>u");
    let node = NodeId::new(1);
    s.feed("i");
    let made = host_edit_for(&mut s, (8, 8, "ab\n"), node);
    s.feed("<Esc>");
    while current(&s) != made {
        let before = current(&s);
        s.feed("u");
        assert_ne!(current(&s), before);
    }
    s.feed("u");
    assert_eq!(s.cursor_offset(), 8);
}

/// The host stopped inside the change, as no key does.
#[test]
fn part_of_a_joined_node_is_an_edit_of_its_own() {
    let mut s = TestSession::new(TEXT);
    s.feed("x0x:undojoin|normal onew<CR>");
    let node = current(&s);
    assert!(info(&s, node).joined());
    host_undoes(&mut s);
    assert_eq!(info(&s, node).parent(), Some(current(&s)));
    s.feed("$");
    assert_eq!(undo_of_part_of(&mut s, node), 8);
}
