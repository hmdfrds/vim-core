//! Options a host owns: `:set` skips an argument that would change one,
//! warns once per command, and applies the rest of the line.

mod common;

use common::document::TestDocument;
use vim_core::effects::{Effect, InfoMessage};
use vim_core::execution::{
    parse_keys_from_string, ConfigText, HostOwnedOptions, HostSession, InputContext, Response,
    TrustAll, VimEngine,
};
use vim_core::keymap::KeyEvent;

/// What a response showed, by kind.
#[derive(Debug, Default)]
struct Shown {
    messages: Vec<String>,
    warnings: Vec<String>,
    errors: Vec<String>,
}

fn shown(response: &Response) -> Shown {
    let mut shown = Shown::default();
    for effect in response.effects() {
        match effect {
            Effect::ShowInfo {
                info: InfoMessage::Text(text),
            } => shown.messages.push(text.to_string()),
            Effect::ShowWarning { text } => shown.warnings.push(text.to_string()),
            Effect::ShowError { error, .. } => shown.errors.push(error.to_string()),
            _ => {}
        }
    }
    shown
}

/// The options an editor that types Insert keys itself owns.
fn editor_owned() -> HostOwnedOptions {
    let mut owned = HostOwnedOptions::new();
    for name in ["sts", "sta", "ai", "si", "cin"] {
        owned.own(name).unwrap();
    }
    owned.own_whichwrap_flag('[').unwrap();
    owned.own_whichwrap_flag(']').unwrap();
    owned
}

fn engine() -> VimEngine {
    let mut engine = VimEngine::new();
    engine.set_host_owned_options(editor_owned());
    engine
}

fn press(engine: &mut VimEngine, doc: &TestDocument, key: KeyEvent) -> Response {
    let ctx = InputContext::new(doc, doc.cursor_offset()).validate_clamped();
    engine.process(key, ctx)
}

/// Type `:{command}<CR>` and return what it showed.
fn run_ex(engine: &mut VimEngine, command: &str) -> Shown {
    let doc = TestDocument::new("hello", (0, 0));
    let _ = press(engine, &doc, KeyEvent::char(':'));
    for ch in command.chars() {
        let _ = press(engine, &doc, KeyEvent::char(ch));
    }
    shown(&press(engine, &doc, KeyEvent::enter()))
}

/// Run `:{command}`, which must warn once naming `name` and nothing else.
fn warns(engine: &mut VimEngine, command: &str, name: &str) {
    let shown = run_ex(engine, command);
    assert!(
        shown.errors.is_empty(),
        ":{command} gave {:?}",
        shown.errors
    );
    assert_eq!(shown.warnings.len(), 1, ":{command} gave {shown:?}");
    assert!(
        shown.warnings[0].contains("Owned by the editor") && shown.warnings[0].contains(name),
        ":{command} warned {:?}",
        shown.warnings[0]
    );
}

/// Run `:{query}`, which must show `expected` and nothing else.
fn query(engine: &mut VimEngine, query: &str, expected: &str) {
    let shown = run_ex(engine, query);
    assert!(shown.errors.is_empty(), ":{query} gave {:?}", shown.errors);
    assert!(
        shown.warnings.is_empty(),
        ":{query} gave {:?}",
        shown.warnings
    );
    assert_eq!(shown.messages, [expected], ":{query}");
}

#[test]
fn softtabstop_is_skipped() {
    let mut engine = engine();
    for command in [
        "set sts=4",
        "set softtabstop+=2",
        "setlocal sts=3",
        "setglobal sts=8",
    ] {
        warns(&mut engine, command, "'softtabstop'");
    }
    assert_eq!(engine.options().softtabstop(), 0);
    query(&mut engine, "set sts?", "softtabstop=0");
}

#[test]
fn smarttab_is_skipped() {
    let mut engine = engine();
    let before = engine.options().smarttab();
    for command in ["set sta", "set nosmarttab", "set invsta", "set sta!"] {
        warns(&mut engine, command, "'smarttab'");
    }
    assert_eq!(engine.options().smarttab(), before);
    let expected = if before { "smarttab" } else { "nosmarttab" };
    query(&mut engine, "set sta?", expected);
}

#[test]
fn autoindent_is_skipped() {
    let mut engine = engine();
    let before = engine.options().autoindent();
    for command in ["set noai", "set autoindent", "set ai!", "set invai"] {
        warns(&mut engine, command, "'autoindent'");
    }
    assert_eq!(engine.options().autoindent(), before);
    let expected = if before { "autoindent" } else { "noautoindent" };
    query(&mut engine, "set ai?", expected);
}

#[test]
fn smartindent_is_skipped() {
    let mut engine = engine();
    let before = engine.options().smartindent();
    for command in ["set si", "set nosmartindent", "set si!"] {
        warns(&mut engine, command, "'smartindent'");
    }
    assert_eq!(engine.options().smartindent(), before);
    let expected = if before {
        "smartindent"
    } else {
        "nosmartindent"
    };
    query(&mut engine, "set si?", expected);
}

#[test]
fn cindent_is_skipped() {
    let mut engine = engine();
    for command in ["set cin", "set nocindent", "set cin!"] {
        warns(&mut engine, command, "'cindent'");
    }
    query(&mut engine, "set cin?", "cindent: owned by the editor");
}

#[test]
fn the_open_bracket_flag_of_whichwrap_is_skipped() {
    let mut engine = engine();
    warns(&mut engine, "set ww+=[", "'whichwrap' flag [");
    assert_eq!(engine.options().whichwrap(), "b,s");
    query(&mut engine, "set ww?", "whichwrap=b,s");
}

#[test]
fn the_close_bracket_flag_of_whichwrap_is_skipped() {
    let mut engine = engine();
    warns(&mut engine, "set ww=b,s,h,]", "'whichwrap' flag ]");
    assert_eq!(engine.options().whichwrap(), "b,s,h");
    query(&mut engine, "set ww?", "whichwrap=b,s,h");
}

#[test]
fn an_owned_option_is_skipped_and_the_rest_of_the_line_applies() {
    let mut engine = engine();
    let shown = run_ex(&mut engine, "set sts=4 sw=2");
    assert!(shown.errors.is_empty(), "{:?}", shown.errors);
    assert_eq!(shown.warnings.len(), 1, "{shown:?}");
    assert!(shown.warnings[0].contains("'softtabstop'"));
    assert_eq!(engine.options().shiftwidth(), 2);
    assert_eq!(engine.options().softtabstop(), 0);
}

#[test]
fn adding_an_owned_whichwrap_flag_keeps_the_other_flags() {
    let mut engine = engine();
    assert!(run_ex(&mut engine, "set ww=b,s,h,l").warnings.is_empty());
    warns(&mut engine, "set ww+=[", "'whichwrap' flag [");
    assert_eq!(engine.options().whichwrap(), "b,s,h,l");
    // The flags it does not own in the same argument still go in.
    warns(&mut engine, "set ww+=[,<", "'whichwrap' flag [");
    assert_eq!(engine.options().whichwrap(), "b,s,h,l,<");
}

/// `:silent` hides a warning as Vim's message.c
/// `give_warning_with_source()` returns early when `msg_silent` is set.
#[test]
fn silent_hides_the_warning() {
    let mut engine = engine();
    let shown = run_ex(&mut engine, "silent set sts=4 sw=6");
    assert!(shown.warnings.is_empty(), "{shown:?}");
    assert!(shown.errors.is_empty(), "{shown:?}");
    assert_eq!(engine.options().softtabstop(), 0);
    assert_eq!(engine.options().shiftwidth(), 6);
}

#[test]
fn a_config_line_warns_once_and_applies_the_rest() {
    let mut engine = engine();
    let config = engine.source_script(
        ConfigText::new("vimrc", "set sts=4 sta sw=2 ts=8\nsilent set cin tw=70\n"),
        &mut TrustAll::new(),
    );
    let shown = shown(&config.response);
    assert!(shown.errors.is_empty(), "{:?}", shown.errors);
    assert_eq!(config.outcome.errors, 0);
    assert_eq!(shown.warnings.len(), 1, "{shown:?}");
    assert!(shown.warnings[0].contains("'softtabstop'"));
    assert!(shown.warnings[0].contains("'smarttab'"));
    assert_eq!(engine.options().shiftwidth(), 2);
    assert_eq!(engine.options().tabstop(), 8);
    assert_eq!(engine.options().textwidth(), 70);
    assert_eq!(engine.options().softtabstop(), 0);
}

#[test]
fn a_mapping_goes_on_past_an_owned_option() {
    let mut session = HostSession::new("hello");
    session.set_host_owned_options(editor_owned());
    for key in parse_keys_from_string(":nnoremap Q :set sts=4<lt>CR>:set sw=3<lt>CR><CR>Q") {
        let _ = session.process_key_host(key);
    }
    assert_eq!(session.engine().options().shiftwidth(), 3);
    assert_eq!(session.engine().options().softtabstop(), 0);
}

#[test]
fn the_host_still_writes_what_it_owns() {
    let mut engine = engine();
    engine.options_mut().set_softtabstop(4);
    query(&mut engine, "set sts?", "softtabstop=4");
}

#[test]
fn assigning_whichwrap_keeps_the_owned_flags_the_host_set() {
    let mut engine = engine();
    engine.options_mut().set_whichwrap("b,s,[");
    warns(&mut engine, "set ww=h,l", "'whichwrap' flag [");
    assert_eq!(engine.options().whichwrap(), "h,l,[");
    warns(&mut engine, "set ww-=[", "'whichwrap' flag [");
    assert_eq!(engine.options().whichwrap(), "h,l,[");
}

#[test]
fn without_a_declaration_nothing_is_owned() {
    let mut engine = VimEngine::new();
    let shown = run_ex(&mut engine, "set sts=4 ww+=[");
    assert!(shown.warnings.is_empty(), "{shown:?}");
    assert_eq!(engine.options().softtabstop(), 4);
    assert_eq!(engine.options().whichwrap(), "b,s,[");
}
