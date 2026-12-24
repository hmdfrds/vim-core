//! `:undo N`, `g-`, `g+`, `:earlier` and `:later` over the whole undo tree
//! (undo.c `undo_time()`).

use proptest::prelude::*;
use vim_core::effects::InfoMessage;
use vim_test::prelude::*;

const TEXT: &str = "|abc def ghi";

fn after(keys: &str) -> TestSession {
    let mut s = TestSession::new(TEXT);
    s.feed(keys);
    s
}

fn sequence(s: &TestSession) -> u64 {
    let tree = s.session().engine().state().undo_tree();
    tree.current_info().sequence()
}

fn message(s: &TestSession) -> String {
    let texts = s.last_effects().iter().filter_map(|effect| match effect {
        Effect::ShowInfo {
            info: InfoMessage::Text(text),
        } => Some(text.to_string()),
        _ => None,
    });
    texts.last().unwrap_or_default()
}

fn save(s: &mut TestSession) {
    s.session_mut().engine_mut().undo_tree_mut().mark_save();
}

/// Change 1 makes `bc def ghi`, and change 2 beside it `abc ef ghi`.
#[test]
fn navigation_reaches_a_change_on_another_branch() {
    for (keys, text, at) in [
        ("xuwx:undo 1<CR>", "bc def ghi", 1),
        ("xuwxg-", "bc def ghi", 1),
        ("xuwxg-g-", "abc def ghi", 0),
        ("xuwx2g-", "abc def ghi", 0),
        ("xuwx:earlier 1<CR>", "bc def ghi", 1),
        ("xuwx:earlier 2<CR>", "abc def ghi", 0),
        ("xuwxg-g+", "abc ef ghi", 2),
        ("xuwx:earlier 2<CR>:later 1<CR>", "bc def ghi", 1),
        ("xuwx:earlier 2<CR>2g+", "abc ef ghi", 2),
    ] {
        let s = after(keys);
        assert_eq!((s.text(), sequence(&s)), (text, at), "{keys}");
    }
}

/// Changes 1 and 2 are on one branch, 3 and 4 on another.
#[test]
fn undo_n_goes_up_to_the_fork_and_down_again() {
    let tree = "xxuuwxx";
    for (keys, text) in [
        // from below the fork
        (":undo 2<CR>", "c def ghi"),
        // from a change beside it
        ("u:undo 1<CR>", "bc def ghi"),
        ("u:undo 2<CR>", "c def ghi"),
        // from the fork
        ("uu:undo 2<CR>", "c def ghi"),
        // on the same branch
        (":undo 3<CR>", "abc ef ghi"),
        ("uu:undo 4<CR>", "abc f ghi"),
        (":undo 0<CR>", "abc def ghi"),
        // and back
        (":undo 2<CR>:undo 4<CR>", "abc f ghi"),
    ] {
        assert_eq!(after(&format!("{tree}{keys}")).text(), text, "{keys}");
    }
}

/// `undo_time()` makes the branch the first alternative.
#[test]
fn undo_and_redo_take_the_branch_used_last() {
    for keys in ["xxuuwxx:undo 1<CR>", "xxuuwxxu2g-"] {
        let mut s = after(keys);
        assert_eq!(sequence(&s), 1, "{keys}");
        s.feed("u<C-r><C-r>");
        assert_eq!(s.text(), "c def ghi", "{keys}");
        s.feed("uu:redo<CR>");
        assert_eq!(s.text(), "bc def ghi", "{keys}");
    }
}

/// ex_docmd.c `ex_redo()` is `CTRL-R`, and `:later 1` is not.
#[test]
fn redo_command_stays_on_the_branch() {
    assert_eq!(after("xuwxu:redo<CR>").text(), "abc ef ghi");
    assert_eq!(after("xuwxu:later 1<CR>").text(), "bc def ghi");
    let s = after("x:redo<CR>");
    assert_eq!(message(&s), "Already at newest change");
}

/// Change 1 is gone, so `g-` stops above change 2.
#[test]
fn a_pruned_change_is_not_found() {
    let start = ":set undolevels=2<CR>xuwxwx";
    let s = after(&format!("{start}:undo 1<CR>"));
    assert_eq!(s.text(), "abc ef hi");
    let s = after(&format!("{start}g-"));
    assert_eq!(s.text(), "abc ef ghi");
    let s = after(&format!("{start}g-g-"));
    assert_eq!((s.text(), sequence(&s)), ("abc def ghi", 0));
}

#[test]
fn navigation_stops_at_the_oldest_and_the_newest_change() {
    for (keys, text) in [
        ("xuwx:earlier 9<CR>", "abc def ghi"),
        ("xuwx9g-", "abc def ghi"),
        ("xuwxg-9g+", "abc ef ghi"),
        ("xuwxg-:later 9<CR>", "abc ef ghi"),
        ("xuwx9g+", "abc ef ghi"),
    ] {
        assert_eq!(after(keys).text(), text, "{keys}");
    }
}

/// Written after change 1; changes 2 and 3 follow, and 4 beside them.
#[test]
fn writes_are_steps_too() {
    let mut s = after("x");
    save(&mut s);
    s.feed("xxuuwx");
    assert_eq!(s.text(), "bc ef ghi");
    s.feed(":earlier 1f<CR>");
    assert_eq!((s.text(), sequence(&s)), ("bc def ghi", 1));
    s.feed(":earlier 1f<CR>");
    assert_eq!((s.text(), sequence(&s)), ("abc def ghi", 0));
    s.feed(":later 1f<CR>");
    assert_eq!(sequence(&s), 1);
    s.feed(":later 1f<CR>");
    assert_eq!((s.text(), sequence(&s)), ("bc ef ghi", 4));

    // Undoing change 1 goes back before the write, and it is on another branch.
    let mut s = after("x");
    save(&mut s);
    s.feed("uwx:later 1f<CR>");
    assert_eq!(s.text(), "bc def ghi");

    // Never written: all changes go.
    assert_eq!(after("xx:earlier 1f<CR>").text(), "abc def ghi");
}

/// Changes 1 and 2 are made on the text, 3 on 1 and 4 on 2, 100 seconds apart.
fn timed() -> TestSession {
    let mut s = TestSession::new(TEXT);
    for (time, keys) in [
        (100, "x"),
        (200, "uwx"),
        (300, ":undo 1<CR>wx"),
        (400, ":undo 2<CR>wx"),
    ] {
        s.session_mut().engine_mut().set_undo_timestamp(time);
        s.feed(keys);
    }
    assert_eq!((s.text(), sequence(&s)), ("abc ef hi", 4));
    s
}

#[test]
fn navigation_by_time_goes_to_the_closest_change() {
    let mut s = timed();
    s.feed(":earlier 5m<CR>");
    assert_eq!((s.text(), sequence(&s)), ("abc def ghi", 0));
    // From the time of the change undone last: 200 + 150.
    s.feed(":later 150s<CR>");
    assert_eq!((s.text(), sequence(&s)), ("abc ef hi", 4));
    let mut s = timed();
    s.feed(":undo 0<CR>:later 90s<CR>");
    assert_eq!((s.text(), sequence(&s)), ("bc ef ghi", 3));
}

/// Going back stops above change 3, which is on the other branch. That counts
/// as change 2 ("curbuf->b_u_seq_cur = target - 1"), so the next is 3.
#[test]
fn going_back_stops_above_the_closest_change() {
    let mut s = timed();
    s.feed(":earlier 95s<CR>");
    assert_eq!((s.text(), sequence(&s)), ("bc def ghi", 1));
    assert_eq!(message(&s), "3 changes; after #1");
    s.feed("g+");
    assert_eq!((s.text(), sequence(&s)), ("bc ef ghi", 3));
}

/// No change has a time when the host never tells it.
#[test]
fn navigation_by_time_needs_a_clock() {
    let s = after("xx:earlier 5s<CR>");
    assert_eq!(s.text(), "c def ghi");
    assert_eq!(message(&s), "Already at oldest change");
}

/// undo.c `u_undo_end()`.
#[test]
fn messages_name_the_change() {
    for (keys, text) in [
        ("xuwx:undo 1<CR>", "2 changes; after #1"),
        ("xxuuwxx:undo 1<CR>", "3 changes; after #1"),
        ("xx:undo 1<CR>", "1 change; after #1"),
        ("xx:undo 0<CR>", "2 changes; before #1"),
        ("xuwxg-", "2 changes; after #1"),
        ("xxg-", "1 change; before #2"),
        ("xxg-g+", "1 change; after #2"),
        ("xg-g-", "0 changes; before #1"),
        ("xg+", "Already at newest change"),
        ("x:undo 7<CR>", "E830: Undo number 7 not found"),
    ] {
        assert_eq!(message(&after(keys)), text, "{keys}");
    }
}

#[derive(Debug, Clone)]
enum Step {
    Change(usize),
    Keys(&'static str),
    Undo(usize),
}

fn step() -> impl Strategy<Value = Step> {
    let keys = ["u", "<C-r>", "g-", "g+", "2g-", "3g+", "2u"];
    prop_oneof![
        3 => (0..40_usize).prop_map(Step::Change),
        3 => proptest::sample::select(keys.to_vec()).prop_map(Step::Keys),
        2 => (0..40_usize).prop_map(Step::Undo),
    ]
}

proptest! {
    /// Any way through any tree: change N has the text it was made with.
    #[test]
    fn undo_n_gives_the_text_of_change_n(steps in prop::collection::vec(step(), 1..40)) {
        let mut s = TestSession::new("|one two\nthree four\nfive\n");
        let mut texts = vec![s.text().to_owned()];
        for step in steps {
            match step {
                Step::Change(at) => {
                    let change = ["x", "dd", "onew<Esc>", "ggP", "J", "Aa<CR>b<Esc>"][at % 6];
                    s.feed(&format!("{}gg{change}", at % 3 + 1));
                    let made = usize::try_from(sequence(&s)).unwrap();
                    prop_assert!(made <= texts.len());
                    if made == texts.len() {
                        texts.push(s.text().to_owned());
                    }
                }
                Step::Keys(keys) => {
                    s.feed(keys);
                }
                Step::Undo(n) => {
                    let n = n % texts.len();
                    s.feed(&format!(":undo {n}<CR>"));
                    prop_assert_eq!(sequence(&s), n as u64);
                }
            }
            let now = usize::try_from(sequence(&s)).unwrap();
            prop_assert_eq!(s.text(), &texts[now]);
        }
    }
}
