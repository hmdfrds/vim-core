//! Ex command parser.
//!
//! Parses textual command-line ex input into typed [`crate::grammar::types::ExCommand`].
//! This layer is grammar-only: no execution or shell dependencies.

use crate::errors::VimError;
use crate::grammar::types::{
    BlockKind, ExCommand, ExRange, LineSpec, MapModePrefix, ModifierFlags, RangeSeparator,
    SetAssignment, SortOptions, TimeAmount,
};
use crate::primitives::{AbbrevMode, MarkName, SubFlags};
use crate::VimString;
use std::borrow::Cow;

use super::command_meta;

/// Parse an ex command line into a typed command (discarding any modifier prefixes).
///
/// # Errors
///
/// Returns a typed `VimError` for invalid syntax.
pub fn parse_ex_command(input: &str) -> Result<ExCommand, VimError> {
    parse_ex_command_with_modifiers(input).map(|(_, cmd)| cmd)
}

/// Parse an ex command line, returning both modifier flags and the command.
///
/// Modifier prefixes (`:silent`, `:keepjumps`, etc.) are stripped from the
/// front and collected into [`ModifierFlags`]. Multiple modifiers can be
/// chained: `:silent keepjumps d3j`.
///
/// # Errors
///
/// Returns a typed `VimError` for invalid syntax.
pub fn parse_ex_command_with_modifiers(
    input: &str,
) -> Result<(ModifierFlags, ExCommand), VimError> {
    let (modifiers, cmd) = parse_ex_piece(input);
    Ok((modifiers, cmd?))
}

/// Parse one command of an Ex line, keeping its modifiers when the command
/// does not parse, so that `:silent!` can hide the error.
pub(crate) fn parse_ex_piece(input: &str) -> (ModifierFlags, Result<ExCommand, VimError>) {
    parse_ex_piece_at(input, 0)
}

/// Most levels Ex commands nest inside each other on the Rust stack: a
/// command that `:g`, `:v`, `:sx`, `:sy`, `:windo`, `:bufdo` or `:tabdo`
/// runs, a command list `:g` or `:@r` runs, `:normal`, `@:` and `:@:`.
/// Past it, `E169: Command too recursive` (ex_docmd.c `do_cmdline()`).
pub(crate) const MAX_NESTING: u8 = 30;

/// The level one deeper than `depth`, or E169 past [`MAX_NESTING`].
pub(crate) const fn nest(depth: u8) -> Result<u8, VimError> {
    if depth >= MAX_NESTING {
        Err(VimError::CommandTooRecursive)
    } else {
        Ok(depth + 1)
    }
}

/// [`parse_ex_piece`] for a piece that runs `depth` levels deep, so the
/// commands inside it may nest [`MAX_NESTING`] minus `depth` deeper.
pub(crate) fn parse_ex_piece_at(
    input: &str,
    depth: u8,
) -> (ModifierFlags, Result<ExCommand, VimError>) {
    if let Some(after) = area_before_modifiers(input) {
        let (modifiers, rest) = parse_modifier_prefixes(after);
        let command = if rest.is_empty() {
            parse_ex_command_inner(rest, depth)
        } else {
            parse_ex_command_inner(&format!("{VISUAL_RANGE}{rest}"), depth)
        };
        return (modifiers, command);
    }
    let (modifiers, rest) = parse_modifier_prefixes(input);
    (modifiers, parse_ex_command_inner(rest, depth))
}

/// The range `:` types into a command line opened in Visual mode.
pub(crate) const VISUAL_RANGE: &str = "'<,'>";

/// What follows the `'<,'>` at the start of `input` when modifiers do: the
/// range is that of the command after them (ex_docmd.c
/// `parse_command_modifiers()`).
pub(super) fn area_before_modifiers(input: &str) -> Option<&str> {
    let after = input.strip_prefix(VISUAL_RANGE)?;
    (!parse_modifier_prefixes(after).0.is_empty()).then_some(after)
}

/// The blanks Vim skips around a command name and a range: space and tab
/// (`skipwhite()`), not other white space such as a no-break space.
const BLANKS: [char; 2] = [' ', '\t'];

/// Vim's command modifiers that the engine knows. Their shortest forms
/// (`sil[ent]`, `keepj[umps]`, ...) are those of Vim's `cmdmods[]`.
const COMMAND_MODIFIERS: &[(&str, ModifierFlags)] = &[
    ("aboveleft", ModifierFlags::ABOVELEFT),
    ("belowright", ModifierFlags::BELOWRIGHT),
    ("botright", ModifierFlags::BOTRIGHT),
    ("browse", ModifierFlags::BROWSE),
    ("confirm", ModifierFlags::CONFIRM),
    ("horizontal", ModifierFlags::HORIZONTAL),
    ("keepalt", ModifierFlags::KEEPALT),
    ("keepjumps", ModifierFlags::KEEPJUMPS),
    ("keeppatterns", ModifierFlags::KEEPPATTERNS),
    ("lockmarks", ModifierFlags::LOCKMARKS),
    ("silent", ModifierFlags::SILENT),
    ("tab", ModifierFlags::TAB),
    ("topleft", ModifierFlags::TOPLEFT),
    ("vertical", ModifierFlags::VERTICAL),
];

/// The shortest form of the Vim modifier `full`.
fn modifier_min_len(full: &str) -> usize {
    super::vim_commands::MODIFIERS
        .iter()
        .find(|(name, _, _)| *name == full)
        .map_or(full.len(), |&(_, min, _)| min)
}

/// Strip modifier keyword prefixes from the input, returning accumulated
/// flags and the remaining unparsed input.
pub(super) fn parse_modifier_prefixes(input: &str) -> (ModifierFlags, &str) {
    let mut flags = ModifierFlags::empty();
    let mut rest = input;

    loop {
        // Vim skips colons before a command and before each modifier.
        let trimmed = rest.trim_start_matches([' ', '\t', ':']);
        let word_len = trimmed
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(trimmed.len());
        let (word, after) = trimmed.split_at(word_len);
        let modifier = COMMAND_MODIFIERS
            .iter()
            .find(|(full, _)| word.len() >= modifier_min_len(full) && full.starts_with(word));
        // A modifier is a whole word: `:silently` is not `:silent` + `ly`.
        match (modifier, after.as_bytes().first()) {
            (Some(&("silent", _)), Some(b'!')) => {
                flags |= ModifierFlags::SILENT | ModifierFlags::SILENT_BANG;
                rest = &after[1..];
            }
            (Some(&(_, flag)), None | Some(b' ' | b'\t')) => {
                flags |= flag;
                rest = after;
            }
            _ => return (flags, trimmed),
        }
    }
}

/// Vim's modifiers that only a config takes. vim-core has no meaning for
/// them, so the command after them runs as without them.
const CONFIG_MODIFIERS: &[(&str, ModifierFlags)] = &[
    ("keepmarks", ModifierFlags::KEEPMARKS),
    ("leftabove", ModifierFlags::ABOVELEFT),
    ("noautocmd", ModifierFlags::NOAUTOCMD),
    ("rightbelow", ModifierFlags::BELOWRIGHT),
    ("unsilent", ModifierFlags::UNSILENT),
    ("verbose", ModifierFlags::VERBOSE),
];

/// Strip the modifiers before a config command, those of
/// [`CONFIG_MODIFIERS`] included, as Vim's `parse_command_modifiers()`
/// does: `:verbose` may have a count before it.
pub(crate) fn parse_config_modifiers(input: &str) -> (ModifierFlags, &str) {
    let mut flags = ModifierFlags::empty();
    let mut rest = input;
    loop {
        let (known, after_known) = parse_modifier_prefixes(rest);
        flags |= known;
        let digits = after_known.bytes().take_while(u8::is_ascii_digit).count();
        let counted = after_known.get(digits..).unwrap_or_default();
        let word_len = counted
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(counted.len());
        let (word, after) = counted.split_at(word_len);
        // The engine's own commands come first, as `:kee[p]`.
        let own = matches!(
            command_meta::find_command(counted),
            Some((command_meta::FoundCommand::Own(_), _))
        );
        let modifier = CONFIG_MODIFIERS.iter().find(|(full, _)| {
            word.len() >= modifier_min_len(full)
                && full.starts_with(word)
                && (digits == 0 || *full == "verbose")
                && !own
        });
        match (modifier, after.as_bytes().first()) {
            (Some(&(_, flag)), None | Some(b' ' | b'\t')) => {
                flags |= flag;
                rest = after;
            }
            _ => return (flags, after_known),
        }
    }
}

fn parse_ex_command_inner(input: &str, depth: u8) -> Result<ExCommand, VimError> {
    let trimmed = input.trim_start_matches(BLANKS);
    if trimmed.is_empty() {
        // Empty or whitespace-only command is a no-op in Vim (no error).
        // Return GotoLine with current line range so the executor treats it
        // as a harmless cursor repositioning.
        return Ok(ExCommand::GotoLine {
            range: ExRange::current_line(),
        });
    }

    let (range, rest) = parse_optional_range(trimmed)?;
    let rest = rest.trim_start_matches(BLANKS);
    if rest.is_empty() {
        // Bare line address (`:3`, `:$`, etc.) — go to that line
        if let Some(range) = range {
            return Ok(ExCommand::GotoLine { range });
        }
        return Err(VimError::NotEditorCommand(VimString::new("")));
    }

    // Only the host knows whether a command of its own takes a range.
    let refused = range.is_some() && command_meta::refuses_range(rest);
    let command = parse_after_range(rest, range, depth);
    if refused && !matches!(command, Ok(ExCommand::Custom { .. })) {
        return Err(VimError::NoRangeAllowed);
    }
    command
}

fn parse_after_range(rest: &str, range: Option<ExRange>, depth: u8) -> Result<ExCommand, VimError> {
    if let Some(cmd) = rest.strip_prefix('!') {
        let command = cmd.trim();
        if command.is_empty() {
            return Err(VimError::NoPreviousCommand);
        }
        let command = VimString::from(command);
        return Ok(if let Some(range) = range {
            ExCommand::Filter { range, command }
        } else {
            ExCommand::External { command }
        });
    }

    // Repeat-substitute commands: `:&` and `:&&`.
    // Must be checked before the named-command path since `&` is not alphabetic.
    if let Some(after) = rest.strip_prefix('&') {
        // `:&&` keeps the flags of the last substitute, `:&` drops them.
        let after = after.trim_start_matches(BLANKS);
        substitute_flags(after)?;
        return Ok(ExCommand::RepeatSubstitute {
            range,
            use_previous_flags: after.starts_with('&'),
        });
    }

    // `:~` — substitute using last search pattern + last substitute replacement.
    if let Some(flags_str) = rest.strip_prefix('~') {
        return Ok(ExCommand::SubTilde {
            range: range.unwrap_or_else(ExRange::current_line),
            flags: substitute_flags(flags_str.trim_start_matches(BLANKS))?,
        });
    }

    // Substitute/global commands: only match when followed by a delimiter
    // (non-alphanumeric, non-underscore). This prevents `:set`, `:sort`,
    // `:goto`, `:verbose` etc. from being misparsed.
    if rest.starts_with('s') && is_command_delimiter(rest.as_bytes().get(1).copied()) {
        return parse_substitute(rest, range.unwrap_or_else(ExRange::current_line));
    }
    // `:g!` — global inversion alias (same as `:v`). Must come before bare `:g`.
    if rest.starts_with("g!") && is_command_delimiter(rest.as_bytes().get(2).copied()) {
        // Skip "g!" so input starts at the delimiter, matching what parse_global_from_delim expects.
        return parse_global_from_delim(
            &rest[2..],
            true,
            range.unwrap_or_else(ExRange::entire_file),
        );
    }
    if rest.starts_with('g') && is_command_delimiter(rest.as_bytes().get(1).copied()) {
        return parse_global(rest, false, range.unwrap_or_else(ExRange::entire_file));
    }
    if rest.starts_with('v') && is_command_delimiter(rest.as_bytes().get(1).copied()) {
        return parse_global(rest, true, range.unwrap_or_else(ExRange::entire_file));
    }

    // Structural regex commands: :sx/pattern/command and :sy/pattern/command
    {
        if rest.starts_with("sx") && is_command_delimiter(rest.as_bytes().get(2).copied()) {
            return parse_structural(rest, false, depth);
        }
        if rest.starts_with("sy") && is_command_delimiter(rest.as_bytes().get(2).copied()) {
            return parse_structural(rest, true, depth);
        }
    }

    // Multi-cursor selection ex commands: :select/:split/:keep/:remove/:trim/:align/:rotate
    if let Some(cmd) = parse_multi_cursor_ex(rest, range.clone())? {
        return Ok(cmd);
    }

    // `:@{register}` — execute register contents as ex commands.
    // Must be checked before `parse_named_command` since `@` followed by a
    // non-alpha char (e.g., `@0`, `@"`) trips up `split_head`.
    if let Some(reg_suffix) = rest.strip_prefix('@') {
        let mut chars = reg_suffix.chars();
        if let Some(ch) = chars.next() {
            // Only accept a single-char register name immediately after `@`.
            if chars.as_str().trim_start_matches(BLANKS).is_empty() {
                if let Some(register) = crate::primitives::RegisterName::new(ch) {
                    return Ok(ExCommand::ExecuteRegister { register });
                }
            }
        }
    }

    parse_named_command(rest, range, depth)
}

/// Check if a byte is a valid delimiter for s/g/v commands.
///
/// Returns true for non-alphanumeric, non-underscore characters (or None = end of input).
/// This prevents `:set` from matching as `:s` + `et`, etc.
#[inline]
const fn is_command_delimiter(byte: Option<u8>) -> bool {
    match byte {
        None => false, // bare `s`/`g`/`v` alone — route to named command
        Some(b) => !b.is_ascii_alphanumeric() && b != b'_',
    }
}

/// Check if `name` matches the abbreviation range from `min` to `full` (case-insensitive).
///
/// Implements Vim's bracket abbreviation notation: `d[elete]` means `min="d"`, `full="delete"`.
/// Any prefix of `full` that is at least `min.len()` characters long matches.
/// For example, `d`, `de`, `del`, `dele`, `delet`, `delete` all match `d[elete]`.
#[inline]
fn matches_abbrev(name: &str, min: &str, full: &str) -> bool {
    let n = name.len();
    n >= min.len() && n <= full.len() && name.eq_ignore_ascii_case(&full[..n])
}

fn parse_named_command(
    rest: &str,
    range: Option<ExRange>,
    depth: u8,
) -> Result<ExCommand, VimError> {
    if let Some(cmd) = parse_script_command(rest) {
        return Ok(cmd);
    }
    let (head, tail) = split_head(rest);
    let force = head.ends_with('!');
    let name = head.trim_end_matches('!');
    // The map and abbreviation commands and `:normal` keep the blanks at
    // the end of their argument.
    let raw_tail = rest.trim_start_matches(BLANKS)[head.len()..].trim_start_matches(BLANKS);

    let has_range = range.is_some();
    let read_after_line = range
        .as_ref()
        .map(|range| range.end.as_ref().unwrap_or(&range.start).clone());
    let retab_range = range.clone().unwrap_or_else(ExRange::entire_file);
    let line_range = range.unwrap_or_else(ExRange::current_line);

    // Abbreviation-style matching: matches_abbrev(name, min, full) accepts any
    // prefix of `full` that is >= `min` characters. This implements Vim's
    // `min[rest]` bracket notation (e.g. `d[elete]`, `noh[lsearch]`).
    //
    // Ordering matters: more specific prefixes must come before more general
    // ones to prevent ambiguity (e.g. `seth[andler]` before `se[t]`).

    if matches_abbrev(name, "d", "delete") {
        Ok(ExCommand::Delete {
            range: line_range,
            register: parse_optional_register(tail),
        })
    } else if matches_abbrev(name, "y", "yank") {
        Ok(ExCommand::Yank {
            range: line_range,
            register: parse_optional_register(tail),
        })
    } else if matches_abbrev(name, "m", "move") {
        Ok(ExCommand::Move {
            range: line_range,
            target: parse_line_spec_exact(tail)?,
        })
    } else if name.eq_ignore_ascii_case("t") || matches_abbrev(name, "co", "copy") {
        Ok(ExCommand::Copy {
            range: line_range,
            target: parse_line_spec_exact(tail)?,
        })
    } else if matches_abbrev(name, "j", "join") {
        Ok(ExCommand::Join {
            range: line_range,
            bang: force,
        })
    } else if matches_abbrev(name, "sor", "sort") {
        // :sort! means reverse — the bang is consumed by force detection,
        // so pass it through to SortOptions
        let options = if force {
            SortOptions::parse_reversed(tail)
        } else {
            SortOptions::parse(tail)
        };
        Ok(ExCommand::Sort {
            range: line_range,
            options,
        })
    } else if matches_abbrev(name, "pu", "put") {
        Ok(ExCommand::Put {
            range: line_range,
            register: parse_optional_register(tail),
            before: force,
        })
    } else if matches_abbrev(name, "ret", "retab") {
        Ok(ExCommand::Retab {
            range: retab_range,
            new_tabstop: tail.trim().parse::<usize>().ok(),
            to_tabs: force,
        })
    } else if matches_abbrev(name, "le", "left") {
        Ok(ExCommand::Left {
            range: line_range,
            indent: tail.trim().parse::<usize>().unwrap_or(0),
        })
    } else if matches_abbrev(name, "ri", "right") {
        Ok(ExCommand::Right {
            range: line_range,
            width: tail.trim().parse::<usize>().ok(),
        })
    } else if matches_abbrev(name, "ce", "center") || matches_abbrev(name, "ce", "centre") {
        Ok(ExCommand::Center {
            range: line_range,
            width: tail.trim().parse::<usize>().ok(),
        })
    } else if matches_abbrev(name, "noh", "nohlsearch") {
        Ok(ExCommand::NoHighlight)
    } else if matches_abbrev(name, "reg", "registers") || matches_abbrev(name, "di", "display") {
        Ok(ExCommand::Registers {
            filter: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail))
            },
        })
    } else if matches_abbrev(name, "ma", "mark") {
        parse_mark(line_range, tail)
    } else if let Some(arg) = one_letter_mark_argument(name, rest) {
        parse_mark(line_range, arg)
    } else if name.eq_ignore_ascii_case("marks") {
        Ok(ExCommand::Marks {
            filter: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail))
            },
        })
    } else if matches_abbrev(name, "ju", "jumps") {
        Ok(ExCommand::Jumps)
    } else if matches_abbrev(name, "cha", "changes") {
        Ok(ExCommand::Changes)
    } else if matches_abbrev(name, "clearj", "clearjumps") {
        Ok(ExCommand::ClearJumps)
    } else if matches_abbrev(name, "mes", "messages") {
        let clear = tail.trim().eq_ignore_ascii_case("clear");
        Ok(ExCommand::Messages { clear })
    // Abbreviation commands — must come before mapping commands to avoid
    // prefix conflicts (e.g. "norea" before "no"/"noremap", "inorea" before
    // "ino"/"inoremap", "cnorea" before "cno"/"cnoremap", "iuna" before
    // "iu"/"iunmap", "cuna" before "cu"/"cunmap").
    } else if matches_abbrev(name, "ab", "abbreviate") {
        parse_abbreviate_command("abbreviate", raw_tail, AbbrevMode::Both, false)
    } else if matches_abbrev(name, "ia", "iabbrev") {
        parse_abbreviate_command("iabbrev", raw_tail, AbbrevMode::Insert, false)
    } else if matches_abbrev(name, "ca", "cabbrev") {
        parse_abbreviate_command("cabbrev", raw_tail, AbbrevMode::CommandLine, false)
    } else if matches_abbrev(name, "norea", "noreabbrev") {
        parse_abbreviate_command("noreabbrev", raw_tail, AbbrevMode::Both, true)
    } else if matches_abbrev(name, "inorea", "inoreabbrev") {
        parse_abbreviate_command("inoreabbrev", raw_tail, AbbrevMode::Insert, true)
    } else if matches_abbrev(name, "cnorea", "cnoreabbrev") {
        parse_abbreviate_command("cnoreabbrev", raw_tail, AbbrevMode::CommandLine, true)
    } else if matches_abbrev(name, "una", "unabbreviate") {
        parse_unabbreviate_command("unabbreviate", raw_tail, AbbrevMode::Both)
    } else if matches_abbrev(name, "iuna", "iunabbrev") {
        parse_unabbreviate_command("iunabbrev", raw_tail, AbbrevMode::Insert)
    } else if matches_abbrev(name, "cuna", "cunabbrev") {
        parse_unabbreviate_command("cunabbrev", raw_tail, AbbrevMode::CommandLine)
    } else if matches_abbrev(name, "abc", "abclear") {
        parse_abclear_command(tail, AbbrevMode::Both)
    } else if matches_abbrev(name, "iabc", "iabclear") {
        parse_abclear_command(tail, AbbrevMode::Insert)
    } else if matches_abbrev(name, "cabc", "cabclear") {
        parse_abclear_command(tail, AbbrevMode::CommandLine)
    // Mapping commands — recursive
    } else if name.eq_ignore_ascii_case("map") {
        parse_map_command(raw_tail, all_or_insert_command(force), false)
    } else if matches_abbrev(name, "nm", "nmap") {
        parse_map_command(raw_tail, MapModePrefix::Normal, false)
    } else if matches_abbrev(name, "vm", "vmap") {
        parse_map_command(raw_tail, MapModePrefix::Visual, false)
    } else if matches_abbrev(name, "im", "imap") {
        parse_map_command(raw_tail, MapModePrefix::Insert, false)
    } else if matches_abbrev(name, "om", "omap") {
        parse_map_command(raw_tail, MapModePrefix::Operator, false)
    } else if matches_abbrev(name, "cm", "cmap") {
        parse_map_command(raw_tail, MapModePrefix::Command, false)
    // Mapping commands — non-recursive
    } else if matches_abbrev(name, "no", "noremap") {
        parse_map_command(raw_tail, all_or_insert_command(force), true)
    } else if matches_abbrev(name, "nn", "nnoremap") {
        parse_map_command(raw_tail, MapModePrefix::Normal, true)
    } else if matches_abbrev(name, "vn", "vnoremap") {
        parse_map_command(raw_tail, MapModePrefix::Visual, true)
    } else if matches_abbrev(name, "ino", "inoremap") {
        parse_map_command(raw_tail, MapModePrefix::Insert, true)
    } else if matches_abbrev(name, "ono", "onoremap") {
        parse_map_command(raw_tail, MapModePrefix::Operator, true)
    } else if matches_abbrev(name, "cno", "cnoremap") {
        parse_map_command(raw_tail, MapModePrefix::Command, true)
    // Unmap commands
    } else if matches_abbrev(name, "unm", "unmap") {
        parse_unmap_command(raw_tail, all_or_insert_command(force))
    } else if matches_abbrev(name, "nun", "nunmap") {
        parse_unmap_command(raw_tail, MapModePrefix::Normal)
    } else if matches_abbrev(name, "vu", "vunmap") {
        parse_unmap_command(raw_tail, MapModePrefix::Visual)
    } else if matches_abbrev(name, "iu", "iunmap") {
        parse_unmap_command(raw_tail, MapModePrefix::Insert)
    } else if matches_abbrev(name, "ou", "ounmap") {
        parse_unmap_command(raw_tail, MapModePrefix::Operator)
    } else if matches_abbrev(name, "cu", "cunmap") {
        parse_unmap_command(raw_tail, MapModePrefix::Command)
    // xmap/xnoremap/xunmap (visual-only)
    } else if matches_abbrev(name, "xm", "xmap") {
        parse_map_command(raw_tail, MapModePrefix::VisualOnly, false)
    } else if matches_abbrev(name, "xn", "xnoremap") {
        parse_map_command(raw_tail, MapModePrefix::VisualOnly, true)
    } else if matches_abbrev(name, "xu", "xunmap") {
        parse_unmap_command(raw_tail, MapModePrefix::VisualOnly)
    // smap/snoremap/sunmap (select-only)
    } else if matches_abbrev(name, "sn", "snoremap") {
        parse_map_command(raw_tail, MapModePrefix::SelectOnly, true)
    } else if matches_abbrev(name, "su", "sunmap") {
        parse_unmap_command(raw_tail, MapModePrefix::SelectOnly)
    } else if matches_abbrev(name, "sm", "smap") {
        parse_map_command(raw_tail, MapModePrefix::SelectOnly, false)
    // mapclear commands
    } else if name.eq_ignore_ascii_case("mapclear") {
        parse_mapclear_command(tail, all_or_insert_command(force), force)
    } else if matches_abbrev(name, "nmapc", "nmapclear") {
        parse_mapclear_command(tail, MapModePrefix::Normal, force)
    } else if matches_abbrev(name, "vmapc", "vmapclear") {
        parse_mapclear_command(tail, MapModePrefix::Visual, force)
    } else if matches_abbrev(name, "imapc", "imapclear") {
        parse_mapclear_command(tail, MapModePrefix::Insert, force)
    } else if matches_abbrev(name, "omapc", "omapclear") {
        parse_mapclear_command(tail, MapModePrefix::Operator, force)
    } else if matches_abbrev(name, "cmapc", "cmapclear") {
        parse_mapclear_command(tail, MapModePrefix::Command, force)
    } else if matches_abbrev(name, "xmapc", "xmapclear") {
        parse_mapclear_command(tail, MapModePrefix::VisualOnly, force)
    } else if matches_abbrev(name, "smapc", "smapclear") {
        parse_mapclear_command(tail, MapModePrefix::SelectOnly, force)
    // Options — more specific prefixes must come before general ones.
    // sethandler (seth) > setlocal (setl) > setglobal (setg) > set (se).
    } else if matches_abbrev(name, "seth", "sethandler") {
        parse_sethandler(tail)
    } else if matches_abbrev(name, "setl", "setlocal") {
        Ok(ExCommand::SetLocal {
            assignments: parse_set_assignments(tail),
        })
    } else if matches_abbrev(name, "setg", "setglobal") {
        Ok(ExCommand::SetGlobal {
            assignments: parse_set_assignments(tail),
        })
    } else if matches_abbrev(name, "se", "set") {
        Ok(ExCommand::Set {
            assignments: parse_set_assignments(tail),
        })
    } else if matches_abbrev(name, "w", "write") {
        Ok(ExCommand::Write {
            path: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail))
            },
            force,
        })
    } else if matches_abbrev(name, "q", "quit") {
        Ok(ExCommand::Quit { force })
    } else if name.eq_ignore_ascii_case("wq") {
        Ok(ExCommand::WriteQuit {
            force,
            changed_only: false,
        })
    } else if matches_abbrev(name, "x", "xit") || matches_abbrev(name, "exi", "exit") {
        Ok(ExCommand::WriteQuit {
            force,
            changed_only: true,
        })
    } else if matches_abbrev(name, "e", "edit") {
        parse_required_path_command(tail, |path| ExCommand::Edit { path, force })
    } else if matches_abbrev(name, "r", "read") {
        parse_required_path_command(tail, |path| ExCommand::Read {
            path,
            after_line: read_after_line,
        })
    } else if matches_abbrev(name, "norm", "normal") {
        let remap = !force;
        if raw_tail.is_empty() {
            return Err(VimError::ArgumentRequired);
        }
        Ok(ExCommand::Norm {
            range: has_range.then_some(line_range),
            keys: VimString::from(raw_tail),
            remap,
        })
    } else if name.eq_ignore_ascii_case("action") {
        parse_required_path_command(tail, |name| ExCommand::Action { name })
    } else if matches_abbrev(name, "actionl", "actionlist") {
        Ok(ExCommand::ActionList {
            filter: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail))
            },
        })
    } else if matches_abbrev(name, "so", "source") {
        parse_source(tail, force, has_range)
    } else if matches_abbrev(name, "ea", "earlier") {
        parse_time_amount(tail).map(|amount| ExCommand::Earlier { amount })
    } else if matches_abbrev(name, "lat", "later") {
        parse_time_amount(tail).map(|amount| ExCommand::Later { amount })
    } else if matches_abbrev(name, "undol", "undolist") {
        Ok(ExCommand::UndoList)
    } else if matches_abbrev(name, "undot", "undotree") {
        Ok(ExCommand::UndoTree)
    } else if matches_abbrev(name, "red", "redo") {
        Ok(ExCommand::Redo)
    } else if name.eq_ignore_ascii_case("undo") || name.eq_ignore_ascii_case("u") {
        let trimmed = tail.trim();
        if trimmed.is_empty() {
            // Plain `:undo` with no argument = undo one change (go to parent).
            // Treat as `:earlier 1` for simplicity.
            Ok(ExCommand::Earlier {
                amount: TimeAmount::Changes(1),
            })
        } else {
            let seq: u64 = trimmed
                .parse()
                .map_err(|_| VimError::InvalidArgument(VimString::from(trimmed)))?;
            Ok(ExCommand::UndoSequence { seq })
        }
    // Buffer navigation
    } else if matches_abbrev(name, "b", "buffer") {
        let n = parse_count_arg(tail)?;
        Ok(ExCommand::Buffer { number: n })
    } else if matches_abbrev(name, "bn", "bnext") {
        Ok(ExCommand::BufferNext {
            count: parse_count_or_default(tail),
        })
    } else if matches_abbrev(name, "bp", "bprevious") {
        Ok(ExCommand::BufferPrev {
            count: parse_count_or_default(tail),
        })
    } else if matches_abbrev(name, "bf", "bfirst") || matches_abbrev(name, "bre", "brewind") {
        Ok(ExCommand::BufferFirst)
    } else if matches_abbrev(name, "bl", "blast") {
        Ok(ExCommand::BufferLast)
    } else if name.eq_ignore_ascii_case("ls")
        || matches_abbrev(name, "buffers", "buffers")
        || matches_abbrev(name, "files", "files")
    {
        Ok(ExCommand::BufferList)
    // Tab navigation
    } else if name.eq_ignore_ascii_case("tabnew") || matches_abbrev(name, "tabe", "tabedit") {
        Ok(ExCommand::TabNew {
            path: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail))
            },
        })
    } else if matches_abbrev(name, "tabn", "tabnext") {
        Ok(ExCommand::TabNext {
            count: parse_count_or_default(tail),
        })
    } else if matches_abbrev(name, "tabp", "tabprevious") {
        Ok(ExCommand::TabPrev {
            count: parse_count_or_default(tail),
        })
    } else if matches_abbrev(name, "tabc", "tabclose") {
        Ok(ExCommand::TabClose { force })
    // Display / Misc
    } else if matches_abbrev(name, "ec", "echo") {
        Ok(ExCommand::Echo {
            message: VimString::from(tail),
        })
    } else if name.eq_ignore_ascii_case("let") {
        Ok(parse_let_command(tail))
    } else if matches_abbrev(name, "p", "print") {
        Ok(ExCommand::PrintLines {
            range: line_range,
            number: false,
            list: false,
        })
    } else if matches_abbrev(name, "nu", "number") || name == "#" {
        Ok(ExCommand::PrintLines {
            range: line_range,
            number: true,
            list: false,
        })
    } else if matches_abbrev(name, "l", "list") {
        Ok(ExCommand::PrintLines {
            range: line_range,
            number: false,
            list: true,
        })
    } else if name == "z"
        || (name.len() == 2 && name.starts_with('z') && b"+-.=^#".contains(&name.as_bytes()[1]))
    {
        // Style modifier may be attached to the name (e.g., "z." from split_head).
        let style_char = if name.len() == 2 {
            Some(name.as_bytes()[1])
        } else {
            None
        };
        parse_z_command(style_char, tail, line_range)
    // Window / session / buffer management
    } else if matches_abbrev(name, "sp", "split") {
        Ok(ExCommand::Split {
            path: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail))
            },
        })
    } else if matches_abbrev(name, "vs", "vsplit") {
        Ok(ExCommand::VSplit {
            path: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail))
            },
        })
    // Diagnostic navigation — must come before clo[se] to avoid prefix clash.
    } else if matches_abbrev(name, "cn", "cnext") {
        Ok(ExCommand::CNext {
            count: parse_count_or_default(tail),
        })
    } else if matches_abbrev(name, "cp", "cprevious") || matches_abbrev(name, "cp", "cprev") {
        Ok(ExCommand::CPrev {
            count: parse_count_or_default(tail),
        })
    } else if matches_abbrev(name, "cl", "clist") {
        Ok(ExCommand::CList)
    } else if name.eq_ignore_ascii_case("cc") {
        let trimmed = tail.trim();
        Ok(ExCommand::CC {
            index: if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.parse::<u32>().unwrap_or(1))
            },
        })
    } else if matches_abbrev(name, "clo", "close") {
        Ok(ExCommand::Close { force })
    } else if name.eq_ignore_ascii_case("new") {
        Ok(ExCommand::New)
    } else if matches_abbrev(name, "vne", "vnew") {
        Ok(ExCommand::VNew)
    } else if matches_abbrev(name, "on", "only") {
        Ok(ExCommand::Only { force })
    } else if matches_abbrev(name, "wa", "wall") {
        Ok(ExCommand::WriteAll)
    } else if matches_abbrev(name, "qa", "qall") {
        Ok(ExCommand::QuitAll { force })
    } else if matches_abbrev(name, "wqa", "wqall") || matches_abbrev(name, "xa", "xall") {
        Ok(ExCommand::WriteQuitAll)
    } else if matches_abbrev(name, "bd", "bdelete") {
        Ok(ExCommand::BufferDelete {
            force,
            target: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail.trim()))
            },
        })
    } else if matches_abbrev(name, "bw", "bwipeout") {
        Ok(ExCommand::BufferWipeout {
            force,
            target: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail.trim()))
            },
        })
    // ── Delete marks ──────────────────────────────────────────────────────
    } else if matches_abbrev(name, "delm", "delmarks") {
        Ok(ExCommand::DelMarks {
            marks: VimString::from(tail.trim()),
            clear_all: force,
        })
    // ── Quit with error code ──────────────────────────────────────────────
    } else if matches_abbrev(name, "cq", "cquit") {
        let exit_code = if tail.trim().is_empty() {
            1
        } else {
            tail.trim().parse::<i32>().unwrap_or(1)
        };
        Ok(ExCommand::CQuit { exit_code })
    // ── Update (write if modified) ────────────────────────────────────────
    } else if matches_abbrev(name, "up", "update") {
        Ok(ExCommand::Update {
            path: if tail.is_empty() {
                None
            } else {
                Some(VimString::from(tail))
            },
            force,
        })
    // ── Fold commands ─────────────────────────────────────────────────────
    } else if matches_abbrev(name, "fo", "fold") {
        Ok(ExCommand::Fold { range: line_range })
    } else if matches_abbrev(name, "foldo", "foldopen") {
        Ok(ExCommand::FoldOpen {
            range: line_range,
            recursive: force,
        })
    } else if matches_abbrev(name, "foldc", "foldclose") {
        Ok(ExCommand::FoldClose {
            range: line_range,
            recursive: force,
        })
    // ── Iterator commands (:windo, :bufdo, :tabdo) ───────────────────
    } else if matches_abbrev(name, "windo", "windo") {
        let nested = tail.trim();
        let command = parse_first_command(nested, depth)?;
        Ok(ExCommand::WinDo {
            command: Box::new(command),
            source: crate::VimString::from(nested),
        })
    } else if matches_abbrev(name, "bufdo", "bufdo") {
        let nested = tail.trim();
        let command = parse_first_command(nested, depth)?;
        Ok(ExCommand::BufDo {
            command: Box::new(command),
            source: crate::VimString::from(nested),
        })
    } else if matches_abbrev(name, "tabdo", "tabdo") {
        let nested = tail.trim();
        let command = parse_first_command(nested, depth)?;
        Ok(ExCommand::TabDo {
            command: Box::new(command),
            source: crate::VimString::from(nested),
        })
    // ── :undojoin ────────────────────────────────────────────────────
    } else if matches_abbrev(name, "undoj", "undojoin") {
        Ok(ExCommand::UndoJoin)
    // ── :mkvimrc ────────────────────────────────────────────────────
    } else if matches_abbrev(name, "mkv", "mkvimrc") {
        Ok(ExCommand::MkVimrc { force })
    } else {
        Ok(ExCommand::Custom {
            command: VimString::from(rest),
        })
    }
}

/// `:if`, `:endif`, `:finish` and the other commands of a sourced script,
/// found in Vim's command table.
fn parse_script_command(rest: &str) -> Option<ExCommand> {
    let (command_meta::FoundCommand::Vim(row), len) = command_meta::find_command(rest)? else {
        return None;
    };
    if row.name == "finish" {
        return Some(ExCommand::Finish);
    }
    let kind = BlockKind::from_name(row.name)?;
    let after = rest.get(len..)?;
    let argument = after.strip_prefix('!').unwrap_or(after);
    Some(ExCommand::Block {
        kind,
        argument: argument.trim_matches([' ', '\t']).into(),
    })
}

/// The modifiers of `piece`, the name of the Vim command after them and the
/// text after that name, for a command without a range.
pub(crate) fn vim_command_parts(piece: &str) -> Option<(ModifierFlags, &'static str, &str)> {
    let (modifiers, rest) = parse_modifier_prefixes(piece);
    let rest = rest.trim_start_matches(BLANKS);
    let (command_meta::FoundCommand::Vim(row), len) = command_meta::find_command(rest)? else {
        return None;
    };
    Some((modifiers, row.name, rest.get(len..)?))
}

/// The first command of `text`, the argument of `:windo`, `:bufdo` or
/// `:tabdo`, which the host runs as a whole command line.
fn parse_first_command(text: &str, depth: u8) -> Result<ExCommand, VimError> {
    let first = split_ex_pipeline(text)
        .into_iter()
        .next()
        .ok_or(VimError::ArgumentRequired)?;
    parse_ex_piece_at(&first, nest(depth)?).1
}

/// `:so[urce] [file]`, refused in the order of Vim's `cmd_source()`.
/// `:source! {file}` (Normal-mode commands) and `:[range]source` (lines of
/// the current buffer) are not implemented.
fn parse_source(tail: &str, bang: bool, has_range: bool) -> Result<ExCommand, VimError> {
    if tail.is_empty() {
        if bang {
            return Err(VimError::ArgumentRequired);
        }
        if has_range {
            return Err(VimError::NotAvailable(VimString::from("[range]source")));
        }
        return Ok(ExCommand::Source { path: None });
    }
    if has_range {
        return Err(VimError::NoRangeAllowed);
    }
    if bang {
        return Err(VimError::NotAvailable(VimString::from("source!")));
    }
    Ok(ExCommand::Source {
        path: Some(VimString::from(tail)),
    })
}

fn parse_required_path_command<F>(tail: &str, builder: F) -> Result<ExCommand, VimError>
where
    F: FnOnce(VimString) -> ExCommand,
{
    if tail.is_empty() {
        return Err(VimError::ArgumentRequired);
    }
    Ok(builder(VimString::from(tail)))
}

/// Parse a time amount for `:earlier` / `:later`.
///
/// Formats: `N` (changes), `Ns` (seconds), `Nm` (minutes), `Nh` (hours).
/// Default (no argument) is 1 change.
fn parse_time_amount(tail: &str) -> Result<TimeAmount, VimError> {
    let tail = tail.trim();
    if tail.is_empty() {
        return Ok(TimeAmount::Changes(1));
    }

    // Check for time suffix — `tail` is non-empty (checked above).
    let Some(&last) = tail.as_bytes().last() else {
        return Ok(TimeAmount::Changes(1));
    };
    match last {
        b's' | b'm' | b'h' | b'f' => {
            let num_str = &tail[..tail.len() - 1];
            if last == b'f' {
                let n: u32 = num_str
                    .parse()
                    .map_err(|_| VimError::InvalidArgument(VimString::from(tail)))?;
                return Ok(TimeAmount::FileSaves(n));
            }
            let n: u64 = num_str
                .parse()
                .map_err(|_| VimError::InvalidArgument(VimString::from(tail)))?;
            // Outer match guarantees last is s/m/h.
            Ok(match last {
                b's' => TimeAmount::Seconds(n),
                b'm' => TimeAmount::Minutes(n),
                // b'h' (only remaining option from the outer arm)
                _ => TimeAmount::Hours(n),
            })
        }
        _ => {
            // Pure number = change count
            let n: u32 = tail
                .parse()
                .map_err(|_| VimError::InvalidArgument(VimString::from(tail)))?;
            Ok(TimeAmount::Changes(n))
        }
    }
}

/// Parse a required numeric argument (e.g. `:buffer 3`).
fn parse_count_arg(tail: &str) -> Result<u32, VimError> {
    let trimmed = tail.trim();
    if trimmed.is_empty() {
        return Err(VimError::ArgumentRequired);
    }
    trimmed
        .parse::<u32>()
        .map_err(|_| VimError::InvalidArgument(VimString::from(trimmed)))
}

/// Parse an optional count argument, defaulting to 1.
fn parse_count_or_default(tail: &str) -> u32 {
    let trimmed = tail.trim();
    if trimmed.is_empty() {
        return 1;
    }
    trimmed.parse::<u32>().unwrap_or(1)
}

/// Parse `:let`: an assignment to `mapleader` or `maplocalleader`, with
/// `g:` or without, takes an expression; any other `:let` goes to the host.
fn parse_let_command(tail: &str) -> ExCommand {
    let tail = tail.trim_matches(BLANKS);
    let leader = |name: &str| {
        let rest = tail.strip_prefix("g:").unwrap_or(tail).strip_prefix(name)?;
        let rest = rest.trim_start_matches(BLANKS).strip_prefix('=')?;
        // Not `==`, `=~` or a heredoc.
        if rest.starts_with(['=', '~', '<']) {
            return None;
        }
        Some(rest.trim_start_matches(BLANKS))
    };
    if let Some(value) = leader("mapleader") {
        return ExCommand::LetLeader {
            local: false,
            value: value.into(),
        };
    }
    if let Some(value) = leader("maplocalleader") {
        return ExCommand::LetLeader {
            local: true,
            value: value.into(),
        };
    }
    let mut cmd = VimString::from("let ");
    cmd.push_str(tail);
    ExCommand::Custom { command: cmd }
}

fn split_head(input: &str) -> (&str, &str) {
    let trimmed = input.trim_start_matches(BLANKS);
    // First try splitting on a blank; trailing blanks alone leave the
    // compact form below, so `:t. ` is `:t.`.
    let tail_start = trimmed.find(BLANKS);
    if let Some(idx) = tail_start.filter(|&idx| !trimmed[idx..].trim_matches(BLANKS).is_empty()) {
        let (head, tail) = trimmed.split_at(idx);
        (head, tail.trim_matches(BLANKS))
    } else {
        let trimmed = &trimmed[..tail_start.unwrap_or(trimmed.len())];
        // No whitespace found — try splitting at alpha/non-alpha boundary
        // This handles Vim's compact syntax like "co3" → ("co", "3"), "m$" → ("m", "$")
        if let Some((idx, _)) = trimmed
            .char_indices()
            .find(|(i, c)| *i > 0 && !c.is_alphabetic() && (*c != '!'))
        {
            let (head, tail) = trimmed.split_at(idx);
            (head, tail.trim_matches(BLANKS))
        } else {
            (trimmed, "")
        }
    }
}

/// The argument of `:k{mark}`, which needs no blank before the mark
/// (ex_docmd.c `one_letter_cmd()`; `:kee` starts `:keepmarks` and others).
fn one_letter_mark_argument<'a>(name: &str, rest: &'a str) -> Option<&'a str> {
    let lower = name.to_ascii_lowercase();
    if !lower.starts_with('k') || lower.starts_with("kee") {
        return None;
    }
    rest.trim_start_matches(BLANKS)
        .get(1..)
        .map(|arg| arg.trim_matches(BLANKS))
}

/// `:mark {mark}`, with ex_docmd.c `ex_mark()`'s errors and the marks
/// mark.c `setmark_pos()` takes.
fn parse_mark(range: ExRange, arg: &str) -> Result<ExCommand, VimError> {
    let mut chars = arg.chars();
    let Some(c) = chars.next() else {
        return Err(VimError::ArgumentRequired);
    };
    if chars.next().is_some() {
        return Err(VimError::TrailingCharacters(arg.into()));
    }
    let settable = c.is_ascii_alphanumeric() || "'`\"[]<>".contains(c);
    match crate::primitives::MarkName::new(c) {
        Some(mark) if settable => Ok(ExCommand::Mark { range, mark }),
        _ => Err(VimError::MarkArgument),
    }
}

fn parse_optional_register(input: &str) -> Option<crate::primitives::RegisterName> {
    let trimmed = input.trim();
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if chars.next().is_none() {
        crate::primitives::RegisterName::new(first)
    } else {
        None
    }
}

fn parse_substitute(input: &str, range: ExRange) -> Result<ExCommand, VimError> {
    let mut chars = input.chars();
    let _ = chars.next();
    let delim = chars.next().ok_or(VimError::InvalidRegexDelimiter)?;
    let remainder = &input[1 + delim.len_utf8()..];

    let (pattern, rest) = take_delimited(remainder, delim)?;
    let (replacement, flags) = take_delimited(rest, delim)?;

    Ok(ExCommand::Substitute {
        range,
        pattern: VimString::from(pattern),
        replacement: VimString::from(replacement),
        flags: substitute_flags(flags)?,
    })
}

/// The flags and count after the pattern and replacement of `:s`, `:&` or
/// `:~`, as `ex_substitute()` reads them: other text after them, except a
/// `"` comment or a `|`, is E488.
fn substitute_flags(text: &str) -> Result<SubFlags, VimError> {
    let first = usize::from(text.starts_with('&'));
    let flags_end = text[first..]
        .find(|c: char| !"gcneriI#lp".contains(c))
        .map_or(text.len(), |at| first + at);
    let rest = text[flags_end..]
        .trim_start_matches(BLANKS)
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(BLANKS);
    if !rest.is_empty() && !rest.starts_with(['"', '|', '\n']) {
        return Err(VimError::TrailingCharacters(rest.into()));
    }
    Ok(SubFlags::parse(&text[..flags_end]))
}

fn parse_global(input: &str, invert: bool, range: ExRange) -> Result<ExCommand, VimError> {
    // Skip `g` or `v`.
    parse_global_from_delim(&input[1..], invert, range)
}

/// `:g` from its delimiter on: the pattern, then the rest of the line,
/// which `ex_global()` runs on each line.
fn parse_global_from_delim(
    input: &str,
    invert: bool,
    range: ExRange,
) -> Result<ExCommand, VimError> {
    let mut chars = input.chars();
    let delim = chars.next().ok_or(VimError::InvalidSearchPattern)?;
    let remainder = &input[delim.len_utf8()..];

    let (pattern, rest) = take_delimited(remainder, delim)?;
    let commands = rest.trim_start_matches(BLANKS);
    if commands.trim_end_matches(BLANKS).is_empty() {
        return Err(VimError::NoCommandAfterGlobal);
    }
    Ok(ExCommand::Global {
        range,
        pattern: VimString::from(pattern),
        commands: VimString::from(commands),
        invert,
    })
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "returns Result to allow future error paths"
)]
fn take_delimited(input: &str, delim: char) -> Result<(&str, &str), VimError> {
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == delim {
            let next = idx + ch.len_utf8();
            return Ok((&input[..idx], &input[next..]));
        }
    }
    // No closing delimiter found — treat remainder as the field content.
    // Vim allows `:s/old/new` without a trailing delimiter.
    Ok((input, ""))
}

fn parse_optional_range(input: &str) -> Result<(Option<ExRange>, &str), VimError> {
    let trimmed = input.trim_start_matches(BLANKS);

    if let Some(rest) = trimmed.strip_prefix('%') {
        return Ok((Some(ExRange::entire_file()), rest));
    }

    if let Some(rest) = trimmed.strip_prefix('*') {
        return Ok((Some(ExRange::visual_selection()), rest));
    }

    let Some((start, consumed)) = parse_line_spec_prefix(trimmed)? else {
        return Ok((None, trimmed));
    };

    let rest = &trimmed[consumed..];
    let rest = rest.trim_start_matches(BLANKS);
    let (separator, after_sep) = if let Some(rest) = rest.strip_prefix(';') {
        (RangeSeparator::Semicolon, rest)
    } else if let Some(rest) = rest.strip_prefix(',') {
        (RangeSeparator::Comma, rest)
    } else {
        return Ok((
            Some(ExRange {
                start,
                end: None,
                separator: RangeSeparator::Comma,
            }),
            rest,
        ));
    };
    let after_sep = after_sep.trim_start_matches(BLANKS);
    let (end, end_len) = parse_line_spec_prefix(after_sep)?.ok_or(VimError::InvalidRange)?;
    let rest = &after_sep[end_len..];
    Ok((
        Some(ExRange {
            start,
            end: Some(end),
            separator,
        }),
        rest,
    ))
}

fn parse_line_spec_exact(input: &str) -> Result<LineSpec, VimError> {
    let trimmed = input.trim();
    let (spec, len) =
        parse_line_spec_prefix(trimmed)?.ok_or_else(|| VimError::InvalidAddress(trimmed.into()))?;
    if len != trimmed.len() {
        return Err(VimError::InvalidAddress(trimmed.into()));
    }
    Ok(spec)
}

fn parse_line_spec_prefix(input: &str) -> Result<Option<(LineSpec, usize)>, VimError> {
    let mut chars = input.char_indices();
    let Some((_, first)) = chars.next() else {
        return Ok(None);
    };
    let (base_spec, base_len) = match first {
        '.' => (LineSpec::Current, 1),
        '$' => (LineSpec::Last, 1),
        '\'' => {
            let Some((idx, mark)) = chars.next() else {
                return Err(VimError::MarkNotSet(' '));
            };
            let Some(mark_name) = MarkName::new(mark) else {
                return Err(VimError::MarkNotSet(mark));
            };
            (LineSpec::Mark(mark_name), idx + mark.len_utf8())
        }
        '/' => {
            let (pattern, rest) = take_delimited(&input[1..], '/')?;
            let consumed = input.len() - rest.len();
            return Ok(Some((
                LineSpec::SearchForward(VimString::from(pattern)),
                consumed,
            )));
        }
        '?' => {
            let (pattern, rest) = take_delimited(&input[1..], '?')?;
            let consumed = input.len() - rest.len();
            return Ok(Some((
                LineSpec::SearchBackward(VimString::from(pattern)),
                consumed,
            )));
        }
        '+' | '-' => {
            let sign = if first == '-' { -1 } else { 1 };
            let digits_len = input[1..]
                .chars()
                .take_while(char::is_ascii_digit)
                .map(char::len_utf8)
                .sum::<usize>();
            let digits = &input[1..=digits_len];
            let magnitude = if digits.is_empty() {
                1
            } else {
                digits
                    .parse::<i32>()
                    .map_err(|_| VimError::InvalidAddress(input.into()))?
            };
            return Ok(Some((LineSpec::Relative(sign * magnitude), 1 + digits_len)));
        }
        c if c.is_ascii_digit() => {
            let len = input
                .chars()
                .take_while(char::is_ascii_digit)
                .map(char::len_utf8)
                .sum::<usize>();
            let number = input[..len]
                .parse::<u32>()
                .map_err(|_| VimError::InvalidAddress(input.into()))?;
            (LineSpec::Absolute(number), len)
        }
        _ => return Ok(None),
    };

    let rest = &input[base_len..];
    // ex_docmd.c `get_address()`: "number" is same as "+number".
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len > 0 {
        let offset = rest[..digits_len]
            .parse::<i32>()
            .map_err(|_| VimError::InvalidAddress(input.into()))?;
        return Ok(Some((base_spec.with_offset(offset), base_len + digits_len)));
    }
    // Check for +N/-N offset suffix (e.g. `.+1`, `$-2`, `'a+3`)
    if let Some(sign_ch) = rest.chars().next() {
        if sign_ch == '+' || sign_ch == '-' {
            let sign: i32 = if sign_ch == '-' { -1 } else { 1 };
            let digits_len = rest[1..]
                .chars()
                .take_while(char::is_ascii_digit)
                .map(char::len_utf8)
                .sum::<usize>();
            let digits = &rest[1..=digits_len];
            let magnitude = if digits.is_empty() {
                1
            } else {
                digits
                    .parse::<i32>()
                    .map_err(|_| VimError::InvalidAddress(input.into()))?
            };
            let total_consumed = base_len + 1 + digits_len;
            return Ok(Some((
                base_spec.with_offset(sign * magnitude),
                total_consumed,
            )));
        }
    }

    Ok(Some((base_spec, base_len)))
}

/// The modes of `:map`, `:noremap`, `:unmap` and `:mapclear`: with `!`,
/// Insert and Command-line mode (`get_map_mode()`).
const fn all_or_insert_command(force: bool) -> MapModePrefix {
    if force {
        MapModePrefix::InsertCommand
    } else {
        MapModePrefix::All
    }
}

/// The arguments a map or abbreviation command takes before its keys.
#[derive(Debug, Default, Clone, Copy)]
struct MapArgs {
    buffer: bool,
    script: bool,
    /// `<nowait>`, `<silent>`, `<expr>` and `<unique>`.
    flags: crate::keymap::MappingFlags,
}

/// Read `<buffer>`, `<nowait>`, `<silent>`, `<special>`, `<script>`,
/// `<expr>` and `<unique>` from the start of `input`, as `do_map()` does:
/// in any order, in this exact case, each with any blanks after it.
/// Returns them and the rest of `input`.
fn parse_map_args(input: &str) -> (MapArgs, &str) {
    const NAMES: [&str; 7] = [
        "<buffer>",
        "<nowait>",
        "<silent>",
        "<special>",
        "<script>",
        "<expr>",
        "<unique>",
    ];
    let mut args = MapArgs::default();
    let mut rest = input.trim_start_matches(BLANKS);
    while let Some(name) = NAMES.into_iter().find(|name| rest.starts_with(name)) {
        match name {
            "<buffer>" => args.buffer = true,
            "<nowait>" => args.flags.nowait = true,
            "<silent>" => args.flags.silent = true,
            "<script>" => args.script = true,
            "<expr>" => args.flags.expr = true,
            "<unique>" => args.flags.unique = true,
            // vim-core always reads `<>` notation.
            _ => {}
        }
        rest = rest
            .get(name.len()..)
            .unwrap_or_default()
            .trim_start_matches(BLANKS);
    }
    (args, rest)
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "returns Result to match parse_named_command dispatch"
)]
fn parse_map_command(
    args: &str,
    mode_prefix: MapModePrefix,
    noremap: bool,
) -> Result<ExCommand, VimError> {
    use crate::keymap::MappingKind;

    let (map_args, rest) = parse_map_args(args);
    // `<script>` remaps only script-local mappings, and vim-core has none.
    let kind = if noremap || map_args.script {
        MappingKind::NonRecursive
    } else {
        MappingKind::Recursive
    };
    let (lhs, rhs) = split_map_keys(rest);
    Ok(ExCommand::Map {
        mode_prefix,
        lhs: VimString::from(lhs),
        rhs: (!rhs.is_empty()).then(|| VimString::from(rhs)),
        kind,
        flags: map_args.flags,
        buffer: map_args.buffer,
    })
}

/// Split the keys of a map or abbreviation command from its right-hand
/// side, as `do_map()` does: the keys end at the first space or tab that
/// a Ctrl-V does not escape, and the right-hand side starts after the
/// blanks and keeps those at its end.
fn split_map_keys(text: &str) -> (&str, &str) {
    let mut chars = text.char_indices();
    let mut end = text.len();
    while let Some((i, c)) = chars.next() {
        if c == '\x16' {
            chars.next();
        } else if BLANKS.contains(&c) {
            end = i;
            break;
        }
    }
    let (keys, rest) = text.split_at(end);
    (keys, rest.trim_start_matches(BLANKS))
}

/// Parse `:unmap` and its mode forms. Every blank after the arguments
/// belongs to the keys (`*map-trailing-white*`), so `:unmap x ` names
/// `x` and a space.
fn parse_unmap_command(args: &str, mode_prefix: MapModePrefix) -> Result<ExCommand, VimError> {
    let (map_args, lhs) = parse_map_args(args);
    if lhs.is_empty() {
        return Err(VimError::ArgumentRequired);
    }
    Ok(ExCommand::Unmap {
        mode_prefix,
        lhs: VimString::from(lhs),
        buffer: map_args.buffer,
    })
}

/// Parse `:mapclear` and its mode forms: `<buffer>` clears the current
/// buffer's mappings, and any other argument is E474 (`map_clear()`).
fn parse_mapclear_command(
    args: &str,
    mode: MapModePrefix,
    force: bool,
) -> Result<ExCommand, VimError> {
    let buffer = match args {
        "" => false,
        "<buffer>" => true,
        _ => return Err(VimError::InvalidMapArgument),
    };
    Ok(ExCommand::MapClear {
        mode,
        force,
        buffer,
    })
}

/// Parse the arguments of `:set` as Vim's `do_set()` and
/// `do_set_option()` read them.
///
/// - `:set` alone or `:set all` → `ShowAll`; `:set all&` → `Reset`
/// - `:set expandtab` → `SetBool("expandtab")`
/// - `:set noexpandtab` → `UnsetBool("expandtab")`
/// - `:set expandtab!` → `ToggleBool("expandtab")`
/// - `:set invexpandtab` → `InvertBool("expandtab")`
/// - `:set expandtab?` → `Query("expandtab")`
/// - `:set tabstop=8` and `:set tabstop:8` → `Assign("tabstop", "8")`
/// - `:set tw+=4` → `Append`, `:set fo-=t` → `Remove`, `:set com^=b:#` →
///   `Prepend`
/// - `:set fo&`, `:set fo&vim` and `:set fo<` → `Reset`
/// - text after the name that is none of these, as in `:set tw?x` →
///   `Invalid`
///
/// Blanks may come between the name and what follows it (`:set sw =2`).
/// A value runs to the first space or tab that a backslash does not
/// escape and is kept as written. A `no` or `inv` prefix stays on the
/// name before `?`, `!`, `=` and the operators.
fn parse_set_assignments(args: &str) -> smallvec::SmallVec<[SetAssignment; 2]> {
    let mut assignments = smallvec::SmallVec::new();
    let mut rest = args.trim_start_matches(BLANKS);
    if rest.is_empty() {
        assignments.push(SetAssignment::ShowAll);
    }
    while !rest.is_empty() {
        let (assignment, len) = parse_set_argument(rest);
        assignments.push(assignment);
        rest = rest
            .get(len..)
            .unwrap_or_default()
            .trim_start_matches(BLANKS);
    }
    assignments
}

/// Parse the `:set` argument at the start of `arg`, returning it and its
/// length.
fn parse_set_argument(arg: &str) -> (SetAssignment, usize) {
    // do_set(): "all" and "all&" come before any option name.
    if let Some(after) = arg.strip_prefix("all") {
        if !after.starts_with(|c: char| c.is_ascii_alphabetic()) {
            if after.starts_with('&') {
                return set_reset(arg, "all", 4);
            }
            return (SetAssignment::ShowAll, 3);
        }
    }
    // get_option_prefix(), parse_option_name()
    let prefix_len = if arg.starts_with("no") && !arg.starts_with("novice") {
        2
    } else if arg.starts_with("inv") {
        3
    } else {
        0
    };
    let (prefix, rest) = arg.split_at(prefix_len);
    let (name, after_name) = rest.split_at(set_name_len(rest));
    let name_end = prefix_len + name.len();
    let written = VimString::from(format!("{prefix}{name}"));
    // do_set_option(): blanks may come before what follows the name.
    let after = after_name.trim_start_matches(BLANKS);
    let next = arg.len() - after.len();
    if let Some(op) = ["+=", "-=", "^=", "=", ":"]
        .into_iter()
        .find(|op| after.starts_with(op))
    {
        let value = after.get(op.len()..).unwrap_or_default();
        let (value, _) = value.split_at(set_value_len(value));
        let end = next + op.len() + value.len();
        let value = VimString::from(value);
        let assignment = match op {
            "+=" => SetAssignment::Append(written, value),
            "-=" => SetAssignment::Remove(written, value),
            "^=" => SetAssignment::Prepend(written, value),
            _ => SetAssignment::Assign(written, value),
        };
        return (assignment, end);
    }
    let Some(form) = after.chars().next().filter(|c| "?!&<".contains(*c)) else {
        // A bare name, unless text other than a blank follows it.
        if next > name_end || after.is_empty() {
            return (set_bare(prefix, name), name_end);
        }
        return set_invalid(arg, name, name_end);
    };
    let mut tail = after.get(1..).unwrap_or_default();
    if form == '&' {
        tail = tail
            .strip_prefix("vim")
            .or_else(|| tail.strip_prefix("vi"))
            .unwrap_or(tail);
    }
    let end = arg.len() - tail.len();
    if tail.starts_with(|c: char| !BLANKS.contains(&c)) {
        return set_invalid(arg, name, end);
    }
    match form {
        '?' => (SetAssignment::Query(written), end),
        '!' => (SetAssignment::ToggleBool(written), end),
        _ => set_reset(arg, name, end),
    }
}

/// The length of the option name at the start of `text`: `t_` and two
/// characters, or letters, digits and `_` (`parse_option_name()`).
fn set_name_len(text: &str) -> usize {
    if text.starts_with("t_") && text.chars().nth(3).is_some() {
        return text
            .char_indices()
            .nth(4)
            .map_or(text.len(), |(end, _)| end);
    }
    text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len())
}

/// The length of the value at the start of `text`: up to the first space
/// or tab that a backslash does not escape.
fn set_value_len(text: &str) -> usize {
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if BLANKS.contains(&c) {
            return i;
        }
    }
    text.len()
}

/// A bare option name with its `no` or `inv` prefix.
fn set_bare(prefix: &str, name: &str) -> SetAssignment {
    if name.is_empty() {
        return SetAssignment::SetBool(VimString::from(prefix));
    }
    match prefix {
        "no" => SetAssignment::UnsetBool(name.into()),
        "inv" => SetAssignment::InvertBool(name.into()),
        _ => SetAssignment::SetBool(name.into()),
    }
}

/// An argument with text Vim does not take after `name`: from the start of
/// `arg` to the first blank from `from`.
fn set_invalid(arg: &str, name: &str, from: usize) -> (SetAssignment, usize) {
    let end = from + set_value_len(arg.get(from..).unwrap_or_default());
    let assignment = SetAssignment::Invalid {
        name: name.into(),
        argument: arg.get(..end).unwrap_or_default().into(),
    };
    (assignment, end)
}

/// A `&` or `<` argument of `name` that ends at `end`.
fn set_reset(arg: &str, name: &str, end: usize) -> (SetAssignment, usize) {
    let assignment = SetAssignment::Reset {
        name: name.into(),
        argument: arg.get(..end).unwrap_or_default().into(),
    };
    (assignment, end)
}

/// Parse `:sethandler` arguments.
///
/// Syntax:
/// - `:sethandler <C-A> n:vim i:ide` — key + mode:handler assignments
///
/// The first token is the key, in `<...>` notation; a line without one is
/// an error. Remaining tokens are `mode-chars:handler` pairs.
fn parse_sethandler(args: &str) -> Result<ExCommand, VimError> {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return Err(VimError::ArgumentRequired);
    }

    let mut tokens = trimmed.split_whitespace();
    let first = tokens.next().unwrap_or("");

    // The first token is the key. Without one the command used to set
    // nothing and say nothing.
    if !first.starts_with('<') {
        return Err(VimError::InvalidArgument(VimString::from(format!(
            "sethandler needs a key first, as in <C-a> {first}"
        ))));
    }
    let key = Some(VimString::from(first));

    let mut assignments = Vec::new();
    for token in tokens {
        // Each token is "mode-chars:handler" (e.g., "n:vim", "n-v:ide", "a:host")
        let Some((mode_part, handler_part)) = token.split_once(':') else {
            return Err(VimError::InvalidArgument(VimString::from(format!(
                "Expected mode:handler, got: {token}"
            ))));
        };
        if mode_part.is_empty() || handler_part.is_empty() {
            return Err(VimError::InvalidArgument(VimString::from(format!(
                "Empty mode or handler in: {token}"
            ))));
        }
        assignments.push((VimString::from(mode_part), VimString::from(handler_part)));
    }

    if assignments.is_empty() {
        return Err(VimError::ArgumentRequired);
    }

    Ok(ExCommand::SetHandler { key, assignments })
}

/// Parse structural regex commands: `:sx/pattern/command` and `:sy/pattern/command`.
///
/// The `complement` flag distinguishes `:sy` (true) from `:sx` (false).
fn parse_structural(input: &str, complement: bool, depth: u8) -> Result<ExCommand, VimError> {
    // Skip "sx" or "sy"
    let after_cmd = &input[2..];
    let mut chars = after_cmd.chars();
    let delim = chars.next().ok_or(VimError::InvalidRegexDelimiter)?;
    let remainder = &after_cmd[delim.len_utf8()..];

    let (pattern, rest) = take_delimited(remainder, delim)?;
    let nested = rest.trim();
    if nested.is_empty() {
        return Err(VimError::NotEditorCommand(VimString::from(
            "structural regex: missing sub-command",
        )));
    }

    let sub_command = parse_ex_piece_at(nested, nest(depth)?).1?;
    let flags = crate::primitives::StructuralFlags::default();

    if complement {
        Ok(ExCommand::StructuralComplement {
            pattern: VimString::from(pattern),
            command: Box::new(sub_command),
            flags,
        })
    } else {
        Ok(ExCommand::StructuralExtract {
            pattern: VimString::from(pattern),
            command: Box::new(sub_command),
            flags,
        })
    }
}

/// Parse multi-cursor selection ex commands.
///
/// Returns `Ok(Some(cmd))` if the input matches a multi-cursor ex command,
/// `Ok(None)` if it does not match (should fall through to normal parsing),
/// or `Err` if the syntax is recognisable but malformed.
fn parse_multi_cursor_ex(
    rest: &str,
    range: Option<ExRange>,
) -> Result<Option<ExCommand>, VimError> {
    let (head, tail) = split_head(rest);
    let name = head.trim_end_matches('!');

    // :select /pattern/ — sel[ect]
    if matches_abbrev(name, "sel", "select") {
        // Disambiguate from `:set selection=...` which is `se[t]` — "sel" is 3 chars,
        // longer than "set" (3 chars) so no conflict in practice since `set` is matched
        // as `se` minimum. But "sel" could match "set" too — checked: matches_abbrev
        // compares "sel"[..3] == "set"[..3] → "sel" != "set" → no match. Safe.
        let pattern = parse_pattern_arg(tail)?;
        return Ok(Some(ExCommand::SelectMatches { range, pattern }));
    }

    // :split /pattern/ — sp[lit] with a delimiter arg → SplitMatches
    // (without delimiter → falls through to window Split via parse_named_command)
    if matches_abbrev(name, "sp", "split") {
        let trimmed = tail.trim_start();
        if let Some(first) = trimmed.chars().next() {
            if command_meta::is_split_pattern_delimiter(first) {
                let pattern = parse_pattern_arg(tail)?;
                return Ok(Some(ExCommand::SplitMatches { range, pattern }));
            }
        }
        // Otherwise fall through to window :split
        return Ok(None);
    }

    // :keep /pattern/ — kee[p]
    if matches_abbrev(name, "kee", "keep") {
        let pattern = parse_pattern_arg(tail)?;
        return Ok(Some(ExCommand::KeepMatches { range, pattern }));
    }

    // :remove /pattern/ — remo[ve]
    // Use "remo" as min to avoid conflicts with `:read` (r), `:registers` (reg), `:retab` (ret), `:right` (ri)
    if matches_abbrev(name, "remo", "remove") {
        let pattern = parse_pattern_arg(tail)?;
        return Ok(Some(ExCommand::RemoveMatches { range, pattern }));
    }

    // :trim — tri[m]
    if matches_abbrev(name, "tri", "trim") {
        return Ok(Some(ExCommand::TrimSelections));
    }

    // :align — ali[gn]
    if matches_abbrev(name, "ali", "align") {
        return Ok(Some(ExCommand::AlignSelections));
    }

    // :rotate — rot[ate]
    if matches_abbrev(name, "rot", "rotate") {
        return Ok(Some(ExCommand::RotateContents));
    }

    // ── New multi-cursor ex commands ──────────────────────────────

    let force = head.ends_with('!');

    // :addnext [count] — addn[ext]
    if matches_abbrev(name, "addn", "addnext") {
        let count = tail.trim().parse::<u32>().ok();
        return Ok(Some(ExCommand::AddNext { count }));
    }

    // :addprev [count] — addp[rev]
    if matches_abbrev(name, "addp", "addprev") {
        let count = tail.trim().parse::<u32>().ok();
        return Ok(Some(ExCommand::AddPrev { count }));
    }

    // :skipmatch — skip[match]
    if matches_abbrev(name, "skip", "skipmatch") {
        return Ok(Some(ExCommand::SkipMatch));
    }

    // :addcursor above|below [count] — addc[ursor]
    if matches_abbrev(name, "addc", "addcursor") {
        let args: Vec<&str> = tail.split_whitespace().collect();
        let direction = match args.first().copied() {
            Some("above" | "up") => crate::primitives::Direction::Backward,
            _ => crate::primitives::Direction::Forward, // "below", "down", or default
        };
        let count = args.get(1).and_then(|s| s.parse::<u32>().ok());
        return Ok(Some(ExCommand::AddCursorDir { direction, count }));
    }

    // :selectall — selecta[ll]
    if matches_abbrev(name, "selecta", "selectall") {
        return Ok(Some(ExCommand::SelectAll));
    }

    // :cursorfilter[!] {pattern} — cursorf[ilter]
    // Must come before cursorcollapse/cursorflip/cursorforward to avoid prefix conflicts.
    if matches_abbrev(name, "cursorf", "cursorfilter") {
        let pattern = parse_pattern_arg(tail)?;
        if force {
            return Ok(Some(ExCommand::RemoveMatches { range, pattern }));
        }
        return Ok(Some(ExCommand::KeepMatches { range, pattern }));
    }

    // :cursorflip — cursorfl[ip]
    if matches_abbrev(name, "cursorfl", "cursorflip") {
        return Ok(Some(ExCommand::CursorFlip));
    }

    // :cursorforward — cursorfo[rward]
    if matches_abbrev(name, "cursorfo", "cursorforward") {
        return Ok(Some(ExCommand::CursorForward));
    }

    // :cursorcollapse — cursorco[llapse]
    if matches_abbrev(name, "cursorco", "cursorcollapse") {
        return Ok(Some(ExCommand::CursorCollapse));
    }

    // :cursormerge — cursorm[erge]
    if matches_abbrev(name, "cursorm", "cursormerge") {
        return Ok(Some(ExCommand::CursorMerge));
    }

    // :cursorprimary next|prev — cursorp[rimary]
    if matches_abbrev(name, "cursorp", "cursorprimary") {
        let direction = if tail.trim().starts_with("prev") || tail.trim().starts_with('p') {
            crate::primitives::Direction::Backward
        } else {
            crate::primitives::Direction::Forward // "next" or default
        };
        return Ok(Some(ExCommand::CursorPrimary { direction }));
    }

    // :cursorremove — cursorrem[ove]
    if matches_abbrev(name, "cursorrem", "cursorremove") {
        return Ok(Some(ExCommand::CursorRemove));
    }

    // :cursorrotate [fwd|bwd] — cursorrot[ate]
    // Supports explicit direction: fwd (default) or bwd.
    if matches_abbrev(name, "cursorrot", "cursorrotate") {
        let trimmed_tail = tail.trim();
        if trimmed_tail.is_empty() {
            return Ok(Some(ExCommand::RotateContents));
        }
        let direction = if trimmed_tail.starts_with("bwd") || trimmed_tail.starts_with("back") {
            crate::primitives::Direction::Backward
        } else {
            crate::primitives::Direction::Forward
        };
        return Ok(Some(ExCommand::RotateContentsDir { direction }));
    }

    // :cursorsplit — cursorsp[lit]
    // Must come before cursorsplitsel to check cursorsp before cursorsplits.
    if matches_abbrev(name, "cursorsp", "cursorsplit")
        && !matches_abbrev(name, "cursorsplits", "cursorsplitsel")
    {
        return Ok(Some(ExCommand::CursorSplitBlock));
    }

    // :cursorsplitsel {pattern} — cursorsplits[el]
    if matches_abbrev(name, "cursorsplits", "cursorsplitsel") {
        let pattern = parse_pattern_arg(tail)?;
        return Ok(Some(ExCommand::SplitMatches { range, pattern }));
    }

    // :cursorselect {pattern} — cursorsel[ect]
    if matches_abbrev(name, "cursorsel", "cursorselect") {
        let pattern = parse_pattern_arg(tail)?;
        return Ok(Some(ExCommand::SelectMatches { range, pattern }));
    }

    // :cursortrim — cursort[rim]
    if matches_abbrev(name, "cursort", "cursortrim") {
        return Ok(Some(ExCommand::TrimSelections));
    }

    // :cursoralign — cursora[lign]
    if matches_abbrev(name, "cursora", "cursoralign") {
        return Ok(Some(ExCommand::AlignSelections));
    }

    Ok(None)
}

/// Parse a delimited pattern argument from the tail of an ex command.
///
/// Expects `tail` to contain a pattern like `/foo/` or `|bar|`. The first
/// non-whitespace character is the delimiter.
///
/// Returns the pattern string between the delimiters.
///
/// # Errors
///
/// Returns `VimError::InvalidSearchPattern` if the tail is empty or contains
/// only whitespace.
fn parse_pattern_arg(tail: &str) -> Result<String, VimError> {
    let trimmed = tail.trim_start();
    if trimmed.is_empty() {
        return Err(VimError::InvalidSearchPattern);
    }

    let mut chars = trimmed.chars();
    let delim = chars.next().unwrap(); // trimmed is non-empty
    let remainder = &trimmed[delim.len_utf8()..];

    let (pattern, _) = take_delimited(remainder, delim)?;
    Ok(pattern.to_owned())
}

/// Parse `:z` command: `:[line]z[+-=.^#] [count]`
///
/// `style_char` is provided when `split_head` attached the modifier to the command
/// name (e.g., `"z."` splits to name=`"z."`, so the caller extracts `Some(b'.')`).
fn parse_z_command(
    style_char: Option<u8>,
    tail: &str,
    range: ExRange,
) -> Result<ExCommand, VimError> {
    use crate::grammar::types::ZWindowStyle;

    let (style, rest) = if let Some(ch) = style_char {
        let s = match ch {
            b'+' => ZWindowStyle::Below,
            b'-' => ZWindowStyle::Above,
            b'.' => ZWindowStyle::Centered,
            b'=' => ZWindowStyle::Highlighted,
            b'^' => ZWindowStyle::PrevWindow,
            b'#' => ZWindowStyle::Numbered,
            _ => ZWindowStyle::Below,
        };
        (s, tail)
    } else {
        let trimmed = tail.trim_start();
        match trimmed.as_bytes().first() {
            Some(b'+') => (ZWindowStyle::Below, &trimmed[1..]),
            Some(b'-') => (ZWindowStyle::Above, &trimmed[1..]),
            Some(b'.') => (ZWindowStyle::Centered, &trimmed[1..]),
            Some(b'=') => (ZWindowStyle::Highlighted, &trimmed[1..]),
            Some(b'^') => (ZWindowStyle::PrevWindow, &trimmed[1..]),
            Some(b'#') => (ZWindowStyle::Numbered, &trimmed[1..]),
            _ => (ZWindowStyle::Below, trimmed),
        }
    };

    let count = rest.trim().parse::<u32>().ok();

    Ok(ExCommand::ZWindow {
        range,
        style,
        count,
    })
}

/// Parse `:abbreviate` / `:iabbrev` / `:cabbrev` / `:noreabbrev` etc.,
/// named `name`: `[trigger] [replacement ...]` after the arguments that
/// `do_map()` reads. vim-core has no buffer or expression abbreviations,
/// so `<buffer>` and `<expr>` give E319.
fn parse_abbreviate_command(
    name: &str,
    args: &str,
    mode: AbbrevMode,
    noremap: bool,
) -> Result<ExCommand, VimError> {
    let (map_args, rest) = parse_map_args(args);
    if map_args.buffer || map_args.flags.expr {
        return Err(abbreviation_not_available(name, args));
    }
    let (trigger, replacement) = split_map_keys(rest);
    Ok(ExCommand::Abbreviate {
        trigger: (!trigger.is_empty()).then(|| VimString::from(trigger)),
        replacement: (!replacement.is_empty()).then(|| VimString::from(replacement)),
        mode,
        noremap: noremap || map_args.script,
        unique: map_args.flags.unique,
    })
}

/// Parse `:unabbreviate` / `:iunabbrev` / `:cunabbrev`, named `name`.
/// The trigger is the whole argument; `do_map()` ignores blanks at its end
/// because an abbreviation cannot end in one.
fn parse_unabbreviate_command(
    name: &str,
    args: &str,
    mode: AbbrevMode,
) -> Result<ExCommand, VimError> {
    let (map_args, rest) = parse_map_args(args);
    if map_args.buffer {
        return Err(abbreviation_not_available(name, args));
    }
    let trigger = rest.trim_end_matches(BLANKS);
    if trigger.is_empty() {
        return Err(VimError::ArgumentRequired);
    }
    Ok(ExCommand::Unabbreviate {
        trigger: VimString::from(trigger),
        mode,
    })
}

/// Parse `:abclear` / `:iabclear` / `:cabclear`, which take `<buffer>`
/// and no other argument, as Vim's `map_clear()`.
fn parse_abclear_command(args: &str, mode: AbbrevMode) -> Result<ExCommand, VimError> {
    let buffer = match args {
        "" => false,
        "<buffer>" => true,
        _ => return Err(VimError::InvalidMapArgument),
    };
    Ok(ExCommand::AbClear { mode, buffer })
}

fn abbreviation_not_available(name: &str, args: &str) -> VimError {
    let args = args.trim_matches(BLANKS);
    VimError::NotAvailable(VimString::from(format!("{name} {args}")))
}

/// Split an Ex command line into its commands, as Vim does.
///
/// Where a command ends follows Vim's command table (`ex_cmds.h`): most
/// commands end at a `|` or at a `"` comment, an expression command such as
/// `:echo` or `:let` after its expression (`:echo "a|b"` is one command),
/// `:s` and `:g` after their pattern, and commands such as `:normal`,
/// `:windo`, `:!` and unknown ones take the rest of the line, `|` included.
///
/// Each command comes back with its text as Vim leaves it: a comment is
/// gone, a backslash before `|` or `"` is dropped (`\\|` leaves `\|`), a
/// Ctrl-V is dropped except for mappings and file names, and trailing blanks
/// go unless the command keeps them, as a mapping does. An empty command,
/// as after `set ic |`, is left out.
///
/// [`parse_ex_command`] and [`parse_ex_command_with_modifiers`] take one of
/// these commands; they do not split or strip comments themselves.
#[must_use]
pub fn split_ex_pipeline(input: &str) -> Vec<Cow<'_, str>> {
    super::ex_split::split(input)
}

#[cfg(test)]
#[path = "ex_parser_tests.rs"]
mod tests;
