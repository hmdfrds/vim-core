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
use vim_core::primitives::{Mode, MotionType, NodeId, Offset, Position, RegisterName};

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
    fn apply_effects(&mut self, effects: &[Effect]) {
        for effect in effects {
            match effect {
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
        "ifoo<Left>bar<Esc>",
        "ifoo<C-g>ubar<Esc>",
        "ifoo<C-o>xbar<Esc>",
        "i<C-o>x<Esc>",
        "ifoo<C-o><Esc>",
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
    assert_eq!(first("ifoo<C-o><Esc>"), ["fooabc def ghi", "abc def ghi"]);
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

/// `g-` in a replay the same (undo.c `undo_time()` calls `u_sync(TRUE)`).
#[test]
fn undo_navigation_in_a_replay_undoes_the_replays_change() {
    for keys in [":norm xg-<CR>", "qwxg-q@w"] {
        let mut s = session();
        feed(&mut s, "x");
        feed(&mut s, keys);
        assert_eq!(s.host().text, &TEXT[1..], "{keys}");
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
