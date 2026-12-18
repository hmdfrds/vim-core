//! Which mappings a key is looked up in: Vim getchar.c `handle_mapping()`
//! takes the state from misc2.c `get_real_state()` (Operator-pending while
//! an operator waits), and normal.c `normal_cmd_get_more_chars()` reads the
//! second key of `g`, `z`, `[`, `]`, `"`, `m`, `'`, `` ` ``, `r`, `f`, `t`,
//! `F`, `T`, `q`, `@`, and `a`/`i` after an operator, with `no_mapping`.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::keymap::KeyClaim;
use vim_core::primitives::Mode;

fn run(text: &str, config: &str, keys: &str) -> HostSession {
    let mut session = HostSession::new(text);
    if !config.is_empty() {
        let _ = session.source_config(config);
    }
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
    session
}

fn text_after(text: &str, config: &str, keys: &str) -> String {
    run(text, config, keys).text().to_owned()
}

/// normal.c `nv_csearch()`: the `f` target is read without mapping, so an
/// `onoremap` of it does not apply.
#[test]
fn find_target_after_operator_is_not_mapped() {
    assert_eq!(text_after("ajb\n", "onoremap j k", "dfj"), "b\n");
}

/// getchar.c `handle_mapping()` with misc2.c `get_real_state()`: after `d`
/// the motion is looked up in the Operator-pending mappings.
#[test]
fn omap_applies_after_operator() {
    assert_eq!(
        text_after("one\ntwo\nthree\n", "onoremap <C-j> l", "d<C-j>"),
        "ne\ntwo\nthree\n"
    );
}

/// misc2.c `get_real_state()`: a Normal mapping does not apply to the
/// motion of an operator; `<C-j>` is the `j` motion there.
#[test]
fn nmap_does_not_apply_after_operator() {
    assert_eq!(
        text_after("one\ntwo\nthree\n", "nnoremap <C-j> x", "d<C-j>"),
        "three\n"
    );
    assert_eq!(text_after("one two\n", "nnoremap w x", "dw"), "two\n");
}

/// normal.c `normal_cmd_get_more_chars()`: the key after `g` is read
/// without mapping; after `d` the Normal mapping of `j` does not apply.
#[test]
fn nnoremap_j_gj_keeps_gj_dj_and_2dj() {
    let config = "nnoremap j gj";
    let s = run("abc\ndef\nghi\n", config, "gjx");
    assert_eq!(s.text(), "abc\nef\nghi\n");
    assert_eq!(text_after("abc\ndef\nghi\n", config, "dj"), "ghi\n");
    assert_eq!(text_after("abc\ndef\nghi\njkl\n", config, "2dj"), "jkl\n");
    let s = run("abc\ndef\nghi\n", "nnoremap j x", "gjx");
    assert_eq!(s.text(), "abc\nef\nghi\n");
}

/// normal.c `normal_cmd()`: the count after an operator is read, then the
/// motion is looked up in the Operator-pending mappings.
#[test]
fn omap_after_count_between_operator_and_motion() {
    assert_eq!(
        text_after("one\ntwo\nthree\n", "onoremap <C-j> l", "d2<C-j>"),
        "e\ntwo\nthree\n"
    );
    assert_eq!(
        text_after("abcdef\n", "onoremap <C-j> l", "2d2<C-j>"),
        "ef\n"
    );
}

/// getchar.c `handle_mapping()`: a recursive `omap` is looked up again in
/// the Operator-pending mappings.
#[test]
fn recursive_omap() {
    assert_eq!(
        text_after("abcdef\n", "onoremap <C-j> l\nomap Q <C-j>", "dQ"),
        "bcdef\n"
    );
    assert_eq!(
        text_after("abcdef\n", "onoremap <C-j> 2l\nomap Q <C-j>", "dQ"),
        "cdef\n"
    );
}

/// misc2.c `get_real_state()`: Visual mode wins over Operator-pending, so
/// a Visual mapping applies and `onoremap` does not.
#[test]
fn visual_uses_vmap_not_omap() {
    let s = run("abc\n", "vnoremap d y", "vld");
    assert_eq!(s.text(), "abc\n");
    assert_eq!(s.get_register('"').map(|r| r.0), Some("ab".to_owned()));
    assert_eq!(text_after("abc\n", "onoremap l h", "vld"), "c\n");
}

/// normal.c `normal_cmd_get_more_chars()`: after an operator, the key after
/// `i` or `a` is read without mapping.
#[test]
fn text_object_key_is_not_mapped() {
    assert_eq!(text_after("foo bar\n", "onoremap w e", "diw"), " bar\n");
    assert_eq!(text_after("foo bar\n", "nnoremap w e", "diw"), " bar\n");
    assert_eq!(text_after("foo bar\n", "onoremap w e", "daw"), "bar\n");
}

/// normal.c `normal_cmd_get_more_chars()`: a key from a mapping is read
/// without mapping after `g` or `"` too.
#[test]
fn rhs_prefix_then_mapped_key() {
    assert_eq!(
        text_after("abc\ndef\n", "nnoremap j x\nnmap Q gjx", "Q"),
        "abc\nef\n"
    );
    let s = run("abc\n", "nnoremap j x\nnmap Q \"jyl", "Q");
    assert_eq!(s.text(), "abc\n");
    assert_eq!(s.get_register('j').map(|r| r.0), Some("a".to_owned()));
}

/// normal.c `normal_cmd()`: the key after `<C-w>` is read without mapping.
#[test]
fn window_command_key_is_not_mapped() {
    assert_eq!(text_after("abc\n", "nnoremap s x", "<C-w>s"), "abc\n");
}

/// The key after `"`, `m`, `'`, `q` and `@` is read without mapping
/// (normal.c `normal_cmd_get_more_chars()`).
#[test]
fn register_mark_and_macro_names_are_not_mapped() {
    let s = run("abc\n", "nnoremap a b", "\"ayl");
    assert_eq!(s.get_register('a').map(|r| r.0), Some("a".to_owned()));
    let s = run("abc\ndef\n", "nnoremap a b", "majmb'ax");
    assert_eq!(s.text(), "bc\ndef\n");
    let s = run("abc\n", "nnoremap a b", "qaxq");
    assert_eq!(s.get_register('a').map(|r| r.0), Some("x".to_owned()));
}

/// `:normal` and a macro replay the keys through the same lookup.
#[test]
fn normal_command_and_macro_use_operator_pending_mappings() {
    assert_eq!(
        text_after("abcdef\n", "onoremap J l", ":normal dJ<CR>"),
        "bcdef\n"
    );
    assert_eq!(
        text_after("abcdef\n", "nnoremap w x", ":normal dw<CR>"),
        "\n"
    );
    assert_eq!(text_after("abcdef\n", "onoremap J l", "qqdJq@q"), "cdef\n");
}

/// misc2.c `get_real_state()`: `:sethandler` reads the table the key is
/// looked up in, and a claim agrees with what processing the key does.
#[test]
fn claim_and_process_agree_after_prefixes() {
    let config = "sethandler <C-s> n:host\nsethandler <C-y> o:host\n\
                  sethandler <C-l> a:host\nonoremap <C-j> l";
    let keys = ["<C-s>", "<C-y>", "<C-l>", "<C-j>", "j", "a", "x", "<Esc>"];
    for prefix in ["d", "g", "\"", "q", "<C-w>", "f", "dg", "di", "2d"] {
        for key in keys {
            let mut s = run("abc def\nghi\n", config, prefix);
            let k = parse_keys_from_string(key)[0];
            let claim = s.engine().claim_key(k);
            let consumed = s.process_key_host(k).consumed();
            assert_eq!(
                claim == KeyClaim::Host,
                !consumed,
                "{prefix} then {key}: claim {claim:?}, consumed {consumed}"
            );
        }
    }
    let claim = |prefix: &str, key: &str| {
        let s = run("abc def\nghi\n", config, prefix);
        s.engine().claim_key(parse_keys_from_string(key)[0])
    };
    assert_eq!(claim("d", "<C-y>"), KeyClaim::Host);
    assert_eq!(claim("d", "<C-s>"), KeyClaim::Engine);
    assert_eq!(claim("", "<C-s>"), KeyClaim::Host);
    assert_eq!(claim("g", "<C-l>"), KeyClaim::Engine);
    assert_eq!(claim("f", "<C-l>"), KeyClaim::Engine);
    assert_eq!(claim("d", "<C-l>"), KeyClaim::Host);
}

/// edit.c `ins_reg()`: the register name after `<C-r>` is not mapped.
#[test]
fn insert_register_name_is_not_mapped() {
    let mut s = HostSession::new("\n");
    let _ = s.source_config("inoremap a b");
    s.set_register('a', "X", vim_core::primitives::MotionType::CharWise);
    s.set_register('b', "Y", vim_core::primitives::MotionType::CharWise);
    for key in parse_keys_from_string("i<C-r>a<Esc>") {
        let _ = s.process_key_host(key);
    }
    assert_eq!(s.text(), "X\n");
}

/// edit.c `get_literal()` and `ins_digraph()`: the keys after `<C-v>` and
/// `<C-k>` are not mapped.
#[test]
fn insert_literal_and_digraph_keys_are_not_mapped() {
    assert_eq!(text_after("\n", "inoremap a b", "i<C-v>a<Esc>"), "a\n");
    assert_eq!(text_after("\n", "inoremap a b", "i<C-k>a:<Esc>"), "ä\n");
}

/// edit.c `ins_reg()`: `<C-r>=` reads its expression on a command line,
/// where Command-line mappings apply and Insert mappings do not.
#[test]
fn insert_expression_uses_cmdline_mappings() {
    assert_eq!(
        text_after("\n", "cnoremap 1 2", "i<C-r>=1+1<CR><Esc>"),
        "4\n"
    );
    assert_eq!(
        text_after("\n", "inoremap 1 2", "i<C-r>=1+1<CR><Esc>"),
        "2\n"
    );
}

/// ex_getln.c `cmdline_paste()` caller: the register name after `<C-r>` on
/// a command line is not mapped.
#[test]
fn cmdline_register_name_is_not_mapped() {
    let mut s = HostSession::new("x\n");
    let _ = s.source_config("cnoremap a b");
    s.set_register('a', "Q", vim_core::primitives::MotionType::CharWise);
    for key in parse_keys_from_string(":s/x/<C-r>a/<CR>") {
        let _ = s.process_key_host(key);
    }
    assert_eq!(s.text(), "Q\n");
}

/// getchar.c `handle_mapping()` with normal.c `normal_cmd()`'s
/// `no_zero_mapping`: a `0` inside a count is not mapped in Visual mode
/// either, while a `0` that starts a command still is.
#[test]
fn zero_in_a_visual_count_is_not_mapped() {
    let long = "abcdefghijklmnop\n";
    let lines = "one\ntwo\nthird\n";
    for config in ["noremap 0 ^", "vnoremap 0 ^", "xnoremap 0 ^"] {
        assert_eq!(text_after(long, config, "v10ld"), "lmnop\n", "{config}");
        assert_eq!(text_after(lines, config, "V10jd"), "", "{config}");
        for (text, keys) in [(long, "v10l"), (lines, "V10j")] {
            let mapped = run(text, config, keys);
            let plain = run(text, "", keys);
            assert_eq!(
                mapped.cursor_offset(),
                plain.cursor_offset(),
                "{config} {keys}"
            );
            assert_eq!(mapped.mode(), plain.mode(), "{config} {keys}");
        }
    }
    let s = run("  abc\n", "vnoremap 0 ^", "$v0");
    assert_eq!(s.cursor_offset(), 2);
    let s = run("  abc\n", "", "$v0");
    assert_eq!(s.cursor_offset(), 0);
}

/// normal.c `normal_cmd()` skips the count while Visual-Select is active:
/// a digit replaces the selection, and a Select-mode mapping of `0` runs.
#[test]
fn select_mode_takes_no_count() {
    let s = run("abc\n", "", "vl<C-g>1");
    assert_eq!(s.mode(), vim_core::primitives::Mode::Insert);
    let s = run("abc\n", "snoremap 0 <Esc>", "vl<C-g>0");
    assert_eq!(
        (s.text(), s.mode()),
        ("abc\n", vim_core::primitives::Mode::Normal)
    );
}

/// getchar.c `handle_mapping()`: after a timeout only the first key runs
/// unmapped; the keys after it are looked up again.
#[test]
fn timeout_looks_up_the_keys_after_the_first_again() {
    let mut s = run("\n", "inoremap abc X\nimap b Y", "Aab");
    assert!(s.has_pending_mapping());
    let _ = s.resolve_timeout();
    for key in parse_keys_from_string("d<Esc>") {
        let _ = s.process_key_host(key);
    }
    assert_eq!(s.text(), "aYd\n");

    let mut s = run("\n", "inoremap jkl J\ninoremap kl K", "Ajk");
    let _ = s.resolve_timeout();
    for key in parse_keys_from_string("l<Esc>") {
        let _ = s.process_key_host(key);
    }
    assert_eq!(s.text(), "jK\n");
}

/// getchar.c `get_recorded()`: the keys that stopped the recording are not
/// in the register, also when the stopping `q` broke a pending prefix.
#[test]
fn stopping_q_that_broke_a_prefix_is_not_recorded() {
    let config = "nnoremap ,ab X\nnnoremap a x";
    let s = run("abc\n", config, "qq,aq");
    assert_eq!(s.get_register('q').map(|r| r.0), Some(",a".to_owned()));
    let s = run("abc\n", config, "qq2,aq");
    assert_eq!(s.get_register('q').map(|r| r.0), Some("2,a".to_owned()));
    let s = run("abc\n", config, "qqxq");
    assert_eq!(s.get_register('q').map(|r| r.0), Some("x".to_owned()));
}

/// map.c: `:xmap` is MODE_VISUAL, `:smap` MODE_SELECT, `:vmap` both;
/// getchar.c `handle_mapping()` reads `get_real_state()`, which gives
/// MODE_SELECT while `VIsual_select`.
#[test]
fn xmap_fires_in_visual() {
    let s = run("abc\n", "xnoremap d y", "vld");
    assert_eq!(s.text(), "abc\n");
    assert_eq!(s.get_register('"').map(|r| r.0), Some("ab".to_owned()));
}

fn text_and_mode(config: &str, keys: &str) -> (String, Mode) {
    let s = run("abc\n", config, keys);
    (s.text().to_owned(), s.mode())
}

fn unchanged_normal() -> (String, Mode) {
    ("abc\n".to_owned(), Mode::Normal)
}

/// A printable key typed in Select mode replaces the selection (normal.c
/// `normal_cmd()` with `VIsual_select`) unless a Select-mode mapping maps
/// it; an `:smap` does not apply in Visual mode.
#[test]
fn smap_fires_in_select_and_not_in_visual() {
    assert_eq!(text_and_mode("", "vl<C-g>x").1, Mode::Insert);
    let config = "snoremap x <Esc>";
    assert_eq!(text_and_mode(config, "vl<C-g>x"), unchanged_normal());
    assert_eq!(text_after("abc\n", config, "vlx"), "c\n");
}

#[test]
fn xmap_does_not_fire_in_select() {
    let config = "xnoremap x <Esc>";
    assert_eq!(text_and_mode(config, "vlx"), unchanged_normal());
    assert_eq!(text_and_mode(config, "vl<C-g>x").1, Mode::Insert);
}

#[test]
fn vmap_fires_in_visual_and_select() {
    let config = "vnoremap x <Esc>";
    assert_eq!(text_and_mode(config, "vlx"), unchanged_normal());
    assert_eq!(text_and_mode(config, "vl<C-g>x"), unchanged_normal());
}

/// map.c `do_map()`: an `:xmap` and an `:smap` of one key are kept apart.
#[test]
fn xmap_and_smap_of_one_key_each_run_in_their_mode() {
    let config = "xnoremap x y\nsnoremap x <Esc>";
    let s = run("abc\n", config, "vlx");
    assert_eq!(s.text(), "abc\n");
    assert_eq!(s.get_register('"').map(|r| r.0), Some("ab".to_owned()));
    let s = run("abc\n", config, "vl<C-g>x");
    assert_eq!((s.text(), s.mode()), ("abc\n", Mode::Normal));
    assert_eq!(s.get_register('"').map(|r| r.0), None);
}

/// map.c `do_map()`: `:vunmap` clears both Visual and Select modes.
#[test]
fn vunmap_removes_xmap_and_smap() {
    let config = "xnoremap x <Esc>\nsnoremap x <Esc>\nvunmap x";
    assert_eq!(text_after("abc\n", config, "vlx"), "c\n");
    assert_eq!(text_and_mode(config, "vl<C-g>x").1, Mode::Insert);
}

/// Claims, `could_start_mapping` and `:sethandler` read the table the
/// lookup reads, in Visual and in Select.
#[test]
fn visual_and_select_claims_follow_the_lookup() {
    let claim = |config: &str, prefix: &str, key: &str| {
        let s = run("abc\n", config, prefix);
        let k = parse_keys_from_string(key)[0];
        (s.engine().claim_key(k), s.engine().could_start_mapping(k))
    };
    let x = "xnoremap <C-s> y";
    assert_eq!(claim(x, "v", "<C-s>"), (KeyClaim::Engine, true));
    assert_eq!(claim(x, "v<C-g>", "<C-s>"), (KeyClaim::Host, false));
    let s = "snoremap <C-s> y";
    assert_eq!(claim(s, "v", "<C-s>"), (KeyClaim::Host, false));
    assert_eq!(claim(s, "v<C-g>", "<C-s>"), (KeyClaim::Engine, true));
    let v = "vnoremap <C-s> y";
    assert_eq!(claim(v, "v", "<C-s>"), (KeyClaim::Engine, true));
    assert_eq!(claim(v, "v<C-g>", "<C-s>"), (KeyClaim::Engine, true));

    for (config, visual, select) in [
        ("sethandler <C-c> x:host", KeyClaim::Host, KeyClaim::Engine),
        ("sethandler <C-c> s:host", KeyClaim::Engine, KeyClaim::Host),
        ("sethandler <C-c> v:host", KeyClaim::Host, KeyClaim::Host),
    ] {
        assert_eq!(claim(config, "v", "<C-c>").0, visual, "{config} Visual");
        assert_eq!(
            claim(config, "v<C-g>", "<C-c>").0,
            select,
            "{config} Select"
        );
    }
}

/// A claim and the processing of the same key agree in Visual and Select,
/// for keys a mapping or `:sethandler` decides and keys the engine acts on.
#[test]
fn claim_and_process_agree_in_visual_and_select() {
    let cases: [(&str, &[&str], &[&str]); 4] = [
        ("xnoremap <C-s> y\nsnoremap <C-y> y", &["<C-s>"], &["<C-y>"]),
        (
            "sethandler <C-c> x:host\nsethandler <C-l> s:host",
            &["<C-c>"],
            &["<C-c>", "<C-l>"],
        ),
        (
            "sethandler <C-c> s:host\nvnoremap <C-l> y",
            &["<C-c>", "<C-l>"],
            &["<C-c>", "<C-l>"],
        ),
        (
            "sethandler <C-c> v:host\nsethandler <C-c> x:vim",
            &["<C-c>"],
            &["<C-c>"],
        ),
    ];
    for (config, visual, select) in cases {
        for (prefixes, decided) in [
            (["v", "vl", "V"], visual),
            (["v<C-g>", "vl<C-g>", "V<C-g>"], select),
        ] {
            for prefix in prefixes {
                for &key in decided.iter().chain(&["x", "<Esc>"]) {
                    let mut s = run("abc def\nghi\n", config, prefix);
                    let k = parse_keys_from_string(key)[0];
                    let claim = s.engine().claim_key(k);
                    let consumed = s.process_key_host(k).consumed();
                    assert_eq!(
                        claim == KeyClaim::Host,
                        !consumed,
                        "{config:?} {prefix} then {key}: claim {claim:?}, consumed {consumed}"
                    );
                }
            }
        }
    }
}

/// The keys a hint lists after the typed prefix, in Vim notation.
fn hint_keys(config: &str, keys: &str) -> Option<Vec<String>> {
    let s = run("abc def\n", config, keys);
    let engine = s.engine();
    engine
        .key_hints(engine.keymap())
        .map(|info| info.hints.into_iter().map(|h| h.key.to_string()).collect())
}

/// Hints list the mappings of the table the prefix was looked up in.
#[test]
fn key_hints_read_the_table_of_the_prefix() {
    let has_a = |config: &str, keys: &str| {
        hint_keys(config, keys).is_some_and(|keys| keys.iter().any(|k| k == "a"))
    };
    assert!(has_a("onoremap ,a l", "d,"));
    assert!(has_a("xnoremap ,a l", "v,"));
    assert!(has_a("vnoremap ,a l", "v,"));
    assert!(has_a("snoremap ,a l", "v<C-g>,"));
    assert!(has_a("vnoremap ,a l", "v<C-g>,"));
    assert!(!has_a("xnoremap ,a l\nsnoremap ,b l", "v<C-g>,"));
    assert!(!has_a("nnoremap ,a l\nonoremap ,b l", "d,"));
    let has_x = |config: &str, keys: &str| {
        hint_keys(config, keys).is_some_and(|keys| keys.iter().any(|k| k == "x"))
    };
    assert!(has_x("onoremap gx l", "dg"));
    assert!(!has_x("nnoremap gx l", "dg"));
    assert!(has_x("nnoremap gx l", "g"));
}

/// ex_getln.c `cmdline_paste()` caller: after `<C-r><C-r>` or `<C-r><C-o>`
/// the register name is read without mapping, as after `<C-r>`.
#[test]
fn cmdline_register_name_after_ctrl_r_ctrl_r_is_not_mapped() {
    for keys in [":s/x/<C-r><C-r>a/<CR>", ":s/x/<C-r><C-o>a/<CR>"] {
        let mut s = HostSession::new("x\n");
        let _ = s.source_config("cnoremap a b");
        s.set_register('a', "Q", vim_core::primitives::MotionType::CharWise);
        s.set_register('b', "W", vim_core::primitives::MotionType::CharWise);
        s.set_register('r', "R", vim_core::primitives::MotionType::CharWise);
        s.set_register('o', "O", vim_core::primitives::MotionType::CharWise);
        for key in parse_keys_from_string(keys) {
            let _ = s.process_key_host(key);
        }
        assert_eq!(s.text(), "Q\n", "{keys}");
    }
}

/// `handler_for_key` names the handler `process` applies to the next typed
/// key: `Host` exactly when `process` ignores it.
#[test]
fn handler_for_key_agrees_with_process() {
    use vim_core::keymap::Handler;
    let key = "<C-y>";
    let states = ["", "d", "g", "2d", "v", "V", "v<C-g>", "i"];
    for mode in ["n", "o", "v", "x", "s", "i"] {
        for handler in ["host", "vim"] {
            let config = format!("sethandler {key} {mode}:{handler}");
            for prefix in states {
                let mut s = run("abc def\nghi\n", &config, prefix);
                let k = parse_keys_from_string(key)[0];
                let named = s.engine().handler_for_key(k);
                let consumed = s.process_key_host(k).consumed();
                assert_eq!(
                    named == Some(Handler::Host),
                    !consumed,
                    "{config} after {prefix:?}: handler {named:?}, consumed {consumed}"
                );
            }
        }
    }
    let named = |config: &str, prefix: &str| {
        let s = run("abc def\nghi\n", config, prefix);
        s.engine().handler_for_key(parse_keys_from_string(key)[0])
    };
    assert_eq!(named("sethandler <C-y> n:host", ""), Some(Handler::Host));
    assert_eq!(named("sethandler <C-y> n:host", "d"), None);
    assert_eq!(named("sethandler <C-y> n:host", "g"), None);
    assert_eq!(named("sethandler <C-y> o:host", "d"), Some(Handler::Host));
    assert_eq!(named("sethandler <C-y> x:host", "v"), Some(Handler::Host));
    assert_eq!(named("sethandler <C-y> x:host", "v<C-g>"), None);
    assert_eq!(
        named("sethandler <C-y> s:host", "v<C-g>"),
        Some(Handler::Host)
    );
    assert_eq!(
        named("sethandler <C-y> v:host", "v<C-g>"),
        Some(Handler::Host)
    );
    assert_eq!(
        named("sethandler <C-y> v:host\nsethandler <C-y> x:vim", "v"),
        Some(Handler::Vim)
    );
    assert_eq!(named("sethandler <C-y> i:host", "i"), Some(Handler::Host));
    assert_eq!(named("", ""), None);
}
