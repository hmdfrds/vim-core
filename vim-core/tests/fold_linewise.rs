//! Which lines an operator takes at a closed fold. With a linewise motion it
//! takes the fold whole at both ends, with the line shown for it (ops.c
//! `do_pending_operator()`, "Include folded lines completely"). A doubled
//! operator and linewise Visual take the lines named: the shown line is text.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::{LineNumber, RegisterName};

fn press(s: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = s.process_key_host(key);
    }
}

fn start_of(text: &str, line: usize) -> usize {
    text.split('\n').take(line).map(|l| l.len() + 1).sum()
}

/// A closed fold: the line shown for it and the last one it hides.
type Fold = (usize, usize);

fn session(text: &str, folds: &[Fold]) -> HostSession {
    let mut s = HostSession::new(text);
    press(&mut s, ":set sw=4 et noautoindent<CR>");
    let hidden = |&(shown, last): &Fold| (LineNumber::new(shown + 1), LineNumber::new(last));
    s.set_fold_state(folds.iter().map(hidden).collect());
    s
}

fn register(s: &HostSession) -> String {
    let registers = s.engine().state().registers();
    let register = registers.get(RegisterName::new('"').unwrap());
    register.map_or_else(String::new, |r| r.text().to_string())
}

/// Ways to name the lines between the cursor's and another. `X` is the
/// operator, `n` the lines between them, `N` one more.
const DOWN: &[&str] = &[
    "NXX", "Xnj", "XG", "X'm", "XVnj", "VnjX", "V'mX", "XN_", "Xn+", "Xn<CR>",
];
const UP: &[&str] = &["Xnk", "Xgg", "X'm", "XVnk", "VnkX", "V'mX", "Xn-"];

/// `way` from `line` to `to` and column `col`, against the lines `ops.c`
/// takes. `n` counts the lines hidden too.
fn check(
    text: &str,
    folds: &[Fold],
    line: usize,
    to: usize,
    col: usize,
    way: &str,
    op: &str,
) -> Result<bool, String> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let n = line.abs_diff(to);
    let ends_text = match way {
        "XG" => to + 1 == lines.len(),
        "Xgg" => to == 0,
        _ => true,
    };
    let counted = way.contains('n');
    let hidden = |l: usize| folds.iter().any(|f| f.0 < l && l <= f.1);
    // Visual motions go over a closed fold, and `V` on the cursor's line only
    // is `VX`.
    let visual = way.starts_with('V') && counted;
    let crossed = (line.min(to)..=line.max(to)).any(|l| hidden(l) || hidden(l + 1));
    if !ends_text || (counted && n == 0) || (visual && crossed) || hidden(line) {
        return Ok(false);
    }
    let number = |s: &str, m: usize| if m == 1 { String::new() } else { m.to_string() } + s;
    let mut keys = String::new();
    for c in way.chars() {
        match c {
            'X' => keys += op,
            'n' => keys += &number("", n),
            'N' => keys += &number("", n + 1),
            _ => keys.push(c),
        }
    }
    // A doubled operator and Visual take the lines named.
    let named = way == "NXX" || way.starts_with('V');
    let fold_of = |l: usize| folds.iter().find(|f| (f.0..=f.1).contains(&l));
    let (mut first, mut last) = (line.min(to), line.max(to));
    let starts_in_fold = fold_of(first).is_some();
    if !named {
        first = fold_of(first).map_or(first, |f| f.0);
        last = fold_of(last).map_or(last, |f| f.1);
    }
    // A final line break ends the last line, unless the cursor is after it.
    let ends_in_break = text.ends_with('\n') && line + 1 < lines.len();
    if ends_in_break {
        lines.pop();
        last = last.min(lines.len() - 1);
        // `2dd` fails on the last line.
        if way == "NXX" && n > 0 && line + 1 == lines.len() {
            return Ok(false);
        }
    }
    let mut left: Vec<String> = lines.iter().map(ToString::to_string).collect();
    match op {
        "d" => drop(left.drain(first..=last)),
        "c" => drop(left.splice(first..=last, ["Z".to_owned()])),
        ">" => {
            for l in left[first..=last].iter_mut().filter(|l| !l.is_empty()) {
                l.insert_str(0, "    ");
            }
        }
        "gU" => left[first..=last]
            .iter_mut()
            .for_each(|l| *l = l.to_uppercase()),
        _ => {}
    }
    let mut s = session(text, folds);
    s.set_cursor_offset(start_of(text, to));
    press(&mut s, "mm");
    let col = col.min(lines[line].len().saturating_sub(1));
    let at = start_of(text, line) + col;
    s.set_cursor_offset(at);
    press(&mut s, &keys);
    if op == "c" {
        press(&mut s, "Z<Esc>");
    }
    let name = format!("{text:?} folds {folds:?} line {line} col {col} {keys}");
    let mut want = left.join("\n");
    if ends_in_break && !left.is_empty() {
        want.push('\n');
    }
    if s.text() != want {
        return Err(format!("{name}: got {:?}, want {want:?}", s.text()));
    }
    let taken = lines[first..=last].join("\n") + "\n";
    if matches!(op, "d" | "c" | "y") && register(&s) != taken {
        return Err(format!(
            "{name}: register {:?}, want {taken:?}",
            register(&s)
        ));
    }
    if op == "y" {
        return Ok(true);
    }
    // The host opens or moves its folds with the text.
    s.clear_fold_state();
    press(&mut s, "u");
    if s.text() != text {
        return Err(format!("{name}: undo gives {:?}", s.text()));
    }
    // Upward the cursor goes to the motion's column.
    if op == "d" && (starts_in_fold || (first == line && line != to)) {
        let column_0 = starts_in_fold || way.starts_with('V');
        let want = if column_0 { start_of(text, first) } else { at };
        if s.cursor_offset() != want {
            let got = s.cursor_offset();
            return Err(format!("{name}: undo goes to {got}, want {want}"));
        }
    }
    Ok(true)
}

const FUNC: &str = "\nfunc a():\n  var x\n  var y\nfunc b():\n  pass\n";

/// Every way between all lines of a small script, open and folded.
#[test]
fn the_lines_taken_at_closed_folds() {
    let mut cases = 0;
    let mut wrong = Vec::new();
    for folds in [&[][..], &[(1, 3)], &[(1, 3), (4, 5)], &[(4, 6)], &[(0, 1)]] {
        for line in 0..7 {
            for to in 0..7 {
                for way in if line <= to { DOWN } else { UP } {
                    for op in ["d", "y", "c", ">", "gU"] {
                        match check(FUNC, folds, line, to, 2, way, op) {
                            Ok(ran) => cases += usize::from(ran),
                            Err(e) => wrong.push(e),
                        }
                    }
                }
            }
        }
    }
    let n = wrong.len();
    assert!(wrong.is_empty(), "{n} of {cases}:\n{}", wrong.join("\n"));
    assert!(cases > 4000, "{cases}");
}

/// The text after `keys` from the start of `line`, with lines 2 and 3 of
/// [`FUNC`] hidden below line 1.
fn after(line: usize, keys: &str) -> String {
    let mut s = session(FUNC, &[(1, 3)]);
    s.set_cursor_offset(start_of(FUNC, line));
    press(&mut s, keys);
    s.text().to_owned()
}

#[test]
fn a_linewise_motion_takes_a_closed_fold_whole() {
    let below = "func b():\n  pass\n";
    let body = "func a():\n  var x\n  var y\n";
    for (line, keys, want) in [
        (0, "dj", below.to_owned()),
        (0, "cjZ<Esc>", format!("Z\n{below}")),
        (0, "yjP", format!("\n{body}{FUNC}")),
        (0, "gUj", format!("\n{}{below}", body.to_uppercase())),
        (
            0,
            ">j",
            FUNC.replace("func a", "    func a")
                .replace("  var", "      var"),
        ),
        (
            0,
            ":set tw=80<CR>gqj",
            format!("\nfunc a(): var x var y\n{below}"),
        ),
        (4, "dk", "\n  pass\n".to_owned()),
        (1, "dk", below.to_owned()),
        (1, "dgg", below.to_owned()),
        (1, "dG", "\n".to_owned()),
        (1, "d_", format!("\n{below}")),
        (1, "dVw", format!("\n{below}")),
        (1, "dVl", format!("\n{below}")),
        (1, "dVj", format!("\n{below}")),
        (1, "ma4jd'a", String::new()),
        (0, "ma4jd'a", String::new()),
    ] {
        assert_eq!(after(line, keys), want, "{keys} from line {line}");
    }
}

/// The text v2.0.0-beta.2 and v1.11.1 of godot-vim gave in Godot: the shown
/// line is a line like any other. Godot's Delete Line does the same
/// (code_edit.cpp `delete_lines()`).
#[test]
fn a_doubled_operator_and_visual_lines_take_the_lines_named() {
    let without = |lines: &str| FUNC.replacen(lines, "", 1);
    let header = "func a():\n";
    for (line, keys, want) in [
        (1, "dd", without(header)),
        (1, "Vd", without(header)),
        (1, "2dd", without("func a():\n  var x\n")),
        (0, "Vjd", without("\nfunc a():\n")),
        (0, "2dd", without("\nfunc a():\n")),
        (1, "Vkd", without("\nfunc a():\n")),
        (1, "yyP", FUNC.replacen(header, "func a():\nfunc a():\n", 1)),
        (1, "ccZ<Esc>", FUNC.replacen("func a():", "Z", 1)),
        (1, ">>", FUNC.replacen("func a", "    func a", 1)),
        (1, "V>", FUNC.replacen("func a", "    func a", 1)),
        (
            4,
            "V>1G2G.",
            FUNC.replacen("func b", "    func b", 1)
                .replacen("func a", "    func a", 1),
        ),
        (1, "dd.", without("func a():\n  var x\n")),
    ] {
        assert_eq!(after(line, keys), want, "{keys} from line {line}");
    }
}

/// Vim starts in column 0 of a closed fold (ops.c `do_pending_operator()`).
#[test]
fn undo_goes_to_column_0_of_a_closed_fold() {
    let shown = start_of(FUNC, 1);
    for (keys, column) in [
        ("dd", 0),
        ("2dd", 0),
        ("dj", 0),
        ("dG", 0),
        ("dVw", 0),
        ("Vd", 0),
        ("zRdd", 5),
    ] {
        let mut s = session(FUNC, &[(1, 3)]);
        s.set_cursor_offset(shown + 5);
        if keys.starts_with("zR") {
            s.clear_fold_state();
        }
        press(&mut s, keys.trim_start_matches("zR"));
        s.clear_fold_state();
        press(&mut s, "u");
        assert_eq!(
            (s.text(), s.cursor_offset()),
            (FUNC, shown + column),
            "{keys}"
        );
    }
}

const LINES: &[&str] = &["", "a", "bb c", "  a b", "é四 b", "b", "   "];

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 6000,
        rng_seed: RngSeed::Fixed(20),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_lines_taken_on_random_text(
        lines in prop::collection::vec(prop::sample::select(LINES), 2..9),
        sizes in prop::collection::vec((0..3usize, 1..4usize), 0..4),
        line in any::<prop::sample::Index>(),
        to in any::<prop::sample::Index>(),
        way in any::<prop::sample::Index>(),
        op in prop::sample::select(&["d", "d", "y", "c", ">", "gU"][..]),
    ) {
        let text = lines.join("\n");
        let mut folds = Vec::new();
        let mut next = 0;
        for (gap, size) in sizes {
            let shown = next + gap;
            if shown + size < lines.len() {
                folds.push((shown, shown + size));
                next = shown + size + 1;
            }
        }
        let (line, to) = (line.index(lines.len()), to.index(lines.len()));
        let way = if line <= to { DOWN[way.index(DOWN.len())] } else { UP[way.index(UP.len())] };
        let result = check(&text, &folds, line, to, 0, way, op);
        prop_assert!(result.is_ok(), "{}", result.unwrap_err());
    }
}
