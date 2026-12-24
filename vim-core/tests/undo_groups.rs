//! The undo groups a host gets: every `BeginUndoGroup` has its
//! `EndUndoGroup`, and a host that keeps one step for the outermost group
//! has a step for every node the undo tree makes. Also the undo steps of an
//! Insert with `<C-o>`, of `:normal` and of a macro that undoes.

use std::collections::HashMap;

use vim_core::document::Document;
use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, HostCapabilitySet, HostRequest, RequestDisposition, VimHost, VimSession,
};
use vim_core::primitives::{
    Mode, MotionType, NodeId, Offset, Position, RegisterName, SelectionRange,
};

/// A host that follows the documented rule: the text before at the
/// outermost `BeginUndoGroup`, a step at the outermost `EndUndoGroup`.
struct Log {
    text: String,
    cursor: usize,
    depth: usize,
    before: String,
    steps: HashMap<NodeId, (String, String)>,
    /// An End with no Begin, or an inner End with a node.
    faults: Vec<&'static str>,
    selection: Option<SelectionRange>,
}

impl Log {
    fn change(&mut self) {
        if self.depth == 0 {
            self.faults.push("change outside a group");
        }
    }
}

impl Document for Log {
    fn text(&self) -> &str {
        &self.text
    }
    fn line_count(&self) -> usize {
        self.text.split('\n').count()
    }
    fn offset_to_pos(&self, offset: Offset) -> Option<Position> {
        let off = offset.get();
        let prefix = self.text.get(..off)?;
        let line = prefix.matches('\n').count();
        let start = prefix.rfind('\n').map_or(0, |p| p + 1);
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
        Some(Offset::new(start + pos.col().get().min(end - start)))
    }
}

impl VimHost for Log {
    fn capabilities(&self) -> HostCapabilitySet {
        HostCapabilitySet::CORE
    }
    fn cursor_offset(&self) -> usize {
        self.cursor
    }
    fn selection(&self) -> Option<SelectionRange> {
        self.selection
    }
    fn apply_effects(&mut self, effects: &[Effect]) {
        for effect in effects {
            match effect {
                Effect::SetSelection { anchor, head, .. } => {
                    self.selection = Some(SelectionRange::new(*anchor, *head));
                }
                Effect::ClearSelection => self.selection = None,
                Effect::BeginUndoGroup { .. } => {
                    if self.depth == 0 {
                        self.before.clone_from(&self.text);
                    }
                    self.depth += 1;
                }
                Effect::EndUndoGroup { node_id } => match self.depth {
                    0 => self.faults.push("End without Begin"),
                    1 => {
                        self.depth = 0;
                        if let Some(id) = node_id {
                            let step = (self.before.clone(), self.text.clone());
                            self.steps.insert(*id, step);
                        }
                    }
                    _ => {
                        self.depth -= 1;
                        if node_id.is_some() {
                            self.faults.push("inner End with a node");
                        }
                    }
                },
                Effect::Undo { steps, .. } => {
                    for step in steps {
                        let (before, after) = &self.steps[&step.node_id];
                        assert_eq!(&self.text, after, "undo of another text");
                        self.text = before.clone();
                        self.cursor = step.cursor().get();
                    }
                }
                Effect::Redo { steps, .. } => {
                    for step in steps {
                        let (before, after) = &self.steps[&step.node_id];
                        assert_eq!(&self.text, before, "redo of another text");
                        self.text = after.clone();
                        self.cursor = step.cursor().get();
                    }
                }
                Effect::SetCursor { offset } => self.cursor = offset.get(),
                Effect::Insert { offset, text } => {
                    self.change();
                    self.text.insert_str(offset.get(), text);
                }
                Effect::Delete { range } => {
                    self.change();
                    self.text.drain(range.start().get()..range.end().get());
                }
                Effect::Replace { range, text } => {
                    self.change();
                    self.text
                        .replace_range(range.start().get()..range.end().get(), text);
                }
                _ => {}
            }
        }
    }
    fn handle_request(&mut self, _request: &HostRequest) -> RequestDisposition {
        RequestDisposition::Deferred
    }
}

const TEXT: &str = "abc def ghi\nabc jkl\n";

fn session() -> VimSession<Log> {
    session_with(false)
}

fn session_with(shadow: bool) -> VimSession<Log> {
    let mut s = VimSession::with_host(Log {
        text: TEXT.into(),
        cursor: 0,
        depth: 0,
        before: String::new(),
        steps: HashMap::new(),
        faults: Vec::new(),
        selection: None,
    });
    s.engine_mut().set_shadow_execution(shadow);
    s
}

fn feed(s: &mut VimSession<Log>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key(key);
    }
}

/// Feed `keys`, then `u` until it changes nothing: the text after each.
fn undone(keys: &str) -> Vec<String> {
    let mut s = session();
    feed(&mut s, keys);
    assert_eq!(s.engine().mode(), Mode::Normal, "{keys}");
    let mut texts = vec![s.host().text.clone()];
    loop {
        feed(&mut s, "u");
        if texts.last() == Some(&s.host().text) {
            return texts;
        }
        texts.push(s.host().text.clone());
    }
}

/// Every group closes, outermost with the node, and no change is outside
/// one: the host has exactly the undo tree's nodes, so `u` and `<C-r>` go
/// all the way back and forth.
#[test]
fn every_group_closes_and_carries_its_node() {
    for keys in [
        "x",
        "3x",
        "x.",
        "x3.",
        "ifoo<Esc>",
        "ifoo<Esc>3.",
        "3ifoo<Esc>",
        "cwfoo<Esc>w.",
        "ysiw)",
        "viwS)",
        "ysiw)ds)",
        "ysiw)cs)]",
        "ifoo<Left>bar<Esc>",
        "ifoo<C-g>ubar<Esc>",
        "ifoo<C-o>xbar<Esc>",
        "i<C-o>x<Esc>",
        "ifoo<C-o><Esc><Esc>",
        "ifoo<C-o><Esc>bar<Esc>",
        "ifoo<C-o><C-c>",
        "ifoo<C-o>dx<Esc>",
        ":m2<CR>",
        "x:2m0<CR>x",
        "qq:m2<CR>xq@q",
        "x:undojoin|norm x<CR>x",
        "ifoo<C-o>lbar<Esc>",
        "ifoo<C-o>ozz<Esc>",
        "ifoo<C-o>cwzz<Esc>",
        "ifoo<C-o>ubar<Esc>",
        "ifoo<C-o>Rab<Esc>",
        "ifoo<C-o>/ghi<CR>bar<Esc>",
        "ifoo<C-o>:s/a/X/<CR>bar<Esc>",
        "ifoo<C-o>:norm x<CR>bar<Esc>",
        "ix<Esc>ifoo<C-o>.bar<Esc>",
        "Rfoo<C-o>xbar<Esc>",
        "Ax<C-o>ddy<Esc>",
        ":norm xguu<CR>",
        ":norm l<CR>",
        ":%norm xx<CR>",
        ":norm xu<CR>",
        "qqxg-q@q",
        "qqxxq2@q",
        "xqqlq@q",
        "qqxuq@q",
        "xqqxuq@q",
        "qqifoo<C-o>xbar<Esc>q@q",
        "qqxqqwq:norm @q@w<CR>",
        ":norm A;<CR>",
        ":%norm A;<CR>",
        ":g/abc/norm xA;<CR>",
        "ia<C-o>:g/abc/norm xA;<CR>b<Esc>",
        "qq:g/abc/norm x<CR>q@q",
        ":norm ifoo<lt>C-o>x<CR>",
        "ifoo<C-o>:norm A;<CR>bar<Esc>",
        "qq:norm A;<CR>jq@q",
        "xJ",
        ":nnoremap Z xx<CR>Z",
    ] {
        for shadow in [false, true] {
            let tag = format!("{keys}, shadow {shadow}");
            let mut s = session_with(shadow);
            feed(&mut s, keys);
            assert_eq!(s.engine().mode(), Mode::Normal, "{tag}");
            assert_eq!(s.host().depth, 0, "{tag}: a group is left open");
            assert_eq!(s.host().faults, Vec::<&str>::new(), "{tag}");
            assert!(!s.engine().undo_tree().has_pending_group(), "{tag}");
            assert_eq!(
                s.host().steps.len(),
                s.engine().undo_tree().change_count(),
                "{tag}: nodes"
            );
            let end = s.host().text.clone();
            feed(&mut s, "99u");
            assert_eq!(s.host().text, TEXT, "{tag} 99u");
            // A replay that ends with `u` is not at the newest change.
            if keys.contains("xu") || keys.contains("xg-") {
                continue;
            }
            feed(&mut s, "99<C-r>");
            assert_eq!(s.host().text, end, "{tag} 99<C-r>");
        }
    }
}

/// A macro that leaves Insert open: what is typed next joins its step.
#[test]
fn a_replay_that_ends_in_insert_leaves_its_group_open() {
    let mut s = session();
    s.engine_mut().apply_effect(&Effect::set_register(
        RegisterName::new('q').expect("a register"),
        "xifoo",
        MotionType::CharWise,
    ));
    feed(&mut s, "@q");
    assert_eq!(s.engine().mode(), Mode::Insert);
    assert_eq!(s.host().depth, 1);
    feed(&mut s, "y<Esc>");
    assert_eq!(s.host().depth, 0);
    assert_eq!(s.host().faults, Vec::<&str>::new());
    assert!(s.host().text.starts_with("fooybc"), "{}", s.host().text);
    feed(&mut s, "u");
    assert_eq!(s.host().text, TEXT);
}

/// The text typed before Insert `<C-o>`, the change its command makes and
/// the text typed after it are one undo step each. A key typed for the
/// Normal command syncs undo, and so does the first one after the restart,
/// as edit.c `edit()` sets `arrow_used` there (getchar.c
/// `may_sync_undo()`).
#[test]
fn insert_ctrl_o_makes_an_undo_step_on_each_side() {
    let first = |keys: &str| -> Vec<String> {
        let texts = undone(keys);
        let line = |t: &String| t.lines().next().unwrap_or_default().to_owned();
        texts.iter().map(line).collect()
    };
    assert_eq!(
        first("lifoo<C-o>xbar<Esc>"),
        [
            "afoobarc def ghi",
            "afooc def ghi",
            "afoobc def ghi",
            "abc def ghi"
        ]
    );
    assert_eq!(
        first("ifoo<C-o>lbar<Esc>"),
        ["fooabarbc def ghi", "fooabc def ghi", "abc def ghi"]
    );
    assert_eq!(
        first("i<C-o>xbar<Esc>"),
        ["barbc def ghi", "bc def ghi", "abc def ghi"]
    );
    for keys in ["ifoo<C-o><Esc><Esc>", "ifoo<C-o><C-c>"] {
        assert_eq!(first(keys), ["fooabc def ghi", "abc def ghi"], "{keys}");
    }
    assert_eq!(
        first("ifoo<C-o><Esc>bar<Esc>"),
        ["foobarabc def ghi", "fooabc def ghi", "abc def ghi"]
    );
    assert_eq!(
        first("Rfoo<C-o>xbar<Esc>"),
        ["foobar ghi", "foodef ghi", "foo def ghi", "abc def ghi"]
    );
}

/// `:normal` is one undo step: its keys are not typed, so getchar.c
/// `may_sync_undo()` does not run between them.
#[test]
fn normal_is_one_undo_step() {
    assert_eq!(undone(":norm xguu<CR>").len(), 2);
    assert_eq!(undone(":%norm xx<CR>"), ["c def ghi\nc jkl\n", TEXT]);
}

/// So are the `:normal` commands `:g` runs, one on each line: no key is typed
/// between them (getchar.c `may_sync_undo()`).
#[test]
fn global_with_normal_is_one_undo_step() {
    for (keys, text) in [
        (":g/abc/norm xx<CR>", "c def ghi\nc jkl\n"),
        (":g/abc/norm A;<CR>", "abc def ghi;\nabc jkl;\n"),
        (":v/zz/.norm x<CR>", "bc def ghi\nbc jkl\n"),
        ("qq:g/abc/norm x<CR>q", "bc def ghi\nbc jkl\n"),
        (
            ":nnoremap Z :g/abc/norm x<lt>CR>x<CR>Z",
            "bc def ghi\nc jkl\n",
        ),
    ] {
        for shadow in [false, true] {
            let tag = format!("{keys}, shadow {shadow}");
            let mut s = session_with(shadow);
            feed(&mut s, keys);
            assert_eq!(s.host().text, text, "{tag}");
            check_steps(&mut s, &tag);
            // The `x` of the mapping has a step of its own.
            let steps = if keys.contains("Z") { 2 } else { 1 };
            assert_eq!(s.host().steps.len(), steps, "{tag}");
        }
    }
}

/// The Insert around them goes on once, after the last: that of `<C-o>`, and
/// that of `<Cmd>`, whose step they join.
#[test]
fn global_with_normal_inside_insert_goes_back_once() {
    for (keys, first, steps) in [
        ("iq<C-o>:g/abc/norm A;<CR>r<Esc>", "qabc def ghi;", 3),
        (
            ":inoremap Q <lt>Cmd>g/abc/norm A;<lt>CR><CR>iqQr<Esc>",
            "qabc def ghi;",
            1,
        ),
    ] {
        for shadow in [false, true] {
            let tag = format!("{keys}, shadow {shadow}");
            let mut s = session_with(shadow);
            feed(&mut s, keys);
            assert_eq!(s.host().text, format!("{first}\nabc jklr;\n"), "{tag}");
            assert_eq!(s.host().steps.len(), steps, "{tag}");
            check_steps(&mut s, &tag);
        }
    }
}

/// `u` in a replay undoes the replay's own change first (undo.c `u_undo()`
/// calls `u_sync(TRUE)`).
#[test]
fn undo_in_a_replay_undoes_the_replays_change() {
    let mut s = session();
    feed(&mut s, "xqqxuq@q");
    assert_eq!(s.host().text, &TEXT[1..]);
    feed(&mut s, ":norm xu<CR>");
    assert_eq!(s.host().text, &TEXT[1..]);
    feed(&mut s, "u");
    assert_eq!(s.host().text, TEXT);
}

/// An undo that is a replay's first act stands outside the host's group as
/// well: the group closes with no node, and opens again after it.
#[test]
fn an_undo_that_a_replay_starts_with_is_outside_its_group() {
    for (keys, text) in [
        ("x:norm g-x<CR>", &TEXT[1..]),
        ("x:norm ux<CR>", &TEXT[1..]),
        ("x:norm u<lt>C-r>x<CR>", &TEXT[2..]),
        ("xx:norm uux<CR>", &TEXT[1..]),
        ("x:norm :undo<lt>CR>x<CR>", &TEXT[1..]),
        ("x:g/ghi/norm ux<CR>", &TEXT[1..]),
        ("qqxqqwu@qq@w", &TEXT[1..]),
        ("qqxq:norm @qu<CR>", &TEXT[1..]),
        ("qqxq:norm 2@qu<CR>", &TEXT[1..]),
        ("qqxq:norm @q<lt>Esc>ux<CR>", &TEXT[2..]),
        ("qqxq:nnoremap Z l@qu<CR>Z", &TEXT[1..]),
        ("qqxq:nnoremap Z l@qhx<CR>Z", " def ghi\nabc jkl\n"),
        // `x` changes nothing in the empty lines, so `u` goes on.
        ("o<C-o>o<Esc>:%norm xu<CR>", TEXT),
        (
            "qqifoo<C-o>xbar<Esc>qqwu@qq@w",
            "foofoobarc def ghi\nabc jkl\n",
        ),
    ] {
        for shadow in [false, true] {
            let tag = format!("{keys}, shadow {shadow}");
            let mut s = session_with(shadow);
            feed(&mut s, keys);
            assert_eq!(s.host().text, text, "{tag}");
            check_steps(&mut s, &tag);
        }
    }
}

/// A `<Cmd>normal` in Insert joins the Insert's step: no key of it is typed,
/// so undo does not sync. An undo in it undoes what the Insert typed.
#[test]
fn a_normal_inside_insert_keeps_the_inserts_group() {
    for (keys, line, steps) in [
        ("x", "aZYc def ghi", 1),
        ("A;", "aZbc def ghiY;", 1),
        ("l", "aZbYc def ghi", 1),
        ("xu", "aYbc def ghi", 2),
        ("u", "aYbc def ghi", 2),
    ] {
        for shadow in [false, true] {
            let tag = format!("{keys}, shadow {shadow}");
            let mut s = session_with(shadow);
            feed(
                &mut s,
                &format!(":inoremap Q <lt>Cmd>norm {keys}<lt>CR><CR>aZQY<Esc>"),
            );
            assert_eq!(s.host().text.lines().next(), Some(line), "{tag}");
            assert_eq!(s.host().steps.len(), steps, "{tag}");
            check_steps(&mut s, &tag);
        }
    }
}

/// A shadow replay hands the key that needs the host to it, and the last
/// selection.
#[test]
fn a_shadow_replay_hands_over_what_the_host_does() {
    for (map, text) in [
        ("lxu", TEXT),
        ("l2ddu", TEXT),
        ("lvd", "ac def ghi\nabc jkl\n"),
        ("lx:.norm x<lt>CR>", "c def ghi\nabc jkl\n"),
    ] {
        for shadow in [false, true] {
            let tag = format!("{map}, shadow {shadow}");
            let mut s = session_with(shadow);
            feed(&mut s, &format!(":nnoremap Z {map}<CR>Z"));
            assert_eq!(s.host().text, text, "{tag}");
            assert_eq!(s.host().selection, None, "{tag}");
            check_steps(&mut s, &tag);
        }
    }
}

/// The host is at rest and has the undo tree's steps: undone to the start
/// they give the first text, and redone the last.
#[track_caller]
fn check_steps(s: &mut VimSession<Log>, tag: &str) {
    assert_eq!(s.engine().mode(), Mode::Normal, "{tag}");
    assert_eq!(s.host().depth, 0, "{tag}: a group is left open");
    assert_eq!(s.host().faults, Vec::<&str>::new(), "{tag}");
    assert!(!s.engine().undo_tree().has_pending_group(), "{tag}");
    assert_eq!(
        s.host().steps.len(),
        s.engine().undo_tree().change_count(),
        "{tag}: nodes"
    );
    feed(s, "999<C-r>");
    let last = s.host().text.clone();
    feed(s, "999u");
    assert_eq!(s.host().text, TEXT, "{tag}: undone");
    feed(s, "999<C-r>");
    assert_eq!(s.host().text, last, "{tag}: redone");
}

/// Random keys, macros, mappings and `:normal` with undo anywhere in them.
#[test]
fn random_replays_keep_the_hosts_steps() {
    const ATOMS: &[&str] = &[
        "x",
        "x",
        "2x",
        "dd",
        "p",
        "l",
        "h",
        "j",
        "k",
        "w",
        ".",
        "3.",
        "guu",
        "ry",
        "u",
        "u",
        "2u",
        "<C-r>",
        "g-",
        "g+",
        "2g-",
        "ifoo<Esc>",
        "ob<Esc>",
        "2ia<Esc>",
        "cwz<Esc>",
        "ia<C-o>xb<Esc>",
        "ia<C-o>ub<Esc>",
        "ia<C-o>lb<Esc>",
        "ia<C-g>ub<Esc>",
        "Ra<C-o>xb<Esc>",
        "o<C-o>oc<Esc>",
        "vd",
        "iaQc<Esc>",
        "iaPc<Esc>",
        "iaGc<Esc>",
        "ia<C-o>:g/b/norm xuA;<CR>b<Esc>",
        "i<Esc>",
        "fz",
        "J",
    ];
    // Atoms that run keys of their own, in a macro as well.
    const RUNS: &[&str] = &["@q", "2@q", "@w", "Z", "Y"];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state >> 33).expect("31 bits") % n
    };
    for round in 0..150 {
        let mut some = |n: usize, runs: usize| -> String {
            (0..=next(n))
                .map(|_| {
                    if next(6) < runs {
                        RUNS[next(RUNS.len())]
                    } else {
                        ATOMS[next(ATOMS.len())]
                    }
                })
                .collect()
        };
        // `q` runs none, `w` runs `q`, and the mappings run both.
        let q = some(3, 0);
        let w = format!("{}@q{}", some(1, 0), some(1, 0));
        let maps = format!("{}@w{}", some(1, 0), some(2, 0));
        let mut keys = String::new();
        for _ in 0..3 {
            keys.push_str(&some(2, 1));
            let run = some(3, 2).replace('<', "<lt>");
            keys.push_str(&match round % 4 {
                0 => format!(":norm {run}<CR>"),
                1 => format!(":%norm {run}<CR>"),
                2 => format!(":g/abc/norm {run}<CR>"),
                _ => String::new(),
            });
        }
        let maps = maps.replace('<', "<lt>");
        let lx = some(2, 0).replace('<', "<lt>");
        let tag = format!("q={q} w={w} Z={maps} Y=l{lx} {keys}");
        for shadow in [false, true] {
            let mut s = session_with(shadow);
            for (name, text) in [('q', &q), ('w', &w)] {
                s.engine_mut().apply_effect(&Effect::set_register(
                    RegisterName::new(name).expect("a register"),
                    text.as_str(),
                    MotionType::CharWise,
                ));
            }
            feed(
                &mut s,
                &format!(":nnoremap Z {maps}<CR>:nnoremap Y l{lx}<CR>"),
            );
            feed(
                &mut s,
                ":inoremap Q <lt>Cmd>norm xA;<lt>CR><CR>:inoremap P <lt>Cmd>norm xux<lt>CR><CR>:inoremap G <lt>Cmd>g/b/norm uxA;<lt>CR><CR>",
            );
            let tag = format!("{tag}, shadow {shadow}");
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                feed(&mut s, &keys);
                check_steps(&mut s, &tag);
            }));
            assert!(ran.is_ok(), "{tag}");
        }
    }
}

/// `g-` in a replay the same (undo.c `undo_time()` calls `u_sync(TRUE)`). The
/// change before that of `@w` is the one `g-` undid in the recording.
#[test]
fn undo_navigation_in_a_replay_undoes_the_replays_change() {
    for (keys, left) in [(":norm xg-<CR>", 1), ("qwxg-q", 1), ("qwxg-q@w", 2)] {
        let mut s = session();
        feed(&mut s, "x");
        feed(&mut s, keys);
        assert_eq!(s.host().text, &TEXT[left..], "{keys}");
        let current = s.engine_mut().undo_tree().current_info().sequence();
        assert_eq!(current, left as u64, "{keys}");
    }
    // The replay's change is the only one.
    let mut s = session();
    feed(&mut s, ":norm xg-<CR>");
    assert_eq!(s.host().text, TEXT);
}

/// Typed `g-` and `g+` move as `:earlier` and `:later` do.
#[test]
fn undo_navigation_keys_name_their_steps() {
    let mut s = session();
    feed(&mut s, "xxg-");
    assert_eq!(s.host().text, &TEXT[1..]);
    feed(&mut s, "g-");
    assert_eq!(s.host().text, TEXT);
    feed(&mut s, "2g+");
    assert_eq!(s.host().text, &TEXT[2..]);
}

/// Insert that restarts after an undo or redo is where that put the cursor,
/// past the end of the line too (undo.c `u_undoredo()`, then misc2.c
/// `check_cursor_col_win()`, which allows it while `restart_edit` is set).
#[test]
fn ctrl_o_undo_restarts_insert_at_the_undos_cursor() {
    let first = TEXT.find('\n').unwrap();
    for (keys, line, caret) in [
        ("A0<C-o>u", "abc def ghi", first),
        ("A0<C-o>:undo<CR>", "abc def ghi", first),
        ("A0<C-o>g-", "abc def ghi", first),
        ("A0<C-o>:earlier<CR>", "abc def ghi", first),
        ("Ahello<C-o>u", "abc def ghi", first),
        ("A0<Esc>xA0<C-o>3u", "abc def ghi", first),
        ("xA<C-o>u", "abc def ghi", 0),
        ("xA0<C-o>u", "bc def ghi", first - 1),
        ("ohello<C-o>u", "abc def ghi", 0),
        ("Ahello<Esc>uA<C-o><C-r>", "abc def ghihello", first),
        ("Ahello<Esc>uA<C-o>:redo<CR>", "abc def ghihello", first),
        ("Ahello<Esc>uA<C-o>g+", "abc def ghihello", first),
        // Replace restarts the same.
        ("A0<Esc>R<C-o>u", "abc def ghi", first),
    ] {
        let mut s = session();
        feed(&mut s, keys);
        let mut want = format!("{line}\nabc jkl\n");
        assert_eq!(s.host().text, want, "{keys}");
        assert_eq!(s.host().cursor, caret, "{keys}");
        // The next key types there, and its undo comes back to there.
        feed(&mut s, "7");
        want.insert(caret, '7');
        assert_eq!(s.host().text, want, "{keys}7");
        feed(&mut s, "<C-o>u");
        want.remove(caret);
        assert_eq!(s.host().text, want, "{keys}7<C-o>u");
        assert_eq!(s.host().cursor, caret, "{keys}7<C-o>u");
    }
}

/// A macro types the same, and "." repeats what the restarted Insert typed
/// (edit.c `start_arrow()` left `arrow_used`, so the redo is a new "1i").
#[test]
fn ctrl_o_undo_in_a_macro_and_a_repeat() {
    for (keys, want) in [
        ("qqA0<C-o>u7<Esc>qj@q", "abc def ghi7\nabc jkl7\n"),
        ("A0<C-o>u7<Esc>j0.", "abc def ghi7\n7abc jkl\n"),
    ] {
        let mut s = session();
        feed(&mut s, keys);
        assert_eq!(s.host().text, want, "{keys}");
    }
}

/// `g-`, `g+` and `:undo N` leave the cursor where `u` and `<C-r>` do: all
/// of them end in undo.c `u_undoredo()`.
#[test]
fn undo_navigation_leaves_the_cursor_of_its_last_step() {
    for (by_steps, by_navigation) in [
        ("wxu", "wx:undo 0<CR>"),
        ("wxwxuu", "wxwx:undo 0<CR>"),
        ("A0<Esc>u", "A0<Esc>g-"),
        ("ohello<Esc>u<C-r>", "ohello<Esc>ug+"),
        ("ohello<Esc>u<C-r>", "ohello<Esc>u:later<CR>"),
        ("ohello<Esc>u<C-r>", "ohello<Esc>u:undo 1<CR>"),
        ("wxwxuu<C-r><C-r>", "wxwxuu2g+"),
    ] {
        let [a, b] = [by_steps, by_navigation].map(|keys| {
            let mut s = session();
            feed(&mut s, keys);
            (s.host().text.clone(), s.host().cursor)
        });
        assert_eq!(a, b, "{by_steps} and {by_navigation}");
    }
}

/// The window of `undo_auto_group_ms` starts at the first tick after an edit,
/// whatever the clock of `set_undo_timestamp()` says.
#[test]
fn an_auto_group_stays_open_for_its_window() {
    let mut s = session();
    s.engine_mut()
        .options_mut()
        .set_undo_auto_group_ms(Some(300));
    s.engine_mut().set_undo_timestamp(7);
    feed(&mut s, "x");
    let ticks = |s: &mut VimSession<Log>, times: [u64; 3]| {
        times.map(|now| s.engine_mut().tick_undo_auto_group(now))
    };
    assert_eq!(ticks(&mut s, [9000, 9100, 9300]), [false; 3]);
    feed(&mut s, "x");
    assert_eq!(ticks(&mut s, [9500, 9800, 9801]), [false, false, true]);
}
