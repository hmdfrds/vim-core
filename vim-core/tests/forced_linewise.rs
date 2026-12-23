//! `V` after an operator takes whole lines: those from the cursor's to the
//! motion's target, no other (ops.c `do_pending_operator()`).

use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};
use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::{LineNumber, RegisterName};

/// Lines hidden by a closed fold, first and last.
type Hidden = Option<(usize, usize)>;

fn session(text: &str, at: usize, hidden: Hidden) -> HostSession {
    let mut s = HostSession::new(text);
    if let Some((first, last)) = hidden {
        s.set_fold_state(vec![(LineNumber::new(first), LineNumber::new(last))]);
    }
    press(&mut s, ":set sw=4 et noautoindent<CR>");
    // For `n` and `;`.
    press(&mut s, "/b<CR>0fb");
    s.set_cursor_offset(at);
    s
}

fn press(s: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key_host(key);
    }
}

fn line_of(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count()
}

/// `motion` with a count, but for 1: `1%` is another motion.
fn times(count: usize, motion: &str) -> String {
    match count {
        1 => motion.to_owned(),
        _ => format!("{count}{motion}"),
    }
}

/// Where `keys` go from `at` without an operator.
fn plain(text: &str, at: usize, hidden: Hidden, keys: &str) -> usize {
    let mut s = session(text, at, hidden);
    press(&mut s, keys);
    s.cursor_offset()
}

/// Where an operator with `count` times `motion` goes: as without one, but
/// that the last `w` stays on its line, or goes from a line's end to the
/// next (textobject.c `fwd_word()` with `eol`).
fn target(text: &str, at: usize, hidden: Hidden, motion: &str, count: usize) -> usize {
    // Only the word motions of an operator go over a closed fold.
    let word = matches!(motion, "w" | "W" | "e" | "E" | "b" | "B" | "ge" | "gE");
    let hidden = hidden.filter(|_| word);
    if !matches!(motion, "w" | "W") {
        return plain(text, at, hidden, &times(count, motion));
    }
    let from = match count {
        1 => at,
        _ => plain(text, at, hidden, &times(count - 1, motion)),
    };
    from + usize::from(text[from..].starts_with('\n'))
}

/// The text and the unnamed register after `operator` on the lines of
/// `text` from `first` to `last`. A final line break ends the last line,
/// unless the `cursor` line is the empty one after it.
fn want(
    text: &str,
    operator: &str,
    first: usize,
    last: usize,
    cursor: usize,
) -> (String, Option<String>) {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let ends_in_break = text.ends_with('\n') && cursor + 1 < lines.len();
    if ends_in_break {
        lines.pop();
    }
    let last = last.min(lines.len() - 1);
    let register =
        matches!(operator, "d" | "y" | "c").then(|| lines[first..=last].join("\n") + "\n");
    let shifted = |line: &str| match line {
        "" => String::new(),
        _ => format!("    {line}"),
    };
    match operator {
        "d" => {
            lines.drain(first..=last);
        }
        "c" => {
            lines.splice(first..=last, ["Z".to_owned()]);
        }
        ">" => lines[first..=last].iter_mut().for_each(|l| *l = shifted(l)),
        "gU" => lines[first..=last]
            .iter_mut()
            .for_each(|l| *l = l.to_uppercase()),
        _ => assert_eq!(operator, "y"),
    }
    let end = if ends_in_break && !lines.is_empty() {
        "\n"
    } else {
        ""
    };
    (lines.join("\n") + end, register)
}

const LINES: &[&str] = &["", "a", "bb", "aa bb", "  a b", "é四 b", "(a)", "b. a b"];
const MOTIONS: &[&str] = &[
    "w", "w", "w", "W", "e", "E", "b", "B", "ge", "gE", "h", "l", "0", "^", "$", "g_", "|", "{",
    "}", "(", ")", "n", "N", ";", ",", "<BS>", "*", "#", "%",
];

/// How `V` with `motion` from `at` differs from the lines the motion names,
/// if it does.
fn difference(
    text: &str,
    at: usize,
    hidden: Hidden,
    operator: &str,
    motion: &str,
    count: usize,
) -> Option<String> {
    let line = line_of(text, at);
    // `cw` on a word is `ce` (normal.c `nv_wordcmd()`).
    let on_blank = text[at..].chars().next().is_none_or(char::is_whitespace);
    let motion = match motion {
        "w" if operator == "c" && !on_blank => "e",
        "W" if operator == "c" && !on_blank => "E",
        _ => motion,
    };
    let to = target(text, at, hidden, motion, count);
    let (mut first, mut last) = (line.min(line_of(text, to)), line.max(line_of(text, to)));
    if let Some((from, end)) = hidden {
        let shown = from - 1;
        // A closed fold is taken whole, with the line shown for it.
        if (shown..=end).contains(&first) {
            first = shown;
        }
        if (shown..=end).contains(&last) {
            last = end;
        }
    }
    let typed = if operator == "c" { "Z<Esc>" } else { "" };
    let mut s = session(text, at, hidden);
    press(
        &mut s,
        &format!("{operator}V{}{typed}", times(count, motion)),
    );
    let register = || {
        let r = s.engine().state().registers();
        let r = r.get(RegisterName::new('"').unwrap());
        r.map(|r| r.text().to_string())
    };
    let got = (s.text().to_owned(), register());
    let want = want(text, operator, first, last, line);
    if got == want {
        return None;
    }
    // A motion that fails cancels the operator.
    if to == at && got.1.is_none() && matches!(got.0.strip_suffix('Z'), None | Some("")) {
        let same = got.0 == text;
        return (!same).then(|| format!("{got:?}, the motion fails"));
    }
    Some(format!("{got:?} for lines {first} to {last}"))
}

/// Every motion with counts 1 to 4, from every place of small texts with
/// and without a final line break.
#[test]
fn forced_whole_lines_are_the_motions() {
    let mut cases = 0;
    let mut wrong = Vec::new();
    for text in ["aa\nbb\ncc\n", "a\n\nbb", "\n\n"] {
        for at in (0..=text.len()).filter(|&at| text.is_char_boundary(at)) {
            for operator in ["d", "y"] {
                for motion in MOTIONS {
                    for count in 1..=4 {
                        cases += 1;
                        if let Some(d) = difference(text, at, None, operator, motion, count) {
                            wrong.push(format!("{text:?} at {at} {operator}V{count}{motion}: {d}"));
                        }
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {cases}:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert!(cases > 4000, "{cases}");
}

/// `gn` names the lines of its match, wherever the cursor is.
#[test]
fn forced_whole_lines_of_a_match() {
    for (operator, text, register) in [
        ("d", "aa\ncc\n", "bb\n"),
        ("y", "aa\nbb\ncc\n", "bb\n"),
        ("c", "aa\nZ\ncc\n", "bb\n"),
    ] {
        let typed = if operator == "c" { "Z<Esc>" } else { "" };
        let mut s = session("aa\nbb\ncc\n", 0, None);
        press(&mut s, &format!("{operator}Vgn{typed}"));
        assert_eq!(s.text(), text);
        let r = s.engine().state().registers();
        let r = r.get(RegisterName::new('"').unwrap()).unwrap();
        assert_eq!(r.text().to_string(), register);
    }
}

proptest! {
    #![proptest_config(Config {
        cases: 3000,
        rng_seed: RngSeed::Fixed(18),
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn forced_whole_lines_on_random_text(
        lines in prop::collection::vec(prop::sample::select(LINES), 1..8),
        final_break in any::<bool>(),
        at in (0..8usize, 0..8usize),
        fold in prop::option::of((1..7usize, 0..3usize)),
        operator in prop::sample::select(&["d", "y", "c", ">", "gU"][..]),
        motion in prop::sample::select(MOTIONS),
        count in 1..5usize,
    ) {
        let hidden = fold
            .map(|(first, more)| (first, first + more))
            .filter(|&(_, last)| last < lines.len());
        let mut line = at.0 % lines.len();
        if let Some((first, last)) = hidden {
            if (first..=last).contains(&line) {
                line = first - 1;
            }
        }
        let text = format!("{}{}", lines.join("\n"), if final_break { "\n" } else { "" });
        let start: usize = lines[..line].iter().map(|l| l.len() + 1).sum();
        let col = lines[line].char_indices().nth(at.1).map_or(0, |(i, _)| i);
        let at = start + col;
        let d = difference(&text, at, hidden, operator, motion, count);
        prop_assert_eq!(
            d, None, "{:?} at {} {}V{}{}, hidden {:?}", text, at, operator, count, motion, hidden
        );
    }
}

/// The register gets the line only, not the break before it, also when the
/// line above is empty and the text ends with a line break.
#[test]
fn dd_on_the_last_line_below_an_empty_one() {
    let mut s = session("a\n\nb\n", 3, None);
    press(&mut s, "dd");
    let r = s.engine().state().registers();
    let r = r.get(RegisterName::new('"').unwrap()).unwrap();
    assert_eq!(r.text().to_string(), "b\n");
}
