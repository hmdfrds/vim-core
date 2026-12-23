//! Linewise operators at the end of the text, as Vim has them editing the
//! file: a final line break ends the last line. The empty line a host shows
//! after it is not taken, unless the operator is given there, and after a
//! delete of the last lines the cursor goes up.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::RegisterName;

fn press(s: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key_host(key);
    }
}

fn start_of(text: &str, line: usize) -> usize {
    text.split('\n').take(line).map(|l| l.len() + 1).sum()
}

fn session(text: &str, line: usize, col: usize) -> HostSession {
    let mut s = HostSession::new(text);
    press(&mut s, ":set noautoindent<CR>");
    s.set_cursor_offset(start_of(text, line) + col);
    s
}

fn register(s: &HostSession) -> String {
    let registers = s.engine().state().registers();
    let register = registers.get(RegisterName::new('"').unwrap());
    register.map_or_else(String::new, |r| r.text().to_string())
}

fn line_of(s: &HostSession) -> usize {
    s.text()[..s.cursor_offset()].matches('\n').count()
}

/// Ways to take the lines `first..=last` of `count`, from the first of them.
/// `X` stands for the operator.
const WAYS: &[&str] = &[
    "{n}XX", "X{j}j", "X{k}k", "VX", "XG", "Xgg", "XV{j}j", "V{j}jX", "X'm", "V'mX", ":X", ":,X",
];

/// The keys of `way` with `operator`, the line to start from and the lines
/// taken, for up to `n` lines from `line`.
fn keys(
    way: &str,
    op: char,
    line: usize,
    n: usize,
    count: usize,
) -> Option<(String, usize, usize)> {
    let last = line + n - 1;
    let fits = last < count;
    let x = op.to_string();
    let ex = matches!(op, 'd' | 'y');
    let one = n == 1;
    Some(match way {
        "{n}XX" if one => (format!("{x}{x}"), line, line),
        "{n}XX" if line + 1 < count => (format!("{n}{x}{x}"), line, last.min(count - 1)),
        "X{j}j" if fits && !one => (format!("{x}{}j", n - 1), line, last),
        "X{k}k" if fits && !one => (format!("{x}{}k", n - 1), last, last),
        "VX" if one => (format!("V{x}"), line, line),
        "XG" => (format!("{x}G"), line, count - 1),
        "Xgg" => (format!("{x}gg"), line, line),
        "XV{j}j" if fits && !one => (format!("{x}V{}j", n - 1), line, last),
        "V{j}jX" if fits && !one => (format!("V{}j{x}", n - 1), line, last),
        "X'm" if fits => (format!("{x}'m"), line, last),
        "V'mX" if fits => (format!("V'm{x}"), line, last),
        ":X" if ex && one => (format!(":{x}<CR>"), line, line),
        ":,X" if ex && fits => (format!(":{},{}{x}<CR>", line + 1, last + 1), line, last),
        _ => return None,
    })
}

/// The first line the keys of `way` take.
fn first_line(way: &str, line: usize) -> usize {
    if way == "Xgg" {
        0
    } else {
        line
    }
}

/// The lines an operator given on `line` works on, and whether a final line
/// break ends the last one. On the empty line after it that is a line too.
fn file_lines(text: &str, line: usize) -> (Vec<&str>, bool) {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let ends_in_break = text.ends_with('\n') && line + 1 < lines.len();
    if ends_in_break {
        lines.pop();
    }
    (lines, ends_in_break)
}

/// The text of `lines`.
fn joined(lines: &[&str], ends_in_break: bool) -> String {
    let end = if ends_in_break && !lines.is_empty() {
        "\n"
    } else {
        ""
    };
    lines.join("\n") + end
}

/// What `way` leaves of `text`, against its lines.
fn check(
    text: &str,
    line: usize,
    n: usize,
    col: usize,
    way: &str,
    op: char,
) -> Result<bool, String> {
    let count = text.split('\n').count();
    let Some((keys, from, last)) = keys(way, op, line, n, count) else {
        return Ok(false);
    };
    let (lines, ends_in_break) = file_lines(text, from);
    // `2dd` fails on the last line (normal.c `cursor_down()`).
    if way == "{n}XX" && n > 1 && from + 1 == lines.len() {
        return Ok(false);
    }
    let mark = last;
    let last = last.min(lines.len() - 1);
    let first = first_line(way, line);
    // An empty text has no lines to delete here (memline.c ML_EMPTY).
    if text.is_empty() {
        return Ok(false);
    }
    let taken = lines[first..=last].join("\n") + "\n";
    let mut left: Vec<&str> = lines.clone();
    match op {
        'd' => drop(left.drain(first..=last)),
        'c' => drop(left.splice(first..=last, ["Z"])),
        _ => {}
    }
    let want = joined(&left, ends_in_break);
    let col = (0..=col.min(lines[from].len().saturating_sub(1)))
        .rev()
        .find(|&c| lines[from].is_char_boundary(c))
        .unwrap_or(0);
    let mut s = session(text, from, col);
    if way.contains('\'') {
        s.set_cursor_offset(start_of(text, mark));
        press(&mut s, "mm");
        s.set_cursor_offset(start_of(text, from) + col);
    }
    let before = if way.starts_with('V') || way.starts_with(':') {
        start_of(text, first)
    } else if way == "X'm" && from == mark {
        // To the first non-blank of the line, which can be before the cursor.
        let blanks = lines[from].len() - lines[from].trim_start().len();
        s.cursor_offset().min(start_of(text, from) + blanks)
    } else {
        s.cursor_offset()
    };
    let wrong = |what: &str, got: &dyn std::fmt::Debug, want: &dyn std::fmt::Debug| {
        Err(format!(
            "{text:?} line {from} col {col} {keys} (lines {first} to {last}), {what}: got {got:?}, want {want:?}"
        ))
    };
    press(&mut s, &keys);
    if op == 'c' {
        press(&mut s, "Z<Esc>");
    }
    if s.text() != want {
        return wrong("text", &s.text(), &want);
    }
    if register(&s) != taken {
        return wrong("register", &register(&s), &taken);
    }
    if op != 'd' {
        return Ok(true);
    }
    let at = first.min(left.len().saturating_sub(1));
    if line_of(&s) != at {
        return wrong("cursor line", &line_of(&s), &at);
    }
    // `P` puts them back, or `p` when they were the last lines.
    let put = if left.is_empty() {
        None
    } else if first < left.len() {
        Some("P")
    } else {
        Some("p")
    };
    if let Some(put) = put {
        let after = s.cursor_offset();
        press(&mut s, put);
        if s.text() != text {
            return wrong(put, &s.text(), &text);
        }
        if line_of(&s) != first {
            return wrong("cursor line of the put", &line_of(&s), &first);
        }
        press(&mut s, "u");
        if s.text() != want || line_of(&s) != line_of_at(&want, after) {
            return wrong("undo of the put", &(s.text(), line_of(&s)), &(&want, after));
        }
    }
    press(&mut s, "u");
    if s.text() != text {
        return wrong("undo", &s.text(), &text);
    }
    if from == first && s.cursor_offset() != before {
        return wrong("cursor of the undo", &s.cursor_offset(), &before);
    }
    press(&mut s, "<C-r>");
    if s.text() != want {
        return wrong("redo", &s.text(), &want);
    }
    Ok(true)
}

fn line_of_at(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count()
}

/// The end of a script (`|` is the cursor).
#[test]
fn the_end_of_a_file() {
    let text = "aa\nbb\ncc\n";
    let func = "func a():\n\tpass\n\nfunc b():\n\tpass\n";
    let b = text.find("bb").unwrap();
    let c = text.find("cc").unwrap();
    let pass = func.rfind("\tpass").unwrap();
    let func_b = func.find("func b").unwrap();
    for (text, at, keys, want) in [
        (text, c, "dd", "aa\n|bb\n"),
        (text, c, "Vd", "aa\n|bb\n"),
        (text, c, ":d<CR>", "aa\n|bb\n"),
        (text, c, "qqddq", "aa\n|bb\n"),
        (text, c, "VGd", "aa\n|bb\n"),
        (text, c, "dG", "aa\n|bb\n"),
        (text, c, "dj", "aa\n|bb\n"),
        (text, c, "2dd", "aa\nbb\n|cc\n"),
        (text, c, "ddP", "aa\n|cc\nbb\n"),
        (text, c, "ddp", "aa\nbb\n|cc\n"),
        (text, c, "dddd", "|aa\n"),
        (text, c, "dd.", "|aa\n"),
        (text, c, "qqddq@q", "|aa\n"),
        (text, c, "dddddd", "|"),
        (text, c, "ddu", "aa\nbb\n|cc\n"),
        (text, c, "ddu<C-r>", "aa\n|bb\n"),
        (text, c, "Vdu<C-r>", "aa\n|bb\n"),
        (text, c, ":d<CR>u<C-r>", "aa\n|bb\n"),
        (text, b, "dGu<C-r>", "|aa\n"),
        (text, b, "ddu<C-r>", "aa\n|cc\n"),
        (text, c, "dk", "|aa\n"),
        (text, c, "ccZ<Esc>", "aa\nbb\n|Z\n"),
        (text, c, "yyp", "aa\nbb\ncc\n|cc\n"),
        (text, b, "2dd", "|aa\n"),
        (text, b, "9dd", "|aa\n"),
        (text, b, "dj", "|aa\n"),
        (text, b, "d9j", "|aa\n"),
        (text, b, "dG", "|aa\n"),
        (text, b, "VGd", "|aa\n"),
        (text, b, ":.,$d<CR>", "|aa\n"),
        (text, b, "dGp", "aa\n|bb\ncc\n"),
        (text, b, "cGZ<Esc>", "aa\n|Z\n"),
        (text, b, "yGP", "aa\n|bb\ncc\nbb\ncc\n"),
        (text, 0, "dG", "|"),
        (text, 0, ":%d<CR>", "|"),
        (func, pass, "dd", "func a():\n\tpass\n\n|func b():\n"),
        (func, pass, "dddd", "func a():\n\tpass\n|\n"),
        (func, func_b, "dap", "func a():\n|\tpass\n"),
        (func, func_b, "dip", "func a():\n\tpass\n|\n"),
        // The paragraph has no blank line after it, so `ap` takes the one
        // before (textobject.c `current_par()`).
        (func, func_b, "capZ<Esc>", "func a():\n\tpass\n|Z\n"),
        (func, func_b, "VapcZ<Esc>", "func a():\n\tpass\n|Z\n"),
        (func, func_b, "cipZ<Esc>", "func a():\n\tpass\n\n|Z\n"),
        ("\nbb\n", 1, "capZ<Esc>", "|Z\n"),
        // On the empty line after the text it is a line.
        (text, text.len(), "dd", "aa\nbb\n|cc"),
        (text, text.len(), "dk", "aa\n|bb"),
        (text, text.len(), "Vkd", "aa\n|bb"),
        ("aa\n\n\ncc\n", 8, "Vkd", "aa\n\n|"),
        // Without a final line break an empty line above is a line.
        ("aa\n\ncc", 4, "dd", "aa\n|"),
        ("aa\n\ncc", 4, ":d<CR>", "aa\n|"),
    ] {
        let mut s = HostSession::new(text);
        press(&mut s, ":set noautoindent<CR>");
        s.set_cursor_offset(at);
        press(&mut s, keys);
        let mut got = s.text().to_owned();
        got.insert(s.cursor_offset(), '|');
        assert_eq!(got, want, "{keys} at {at} of {text:?}");
    }
}

/// The register holds the lines with their breaks and no line more.
#[test]
fn the_register_at_the_end_of_a_file() {
    for (line, keys, want) in [
        (2, "dd", "cc\n"),
        (2, "dG", "cc\n"),
        (1, "yG", "bb\ncc\n"),
        (1, "yj", "bb\ncc\n"),
        (1, "VGy", "bb\ncc\n"),
        (0, ":%y<CR>", "aa\nbb\ncc\n"),
        (3, "yy", "\n"),
    ] {
        let mut s = session("aa\nbb\ncc\n", line, 0);
        press(&mut s, keys);
        assert_eq!(register(&s), want, "{keys} on line {line}");
    }
}

/// Every way and count, from every line of texts with and without an empty
/// last line.
#[test]
fn linewise_commands_take_their_lines() {
    let mut cases = 0;
    let mut wrong = Vec::new();
    for text in [
        "aa\nbb\ncc\n",
        "aa\nbb\ncc",
        "a\n\nbb\n",
        "a\n\n",
        "\n",
        "\n\n",
        "\n\n\n",
        "a",
        "a\n",
        "\na",
        "\na\n",
        "  a\n\tb\n\n",
        "é\n字 b\n",
    ] {
        let count = text.split('\n').count();
        for line in 0..count {
            for n in 1..=count + 1 {
                for way in WAYS {
                    for op in ['d', 'y', 'c'] {
                        match check(text, line, n, 1, way, op) {
                            Ok(ran) => cases += usize::from(ran),
                            Err(e) => {
                                cases += 1;
                                wrong.push(e);
                            }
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
    assert!(cases > 1000, "{cases}");
}

/// `dd` with a count `times` over, typed again, with `.` and from a macro.
fn repeated(text: &str, line: usize, n: usize, times: usize) {
    let mut left = text.to_owned();
    let mut at = line;
    let mut taken = String::new();
    for _ in 0..times {
        let (mut lines, ends_in_break) = file_lines(&left, at);
        // A count on the last line fails, but not in an empty text.
        if n > 1 && at + 1 >= lines.len() && !left.is_empty() {
            break;
        }
        let end = (at + n).min(lines.len());
        taken = lines.drain(at..end).collect::<Vec<_>>().join("\n") + "\n";
        at = at.min(lines.len().saturating_sub(1));
        left = joined(&lines, ends_in_break);
    }
    let want = (left, at, taken);
    let one = format!("{n}dd");
    for keys in [
        one.repeat(times),
        one.clone() + &".".repeat(times - 1),
        format!("qq{one}q{}", "@q".repeat(times - 1)),
    ] {
        let mut s = session(text, line, 0);
        press(&mut s, &keys);
        let got = (s.text().to_string(), line_of(&s), register(&s));
        // The register of a macro that stops is its own.
        if keys.starts_with('q') {
            assert_eq!(
                (&got.0, got.1),
                (&want.0, want.1),
                "{text:?} line {line} {keys}"
            );
        } else {
            assert_eq!(got, want, "{text:?} line {line} {keys}");
        }
    }
}

/// `:g` with `d` takes the lines that match, and a last empty line stays.
fn global(text: &str) {
    let lines: Vec<&str> = text.split('\n').collect();
    let (gone, left): (Vec<&str>, Vec<&str>) = lines.iter().partition(|l| l.contains('a'));
    let mut s = session(text, 0, 0);
    press(&mut s, ":g/a/d<CR>");
    assert_eq!(s.text(), left.join("\n"), "{text:?} :g/a/d");
    if let Some(last) = gone.last() {
        assert_eq!(register(&s), format!("{last}\n"), "{text:?} :g/a/d");
        press(&mut s, "u");
        assert_eq!(s.text(), text, ":g/a/d and undo");
    }
}

const LINES: &[&str] = &["", "", "a", "bb", "  a b", "\tb", "é四 b", "   "];

fn text() -> impl Strategy<Value = String> {
    (
        prop::collection::vec(prop::sample::select(LINES), 1..7),
        any::<bool>(),
    )
        .prop_map(|(lines, last_is_empty)| lines.join("\n") + if last_is_empty { "\n" } else { "" })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 3000,
        rng_seed: RngSeed::Fixed(19),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn linewise_commands_on_random_text(
        text in text(),
        line in any::<prop::sample::Index>(),
        (n, col, times) in (1usize..5, 0usize..4, 1usize..5),
        way in prop::sample::select(WAYS),
        op in prop::sample::select(&['d', 'd', 'd', 'y', 'c'][..]),
    ) {
        let line = line.index(text.split('\n').count());
        let result = check(&text, line, n, col, way, op);
        prop_assert!(result.is_ok(), "{}", result.unwrap_err());
        repeated(&text, line, n, times);
        global(&text);
    }
}

/// Redo of a delete of the last lines goes to the start of the line above,
/// where the delete left the cursor.
#[test]
fn redo_at_the_end_of_the_text() {
    for (keys, want) in [
        ("dd", "aa\n|bb"),
        ("Vd", "aa\n|bb"),
        (":d<CR>", "aa\n|bb"),
        ("dk", "|aa"),
        (":2d<CR>", "aa\n|cc"),
    ] {
        let mut s = session("aa\nbb\ncc", 2, 0);
        press(&mut s, keys);
        press(&mut s, "u<C-r>");
        let mut got = s.text().to_owned();
        got.insert(s.cursor_offset(), '|');
        assert_eq!(got, want, "{keys}");
    }
}
