//! Under an indent provider the host's rules win: vim-core uses the indent
//! the provider gives as it is, and does not apply 'autoindent' or
//! 'expandtab' over it. The host here copies the leading blanks of the
//! cursor line, as godot-vim's provider does, while 'expandtab' is set, so
//! a copied Tab stays a Tab where Vim would type spaces.

use vim_core::execution::{parse_keys_from_string, HostSession};
use vim_core::primitives::{Mode, VimOptions, VisualType};

/// Type `keys` into `text` with the cursor at `offset`, giving before every
/// key the leading blanks of the cursor line as the indent hint.
fn run_with_copy_indent(text: &str, offset: usize, keys: &str) -> HostSession {
    let mut session = HostSession::new(text);
    let mut options = VimOptions::default();
    options.set_autoindent(true);
    options.set_expandtab(true);
    options.set_tabstop(8);
    options.set_shiftwidth(4);
    options.set_smartindent(false);
    session.set_options(options);
    session.set_cursor_offset(offset);
    for key in parse_keys_from_string(keys) {
        let text = session.text().to_owned();
        let cursor = session.cursor_offset().min(text.len());
        let start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
        let indent: String = text[start..]
            .chars()
            .take_while(|&c| c == ' ' || c == '\t')
            .collect();
        session.set_indent_hint(&indent);
        session.process_key_host(key);
    }
    session
}

/// Vim gives "\t ", "         0" (spaces, as 'expandtab' builds the
/// copied indent). The provider's Tab stays.
#[test]
fn linewise_change_then_blank_and_line_break_keeps_the_providers_tab() {
    let mut session = run_with_copy_indent("\td\n", 1, "cas <CR>0");
    session.process_key_host(vim_core::keymap::KeyEvent::escape());
    assert_eq!(session.text(), "\t \n\t 0\n");
}

/// Vim indents both lines with eight spaces. The provider's Tab stays, so
/// the "o" Visual line mode goes up to is at byte column 1, still at
/// screen column 8.
#[test]
fn dot_repeat_of_o_into_visual_keeps_the_providers_tab() {
    let session = run_with_copy_indent("\t", 0, "oo<Esc>.Vk");
    assert_eq!(session.mode(), Mode::Visual(VisualType::Line));
    assert_eq!(session.text(), "\t\n\to\n\to");
    assert_eq!(session.cursor_offset(), "\t\n\t".len());
}
