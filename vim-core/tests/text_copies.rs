//! What a key costs in copies of the whole text. An allocator counts the
//! allocations as large as the text, and they must be the copies
//! `whole_text_copies()` reports: none for a key the engine types, a
//! mapping, a macro or `:normal` of 200 keys, or `.` of a long insert.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use vim_core::document::Document;
use vim_core::effects::Effect;
use vim_core::execution::{
    parse_keys_from_string, ConfigText, HostCapability, HostCapabilitySet, HostRequest,
    HostSession, HostTypeOutcome, HostTypeRequest, RequestDisposition, TrustAll, VimHost,
    VimSession,
};
use vim_core::keymap::{Key, KeyEvent, Modifiers};
use vim_core::primitives::{MotionType, NodeId, Offset, Position, RegisterName};

/// Allocations of at least this many bytes are copies of the text.
const LARGE: usize = 800_000;

thread_local! {
    static LARGE_ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

/// Counts, per thread, the allocations of `LARGE` bytes or more. Growing
/// an allocation is not counted: that is not a copy of the text.
struct Counting;

// SAFETY: forwards every call to `System` unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= LARGE {
            let _ = LARGE_ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        }
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn large_allocations() -> u64 {
    LARGE_ALLOCATIONS.with(Cell::get)
}

/// A text of about a megabyte: 10,000 lines of 99 digits.
fn big_text() -> String {
    (0..10_000).map(|i| format!("{i:0>99}\n")).collect()
}

/// An editor that keeps no copy of its text: it types a key as its
/// character and applies the engine's edits in place.
struct Plain {
    text: String,
    cursor: usize,
    caps: HostCapabilitySet,
}

impl Document for Plain {
    fn text(&self) -> &str {
        &self.text
    }

    fn line_count(&self) -> usize {
        self.text.matches('\n').count() + 1
    }

    fn offset_to_pos(&self, offset: Offset) -> Option<Position> {
        let off = offset.get();
        let prefix = self.text.get(..off)?;
        let line = prefix.matches('\n').count();
        let start = prefix.rfind('\n').map_or(0, |p| p + 1);
        Some(Position::from_raw(line, off - start))
    }

    fn pos_to_offset(&self, pos: Position) -> Option<Offset> {
        let mut offset = 0;
        for _ in 0..pos.line().get() {
            offset += self.text.get(offset..)?.find('\n')? + 1;
        }
        let end = self
            .text
            .get(offset..)?
            .find('\n')
            .map_or(self.text.len(), |i| offset + i);
        Some(Offset::new(offset + pos.col().get().min(end - offset)))
    }
}

impl VimHost for Plain {
    fn capabilities(&self) -> HostCapabilitySet {
        self.caps
    }

    fn cursor_offset(&self) -> usize {
        self.cursor
    }

    fn apply_effects(&mut self, effects: &[Effect]) {
        for effect in effects {
            match effect {
                Effect::Insert { offset, text } => self.text.insert_str(offset.get(), text),
                Effect::Delete { range } => {
                    self.text.drain(range.start().get()..range.end().get());
                }
                Effect::Replace { range, text } => {
                    self.text
                        .replace_range(range.start().get()..range.end().get(), text);
                }
                Effect::SetCursor { offset } => self.cursor = offset.get().min(self.text.len()),
                _ => {}
            }
        }
    }

    fn record_internal_undo_node(&mut self, _node_id: NodeId, _text_before: &str) {}

    fn handle_request(&mut self, _request: &HostRequest) -> RequestDisposition {
        RequestDisposition::Deferred
    }

    fn type_key(&mut self, request: &HostTypeRequest) -> HostTypeOutcome {
        match *request {
            HostTypeRequest::Key(key) => {
                let Key::Char(c) = key.key() else {
                    return HostTypeOutcome::Unsupported;
                };
                let at = self.cursor;
                self.text.insert(at, c);
                self.cursor = at + c.len_utf8();
                HostTypeOutcome::Typed(vim_core::execution::ExternalEdit::new(
                    vim_core::primitives::Range::new(Offset::new(at), Offset::new(at)),
                    c.to_string(),
                    Offset::new(self.cursor),
                    vim_core::execution::ExternalEditKind::Typed,
                ))
            }
            _ => HostTypeOutcome::Unsupported,
        }
    }
}

fn session(caps: HostCapabilitySet, shadow: bool) -> VimSession<Plain> {
    let mut text = big_text();
    text.reserve(1 << 20);
    let mut s = VimSession::with_host(Plain {
        text,
        cursor: 0,
        caps,
    });
    s.engine_mut().set_shadow_execution(shadow);
    s
}

fn feed<H: VimHost>(s: &mut VimSession<H>, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key(key);
    }
}

fn config<H: VimHost>(s: &mut VimSession<H>, text: &str) {
    let _ = s
        .engine_mut()
        .source_script(ConfigText::new("", text), &mut TrustAll::new());
}

fn set_register<H: VimHost>(s: &mut VimSession<H>, text: &str) {
    s.engine_mut().apply_effect(&Effect::set_register(
        RegisterName::new('a').unwrap_or_else(|| unreachable!()),
        text,
        MotionType::CharWise,
    ));
}

/// The copies `run` makes, by the allocator and by the counter.
fn copies<H: VimHost>(s: &mut VimSession<H>, run: impl FnOnce(&mut VimSession<H>)) -> (u64, u64) {
    let allocations = large_allocations();
    let counted = s.whole_text_copies();
    run(s);
    (
        large_allocations() - allocations,
        s.whole_text_copies() - counted,
    )
}

fn f2() -> KeyEvent {
    KeyEvent::new(Key::F(2), Modifiers::NONE)
}

/// Each case with the engine typing and with the host typing, with and
/// without shadow replay: the counter sees every copy, and shadow replay
/// costs its two (the text it runs on and the text it diffs against).
#[test]
fn the_counter_sees_every_copy_of_the_text() {
    let typing = HostCapabilitySet::CORE.with(HostCapability::HostTyping);
    for caps in [HostCapabilitySet::CORE, typing] {
        for shadow in [false, true] {
            let fork = if shadow { 2 } else { 0 };
            let tag = format!("host typing {} shadow {shadow}", caps == typing);
            let mut cases: Vec<(&str, u64, (u64, u64))> = Vec::new();

            let mut s = session(caps, shadow);
            config(&mut s, &format!("inoremap <F2> {}\n", "a".repeat(200)));
            feed(&mut s, "i");
            cases.push((
                "200-key mapping",
                0,
                copies(&mut s, |s| {
                    let _ = s.process_key(f2());
                }),
            ));

            let mut s = session(caps, shadow);
            cases.push((
                "200 typed keys",
                0,
                copies(&mut s, |s| {
                    feed(s, &format!("i{}<Esc>", "z".repeat(200)));
                }),
            ));

            let mut s = session(caps, shadow);
            set_register(&mut s, &"lx".repeat(100));
            cases.push(("200-key macro", 0, copies(&mut s, |s| feed(s, "@a"))));

            let mut s = session(caps, shadow);
            set_register(&mut s, &format!("A{}\u{1b}", "b".repeat(200)));
            cases.push((
                "macro typing 200 keys",
                0,
                copies(&mut s, |s| feed(s, "@a")),
            ));

            let mut s = session(caps, shadow);
            cases.push((
                "200-key :normal",
                fork,
                copies(&mut s, |s| {
                    feed(s, &format!(":normal {}<CR>", "x".repeat(200)))
                }),
            ));

            let mut s = session(caps, shadow);
            cases.push((
                ":normal of 100 lx",
                fork,
                copies(&mut s, |s| {
                    feed(s, &format!(":normal {}<CR>", "lx".repeat(100)))
                }),
            ));

            let mut s = session(caps, shadow);
            feed(&mut s, &format!("i{}<Esc>j", "q".repeat(200)));
            cases.push(("`.` of 200 keys", fork, copies(&mut s, |s| feed(s, "."))));

            for (name, want, (allocated, counted)) in cases {
                assert_eq!(allocated, counted, "{name}, {tag}");
                assert_eq!(counted, want, "{name}, {tag}");
            }
        }
    }
}

/// 'textwidth' breaking the line as a host that types replays types: the
/// two breaks copy the text once each.
#[test]
fn a_textwidth_break_under_host_typing_copies_the_text_once() {
    let typing = HostCapabilitySet::CORE.with(HostCapability::HostTyping);
    let mut s = session(typing, false);
    // The engine's copy of the text, which typed edits are diffed against.
    let text = s.host().text.clone();
    s.engine_mut().set_shadow_text(text);
    feed(&mut s, ":set tw=20<CR>i");
    let (allocated, counted) = copies(&mut s, |s| feed(s, &"ab ".repeat(20)));
    assert_eq!((allocated, counted), (2, 2));
}

/// The session with its own undo store copies the text for its undo
/// steps only: a 200-key macro is one step, its text before and the
/// store's first checkpoint.
#[test]
fn a_host_session_copies_the_text_per_undo_step_only() {
    let mut s = HostSession::new(&big_text());
    set_register(&mut s, &"lx".repeat(100));
    let allocations = large_allocations();
    let counted = s.whole_text_copies();
    for key in parse_keys_from_string("@a") {
        let _ = s.process_key_host(key);
    }
    assert_eq!(s.whole_text_copies() - counted, 0);
    assert!(large_allocations() - allocations <= 2);
}
