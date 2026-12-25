//! Yank, delete and put with several cursors: each cursor does what the
//! command does on its line alone, with its own part of the register.

use proptest::prelude::*;
use proptest::test_runner::{Config, FileFailurePersistence, RngSeed};
use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::MotionType;

/// A session on `marked` with a cursor at each `|`, the first one primary.
fn session(marked: &str) -> HostSession {
    let at = marked
        .match_indices('|')
        .enumerate()
        .map(|(i, (o, _))| o - i);
    open(&marked.replace('|', ""), &at.collect::<Vec<_>>())
}

fn open(text: &str, cursors: &[usize]) -> HostSession {
    let mut session = HostSession::new(text).with_auto_handle_defaults(true);
    session.set_cursor_offset(cursors[0]);
    for &cursor in &cursors[1..] {
        session.add_cursor(cursor).unwrap();
    }
    session
}

fn keys(session: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
}

fn cursors(session: &HostSession) -> Vec<usize> {
    session.cursor_positions().iter().map(|c| c.2).collect()
}

/// The text with a `|` at each cursor.
fn marked(session: &HostSession) -> String {
    let mut text = session.text().to_owned();
    for at in cursors(session).into_iter().rev() {
        text.insert(at, '|');
    }
    text
}

const FAR: &str = "one a\n|two a\nthree a\n|four a\nfive a";
const ADJACENT: &str = "one a\n|two a\n|three a\nfour a";
const LAST: &str = "one a\n|two a\n|six a";

#[test]
fn a_put_goes_below_the_line_of_each_cursor() {
    for (text, typed, expected) in [
        (
            FAR,
            "yyp",
            "one a\ntwo a\n|two a\nthree a\nfour a\n|four a\nfive a",
        ),
        (FAR, "ddp", "one a\nthree a\n|two a\nfive a\n|four a"),
        (
            FAR,
            "yygp",
            "one a\ntwo a\ntwo a\n|three a\nfour a\nfour a\n|five a",
        ),
        (
            FAR,
            "yy]p",
            "one a\ntwo a\n|two a\nthree a\nfour a\n|four a\nfive a",
        ),
        (
            FAR,
            "Vyp",
            "one a\ntwo a\n|two a\nthree a\nfour a\n|four a\nfive a",
        ),
        (
            FAR,
            "\"ayy\"ap",
            "one a\ntwo a\n|two a\nthree a\nfour a\n|four a\nfive a",
        ),
        (
            FAR,
            "yyP",
            "one a\n|two a\ntwo a\nthree a\n|four a\nfour a\nfive a",
        ),
        (
            ADJACENT,
            "yyp",
            "one a\ntwo a\n|two a\nthree a\n|three a\nfour a",
        ),
        (LAST, "yyp", "one a\ntwo a\n|two a\nsix a\n|six a"),
        ("|one\n|\n|two", "yyp", "one\n|one\n\n|\ntwo\n|two"),
        ("|a|b c\nd", "yyp", "ab c\n|ab c\n|ab c\nd"),
    ] {
        let mut session = session(text);
        let before = session.text().to_owned();
        keys(&mut session, typed);
        assert_eq!(marked(&session), expected, "{typed} on {text:?}");
        let after = session.text().to_owned();
        keys(&mut session, "u");
        if typed != "ddp" {
            assert_eq!(session.text(), before, "{typed}u on {text:?}");
        }
        keys(&mut session, "<C-r>");
        assert_eq!(session.text(), after, "{typed}u<C-r> on {text:?}");
    }
}

#[test]
fn cursors_that_a_deletion_joins_put_all_of_it() {
    for (text, typed, expected) in [
        (ADJACENT, "dd", "one a\n|four a"),
        (ADJACENT, "ddp", "one a\nfour a\n|two a\nthree a"),
        (ADJACENT, "ddP", "one a\n|two a\nthree a\nfour a"),
        (LAST, "dd", "|one a"),
        (LAST, "Vd", "|one a"),
        (LAST, "ddp", "one a\n|two a\nsix a"),
        ("x\n|a|b c\nd", "ddp", "x\nd\n|ab c"),
        ("x a|b|cd", "Dp", "x abc|d"),
    ] {
        let mut session = session(text);
        keys(&mut session, typed);
        let at = session.cursor_offset();
        let mut got = session.text().to_owned();
        got.insert(at, '|');
        assert_eq!(got, expected, "{typed} on {text:?}");
    }
}

#[test]
fn visual_takes_the_area_of_each_cursor() {
    for (typed, expected) in [
        ("viwd", "one a\n| a\nthree a\n| a\nfive a"),
        ("vld", "one a\n|o a\nthree a\n|ur a\nfive a"),
        ("viwyP", "one a\ntw|otwo a\nthree a\nfou|rfour a\nfive a"),
        ("vlyP", "one a\nt|wtwo a\nthree a\nf|ofour a\nfive a"),
        ("viwcx<Esc>", "one a\n|x a\nthree a\n|x a\nfive a"),
        ("yiwwvp", "one a\ntwo tw|o\nthree a\nfour fou|r\nfive a"),
    ] {
        let mut session = session(FAR);
        keys(&mut session, typed);
        assert_eq!(marked(&session), expected, "{typed}");
    }
}

#[test]
fn an_append_goes_to_the_part_of_each_cursor() {
    for (typed, expected) in [
        (
            "\"ayyj\"Ayyk\"aP",
            "one a\n|two a\nthree a\ntwo a\nthree a\n|four a\nfive a\nfour a\nfive a",
        ),
        (
            "\"ayiwj\"Ayiwk\"aP",
            "one a\ntwothre|etwo a\nthree a\nfourfiv|efour a\nfive a",
        ),
    ] {
        let mut session = session(FAR);
        keys(&mut session, typed);
        assert_eq!(marked(&session), expected, "{typed}");
    }
}

/// The lower cursor is the primary one: the session's cursor and the marks of
/// Visual follow it.
#[test]
fn the_primary_cursor_stays_the_primary_one() {
    for (typed, primary) in [("x", 19), ("dd", 14), ("yyp", 33)] {
        let mut session = open(&FAR.replace('|', ""), &[20, 6]);
        keys(&mut session, typed);
        assert_eq!(session.cursor_offset(), primary, "{typed}");
    }
    let mut session = open(&FAR.replace('|', ""), &[20, 6]);
    keys(&mut session, "vl<Esc>");
    assert_eq!(
        session.get_mark('<').zip(session.get_mark('>')),
        Some((20, 21))
    );
    keys(&mut session, "iX<Esc>gUU");
    assert_eq!(session.text(), "one a\nTXWO A\nthree a\nFXOUR A\nfive a");
    let mut session = open(&FAR.replace('|', ""), &[20, 6]);
    keys(&mut session, "vl<Esc>oX<Esc>vl<Esc>OY<Esc>");
    assert_eq!(
        session.text(),
        "one a\ntwo a\nY\nX\nthree a\nfour a\nY\nX\nfive a"
    );
}

/// As a host does whose own main cursor was removed, and the next one took
/// its place.
#[test]
fn a_host_can_move_the_primary_cursor_onto_another_one() {
    use vim_core::execution::MultiCursorContext;
    use vim_core::primitives::Offset;
    use vim_core::state::MultiCursorCommand::{AddCursor, ClearSecondary};

    for (from, to) in [
        (&[0, 6, 20][..], &[6, 20][..]),
        (&[20, 0, 6], &[0, 6]),
        (&[0, 6, 20], &[0, 6]),
        (&[6, 20], &[6]),
        (&[6, 20], &[20]),
        (&[20, 6], &[6]),
    ] {
        let mut session = open(&FAR.replace('|', ""), from);
        let text = session.text().to_owned();
        let ctx = MultiCursorContext {
            text: &text,
            search_pattern: None,
            line_count: 5,
        };
        let engine = session.engine_mut();
        engine.sync_primary_cursor(to[0]);
        engine.execute_multi_cursor(&ClearSecondary, &ctx).unwrap();
        for &at in &to[1..] {
            let add = AddCursor(Offset::new(at));
            engine.execute_multi_cursor(&add, &ctx).unwrap();
        }
        let cursors = engine.state().multi_cursor().selections();
        let heads: Vec<usize> = cursors.iter().map(|c| c.head().get()).collect();
        assert_eq!(heads, to, "{from:?}");
        assert_eq!(cursors.primary().head().get(), to[0], "{from:?}");
    }
}

/// The session's cursor is on the first cursor after Visual ends: the primary
/// one, below it, stays.
#[test]
fn a_cursor_added_after_a_command_keeps_the_others() {
    let mut session = open(&FAR.replace('|', ""), &[20, 6]);
    keys(&mut session, "vl<Esc>");
    session.add_cursor(0).unwrap();
    assert_eq!(cursors(&session), [0, 7, 21]);
}

#[test]
fn escape_in_normal_leaves_the_primary_cursor() {
    let mut session = session(FAR);
    keys(&mut session, "yy<Esc>");
    assert_eq!(session.cursor_count(), 1);
    keys(&mut session, "p");
    assert_eq!(
        session.text(),
        "one a\ntwo a\ntwo a\nthree a\nfour a\nfive a"
    );
}

type Register = Option<(String, MotionType)>;

/// `typed` with the one cursor at `at`: the text, the cursor, the register.
fn alone(text: &str, at: usize, register: &Register, typed: &str) -> (String, usize, Register) {
    let mut session = open(text, &[at]);
    if let Some((text, kind)) = register {
        session.set_register('"', text, *kind);
    }
    keys(&mut session, typed);
    (
        session.text().to_owned(),
        session.cursor_offset(),
        session.get_register('"'),
    )
}

fn line_start(text: &str, at: usize) -> usize {
    let before = &text.as_bytes()[..at.min(text.len())];
    before
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |b| b + 1)
}

/// `typed` at each cursor alone, from the bottom up.
fn model(text: &mut String, at: &mut [usize], registers: &mut [Register], typed: &str) {
    for i in (0..at.len()).rev() {
        let (next, cursor, register) = alone(text, at[i], &registers[i], typed);
        let own_line = line_start(text, at[i]);
        let lines = matches!(registers[i], Some((_, MotionType::LineWise)));
        for (j, other) in at.iter_mut().enumerate() {
            if j > i {
                *other = (next.len() + *other).saturating_sub(text.len());
            } else if j < i && lines && typed.contains('P') && *other >= own_line {
                *other = own_line; // The lines stay in the order of the cursors.
            }
        }
        (*text, at[i], registers[i]) = (next, cursor, register);
    }
}

fn line() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "",
        "a",
        "one a",
        "  two bb",
        "äö ü",
        "x\ty",
        "seven eight",
    ])
}

fn check(
    lines: Vec<&str>,
    end: bool,
    picks: Vec<prop::sample::Index>,
    (first, put): (&str, &str),
    below: bool,
) -> Result<(), TestCaseError> {
    let mut text = lines.join("\n");
    let mut at: Vec<usize> = text
        .char_indices()
        .filter(|&(i, c)| c != '\n' || i == 0 || text.as_bytes()[i - 1] == b'\n')
        .map(|(i, _)| i)
        .collect();
    prop_assume!(!at.is_empty());
    if end {
        text.push('\n');
    }
    at = picks.iter().map(|pick| *pick.get(&at)).collect();
    at.sort_unstable();
    at.dedup();
    if first.ends_with('d') {
        // Two cursors on one line delete it once.
        at.dedup_by_key(|at| line_start(&text, *at));
    }
    prop_assume!(at.len() > 1);
    let mut session = if below {
        let primary_last: Vec<usize> = at.iter().rev().copied().collect();
        open(&text, &primary_last)
    } else {
        open(&text, &at)
    };
    let mut registers = vec![None; at.len()];
    match first {
        "line" => registers.fill(Some(("L1\n  L2\n".to_owned(), MotionType::LineWise))),
        "char" => registers.fill(Some(("ä b".to_owned(), MotionType::CharWise))),
        "block" => registers.fill(Some(("B1\nB2".to_owned(), MotionType::BlockWise))),
        _ => {}
    }
    if let Some((text, kind)) = &registers[0] {
        session.set_register('"', text, *kind);
    } else {
        model(&mut text, &mut at, &mut registers, first);
        keys(&mut session, first);
        prop_assert_eq!(session.text(), &text, "{}", first);
        let joined = |two: &[usize]| line_start(&text, two[1]) <= line_start(&text, two[0]);
        let fewer = session.cursor_count() < at.len();
        let joins = at.windows(2).any(joined);
        if (first.ends_with('d') && (fewer || joins)) || (fewer && joins) {
            return Ok(()); // `cursors_that_a_deletion_joins_put_all_of_it`
        }
        if first == "Vd" {
            // The wanted column is the one of the primary cursor.
            let lines = |at: &[usize]| {
                at.iter()
                    .map(|&at| line_start(&text, at))
                    .collect::<Vec<_>>()
            };
            prop_assert_eq!(lines(&cursors(&session)), lines(&at));
            at = cursors(&session);
        }
        prop_assert_eq!(cursors(&session), at.clone(), "{}", first);
    }
    let blocks = first == "block";
    let before = text.clone();
    model(&mut text, &mut at, &mut registers, put);
    keys(&mut session, put);
    prop_assert_eq!(session.text(), &text, "{} {}", first, put);
    let several = at.len();
    at.dedup();
    if at.len() > 1 && at.len() == several && !blocks {
        prop_assert_eq!(cursors(&session), at.clone(), "{} {}", first, put);
        // `gp` on the last line leaves the cursor after its line break.
        if at.last() != Some(&text.len()) {
            model(&mut text, &mut at, &mut registers, put);
            keys(&mut session, ".");
            prop_assert_eq!(session.text(), &text, "{} {}.", first, put);
            keys(&mut session, "u");
        }
    }
    keys(&mut session, "u");
    prop_assert_eq!(session.text(), before, "{} {}u", first, put);
    Ok(())
}

#[test]
fn several_cursors_put_what_each_puts_alone() {
    let firsts = [
        "yy", "dd", "2yy", "yiw", "Y", "Vy", "Vd", "vly", "viwy", "line", "char", "block",
    ];
    let puts = ["p", "P", "gp", "gP", "]p", "2p", "3P", "\"\"p"];
    let case = (
        prop::collection::vec(line(), 1..6),
        any::<bool>(),
        prop::collection::vec(any::<prop::sample::Index>(), 2..4),
        (
            prop::sample::select(firsts.to_vec()),
            prop::sample::select(puts.to_vec()),
        ),
        any::<bool>(),
    );
    let mut runner = proptest::test_runner::TestRunner::new(Config {
        cases: 3000,
        rng_seed: RngSeed::Fixed(1),
        failure_persistence: Some(Box::new(FileFailurePersistence::Off)),
        ..Config::default()
    });
    runner
        .run(&case, |(lines, end, picks, typed, below)| {
            check(lines, end, picks, typed, below)
        })
        .unwrap();
}
