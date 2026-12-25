//! What a change of the mappings does to the keys that wait, and how a
//! mapping that runs itself ends. Vim's `do_map()` (map.c) leaves the
//! typeahead alone; expected results are from Vim 9.1's source.

use vim_core::execution::{
    parse_keys_from_string, ConfigText, HostRequest, HostResult, HostSession, TrustAll,
};
use vim_core::keymap::{BufferMappings, KeyEvent, MappingFlags, MappingKind, MappingMode};
use vim_core::primitives::{Mode, MotionType};

fn keys(session: &mut HostSession, keys: &str) {
    for key in parse_keys_from_string(keys) {
        let _ = session.process_key_host(key);
    }
}

/// A session on `text` with `config` sourced.
fn session(text: &str, config: &str) -> HostSession {
    let mut session = HostSession::new(text);
    let _ = session.source_config(config);
    session
}

/// `keys` leave nothing behind: Normal mode, no key waits, and typing and
/// its undo work.
fn assert_usable(session: &mut HostSession) {
    assert_eq!(session.engine().mode(), Mode::Normal);
    assert!(!session.engine().has_pending_keys());
    assert!(!session.engine().has_pending_mapping());
    let before = session.text().to_owned();
    keys(session, "gg0iab<Esc>");
    assert_eq!(session.text(), format!("ab{before}"));
    keys(session, "u");
    assert_eq!(session.text(), before);
}

#[test]
fn the_keys_after_a_mapping_command_run() {
    for command in [
        "nmap q j",
        "nnoremap <lt>buffer> q j",
        "nnoremap <lt>expr> q 1",
        "nunmap z",
        "nunmap missing",
        "nunmap <lt>buffer> zb",
        "nmapclear",
        "mapclear",
        "mapclear <lt>buffer>",
        "abbreviate q j",
        "abclear",
        "set langmap=ab",
        "let mapleader=','",
    ] {
        for (start, end) in [(":", "<lt>CR>"), ("<lt>Cmd>", "<lt>CR>")] {
            let mut session = session("foo\nbar", "nnoremap z l");
            keys(&mut session, ":nnoremap <lt>buffer> zb l<CR>");
            keys(
                &mut session,
                &format!(":nnoremap Q {start}{command}{end}x<CR>Q"),
            );
            // An error drops the rest of the mapping (getchar.c
            // `flush_buffers()`).
            let text = if command.contains("missing") {
                "foo\nbar"
            } else {
                "oo\nbar"
            };
            assert_eq!(session.text(), text, "{start}{command}");
            assert_usable(&mut session);
        }
    }
}

#[test]
fn the_keys_after_a_source_in_a_mapping_run() {
    let mut session = session("foo\nbar", "nnoremap Q :source x.vim<CR>x");
    let response = session.process_key_host(KeyEvent::char('Q'));
    let id = response
        .host_requests
        .iter()
        .find(|r| matches!(r, HostRequest::ReadConfigFile { .. }))
        .expect("a request for the file")
        .id();
    let _ = session.complete_request_host(&HostResult::Data {
        id,
        data: "nmap q j\nnunmap q\nmapclear".into(),
        offset: None,
    });
    assert_eq!(session.text(), "oo\nbar");
    assert_usable(&mut session);
}

#[test]
fn a_macro_that_maps_goes_on() {
    let mut session = session("foo\nbar", "");
    keys(&mut session, "qq:nmap Q j<CR>xqu@q");
    assert_eq!(session.text(), "oo\nbar");
}

#[test]
fn a_prefix_waits_across_a_change_of_the_mappings() {
    let changes: [(&str, fn(&mut HostSession)); 5] = [
        ("map", |s| {
            s.engine_mut().map(
                MappingMode::Normal,
                &[KeyEvent::char('Z')],
                vec![KeyEvent::char('x')],
                MappingKind::NonRecursive,
                MappingFlags::default(),
            );
        }),
        ("map with an expression", |s| {
            s.engine_mut().map_with_expr(
                MappingMode::Normal,
                &[KeyEvent::char('Z')],
                Vec::new(),
                MappingKind::NonRecursive,
                MappingFlags {
                    expr: true,
                    ..MappingFlags::default()
                },
                Some("'x'".into()),
            );
        }),
        ("unmap", |s| {
            let _ = s
                .engine_mut()
                .unmap(MappingMode::Normal, &[KeyEvent::char('Z')]);
        }),
        ("another mode", |s| {
            s.engine_mut().clear_mappings_for(MappingMode::Insert);
        }),
        ("source", |s| {
            let _ = s
                .engine_mut()
                .source_script(ConfigText::new("", "nnoremap Z x"), &mut TrustAll::new());
        }),
    ];
    for (name, change) in changes {
        let mut session = session("foo\nbar", "nnoremap jk x");
        keys(&mut session, "j");
        change(&mut session);
        assert!(session.engine().has_pending_mapping(), "{name}");
        keys(&mut session, "k");
        assert_eq!(session.text(), "oo\nbar", "{name}");
    }

    // The mapping is gone: the keys run as typed.
    for change in [
        (|s| s.engine_mut().clear_mappings()) as fn(&mut HostSession),
        |s| s.reset_config_state(),
    ] {
        let mut session = session("foo\nbar", "nnoremap jk x");
        keys(&mut session, "j");
        change(&mut session);
        keys(&mut session, "x");
        assert_eq!(session.text(), "foo\nar");
    }
}

#[test]
fn waiting_keys_run_after_a_reload_of_the_config_or_a_buffer_switch() {
    let changes: [fn(&mut HostSession); 3] = [
        |s| s.reset_config_state(),
        |s| {
            let _ = s.engine_mut().take_buffer_mappings();
        },
        |s| {
            s.engine_mut()
                .set_buffer_mappings(BufferMappings::default())
        },
    ];
    for change in changes {
        let mut session = session("foo\nbar", "");
        session.engine_mut().feed_keys("xx", false);
        change(&mut session);
        assert!(session.engine().has_pending_keys());
        keys(&mut session, "l");
        assert_eq!(session.text(), "f\nbar");
    }
}

#[test]
fn a_loop_of_timeouts_ends_with_an_error() {
    let config = "nmap a b\nnmap b a\nnmap ax l\nnmap bx l";
    let mut session = session("foo\nbar", config);
    keys(&mut session, "a");
    for _ in 0..150 {
        let _ = session.resolve_timeout();
    }
    assert_eq!(
        session.errmsg().as_deref(),
        Some("E223: recursive mapping (depth 100)")
    );
    assert_usable(&mut session);
}

#[test]
fn a_mapping_that_maps_and_runs_itself_ends_with_an_error() {
    for config in [
        "nmap y zty",
        "nmap y :nmap q j<CR>y",
        "nmap y <Cmd>nmap q j<CR>y",
        "nmap y :nmap y :nmap q j<lt>CR>y<CR>y",
        "nmap y :normal :nunmap missing<lt>CR><CR>y",
        "nmap y :nunmap <lt>buffer> q<CR>:nmap <lt>buffer> q j<CR>y",
    ] {
        let mut session = session("foo\nbar", config);
        keys(&mut session, ":nmap <lt>buffer> q j<CR>y");
        assert_eq!(
            session.errmsg().as_deref(),
            Some("E223: recursive mapping (depth 100)"),
            "{config}"
        );
        assert_usable(&mut session);
    }
}

#[test]
fn every_typed_key_starts_at_depth_zero() {
    let mut session = session(&"abc\n".repeat(300), "nmap y j\nnmap Yy j");
    keys(&mut session, &"y".repeat(150));
    assert_eq!(session.cursor_offset(), 150 * 4);
    keys(&mut session, "gg");
    keys(&mut session, &"Yy".repeat(150));
    assert_eq!(session.cursor_offset(), 150 * 4);
    assert_eq!(session.errmsg(), None);
}

#[test]
fn every_line_of_a_normal_maps() {
    for command in [":%normal y<CR>", ":g/abc/normal y<CR>"] {
        let mut session = session(&"abc\n".repeat(300), "nmap y x");
        keys(&mut session, command);
        assert_eq!(session.text(), "bc\n".repeat(300), "{command}");
        assert_eq!(session.errmsg(), None, "{command}");
    }
}

/// `mapdepth` is local to getchar.c `vgetorpeek()`, and a register that runs
/// is typeahead it reads key by key.
#[test]
fn every_key_of_a_macro_starts_at_depth_zero() {
    let config = "nmap y j\nnmap Y 200@q\nnmap Z @q";
    for (typed, line) in [
        ("200@q", 200),
        ("Y", 200),
        (":normal 200@q<CR>", 200),
        (":normal Y<CR>", 200),
        ("@r", 150),
        (&"Z".repeat(150), 150),
    ] {
        let mut session = session(&"abc\n".repeat(300), config);
        session.set_register('q', "y", MotionType::CharWise);
        session.set_register('r', &"y".repeat(150), MotionType::CharWise);
        keys(&mut session, typed);
        assert_eq!(session.errmsg(), None, "{typed}");
        assert_eq!(session.cursor_offset(), line * 4, "{typed}");
    }
}

#[test]
fn a_macro_and_a_mapping_that_run_each_other_end() {
    for (config, register, typed) in [
        ("nmap y @q", "y", "y"),
        ("nmap y @q", "y", "@q"),
        ("nmap y @qy", "yy", "y"),
        ("nmap y 2@q", "yy", "2@q"),
        ("", "@q", "@q"),
        ("", "l@q@q", "@q"),
        ("nmap y :normal @q<CR>", "y", "y"),
        ("nmap y :nmap q j<CR>@q", "y", "y"),
        ("nmap y zty", "yy", "3@q"),
    ] {
        let mut session = session("foo\nbar", config);
        session.set_register('q', register, MotionType::CharWise);
        keys(&mut session, typed);
        assert!(session.errmsg().is_some(), "{config} {register} {typed}");
        assert_usable(&mut session);
    }
}
