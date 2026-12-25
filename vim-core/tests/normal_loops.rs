//! `:normal` commands that run each other: a loop ends as at Vim's CTRL-C
//! (ex_docmd.c `ex_normal()` stops at `got_int`), and a pass over the text
//! is no loop.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::Mode;

const E192: &str = "E192: Recursive use of :normal too deep";

fn session(text: &str, config: &str) -> HostSession {
    let mut session = HostSession::new(text);
    let _ = session.source_config(config);
    session
}

/// Type `keys`, and how many requests the host got.
fn keys(session: &mut HostSession, keys: &str) -> usize {
    parse_keys_from_string(keys)
        .into_iter()
        .map(|key| session.process_key_host(key).host_requests.len())
        .sum()
}

/// Normal mode, no key waits, no undo group is open, and typing works.
fn assert_usable(session: &mut HostSession) {
    assert_eq!(session.engine().mode(), Mode::Normal);
    assert!(!session.engine().has_pending_keys());
    assert!(!session.engine().has_pending_mapping());
    assert!(!session.engine().undo_tree().has_pending_group());
    let before = session.text().to_owned();
    keys(session, "gg0iab<Esc>");
    assert_eq!(session.text(), format!("ab{before}"));
    keys(session, "u");
    assert_eq!(session.text(), before);
}

#[test]
fn a_loop_through_the_command_line_ends() {
    let text = "foo:bar\n\nx\nfoo\n";
    let rhs = ":normal :nmap y <lt>lt>CR>xq:@:q:<lt>lt>Cmd><lt>lt>Cmd><lt>lt>Up><lt>CR><CR>";
    let mut session = session(text, &format!("cnoremap x {rhs}"));
    let requests = keys(&mut session, ":x<BS>9<Esc><CR><Esc>y");
    assert_eq!(session.errmsg().as_deref(), Some(E192));
    assert_ne!(session.text(), text);
    assert!(session.engine().pending_request_count() <= requests);
    assert_usable(&mut session);
    keys(&mut session, "u");
    assert_eq!(session.text(), text, "one undo step");
}

#[test]
fn a_loop_ends_every_normal_and_the_keys_behind_them() {
    let branching = "nnoremap <F2> :normal Y<CR>\nnnoremap Y ix<Esc>:normal Y<CR>:normal Y<CR>";
    for command in [":%normal Y<CR>", ":g/a/normal Y<CR>"] {
        let mut session = session("a\na\na", branching);
        keys(&mut session, command);
        assert_eq!(session.errmsg().as_deref(), Some(E192), "{command}");
        assert!(session.text().ends_with("\na\na"), "{command}");
        assert_usable(&mut session);
        keys(&mut session, "u");
        assert_eq!(session.text(), "a\na\na", "{command}");
        // The count begins again.
        keys(&mut session, ":%normal :normal ib<lt>CR><CR>");
        assert_eq!(session.text(), "ba\nba\nba", "{command}");
    }

    let mut session = session("a\na\na", branching);
    keys(&mut session, ":nmap <lt>F3> <lt>F2>Gix<lt>Esc><CR><F3>");
    assert_eq!(session.errmsg().as_deref(), Some(E192));
    assert!(session.text().ends_with("\na\na"));
    assert_usable(&mut session);
}

#[test]
fn too_many_keys_in_a_normal_end_every_normal() {
    let config = format!("nmap Y ix<Esc>{}Y", "0".repeat(1500));
    let mut session = session("a\na\na", &config);
    keys(&mut session, ":%normal Y<CR>");
    let error = session.errmsg().unwrap_or_default().to_owned();
    assert!(error.starts_with("E5765"), "{error}");
    assert!(session.text().ends_with("\na\na"));
    assert_usable(&mut session);
}

#[test]
fn a_pass_over_the_text_inside_a_normal_is_not_cut() {
    let lines = 1_500;
    let text = vec!["a"; lines].join("\n");
    let changed = vec!["a;"; lines].join("\n");
    let config = "nnoremap X :%normal @q<CR>\nnnoremap Z :normal A;<CR>";
    for command in [
        // Once over the text, inside a `:normal`.
        ":normal X<CR>",
        // A `:normal` for each line.
        ":%normal Z<CR>",
        ":g/a/normal Z<CR>",
    ] {
        let mut session = session(&text, config);
        keys(&mut session, "qqA;<Esc>qu");
        keys(&mut session, command);
        assert_eq!(session.errmsg(), None, "{command}");
        assert_eq!(session.text(), changed, "{command}");
        keys(&mut session, "u");
        assert_eq!(session.text(), text, "{command}");
    }

    // Both: the lines inside run one each.
    let mut session = session(
        &text,
        "nnoremap X :%normal Z<CR>\nnnoremap Z :normal A;<CR>",
    );
    keys(&mut session, ":normal X<CR>");
    assert_eq!(session.errmsg(), None);
    assert_eq!(session.text(), changed);
}

#[test]
fn a_normal_leaves_only_requests_a_host_answers() {
    let mut quiet = session("foo\nbar", "nnoremap Q :%normal q:<CR>");
    let typed = keys(&mut quiet, ":normal Q<CR>");
    assert!(quiet.engine().pending_request_count() <= typed);

    let mut writes = session("foo", "nnoremap Q :normal :w<lt>CR><CR>");
    keys(&mut writes, "Qx");
    assert_eq!(writes.text(), "foo", "the write still holds typed keys");
}

#[test]
fn every_line_of_the_outermost_normal_counts_anew() {
    let lines = 300;
    let config = format!("nnoremap Z {}", ":normal A;<CR>".repeat(10));
    let mut session = session(&vec!["a"; lines].join("\n"), &config);
    let _ = keys(&mut session, ":%normal Z<CR>");
    assert_eq!(session.errmsg(), None);
    let line = format!("a{}", ";".repeat(10));
    assert_eq!(session.text(), vec![line.as_str(); lines].join("\n"));
}
