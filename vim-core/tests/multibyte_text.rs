//! Random keys over text of one to four byte characters: nothing panics, and
//! the cursor, the marks and the selection stay on characters after every
//! key.

use std::fmt::Write as _;
use std::panic::{catch_unwind, AssertUnwindSafe};

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::LineNumber;

const MARKS: &str = "abA<>[].^'`";

fn check(s: &HostSession) -> Result<(), String> {
    let text = s.text();
    let on_character = |at: usize| at <= text.len() && text.is_char_boundary(at);
    let mut wrong = String::new();
    let cursor = s.cursor_offset();
    if !on_character(cursor) {
        let _ = write!(wrong, " cursor {cursor}");
    }
    for name in MARKS.chars() {
        if let Some(at) = s.get_mark(name).filter(|&at| !on_character(at)) {
            let _ = write!(wrong, " mark {name} {at}");
        }
    }
    if let Some((anchor, head)) = s.selection_raw() {
        if !on_character(anchor) || !on_character(head) {
            let _ = write!(wrong, " selection {anchor} {head}");
        }
    }
    if wrong.is_empty() {
        return Ok(());
    }
    Err(format!("off a character in {text:?}:{wrong}"))
}

fn run(
    text: &str,
    folds: &[(usize, usize)],
    cursor: usize,
    host: (bool, bool),
    keys: &str,
) -> Result<(), String> {
    let mut done = 0;
    let parsed = parse_keys_from_string(keys);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut s = HostSession::new(text);
        let (shadow, onemore) = host;
        if shadow {
            s.set_shadow_text(text);
        }
        if onemore {
            let _ = s.source_config("set autoindent\nset shiftwidth=2\nset virtualedit=onemore\n");
        }
        let _ = s.source_config("nnoremap Z lxj\n");
        if !folds.is_empty() {
            let folds = folds
                .iter()
                .map(|&(from, to)| (LineNumber::new(from + 1), LineNumber::new(to)));
            s.set_fold_state(folds.collect());
        }
        s.set_cursor_offset(cursor);
        for key in &parsed {
            let _ = s.process_key_host(key.clone());
            done += 1;
            check(&s)?;
        }
        Ok(())
    }));
    let at = |why: String| format!("{why} at key {done} of {}", parsed.len());
    match result {
        Ok(result) => result.map_err(at),
        Err(panic) => {
            let why = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()));
            Err(at(format!("panic: {}", why.unwrap_or_default())))
        }
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 >> 33).expect("31 bits") % n
    }
    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

const CHARS: &[&str] = &[
    "a", "bb", "é", "€", "字", "𝄞", "😀", "e\u{301}", "\u{301}", " ", " ", "\t", ".", "(", ")",
    "\"", "7", "\u{3000}",
];
const OPERATORS: &[&str] = &[
    "d", "d", "c", "y", ">", "<lt>", "=", "gq", "gw", "gu", "gU", "g~", "g?", "zf", "ys",
];
const MOTIONS: &[&str] = &[
    "w", "w", "W", "e", "E", "b", "B", "ge", "gE", "_", "$", "<Home>", "^", "j", "k", "h", "l",
    "G", "gg", "}", "{", ")", "(", "%", "fa", "t€", "F字", "Té", ";", ",", "`a", "'a", "`b",
    "`<lt>", "`>", "`]", "`[", "'.", "`^", "``", "iw", "aw", "iW", "ip", "ap", "is", "i(", "a\"",
    "/€<CR>", "?a<CR>", "n", "N", "gn", "|", "3|", "g_", "gj",
];
const COMMANDS: &[&str] = &[
    "gq<lt>",
    "gq>",
    "gw=",
    "y>",
    "d=",
    "cgU",
    "dx",
    "x",
    "X",
    "D",
    "J",
    "gJ",
    "p",
    "P",
    "gp",
    "]p",
    "~",
    "r字",
    "ra",
    "r<CR>",
    "s€<Esc>",
    "S字<Esc>",
    "Ca<Esc>",
    "R€é<Esc>",
    "R€<BS><BS><Esc>",
    "i€<Esc>",
    "a𝄞<Esc>",
    "I <Esc>",
    "Aé<Esc>",
    "o字<Esc>",
    "Oa<Esc>",
    "3iaé<Esc>",
    "ia<CR>€<Esc>",
    "ia<BS><BS><BS><Esc>",
    "a<C-w><Esc>",
    "a<C-u><Esc>",
    "i<C-o>x<Esc>",
    "i<Left>a<Right>€<Esc>",
    "i<Del><Del><Esc>",
    "i<C-r>\"<Esc>",
    "gi€<Esc>",
    "a<C-t><C-d><Esc>",
    "i<C-e><C-y><Esc>",
    "ma",
    "mb",
    "mA",
    "u",
    "u",
    "3u",
    "<C-r>",
    "U",
    "g-",
    "g+",
    ".",
    ".",
    "3.",
    "gv",
    "gv<Esc>",
    "v<Esc>",
    "V<Esc>",
    "<C-v>j<Esc>",
    "g;",
    "g,",
    "<C-o>",
    "<C-i>",
    "yy",
    "Y",
    "\"ayl",
    "\"ap",
    "<C-a>",
    "<C-x>",
    "za",
    "zc",
    "zo",
    "zR",
    "qqlxq",
    "qqa€<Esc>jq",
    "@q",
    "2@q",
    "@@",
    "Z",
    "&",
    "zz",
    "<C-d>",
    "<C-u>",
    "gI€<Esc>",
    ":s/a/€/g<CR>",
    ":%s/€/a/g<CR>",
    ":s/./&字/<CR>",
    ":norm x<CR>",
    ":%norm a€<CR>",
    ":g/a/norm Dix<CR>",
    ":norm vlU<CR>",
    ":'<lt>,'>d<CR>",
    ":1m$<CR>",
    ":t.<CR>",
    ":j<CR>",
    ":2,3j!<CR>",
    ":ce<CR>",
    ":ri<CR>",
    ":sor<CR>",
    ":ma b<CR>",
    ":%norm! J<CR>",
];
const VISUAL: &[&str] = &[
    "d",
    "c字<Esc>",
    "y",
    "p",
    "P",
    "J",
    "gJ",
    "u",
    "U",
    "~",
    "r€",
    "rab",
    ">",
    "<lt>",
    "=",
    "gq",
    "I€<Esc>",
    "Aé<Esc>",
    "s<Esc>",
    "x",
    "D",
    "C<Esc>",
    "S(",
    "o",
    "O",
    "$",
    "$A€<Esc>",
    "<Esc>",
    ":norm x<CR>",
    ":s/a/é/<CR>",
    "g<C-a>",
    "v",
    "V",
    "<C-v>",
    "<C-g>a<Esc>",
    "ap",
    "iw",
    "mb",
];

fn keys(random: &mut Random) -> String {
    let count = |random: &mut Random| random.pick(&["", "", "", "", "2", "3", "12"]);
    let mut keys = String::new();
    for _ in 0..=random.below(7) {
        match random.below(10) {
            0..=2 => {
                keys += count(random);
                let operator = random.pick(OPERATORS);
                keys += operator;
                keys += random.pick(&["", "", "", "", "v", "V", "<C-v>"]);
                keys += count(random);
                keys += random.pick(MOTIONS);
                match operator {
                    "c" => keys += random.pick(&["<Esc>", "€<Esc>", "a<C-o>x<Esc>"]),
                    "ys" => keys += ")",
                    _ => {}
                }
            }
            3 | 4 => {
                keys += count(random);
                keys += random.pick(MOTIONS);
            }
            5 | 6 => {
                keys += random.pick(&["v", "V", "<C-v>"]);
                for _ in 0..=random.below(2) {
                    keys += count(random);
                    keys += random.pick(MOTIONS);
                }
                keys += random.pick(VISUAL);
                keys += random.pick(&["", "", "<Esc>"]);
            }
            _ => {
                keys += count(random);
                keys += random.pick(COMMANDS);
            }
        }
    }
    keys
}

fn case(random: &mut Random) -> Result<(), String> {
    let lines: Vec<String> = (0..=random.below(5))
        .map(|_| (0..random.below(6)).map(|_| random.pick(CHARS)).collect())
        .collect();
    let mut text = lines.join("\n");
    if random.below(2) == 0 {
        text.push('\n');
    }
    let lines = text.split('\n').count();
    let mut folds = Vec::new();
    if lines > 1 && random.below(4) == 0 {
        let from = random.below(lines - 1);
        folds.push((from, from + 1 + random.below(lines - 1 - from)));
    }
    let cursors: Vec<usize> = (0..=text.len())
        .filter(|&at| text.is_char_boundary(at))
        .collect();
    let cursor = cursors[random.below(cursors.len())];
    let host = (random.below(2) == 0, random.below(2) == 0);
    let keys = keys(random);
    run(&text, &folds, cursor, host, &keys)
        .map_err(|why| format!("{text:?} folds {folds:?} cursor {cursor} {host:?} {keys}: {why}"))
}

#[test]
fn random_keys_stay_on_characters() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for _ in 0..3000 {
        if let Err(why) = case(&mut random) {
            panic!("{why}");
        }
    }
}
