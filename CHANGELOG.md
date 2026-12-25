# Changelog

## v0.12.0-rc.2

A release candidate. This section lists what has landed since v0.12.0-rc.1.

### New

- `VimEngine::set_selection_before_edit(selection)`, for a host that reports
  an edit made in Visual or Select. Call it right before the edit is reported,
  with the selection on the text before it. The next host edit uses it once.
  Without it the undo of the edit brings back the area from before this
  Visual, as it did. With several cursors the engine knows the selections, and
  uses the primary one when the host gives none.
- `VimState::mark_in(name, text)`: a mark as a command reads it.
  `VimState::marks()` has the columns `gv` needs: after an operator on a
  linewise area `'<` is no longer at column 0 there.

### Breaking Changes

- `VimEngine::execute_ex()` and `submit_command_line_text()` run the line as
  it stands. Called in Visual they used to put `'<,'>` in front of it: a host
  that wants the area now writes it.
- `ExCommand::Read::after_line` is a `LineSpec`, the last line of the range.
  `HostRequest::ReadFile` still has a line number.
- `ReachedCommand` no longer lists each line again with `'<,'>` in front of it.
  A line opened with `:` is still given with and without the range.

### Behaviour Changes

- A count before `:` puts a range in the line, as in Vim: `3:` opens
  `:.,.+2`, and `3:d` deletes three lines. The count did nothing before.
- A command of vim-core's that takes no range gives `E481: No range allowed`
  with one, as in Vim: `:3set ic`, or `:noh` typed over an area. The range was
  ignored. A mapping used from Visual or with a count starts with `:<C-u>` to
  avoid it. A command only the host knows, `ExCommand::Custom`, goes to the host
  as before.
- A number after a mark or another address is added to it: `:'a2d` is
  `:'a+2d`. It gave an error or was taken for a part of the command.

### Bug Fixes

- After `$` in Visual, leaving it no longer puts the cursor past the last
  character: `v$<Esc>x` deletes the last character and `v$<Esc>i` inserts
  before it. This is so for `<Esc>`, `<C-c>`, `<C-[>`, the same `v`, `V` or
  `<C-v>` again, `<C-\><C-n>` and the window commands, in every Visual mode
  and in Select. `<Esc>` also makes `j` and `k` keep the column of the cursor
  instead of the line end. `'virtualedit'` `onemore` and `all` still let the
  cursor stay there.
- `:` in Visual ends it, as in Vim: the command runs with the cursor at the
  start of the area, in the first column after `V`, and the cursor stays there
  when the command does not move it. `:<Esc>` leaves you in Normal mode there.
  It used to go back to Visual.
- `:<C-u>` in Visual takes the range off. The line runs as it stands on
  `<CR>`, on the line where the area starts when it has no range. The range was
  put back in front of it: `:<C-u>d` deleted the whole area, and
  `:<C-u>1d` gave E14 and `:<C-u>%s/a/b/` changed nothing. This is so for
  mappings with `:<C-u>` too. The `:` register keeps the line as typed.
- Text typed before `'<,'>` stays there: `:<Home>silent <End>d` in Visual
  runs. So does a modifier after the range, as in `:'<,'>silent d`.
- `@:` in Visual runs the last command line on the area and ends Visual.
- The `'inccommand'` preview of `:s` shows the lines the command will change
  when the range has marks, such as `'<,'>`, or a search. It showed only the
  line of the cursor.
- `:'<,'>r file` and `:$r file` read below the last line of the range.
- `<Tab>` completes a command name after a range.
- `<C-b>` and `<C-e>` go to the start and the end of the command line.
- With several cursors, the end of Visual moves every cursor on its own line.
  Each steps back from its line break, or not at all, and keeps no selection
  for the next Visual. `:` puts each at the start of its own area. The effects
  set the primary cursor only, so read the others from
  `VimState::multi_cursor()`.
- `:` in Visual works on the area it was typed on when the host reports no
  selection later. It used to run on the line of the cursor, and Visual ended
  without `'<`, `'>` and `gv`.
- `gv` works after a command line from Visual and after `<C-\><C-n>`. The
  first did not save the area, and the second left the selection behind and
  set no `'<` and `'>`.
- After `V`, `` `< `` is the first column of the area and `` `> `` its line
  end, however Visual ended. After `<Esc>` they were the columns the cursor
  had. `VimSession::get_mark()` and `VimApi::marks()` answer the same, and
  `gv` keeps the real columns.
- An operator to a mark on a line break stops at the last character before
  it: ``d`>`` after `v$<Esc>`.
- The undo of a host edit made in Visual or Select brings back the area as it
  was before the edit, for `gv`, `'<` and `'>`, as the undo of an operator
  does. With one cursor the host has to give the selection, see above.
- `gv` works after the undo or the redo of a change made before the first
  Visual area of the buffer. The undo wiped the area. It now stays, on its
  line, as in Vim's `u_undoredo()`. This is so for a host that moves the tree
  too, and for changes of several nodes.

- With several cursors, yanks and puts work at each cursor as they do with one.
  `yyp`, `ddp`, `yygp`, `yy]p` and `Vyp` put the text into the middle of
  another line when the lines had different lengths, and with a cursor on the
  last line a host could get an edit past the end of the text. Each cursor
  now puts its own part of the register: the lines it yanked or deleted
  itself, or all of the text when it came from elsewhere.
- Deletions that meet no longer lose text. `dd` with cursors on the last two
  lines deleted one of them. `ddp` with cursors on lines next to each other put
  back only the first. Both cursors are on one line then and are one cursor,
  which puts all the lines.
- `y`, `d`, `c` and `p` in Visual take the area of each cursor. `vld` and
  `viwd` deleted one character at the first cursor, since a host that reports
  no selection reset its area at each key. Text objects such as `iw` are
  looked up at each cursor. `Vy` with a host that reports no selection yanked
  nothing, so `p` gave E353.
- `"Ayy` with several cursors adds each line to the part of its own cursor. Only
  the first cursor's part grew.
- With several cursors, the keys of a mapping, a macro or `:normal` run at every
  cursor when the host writes its own only after the call. `:nnoremap Q lx`
  deleted the wrong character at the primary one.
- A mapping that goes from several cursors back to one, as with `<Esc>`, goes on
  at the primary one.
- With several cursors, a mapping goes on where the answer to a host request, as
  for `:.!sort`, put the primary cursor.
- Backward Visual areas that meet, as after `vgg`, stay one backward area. The
  cursor went to its end.

- A command that changes the mappings leaves the keys behind it alone, as
  Vim's `do_map()` does. In `:nnoremap Q :nmap q j<CR>x` the `x` was lost. This
  is so for `:map`, `:unmap`, `:mapclear`, their `<Cmd>` forms, a file sourced
  in the middle of a mapping, `VimEngine::map()`, `unmap()` and
  `reset_config_state()`. A mapping prefix typed halfway goes on waiting and is
  looked up in the new mappings. A buffer switch still drops the prefix, and
  now keeps the keys behind it.
- A mapping that defines a mapping and runs itself ends with `E223: recursive
  mapping`. It ran for seconds, since each definition began the count again. A
  loop that goes through the timeout of a prefix gives the error too:
  `VimEngine::resolve_timeout()` can return it as an effect.
- A `:map` mapping no longer loses a key after 100 uses. The recursion count
  was never set back between typed keys, so every 101st use did nothing, and
  `:%normal` with such a mapping left out every 101st line.

- `:normal` commands that run each other end with `E192: Recursive use of
  :normal too deep` and stop every `:normal` that runs, as `CTRL-C` does in
  Vim. A mapping whose `:normal` ran two more could go on without an end. One
  line of the outermost `:normal` may run others 1000 times, and four times for
  each line of the text besides. A `:%normal` in Vim's usual sense is not
  counted, however long the text. A `:normal` inside another that runs into the
  limit of 100000 keys ends them all too.
- Requests a host need not answer, such as `SyncCommandLine` and
  `OpenCommandWindow`, no longer stay pending when a key of a `:normal` made
  them. The host never got them, so each stayed in memory.

- `g-` and `g+` in Visual, and `<Cmd>undo<CR>` from a mapping, keep the area
  inside the text. The start stays on its line and column, or goes to the last
  ones there are, and the cursor can be on the end of a line, as in Vim.
  `Aabc<Esc>vg-l` put the cursor on the next line, and panicked on the last
  one with a host that keeps its selection as offsets. The engine no longer
  goes by such an old selection. A host should still pull in what it draws,
  see `Effect::Undo`.

- `200@q` runs all 200 times when the register uses a `:map` mapping. It
  stopped after 100 mapped keys with E223, since a key from a macro did not
  begin the recursion count again as a typed key does. A macro and a mapping
  that run each other still end with an error.

- After an undo or a redo the cursors are the ones of that change, as many as it
  had. Cursors placed since stayed in the engine at offsets of the other text:
  the next key could edit the wrong place, or panic inside a character.
- A redo with several cursors puts each on its own change. All but the first
  were off by what the cursors before them had added or deleted.
- An undo with several cursors leaves each where it leaves a lone one: after
  `dd` all go back to their column. The first went to column 0.
- `~` on an empty line is no undo step: `xj~u` brings back the `x`.
- `D`, `dw` and `dd` at cursors next to each other leave every cursor on its
  text. One could end inside a character or past the end. `.` after `cw` at
  several cursors no longer panics on some text with multi-byte characters.

### Known Limits

- When an undo or a redo deletes the lines of the last Visual area, `gv`
  starts in the first column of the line below them. Vim keeps the column.

## v0.12.0-rc.1

A release candidate. This section lists what has landed since v0.11.0.

### Breaking Changes

- A change can take several undo nodes: `:m` makes two, and `:undojoin` adds
  nodes to the change before it. `Effect::Undo` and `Effect::Redo` count
  changes and list every node in `steps`, so `steps` can be longer than
  `count`: apply all of them. A host that moves the tree with
  `UndoTree::undo()` or `redo()` goes on while `UndoStep::goes_on()`.
- `UndoTree::goto_sequence()` returns the numbers of changes to undo and
  redo. For a node inside a change it goes to the end of that change.
- `UndoTree::undo()` no longer chooses the branch `<C-r>` takes. A host that
  goes to another branch with `goto_sequence()` calls it once, before the
  steps.
- `<C-o><Esc>` in Insert ends with `SetMode` Insert and `BeginUndoGroup`, as
  a finished `<C-o>` command does. It used to end with `SetMode` Normal.

### New

- `VimEngine::apply_external_edit_for(edit, node)`, for a host whose own undo
  took back part of the change of `node`. It records what is left as an edit
  of its own, and the undo of that edit leaves the cursors where the undo of
  the whole change does.
- `UndoStep::goes_on()`, `NodeInfo::goes_on()` and `NodeInfo::joined()`, for
  changes of several nodes.

### Behaviour Changes

- `:undo N`, `g-`, `g+`, `:earlier` and `:later` go over the whole undo tree,
  as Vim's `undo_time()` does. Before, `g-` and `:earlier` only went up from
  the current change, and `:undo N` for a change on another branch ended on
  the branch it left. `u` and `<C-r>` then stay on the branch used last.
- `:earlier Nf` and `:later Nf` count writes over the whole tree.
  `:earlier 1f` with no write goes to the original text.
- `:redo` is always `<C-r>`.
- The messages of these commands name the change: `2 changes; after #1`.
- `:m` is one undo step. The cursor goes back where Vim puts it.
- `:m` and `:t` keep the cursor's column.
- `:undojoin` joins the changes that follow on the same command line, in a
  mapping or in a macro with the last one, until a key is typed. It gives
  E790 only with a change left to redo. Before, it joined nothing.
- `<C-o><Esc>`, and a `<C-o>` command that fails or is cut short, go back to
  Insert or Replace. `<C-c>` leaves it, also after a count, a register or an
  operator.
- After an undo or a redo, `'[` and `']` are at the start of the first and the
  last line changed. A redo deletes the local marks on lines it deletes, and
  a mark set since then moves with its line.

### Bug Fixes

- The undo of an Ex command puts the cursor back where the host had it, also
  after a mouse click.
- A host edit has the time given to `set_undo_timestamp()`. It had the count
  of keys typed so far, so `:earlier 10s` compared seconds with keys. Without
  a clock it has no time, as a typed change.
- The undo of a host edit or a batch brings back what `gv` selects. After an
  edit that ends the group of an Insert, the undo of the text typed next
  brings back the local marks and what `gv` selects too.
- `undo_auto_group_ms` waits for its window. The first
  `tick_undo_auto_group()` closed the group, since seconds were compared with
  milliseconds. The window starts at the first tick after the last edit.

### Known Limits

- Without a clock from the host (`set_undo_timestamp`) no change has a time,
  and `:earlier 10s` stays where it is.
- A mapping with two changes makes two undo steps. Vim makes one.
- `g-` and `:undo N` record no jump.
- The messages count changes, where Vim's `u` counts lines.
- A redone delete keeps global marks on the lines it deletes.
- `:m` drops the local marks on the lines it moves.

### Tests

- Round trips of undo and redo check the text, the cursors, the marks and the
  last Visual area, for typed keys and for a host that moves the tree with
  `apply_effect`. A random test undoes and redoes mixes of `:m`, `:t`, `:g`
  and `:undojoin`.

## v0.11.0

### Breaking Changes

- A host that types Insert keys itself (`HostCapability::NativeInsert`)
  reports each one with `reconcile_typed_edit(edit, key)`.
  `ExternalEditKind::Insert` and `ExternalEditKind::Replace` are removed:
  `ExternalEditKind::Typed` covers both and is the default kind. With serde
  the old names no longer deserialize.
- Such a host also reports each caret key without Shift that it handled in
  Insert, once, with `apply_host_cursor(position,
  HostCursorCause::Key(key))`, also when the caret did not move. A macro
  being recorded loses the key otherwise. Report a character typed with AltGr
  without modifiers.
- Such a host no longer appends the keys it typed to a recording with
  `append_to_recording`. The engine records what `reconcile_typed_edit`
  reports, so a host that still appends records each key twice.
- Undo groups can nest, and every `BeginUndoGroup` has its `EndUndoGroup`.
  Only the outermost End names a node. A host keeps one undo step for the
  outermost group: it takes its text before at the outermost Begin, commits
  at the outermost End and ignores the inner ones. `<C-o>` in Insert ends the
  group and the restarted Insert begins one. An undo or redo in a replay
  stands between an `EndUndoGroup`, which can have no node, and a
  `BeginUndoGroup`.
- The last step of `Effect::Undo` or `Effect::Redo` has the cursor. No
  `SetCursor` follows it for `g-`, `g+`, `:undo N`, `:earlier` and `:later`,
  nor when the undo came from Insert `<C-o>`. A host that moves that cursor
  back onto the last character for Normal mode does not do so when the same
  effects have a `SetMode` to Insert or Replace.
- A host that defers a file request answers it with `complete_request` or
  `cancel_request`: until then the engine holds every key (see Behaviour
  Changes). A host that drops such a request calls `discard_held_keys()`.
- `VimSession::cancel_request` (and so `HostSession::cancel_request`) returns
  `Option<ProcessResult>` instead of `bool`: `None` where it returned
  `false`, else the requests that the fallback and the keys it released made.
  Handle those requests as after `complete_request`.
- `HostRequest::WriteQuit` gains `write: bool`, whether to write before
  quitting, and `ExCommand::WriteQuit` gains `changed_only: bool`, set for
  `:x`, `:xit`, `:exit` and `ZZ`. Match both with `..` and read `write`
  instead of always writing. The host marks each write it makes with
  `UndoTree::mark_save`.
- `Effect::NormCommand` and `HostRequest::ExecuteNorm` gain
  `at_cursor: bool`, set when the `:normal` had no range: its keys run once
  from the cursor. `ExCommand::Norm.range` is an `Option<ExRange>`, and
  `commands::ex::effects::norm_command` takes `at_cursor` as its third
  argument.
- `VimEngine::resolve_timeout()` returns the `Response`, which can hold an
  `EvaluateMapping` request to answer. It returned nothing.
  `VimSession::process_timeout()` answers it.
- A host that calls `VimEngine::process` directly: a printable key in Select
  mode changes the selection and goes back into the typeahead. It is typed
  when the host drains it with `drain_next_key`, as for mappings and macros.
  One `process` call used to do both. `VimSession` drains, so a host that
  uses it sees no change.
- `ProcessResult` is `#[non_exhaustive]` and gains `replayed` and `typed`.
  Build it with `ProcessResult::new(consumed)` and `with_host_requests`,
  `with_deferred_actions`, `with_replayed` and `with_typed`.
- `Providers` is `#[non_exhaustive]` and gains `home`. Build it with
  `Providers::new()` and the `with_*` methods.
- `MacroOutput` is `#[non_exhaustive]`, so a `match` or a `let` on it needs a
  fallback, and `MacroOutput::TextBlock` is removed: a text block in a
  register replays through the engine as an edit.
- `VimEngine::source_config_text`, deprecated since v0.10.0, is removed. Use
  `source_script`.
- `ExternalEditKind::recorded_for_repeat()` and
  `commands::insert::compute_repeat_text` (also at
  `commands::insert::exit::compute_repeat_text`) are removed. `.` and counts
  replay the keys of the Insert, so there is no repeat text to compute.
- `:sethandler x:` covers Visual mode only, where it also covered Select.
  `s:` is new for Select mode and `v:` covers both.
- `HandlerMap::get` folds Shift for a Ctrl key that is not an ASCII letter: a
  handler set for `<C-@>` also covers Ctrl+Shift+@, unless the shifted key
  has a handler of its own. `<C-S-p>` stays its own key.
- `Parser::restore_previous_command()` restores the command saved at `<C-o>`
  only when no command was set since `save_previous_command()`. It always
  restored it.
- `Motion::is_infallible()` is false for `_`.
- `Mark` is 24 bytes, it was 16, and `==` compares `past_end` too: a mark
  with a column past its line differs from `Mark::new()` at the same offset.
- `simple_offset_to_pos()` returns `None` for an offset inside a character.
- No key makes an `Operator::Composed` any more. The type stays.
- `InputState::AwaitingTextObject` gains `force_type`, the `v`, `V` or
  `CTRL-V` typed before the object, and `Command::OperatorTextObject` carries
  it in the `force_type` that was always `None`. `compute_word_object()`
  returns an empty range for `iw` on an empty line, where it returned `None`,
  and `None` for `aw` with no word after the white space.
- `OptionId` gains `SmartTab`, so an exhaustive match on it needs an arm.
- Insert internals. `CursorInsertStart`, `InsertState::set_cursor_starts` and
  `InsertState::set_primary_head` are removed and `InsertState::cursor_start`
  is crate-private. `InsertContext` gains `smarttab` (with `with_smarttab`)
  and `InsertExitParams` gains `did_ai`. `ReplaceRestoreAction` is no longer
  `Copy` and its `JoinLine` variant gains `blanks`.
  `replace_backspace_join_line` takes the blanks to put back as a third
  argument. `commands::insert::entry::execute` and `dispatch_insert_entry`
  take `expandtab` after `tabstop`.
- Operator internals. `cursor_after_delete()` takes the `LineEnds` of the
  range as a fifth argument. New fields break a struct literal:
  `fold_provider` in `OperatorLineInput` and `OperatorMarkInput`,
  `last_visual_past_end` in `VisualContext`, and `line_ends` in
  `SelectionOperatorContext`. `adjust_change_word_range()` and
  `adjust_yank_word_range()` are gone from `commands::operators::range`.
- `cancel_command_line()`, `search_not_found()` and `missing_pattern()` in
  `commands::ex::effects` take the mode to return to.
- Some behaviour a host may rely on changed too: keys with an extra modifier
  go to the host, `:sethandler` applies to typed keys only, and
  `would_handle_key()` counts more keys. See Behaviour Changes.

### New

- Key claims, for a host with its own typing and shortcuts that routes each
  key once. `VimEngine::claim_key()` and `claim_key_at()`, and
  `VimSession::claim_key()`, answer `KeyClaim::Engine`, `Host` or `Prefix`
  for a key in the current state, from the tables dispatch reads (the core
  keymap, the Insert grammar, the command-line keys, mappings and
  `:sethandler`). When the host types in Insert mode (`native_insert`), the
  engine claims only Vim's own Insert keys: Esc, Insert and the Ctrl
  commands, `<C-@>` among them. Tab, Backspace, Enter, the arrows and the
  other typing keys stay with the host, except while Vim multi-cursor,
  Visual-block insert or a bracketed paste types through the engine. With the
  document (`claim_key_at()`), a key that completes an abbreviation or at
  which 'textwidth' formatting would break the line goes to the engine.
  Replace and Virtual Replace claim every key they act on. Ctrl+Space is
  `<C-@>` only when the host sends it as `<C-@>`: `Char(' ')` with Ctrl is a
  key of its own, which the host keeps.
- `key_hold()` and `holds_keys()`, on `VimEngine` and `VimSession`, say
  whether and why the engine takes every key now: `KeyHold::ParserArgument`,
  `OneShot` (`<C-o>`), `CommandLineRegister`, `PendingMapping`, `Typeahead`,
  `StickyPrefix` or `FileRequest`.
- `VimEngine::handler_for_key(key)`: the `:sethandler` handler `process`
  applies to a key now, or `None`, for a host that routes keys before it
  calls `process`.
- `would_format()`, on `VimEngine` and `VimSession`, says whether typing a
  key at the cursor would make 'textwidth' formatting break the line,
  honouring 'formatoptions', the comment leader and Replace.
- Host-typed edits. `ExternalEditKind::Typed` and `reconcile_typed_edit` (on
  `VimEngine` and `VimSession`, and on `HostSession` as
  `reconcile_typed_edit_host`): the host reports an edit it typed with the
  key that caused it. Marks, the change list, curswant, the undo group, `.`
  and a macro being recorded follow it as for engine typing. An edit that is
  not what typing the key makes, such as a completion accepted on `<Tab>`,
  `<CR>` or a commit character, is recorded as that edit.
- `VimEngine::reconcile_selected_edit(edit, key)` does the same for a key
  typed over a selection, and `VimEngine::reconcile_edit_over_selection(edit,
  key, selection)` for one whose edit reaches beyond the selection, such as
  Tab and Shift+Tab indenting the selected lines. When the engine types such
  a key in a replay, `<Tab>` and `<S-Tab>` shift the selected lines as `>`
  and `<` do, and any other key whose edit reached beyond its selection stops
  the replay with a message.
- `apply_host_cursor` (on `VimEngine` and `VimSession`, and on `HostSession`
  as `apply_host_cursor_host`) with `HostCursorCause` (`Key`, `Mouse`,
  `Other`): follow a caret the host moved. It acts as the engine's own move
  in every mode. Normal keeps the cursor on a character and cancels a pending
  operator, Visual and Select extend from the anchor, and in Insert and
  Replace it acts as an arrow key.
- Mapping prefixes the host types at once. With `inoremap jk <Esc>`, `j` is
  `KeyClaim::Prefix` for a host that types Insert keys, and the host types
  it. When `k` follows, the `j` is taken back inside the Insert's undo step
  and the mapping runs, leaving no trace in `.`, `u`, registers or marks.
  `note_host_prefix`, `resolve_host_prefix`, `commit_host_prefix` and
  `has_host_prefix`, on `VimEngine`, drive it. A host undo that removes a
  waiting prefix drops it with nothing recorded.
  `set_engine_held_prefixes(true)` keeps the engine holding the prefix
  instead, and `engine_held_prefixes()` reads it.
- Host typing for replays. With `HostCapability::HostTyping` (it implies
  `NativeInsert` and is not in `HostCapabilitySet::FULL`), a key the host
  types live is asked for again in `.`, in each round of a count, in a macro
  and in a mapping, so the host's own rules apply, such as closing a bracket.
  The response ends with a `HostTypeRequest`
  (`Response::host_type_request()`): `Key`, which can hold any key the host
  reported, or `Selected`, a key to type over a selection. Apply the
  response's effects before answering. `VimSession` does so and hands the
  request to the new `VimHost::type_key`; a host that drives the engine
  directly answers with `VimEngine::complete_host_typing`.
  `HostTypeOutcome::Typed(edit)` reconciles the edit. `Unsupported` (the
  default of `type_key`) lets the engine type the key, or stops a macro or
  `.` at a key the engine has no rule for. `Rejected` stops the replay with
  "Replay stopped: the host did not type {key}". Replace mode, several
  cursors, Visual-block insert, paste and Enter stay typed by the engine.
  `VimEngine::host_typing()` and `set_host_typing()` read and set it.
- Host rules for keys the engine still types in a replay:
  `IndentProvider::split_line` (the text Enter inserts) and
  `indent_for_line_above` (the indent of the line `O` opens), both `None` by
  default, and `HomeProvider` for a smart Home, set with
  `Providers::with_home`. `RuleText` carries the text a rule reads.
- `InsertStroke` and `InsertRecord`: what each Insert key did, the record `.`
  replays, with `SelectionExtent` for the size of a selection a key was typed
  over. `VimState::last_insert_strokes()` and `dot_insert_strokes()` read it.
- `ProcessResult::replayed`: the call ran keys from a register, a mapping or
  `.`. `ProcessResult::typed`: the user typed the last key the call ran, or
  left it to the host. `typed` is unset for a mapping's right-hand side, `.`
  and a macro, and set for a key that completed an abbreviation, where
  `replayed` does not tell them apart. A completion popup follows `typed`.
- `VimSession::process_timeout()` ends the wait for a longer mapping and
  returns a `ProcessResult`. It replaces `resolve_timeout()` followed by a
  `drain_and_process_one()` loop.
- `discard_held_keys()`, on `VimEngine` and `VimSession`, drops held keys and
  the rest of a mapping or macro waiting in typeahead, for a host that
  detaches or recovers from a panic. `HostRequestKind::is_file_request()`
  names the requests that hold keys while deferred.
- `HostOwnedOptions` and `set_host_owned_options()` (on `VimEngine` and
  `VimSession`; `VimEngine::host_owned_options()` reads them back): a host
  declares the options it owns, by full or short name, and the 'whichwrap'
  flags it owns.
- `HostCapability::KeepHiddenTarget`. A host that declares it (with
  `Folding`) keeps a cursor that a search, a mark, `%`, `G` or a word motion
  left inside a closed fold until the key and its mapping end, and then gets
  `Effect::UnfoldLine` for that line. So `/foo<CR>x` acts at the match and
  `n` reaches every match in one fold. A change reported in Insert mode on a
  hidden line opens its fold too. It is not in `HostCapabilitySet::FULL`, so
  no host changes until it asks.
- `FoldProvider::screen_rows()` says how many screen rows a visible line
  takes, such as 3 for a line the host wraps twice. The default is 1, so
  existing providers behave as before. `ViewportInfo` gains `last_line` and a
  `with_last_line()` builder for a host that knows its last fully visible
  line; without it the engine counts `height` rows from `first_line` as
  before.
- `UndoTree::is_changed()`: whether the text differs from the last save
  point, Vim's `curbufIsChanged()`.
- `UndoCursorStrategy::At(Offset)` and `Effects::begin_undo_at()`: the cursor
  an undo goes back to.
- `Mark::past_end()` and `Mark::with_past_end()`: how far a mark's column is
  past the end of its line. The value is not serialized.
- `LineEnds`, `OperatorContext::line_ends` and
  `OperatorContext::with_line_ends()` say whether a linewise range starts
  with the line break before its lines, and whether it holds the last line.
  `RangeResult::whole_lines` says that a range is the lines of a linewise
  motion, not one that an exclusive motion came to.
  `OperatorContext::starts_in_fold` and `with_starts_in_fold()` say that the
  first line is in a closed fold.
- `whole_text_copies()`, on `VimEngine` and `VimSession`: how many copies of
  the whole text the engine has made.
- Also added: `HandlerMap::explicit()`, which tells an explicit `Vim` handler
  from an unset key (`HandlerMap::set` keeps such an entry),
  `VimOptions::smarttab()` and `set_smarttab()`, `foldopen()` and
  `set_foldopen()`, `whichwrap_has()` and `backspace_nostop()`,
  `ReplacedChar::BlankAfterLineBreak`, and `InsertState::did_ai()`,
  `set_did_ai()`, `ctrl_o_eol_line()` and `set_ctrl_o_eol_line()`.

### Behaviour Changes

Insert and Replace:

- `.`, a count at Esc, `<C-a>`, `<C-@>` and `<C-r>.` type the keys of the
  Insert session again, as Vim replays its redo buffer (`getchar.c`
  `start_redo()`, `edit.c` `ins_esc()`). The repeat was rebuilt from the net
  text, so Backspace, `<C-w>` and autoindented line breaks now repeat as
  typed, and `.` repeats an auto-paired closer, a completion or a snippet the
  host typed. A count types each round where the caret is, inside a pair the
  host closed: `2A(x<Esc>` gives `a(x(x))`.
- An Insert arrow key ends the `.` record (`edit.c` `start_arrow()`), and the
  next change starts a new one that `.` repeats as `1i` (`stop_arrow()`). Esc
  right after an arrow skips the count.
- `<C-x>`, `<C-g>` and `<C-\>` end their wait on a key they do not know, as
  Vim does. After `<C-x>` and `<C-g>` nothing was typed until `<Esc>`, and
  `<C-\>` dropped the key.
  - After `<C-x>` the key is handled as any Insert key (`insexpand.c`
    `set_ctrl_x_mode()`): `i<C-x>hello` types `hello`. `<C-x><C-x>` starts
    the mode again, `<C-x><C-z>` stops it and `<C-x><C-r>` inserts a
    register. `<C-x><C-q>` asks for the completion of `<C-x><C-v>`, and
    `<C-x><Tab>` and `<C-x><S-Tab>` for that of `<C-x><C-i>`.
  - After `<C-g>` an unknown key is used up and the next one is typed
    (`edit.c` `ins_ctrl_g()`). `<C-g><C-j>` and `<C-g><C-k>` move as `<C-g>j`
    and `<C-g>k`.
  - After `<C-\>` any other key is handled as usual, without mapping
    (`edit.c` `edit()`), and `<C-\><C-o>` runs as `<C-o>`.
  - `<C-k>` and `<C-v>` end on a key without a character, such as an arrow,
    and use it up. After a single `<C-r>`, a key that names no register ends
    the wait (`ins_reg()`).
  - A macro no longer stops at a key that ends a wait. `.` and a count type
    what was inserted, without the `<C-x>` or `<C-\>`, and `.` does not ask
    the host again for a completion.
  - With `HostTyping`, the key that ends a `<C-x>` or `<C-\>` wait comes back
    as a `HostTypeRequest`.
- `<C-\><C-n>` leaves Insert, Replace and Virtual Replace as `<Esc>` does
  (`edit.c` `edit()`): the insert is an undo step of its own, the cursor steps
  left, `.` repeats it, and a block insert is copied to its other lines. A
  count types the text once, and an abbreviation is not expanded. It only
  changed the mode, so `u` undid nothing. `<C-\><C-g>` does the same, where it
  did nothing. After Insert `<C-o>`, `<C-\><C-n>` stays in Normal mode.
- Insert `<C-o>`, as `normal.c` `normal_cmd()` and `edit.c` `edit()`:
  - An Ex command line returns to Insert as soon as it ran, also for a write
    the host answers later and for a mapping ending in `<CR>`. A cancelled
    command line or search (`<Esc>`, `<C-c>`, `<BS>` on an empty line)
    returns to Insert too.
  - `:normal` from `<C-o>` runs its keys in Normal mode and restarts the
    Insert once they ran (`ex_docmd.c` `save_current_state()`).
  - `<C-o>v` stays in Visual until an operator or Esc ends it
    (`normal_end()`).
  - Text typed after `<C-o>x` is one undo step, the command another and the
    text before it a third (`getchar.c` `may_sync_undo()`).
  - After `<C-o>u` Insert restarts where the undo left the cursor (`undo.c`
    `u_undoredo()`), where it restarted at the place from before the undo.
    The same holds for `<C-r>`, `U`, a count, `:undo`, `:redo`, a macro and
    Replace.
  - A change made from `<C-o>` stays the change `.` repeats:
    `ifoo<C-o>x<Esc>j0.` deletes a character. `<Esc>` or `<C-c>` ending a
    `<C-o>` command keeps the Insert as that change: `ifoo<C-o><Esc>j0.`
    types `foo`.
  - Past the end of a line, not in its first column, `<C-o>` puts the cursor
    on the last character with curswant past it (`ins_esc()`), so
    `ifoo<C-o>x` deletes the last `o`. When the Insert restarts, the cursor
    goes back past the end only on the last character of the line `<C-o>`
    left from past its end, or when curswant is beyond it (`<C-o>$`).
  - `<C-o>` sets the `'^` mark (`ins_esc()`), so `gi` goes back there after
    `<C-\><C-n>` ends the `<C-o>`.
- Insert, Replace and command-line keys match with exact modifiers. A key
  with an extra modifier no longer runs the command of the key without it:
  Ctrl+Shift+V, AltGr+Q (Ctrl+Alt+@ on some layouts), Shift+Delete and
  Ctrl+Alt+Left on the command line now belong to the host. The Ctrl commands
  need exactly Ctrl (Ctrl and Shift on a symbol such as `@` or `^`); only
  Shift+Enter, Shift+Backspace and Shift+Tab keep a meaning with Shift.
- 'smarttab' is supported and on by default, as in Neovim: `:set nosmarttab`
  makes a Backspace in the indent delete one character.
- Esc takes an autoindent away when nothing but Backspaces followed it, after
  any line break; a second Enter clears a line holding only its indent. An
  indent from an `IndentProvider` counts as an autoindent.
- Enter, `o` and `O` copy the indent with tabs unless 'expandtab'
  (`open_line()`); `o` and `O` always used spaces. Without 'autoindent' Enter
  keeps the blanks after the cursor, and inside the indent it gives the new
  line only the blanks before the cursor.
- `cc`, `S` and `cip` delete the indent without 'autoindent'; with it the
  indent stays and Esc with nothing typed removes it.
- Insert Ctrl-U deletes in Vim's stages (`ins_bs()`): the typed text, then
  with 'autoindent' to the first non-blank, then the indent, following
  'backspace'; `nostop` counts as `start`.
- `<C-t>` and `<C-d>` stay in the Insert's undo step, as Vim's `ins_shift()`,
  and move the start of the insert with the text.
- Insert and Replace `<Left>` and `<Right>` wrap with the `[` and `]` flags
  of 'whichwrap' (`ins_left()`, `ins_right()`), not `h` and `l`, and `<Left>`
  wraps to past the end of the line above.
- Insert `<Up>` and `<Down>` keep the wanted column past the end of a shorter
  line, and `<PageUp>` and `<PageDown>` keep the column (`ins_up()`,
  `ins_down()`, `ins_pageup()`, `ins_pagedown()` with 'nostartofline').
- Esc expands an abbreviation before leaving Insert, so `:iab foo bar` then
  `ifoo<Esc>` leaves `bar`, and `.` repeats it.
- Ctrl-C leaves Insert without expanding an abbreviation, without the count,
  without copying a block insert to the other lines and without `InsertLeave`
  (`:help i_CTRL-C`).
- In Replace mode Backspace puts back the blanks a line break took and
  deletes the spaces an 'expandtab' Tab added. `.` of `R` overwrites one
  character per typed character and, with several cursors, returns to Normal
  mode.
- Each cursor keeps its own Insert state (the insert start, the autoindent
  flag and the Replace stack). With a cursor on "abc" and one on "xyz",
  `Rq<BS>` leaves both lines as they were, where it left "qyz". Esc moves the
  primary cursor back with the others.
- A block insert after a line break follows `ops.c`: `op_insert()` copies
  nothing once the cursor left the block's first line, and `op_change()`
  copies what that line grew by, from the block column. Neither moves the
  cursor. `<C-v>jc<CR><Esc>` on `ab` and `cd` gives `""`, `b`, `d` (it gave
  four lines).
- An edit by another plugin inside an Insert moves the Insert's caret to the
  host's caret, so `.` types what was typed on both sides of it.

Undo:

- `u` after a linewise delete puts the cursor where the operator started
  (`undo.c` `u_undoredo()`), and `<C-r>` where the delete left it.
- `:normal` is one undo step, over a range too, and so are the `:normal`
  commands of one `:g`. `u`, `<C-r>`, `g-`, `g+`, `:earlier`, `:later` and
  `:undo N` in a macro or a `:normal` undo the replay's own changes first
  (`undo.c` `u_undo()`).
- Typed `g-` and `g+` move the undo tree and name their steps. They,
  `:undo N`, `:earlier` and `:later` leave the cursor at the change, as `u`
  and `<C-r>` do: `x:undo 0<CR>` put it at the start of the file.
- `ys`, `ds`, `cs` and `S` in Visual are undo steps. With several cursors, a
  command that fails at the first one and edits at another is an undo step.

Motions and operators:

- A final line break ends the last line, as in Vim editing the file. The
  empty line a host shows after it is not a line for a linewise operator,
  unless the operator starts there. `dd`, `dG`, `dap`, `:d` and the like on
  the last lines keep the final line break, and the cursor goes up: `ddp`
  gives the text back. `2dd` on the last text line fails (`edit.c`
  `cursor_down()`).
- `w` with an operator follows `fwd_word()` with `eol` (`textobject.c`).
  `d2w` and `y2w` cross a line end; only the last step stops there. `dw` on
  the last word of a line takes its trailing blanks and keeps the indentation
  above an empty line, and `c2w` goes over an empty line. `>w`, `<w`, `=w`
  and `!w` on a line's last word keep to that line, and `cw` from a blank
  stops at the line's end.
- `w` stops on every empty line of a run.
- `iw`, `aw`, `iW` and `aW` are a port of `current_word()` (`textobject.c`).
  They took a line break for white space, so `daw` on the last word of a line,
  `diw` on trailing blanks and `ciw` on a line of blanks joined two lines.
  - `daw` and `caw` on the last word of a line take the blanks after it on
    that line, or else the blanks before it, but never the indent. `diw`,
    `ciw` and `viw` on trailing blanks take these blanks only. `daw` there
    still takes the first word of the next line, as Vim does.
  - `diw` on a line of blanks leaves an empty line, and `ciw` types there.
    `ciw` on an empty line enters Insert. It did nothing, and the text typed
    after it ran as commands.
  - With no word left (`daw` on the blanks at the end of the text, `d9aw`)
    nothing changes, and the cursor stays where the search for the word ended.
  - A count goes over a line end without counting it (`d3iw`). A delete that
    leaves only blanks of its lines takes whole lines (`ops.c` `op_delete()`),
    and so does an object that starts at the first word of a line and ends
    before an empty line (`do_pending_operator()`). `yaw` and `caw` from an
    empty line are characterwise; they took whole lines.
  - `v` and `V` between an operator and a word object have their effect: `dViw`
    takes the line.
  - In Visual, `iw` and `aw` extend a selection by the same rules, forward and
    back, use the words of 'iskeyword', and make linewise Visual characterwise.
  - `gq` and `gw` format the lines of a word object from white space as well,
    and `.` of a Visual `gq` that reaches an empty line formats that line too.
- `dis` and `das` on a sentence that ends its line but does not start it leave
  the line break (`do_pending_operator()`). They joined the next line.
- `V` between an operator and a motion inside a line takes whole lines
  (`dVw`).
- An operator key after another operator cancels it (`normal.c`
  `nv_operator()`): `y>w` and `gq<` do nothing. They ran both.
- `{` and `}` fail when the count runs past the buffer edge, so an operator
  with them does nothing. `g_` and `_` with a count fail on the last line.
- `0`, `^`, `_`, `g_` and the like reset the column `j` and `k` keep to also
  when the cursor is there already, and so do word motions, searches and
  marks that fail.
- `J` on an empty line before another keeps the cursor on its line.
- A mark keeps its line and column when its line gets shorter (`mark.c`
  `mark_adjust()`), and a jump to it goes to the line's last character.
- A failed search does not end Visual.
- Visual mode takes `<C-w>` as Normal mode does, where `v<C-w>s` substituted
  the selection. Splitting, closing, rotating and going to another window end
  Visual first and set `'<` and `'>` (Vim's `do_window()`, `win_goto()`);
  resizing keeps Visual.
- Select mode, as `normal.c` `normal_cmd()`: a typed key fakes a `c` on the
  selection and goes back at the front of the typeahead, remappable, so
  Insert mode types it once (`ve<C-g>x` on `foo bar` gave `xx bar`). Insert
  mappings apply to it and a macro records it once. The operator Select mode
  runs (`c` for a typed key, `x` for `<BS>`) is recorded for `.`. `<CR>`,
  `<S-CR>`, `<C-j>` and `<C-m>` replace the selection with a line break,
  where they stayed in Select mode.
- In Normal mode Ctrl-C cancels a pending command or `@` quietly instead of
  giving `E354: Invalid register name: '^C'`.

Closed folds:

- A closed fold counts as one row in the viewport motions. `H`, `M`, `L` and
  Ctrl-D, Ctrl-U, Ctrl-F, Ctrl-B, Ctrl-E and Ctrl-Y walk the lines the window
  shows: on a 20-row window over a 30-line fold `M` and `L` land on 39 and
  49, as Vim's, not 9 and 19 inside the fold. `H`, `M` and `L` keep
  'scrolloff' by moving the cursor inside the margin (Vim's
  `cursor_correct()`), not by scrolling. `+`, `-`, `_`, `gj` and `gk` land on
  a closed fold's header, as `j` and `k` do.
- `w`, `W`, `e` and `E` that leave the line shown for a closed fold skip its
  hidden lines. The shown line is text, where Vim takes the whole fold: an
  operator with one of them that starts there, with any count, ends on that
  line. `db` and `dge` from below take the words only. `J` and `gJ` fail on
  the shown line.
- An operator with a linewise motion takes a closed fold whole at either end
  (`ops.c` `do_pending_operator()`). `dd`, `yy`, `cc`, `>>` and Visual lines
  take the lines they name.
- `o` on a closed fold opens below the fold's last line, and `O` on a hidden
  line opens above the line that shows the fold (Vim's `n_opencmd()`).

Mappings and `:sethandler`:

- A key is looked up in the mapping table of the state Vim reads it in (Vim's
  `get_real_state()`), for mappings, the timeout, `:sethandler`, the key
  claims and `would_handle_key()`:
  - After an operator a key uses the Operator-pending mappings, with a count
    between: with `onoremap <C-j> l`, `d<C-j>` deletes one character.
  - A key a command reads as its argument is not mapped: the key after `g`,
    `z`, `[`, `]`, `"`, `m`, `'`, `` ` ``, `q`, `@` and `<C-w>`, the object
    after an operator's `i` or `a`, the register after Insert or command-line
    `<C-r>` (also `<C-r><C-r>` and `<C-r><C-o>`), and the keys of Insert
    `<C-v>`, `<C-k>`, `<C-g>` and `<C-x>`.
  - `:xmap` runs in Visual mode, `:smap` in Select mode and `:vmap` in both;
    they never ran.
  - A `0` inside a count is never mapped, in Visual as in Normal.
  - `<C-r>=` uses the command-line mappings for its expression.
  - After a mapping timeout only the first waiting key runs unmapped and the
    rest are looked up again, as after a key that breaks a partial match
    (`handle_mapping()`).
  - The key hints after a prefix list the mappings of the table the prefix
    was looked up in.
- An `<expr>` mapping that 'timeoutlen' resolves runs.
- `:sethandler` applies to typed keys only. A key it hands to the host now
  runs in Vim when a mapping, macro or `:normal` replays it, so
  `nnoremap Q <C-a>` and `@a` holding `<C-a>` work where they stopped.
  `:sethandler i:vim` without a key is an invalid argument instead of setting
  nothing.
- `would_handle_key()` answers from the key claims: it is true for any claim
  but `Host`, so it now also counts a key that starts a mapping, any key
  while the engine holds keys, and a key `:sethandler` gives to Vim.

Macros:

- A macro records a mapping's whole left-hand side (`qqAjkq` stored `Ak`). A
  stopping `q` that broke a pending mapping prefix stays out of the register.
- A macro keeps the arrows, `<Home>`, `<End>`, the page keys, `<C-Left>` and
  `<C-Right>` a host moved its caret with in Insert. A Shift move or a chord
  that moved the caret is kept as how far it went.
- A macro records a key a host typed over a selection as the key, with the
  selection's extent (`getchar.c` `gotchars()`: a register holds the keys
  typed). A replay makes the selection again on its own lines and types the
  key. `.` selects forward from the cursor, a macro in the direction of the
  live selection.
- An edit recorded for a typed key deletes after the caret in a replay only
  up to the end of the line, unless the live edit joined lines. A host's
  Enter whose edit is a line break and indents is recorded as `<CR>`, so a
  replay indents for the line it reaches (`change.c` `open_line()`).
- A text block in a register replays as an edit through the engine, in Normal
  mode too, as one undo step that `.` repeats. A malformed edit entry replays
  each byte as a key, as Vim's `put_in_typebuf()`.
- Registers can hold new entries, for an edit and for a key typed over a
  selection. They start with two Ctrl-V bytes, as the text block entry does,
  and an older version reads them as plain keys. A typed U+0016 with no
  modifier right after another is recorded as `<C-v>`, so typed characters
  cannot form an entry.
- Shadow replay (off by default) asks the host's providers nothing about text
  it changed, stops at the first key the host would type and hands it to the
  host with the last selection.

Commands and options:

- Keys wait behind a deferred file request, as Vim runs a write, close or
  buffer switch before the next key. When a host defers a request for which
  `HostRequestKind::is_file_request()` is true (a write, read, quit or close,
  a buffer or tab change, or a jump to a global mark), keys typed meanwhile
  wait in order and the rest of a mapping or macro runs before them, once
  `complete_request` or `cancel_request` answers it. A failed file request
  drops the rest of its mapping or macro and keeps the typed keys (Vim's
  `emsg_core()` with `FLUSH_MINIMAL`). `reset()` and `emergency_reset()` drop
  the held keys. `process_key_with_callbacks` answers the requests released
  keys make until none is left, so a mapping of many writes runs them all.
- `:x`, `:xit`, `:exit` and `ZZ` ask the host to write only when the buffer
  changed since its last save point, and `:wq` always writes, as Vim's
  `ex_exit()`. The engine marks no save itself: the host marks each write it
  makes with `UndoTree::mark_save`, through `VimEngine::undo_tree_mut()`.
  `:exi[t]` is parsed.
- `:normal` ends an Insert, a command line or a command its keys leave
  unfinished (`getchar.c` `vgetorpeek()`), and drops an operator without a
  motion. Without a range it starts at the cursor.
- `:set`, `:setlocal`, `:setglobal` and `:let &` skip an argument that would
  change an option the host declared as its own (see New), apply the rest of
  the line and show one warning per command naming what was skipped. The
  warning is not an error, so a mapping or config goes on past it. A query
  still shows the value.
- `:silent` hides warnings and what a typed `:set` shows, as Vim's
  `give_warning_with_source()`.
- `:set startofline` gives E519; it was ignored without a word.
- 'foldopen' is stored and shown by `:set` instead of warning as unknown;
  nothing reads it.
- The engine compares the texts after an edit of its own, so a host undo
  right after it is seen.
- The engine no longer copies the whole text for each Insert key, nor for the
  cursor-column correction, the drift check and `HostSession` undo.

### Bug Fixes

- Fixed `d99w` past the end of multibyte text and `J` after a Visual mark
  past its line panicking.
- Fixed `u`, `J`, `gp`, `<Esc>`, `gu_` and the shift operators leaving the
  cursor inside a character.
- Fixed `3cc` and `3yy` from an empty line to the last line losing a line.
- Fixed panics and debug assertions in Insert mode. The selection of `<C-o>v`
  could run past the end of the text. A `<C-u>` after a delete before the
  insert start (`<C-u>`, `<C-w>`, `<BS>` with nothing typed) could land
  inside a multibyte character; the delete now moves the start back, as Vim's
  `ins_bs()` does. A mapping that leaves Insert while it waited for the
  argument of `<C-r>`, `<C-k>`, `<C-v>`, `<C-g>` or `<C-x>` now ends that
  wait.
- `RUSTDOCFLAGS="-D warnings" cargo doc` passes: two redundant link targets
  in the `effects::middleware` docs are gone.

### Known Limits

- `j`, `G`, `}`, `w` and other motions still go on to the empty line after a
  final line break, where Vim's stop on the last text line. `dj` on the last
  text line deletes it, and three recordings of `d}` are known failures. `J`
  on the last text line, `:$d` and `:m$` take the empty line for one too.
- `j` and `k` with an operator count the hidden lines of a closed fold.
- An operator with `w` or `e` and a count that goes over a fold from another
  line can end a word before or after where Vim does.
- `d<Space>` does nothing.
- `V`, `v` and `CTRL-V` between an operator and `f`, `t`, a mark, a search or
  a text object other than a word have no effect, nor has `CTRL-V` before a
  word object. With several cursors the register after `yviw` or `dViw` holds
  the text of the object without the `v` or `V`.
- `diw` and `ciw` on an empty last line leave the line above alone, where Vim
  joins the two. `yiw` and `ciw` on an empty line leave the registers alone,
  where Vim puts an empty text there. `daw` in a text that is one line break
  deletes it.
- The word objects do not step over a closed fold, as Vim's do.
- `is` and `as` do not stop at an empty line: in text without full stops `dis`
  deletes all of it, where Vim deletes the paragraph's sentence. `das` on the
  last sentence of a line leaves the blank before it, and `dis` on a sentence
  after an indent leaves the indent, where Vim takes both.
- 'selection' set to `exclusive` works in part, as before. `e`, `$` and the
  text objects leave the cursor on the last character, where Vim puts it one
  past. An operator leaves out the character before the cursor as well, so
  `viwd` on `abc def` leaves `bc def`.
- `<Esc>` typed as the `<C-o>` command itself leaves Insert. Vim 9.1's
  `nv_esc()` (`normal.c`) restarts the Insert after it; only `<C-c>` leaves.
- When `<C-o>` left from past the end of the line and the undo or redo lands
  on the last character of that line, Vim moves past it (`edit.c` `edit()`,
  `ins_at_eol`) and vim-core does not: `$xA<C-o>u7` on `var a = 1` gives
  `var a = 71`, in Vim `var a = 17`. The column after `U` is the host's.
- A mapping that contains Insert `<C-o>x` splits undo at once, where Vim
  waits for the next typed key.
- The 0x1C that Vim types after `<C-\>` and an unknown key is left out, and
  so is the key name (`<Left>`) that Vim types after `<C-k>` or `<C-v>` and a
  key without a character.
- `:%norm v` starts Visual again on each line, where Vim toggles it.
- `<C-Left>` and `<C-Right>` in a macro replay by Vim's rule for words, which
  can differ from the host's.

### Tests

- 27 tests that were pinned as known failures now pass: the three auto-pair
  dot-repeat cases, 21 multi-cursor change cases, `norm_change_word`,
  `rs_dev_undo_deleted_line` and `undo_line_delete`. Three recordings of `d}`
  near the end of a file are new known failures. 54 known failures remain,
  all as recorded, and 6,486 fidelity cases pass.
- New suites cover every key claim table and `KeyHold` variant, the modifier
  rules, the viewport motions over folds, held keys behind a deferred write,
  mapping lookups by state, undo groups with a model host that follows the
  documented rule, how a `:normal` ends, the wanted column of every motion
  that can stay in place or fail, random keys over multibyte text, and
  linewise commands against a model of lines.
- Property tests compare host typing with engine typing, and a count, a macro
  and its `.` with typing the keys live, for a host that closes pairs. A
  counting allocator checks the copies of the whole text.

## v0.10.1

### Behaviour Changes

- `{` and `}` stop only where Vim's do: at an empty line, a line that
  starts with a form feed, and a line that starts with an nroff macro of
  Vim's default 'paragraphs' and 'sections', such as `.PP` or `.SH`. A
  line that holds only blanks (spaces and Tabs) is part of the paragraph
  and no longer stops them, nor does a line that holds only a carriage
  return. So `}`, `d}`, `y}`, `c}` and `gq}` go on past such a line to the
  next empty one, as in Vim. In an editor that keeps the indent on empty
  lines, `{` and `}` therefore stop less often.
- A closed fold still ends a paragraph, a rule of vim-core's own: `{` and
  `}` stop on the fold's first line once they have passed text. From
  inside a closed fold they first pass the fold, as in Vim, where `}` went
  to the fold's next line, and `{` right below a fold now stops on it,
  where it did not move. Repeating `{` or `}` passes one fold at a time.

### Bug Fixes

- Fixed `d}`, `y}`, `c}` and `gq}` that run into the last line of a text
  with no newline at its end leaving out the last character. Vim makes `}`
  inclusive there, so on "aa bb", "cc" `d}` now deletes both lines where
  it left "c", `y}` yanks "aa bb" and "cc" characterwise, and `gq}` with
  'textwidth' 5 on "aa bb cc", "d" joins "d" to "cc".
- Fixed `d)`, `y)` and `c)` that run off the end of the text leaving out
  its last character: on "abc def" `d)` left "f". As in Vim, `)` is
  inclusive there.
- Fixed a delete with a characterwise motion from a line that holds only
  blanks to a later line, such as `d/)`, deleting whole lines: on "  ",
  "b) c" from the first line `d/)` deleted both lines where Vim leaves
  ") c". Vim makes such a delete linewise only when nothing but blanks
  follows its end, and vim-core now checks the text after the end, not
  after the start.

### Known Limits

- Short of the last line, `{` and `}` are still linewise for an operator:
  from the middle of a line above an empty line, `d}` deletes the empty
  line too and `y}` yanks the rest of the line linewise, where Vim treats
  `}` as an exclusive characterwise motion and keeps the empty line.

### Tests

- 9 cases recorded from Neovim cover `{` and `}` past lines of blanks and
  at a form feed and a macro line, and `d}` and `y}` to and on the last
  line and over lines of blanks. The format fixture gains 3 `gq}` cases
  and the gate fixture one `}` case in CRLF text, recorded from Vim 9.1.
  Unit tests with a fold provider cover `{` and `}` at and inside a closed
  fold.

## v0.10.0

### Breaking Changes

- Owned text in the API is now vim-core's own `VimString` instead of
  compact_str's `CompactString`, and compact_str (now 0.10) is a private
  dependency that vim-core no longer exposes. Every field, variant,
  parameter and return that held a `CompactString` holds a `VimString`,
  among them `Effect`, `HostRequest`, `HostResult`, `HostEvent`,
  `ExCommand`, `VimError`, `IndentResult` and `VimValue::String`, and each
  `impl Into<CompactString>` parameter is `impl Into<VimString>`. Code that
  reads the text as a `&str` (`&*x`, `x.as_str()`, `x == "foo"`, `format!`)
  or builds it with `.into()` from a std string compiles unchanged. A host
  that keeps its own `CompactString` converts through `&str`:
  `VimString::from(cs.as_str())`. `CompactString::const_new` becomes
  `VimString::from_static`, `format_compact!` becomes `format_vim!`, and a
  `StateBackend` implementation changes the five methods that named
  `CompactString`.
- `vim_core::regex::VimRegexErrorKind`: the `detail` of `InvalidQuantifier`,
  `InvalidCollectionRange`, `InvalidCollectionCharCode`, `InvalidCharCode`,
  `PatternTooComplex` and `InternalError`, and `UnknownPosixClass::name`,
  are `Box<str>`. Read them as `&str` as before; build them with `.into()`.
- `ExCommand::LetMapleader { leader }` is now
  `ExCommand::LetLeader { local, value }`, which also covers
  `:let maplocalleader` and holds the expression as written. Match
  `LetLeader` and read the leader back with `VimEngine::leader_keys()` or
  `local_leader_keys()`.
- `ExCommand::Global` holds the rest of the line as `commands: VimString`
  instead of one parsed `command: Box<ExCommand>`. To see the commands,
  split `commands` with `grammar::split_ex_pipeline` and parse each piece.
- `ExCommand::Map`, `Unmap`, `MapClear` and `AbClear` gain a `buffer` field
  and `ExCommand::Abbreviate` a `unique` field. Match them with `..`.
- `grammar::split_ex_pipeline` returns `Vec<Cow<'_, str>>` (was
  `Vec<&str>`), since a piece can lose the backslashes, Ctrl-Vs and comment
  Vim removes. Read each piece with `&*piece` or `.as_ref()`. It now splits
  as Vim's command table says, and `parse_ex_command` and
  `parse_ex_command_with_modifiers` take one piece of it: they no longer
  strip a trailing `"` comment, so split a line before parsing it.
- `VimError::GlobalRecursionLimitExceeded` (E5101) is removed. Nested `:g`
  gives `VimError::CommandTooRecursive` (E169), as every other nested
  command does.
- `SourceContext` is `#[non_exhaustive]`. Build it with
  `SourceContext::new(file, line)` and match it with `..`.
- `AbbrevEntry` gains a public `trust` field. A struct literal adds
  `trust: TrustTag::default()`.
- `ModifierFlags` is `u32` (was `u16`), so `bits()`, `from_bits()`,
  `from_bits_retain()` and `from_bits_truncate()` take and give `u32`.
  Serialized values keep their numbers.
- `OperatorContext`, `RangeResult` and `ViewportInfo` are
  `#[non_exhaustive]`. Build a `ViewportInfo` with
  `ViewportInfo::new(first_line, height, width)` and an `OperatorContext`
  with `OperatorContext::new`. `Command::OperatorTextObject` gains a
  `force_type` field, `None` for now.
- `MapModePrefix` gains `InsertCommand`, for `:map!` and its family, so
  `MapModePrefix::ALL` has 9 entries.
- `vim_core::commands::ex::global` is removed: the engine runs `:g` itself.
- Some behaviour a host may rely on changed too: 'langremap' is on by
  default, a Ctrl-V in a mapping quotes the next key, and in a config a Vim
  command vim-core lacks gives E319 instead of going to the host. See
  Behaviour Changes.

### Deprecated

- `VimEngine::source_config_text` is deprecated and goes in v0.11.0. Use
  `VimEngine::source_script(ConfigText::new("", text), &mut TrustAll::new()).response`,
  or pass a `ConfigHost` of your own to judge each command. `source_script`
  does not add the closing `Config file sourced` message.

### New

- Config loading. `VimEngine::source_script` and
  `HostSession::source_script` run a vimrc the way Vim sources a file, given
  its name, text and a `TrustTag` of the host's as a `ConfigText`. The lines
  are read as Vim reads them: a byte order mark, Vim's CR LF rule, `\`
  continuation lines and `"\ ` comments, and the lines of a heredoc,
  `:function`, `:append` or `{` block are taken as text and never run.
  `:if`, `:elseif`, `:else`, `:endif` and `:finish` work, with Vim's error
  flow: an error ends its line and, inside a block, skips to the end of the
  outermost block, and `:silent!` hides it and skips nothing. Conditions and
  `:let` evaluate Vim script expressions (`!`, `&&`, `||`, comparisons,
  strings with escapes such as `"\<Space>"`, `has()`, `exists()`, `&option`,
  `v:version`). `:let` and `:unlet` set and remove `g:`, `b:` and plain
  variables and set options, with `=`, `+=`, `-=`, `.=` and `..=`. A nested
  `:source` runs in place, up to 200 files deep. Every error names its place
  in Vim's form, `a.vim[12]..b.vim` with its line, in `ShowError.source`,
  and goes to the message history under Vim's
  `Error detected while processing` header. The returned `ConfigOutcome`
  counts the errors and the commands judged, refused and claimed.
- The policy hook. `ConfigHost::judge` sees every command a config would
  run, once, after the engine's own checks and before it changes anything:
  commands after a `|`, on continuation lines, inside blocks and in files
  the config sources. It answers `Verdict::Allow` (the default),
  `Verdict::Refuse(reason)`, an error at the command's line that ends its
  line as any error does, or `Verdict::Claim`, which skips the command for a
  host that runs it itself. The `ConfigCommand` it gets names the file, tag,
  depth, line, text and modifiers, a typed `ConfigAction` (the options set
  and whether Vim keeps each out of reach of untrusted text, a mapping, an
  abbreviation, the leader, a `:source`, a host command and more) and
  `Reach` flags such as options, mappings, the shell, files and the host. A
  command that runs others, such as `:g` or `:windo`, reaches what each of
  them does; `ExCommand::reach()` gives the same for any parsed command.
  `ConfigHost::source` decides what a `:source` in the config does
  (`SourceReply::Text`, `Done`, `Refuse` or the default `Defer`, a
  `ReadConfigFile` request) and `ConfigHost::has_feature` answers `has()`
  for the host's own features. `TrustAll` allows everything. Mappings and
  abbreviations keep the tag of the config that defined them, read with
  `MappingEntry::trust()` and `AbbrevEntry::trust`.
- `VimEngine::mapping_reach(modes, rhs, kind, flags)`, and
  `MapDefinition::reach` for each mapping a config defines, say what the
  keys of a mapping can run when pressed: each command line or `<Cmd>`
  command with its `Reach`, whether the keys leave a line open for the user
  to finish, the `<Action>(..)` and `<Plug>(..)` names they hold, and, as
  `Opaque`, what cannot be followed, such as `<expr>`, a recursive mapping,
  `@`, the `!` operator or `:normal`. Each mode is followed as the engine
  reads it, with the leader and 'langmap' in force, and commands inside
  `:g`, `:windo` and the like as deep as the engine runs them. The analysis
  is bounded in keys, branches and work.
- The run-time judge. `VimEngine::set_command_line_judge` (also on
  `VimSession`, so on `HostSession`) installs a `CommandLineJudge`, asked
  about each command of a command line that keys from a mapping with a
  non-default `TrustTag` opened, edited or ran, before any of the line runs,
  then about each command of a `:g` or `:v` list, the command of `:windo`,
  `:bufdo`, `:tabdo`, `:sx` and `:sy`, and the lines of `:@r`. A refusal is
  an error and nothing of the line from that command on runs. A line only
  typed, or made by mappings with the default tag, never reaches the judge,
  and with no judge installed every line runs as before. Keys from a mapping
  carry its tag, and a line keeps the tags of every key that opened, edited
  or ran it, through its history entry, `@:`, `:@:`, a recalled line, the
  command-line window, and the keys `:normal` and a register run from it. A
  mapping or abbreviation that a tagged line defines keeps the strictest of
  the line's tags, which vim-core takes to be the highest number, so a host
  numbers its tags from the most trusted up. Text a host gives for a
  `:source` as `SourceReply::Text` runs with the tag in that reply, not the
  tag of the line that ran the `:source`; text sent back for a
  `ReadConfigFile` request runs with the default tag.
- `VimEngine::reset_config_state` and `HostSession::reset_config_state`
  clear what a config defines before it is sourced again: the user's
  mappings, every abbreviation, the handler map and the leaders. Mappings a
  host registered, options, other variables, registers and marks stay.
- `VimString`, at the crate root, in `primitives` and in the prelude, with
  the `format_vim!` macro. It has the size and inline storage of the type it
  replaces, derefs to `str`, converts from and into the std string types and
  has the same serde form, so a `VimState` saved by v0.9.0 still loads.
- Also added: `ViewportInfo::new`, `SourceContext::new`,
  `VimEngine::abbreviations()`, `VimEngine::leader_keys()` and
  `local_leader_keys()`, `MappingEntry::with_trust`, `AbbrevTable::defines`,
  `ExCommand::needs_buffer`, the `ExCommand` variants `Block`, `Finish` and
  `Mark`, the `SetAssignment` variants `InvertBool`, `Reset` and `Invalid`,
  `CmdFlags::CTRLV`, `XFILE`, `EXPR_ARG` and `SBOXOK`,
  `ModifierFlags::VERBOSE`, `KEEPMARKS` and `UNSILENT`, and `VimError`
  variants for the Vim errors the new code gives, among them E30, E169,
  E319, E519, E24 and E31.

### Behaviour Changes

- A command line splits at `|` the way Vim's command table says. A command
  that Vim ends at `|` ends there, so `:filetype on | set ic`,
  `:pwd | set ic` and `:syntax on | set ic` run the `:set`, and
  `:let x = 1 | echo x` sends only `let x = 1` to the host. An expression
  ends where it ends, so `:echo "a|b"` echoes `a|b`, where it gave E471. A
  `|` inside a pattern stays in it: `:/a|b/d | set ic`, `:g/x/s/a|b/c/ | w`,
  `:vimgrep /a|b/ % | cw`, `:match Foo /a\|b/ | set ic` and `:sort /a|b/`.
  `:wincmd`, `:help`, `:delfunction` and `:function` run the command after
  their `|`, and a command after a modifier the engine does not run ends
  where that command ends. A command that takes the rest of the line keeps
  it: `:g/pat/normal x | w` gives `:normal` the keys `x | w`.
- A `"` after a command that allows a comment starts one, which needs no
  blank before it and runs to the end of the line, `|` included:
  `:set tw=20" c | set ic` sets only 'textwidth', `:s/a/b/g " note | w` is
  one command, `:run "foo bar"` sends `run` to the host, and `:sp "x"` is
  `:split` with a comment. A typed comment line such as `:" note` runs
  nothing, where it went to the host.
- In a command that ends at `|`, `\"` gives `"`, `\\|` gives `\|` and a
  Ctrl-V is dropped except in mappings and file names, so `:set ic^V|x` is
  `:set ic|x`. A blank after a backslash stays at the end of an argument
  (`:e foo\ `), `:sp \|x` splits to the file `|x`, and `:set ic |` and
  `:w |` no longer read `|` as an argument.
- An error ends a typed command line, an `@:` and a line of `:@r`:
  `:set nosuch | set ic` leaves 'ignorecase' off. A `<Cmd>` mapping goes on
  after an error. A `|` line is one undo step.
- `:g` and `:v` with no line to run on give the message
  `Pattern not found: x`, or for `:v` `Pattern found in every line: x`,
  where they gave E486. A `:s` that finds nothing inside `:g` is no error,
  an error ends `:g` once its line is done, a `:g` inside `:g` with a range
  gives E147, and the report counts the substitutions or the lines added or
  removed.
- Text after the flags and count of `:s`, `:&` or `:~` gives
  `E488: Trailing characters`, so `:s/a/b/ g` is an error and
  `:s/o/0/x | set ic` runs nothing.
- A typed `:if`, `:elseif`, `:else`, `:endif`, `:while`, `:endwhile`,
  `:for`, `:endfor`, `:try`, `:catch`, `:finally` or `:endtry` gives E319
  and a typed `:finish` E168, where they went to the host. An empty command
  line, or one of blanks or modifiers only, does nothing, where it moved the
  cursor to the first non-blank. A no-break space before a command no longer
  starts it, and `:let x =<< END | set ic` goes to the host whole.
- `:let mapleader = {expr}` and `:let maplocalleader = {expr}`, with `g:` or
  without, take an expression: `"\<Space>"` is Space where it gave E521, a
  value of several keys is a leader of several keys, an unquoted `,` or `\`
  gives E15, and `:let maplocalleader` no longer goes to the host.
- `:set` stops at its first bad argument and gives Vim's message with the
  argument as written: `:set nosuch ts=7` gives
  `E518: Unknown option: nosuch` and leaves 'tabstop', where it gave E492
  and set 'tabstop'. Its arguments follow Vim: `:set tw` shows the value and
  `:set tw!` gives E488; `:set ic=1`, `:set notw` and `:set invtw` give E474
  and `:set tw=-1` E487; `=` reads `0x8`, `010` and `0b1000` as Vim numbers;
  blanks before an operator are allowed (`:set sw =2`), an escaped blank
  stays in the value, and a string value loses the backslash before each
  character; `:set fo&`, `:set tw<` and `:set all&` give E319; 'belloff'
  takes `all`. Each `:set`, `:setlocal` and `:setglobal` of a `|` line
  writes the layers its own name says.
- `:set` of an option Vim has and vim-core lacks, such as `:set mouse=a`,
  `:set nocompatible` or `:set t_Co=256`, does nothing, where it gave E518,
  and asking for its value gives `E519: Option not supported`.
  `:set cms=#%s` sets 'commentstring', and `:set commentstring?` shows it.
- Map, unmap and abbreviation commands read `<buffer>`, `<nowait>`,
  `<silent>`, `<special>`, `<script>`, `<expr>` and `<unique>` in any order
  and only in this exact case, so `<Silent>` is part of the keys. `<buffer>`
  maps in the current buffer, `<unique>` gives E227, E225 or E226,
  `:mapclear <buffer>` clears only the buffer's mappings, where it cleared
  them all, and `:mapclear x` gives E474. `<buffer>` and `<expr>` on an
  abbreviation command give E319, where they were part of the trigger.
- The right-hand side of a map or abbreviation command keeps its trailing
  blanks, so `:nnoremap x l ` moves two columns and `:nnoremap x y | set ic`
  maps x to `y `. `:unmap` takes its whole argument, so `:unmap x ` names
  the keys `x `.
- A Ctrl-V in the keys or right-hand side of a mapping makes the next
  character a key, as in Vim: `:nnoremap x a^V|b<Esc>` appends `|b`, and
  `^V<CR>` is the four keys `<CR>`, where a Ctrl-V was a key of its own. The
  same holds in `register_host_mappings` and in the keys a host returns for
  an `<expr>` mapping.
- `<Nop>`, in any case, as a whole right-hand side maps to nothing, and a
  mapping to nothing takes its keys and does nothing, where it pressed
  Escape and so left Insert mode, Visual mode or the command line.
- `:unmap` gives `E31: No such mapping` and `:unabbreviate`
  `E24: No such abbreviation` when they remove nothing, where they were
  silent. When no keys match, they remove the entries whose right-hand side
  is the argument, so `:unmap y` after `:map x y` removes x.
- `:map!`, `:noremap!`, `:unmap!` and `:mapclear!` work on Insert and
  Command-line mode, where they worked on Normal, Visual and
  Operator-pending mode. `:vmap`, `:xmap` and `:smap` share Visual and
  Select mode as in Vim: after `:map x dd`, `:xunmap x` leaves x mapped in
  Select mode, and `:vunmap x` removes an `:xmap x`.
- `:abclear` clears every abbreviation, where it cleared only the
  `:abbreviate` ones, and `:iabclear`, `:cabclear`, `:iunabbrev` and
  `:cunabbrev` take their own mode off each. `:iabbrev a b` and
  `:cabbrev a c` keep both, and `:abbreviate` lists them all.
  `:abclear <buffer>` clears nothing and `:abclear x` gives E474.
- `:norm$`, with no blank after the name, runs `$`, where it gave E471.
- 'langremap' is on by default, as in Vim, and is honoured: with 'langmap'
  set, every key a mapping gives is translated, its first key included,
  where the first was not. With 'langremap' off only typed keys are
  translated, not the keys of a mapping, a register or `feed_keys()`.
  `:set langnoremap` turns 'langremap' off, and `:set lnr?` shows
  'langnoremap', its inverse. A host that relied on the old default sets
  'nolangremap'.
- `@:` and `:@:` with no previous command line give
  `E30: No previous command line`, where they gave E34. A line becomes the
  last command line once it ran, and the line `@:` runs in is not stored.
- A `:source {file}` that the host answers with the file's text puts each of
  its messages and errors in the message history, the errors under Vim's
  `Error detected while processing {file}:` and `line    3:` entries, and
  gives each error a `SourceContext`. A file that sources itself stops with
  E169 after 199 files.
- `source_config_text` and `HostSession::source_config` run a config as
  `source_script` does: every command of a line runs, host requests come
  back as pending requests, and every message comes back. In a config, a Vim
  command vim-core lacks, such as `:syntax`, `:colorscheme` or `:autocmd`,
  gives `E319: Sorry, the command is not available in this version`, where
  it went to the host as a custom command; a command that is not Vim's, such
  as a host command, still goes to the host. `:verbose`, `:noautocmd`,
  `:keepmarks`, `:leftabove`, `:rightbelow` and `:unsilent` in a config run
  the command after them as without them.

### Bug Fixes

- Fixed an Insert or Replace that changed nothing, as `i<Esc>`, leaving an
  empty undo step, so the next `u` seemed to do nothing. It now leaves no
  step, as in Vim, and its `EndUndoGroup` carries no node. A `.` of it adds
  no step either, and `.` after `cw<Esc>` is one step. `o`, `O`, and `c`,
  `s` or `S` on an empty region still make a step, as in Vim.
- Fixed Insert and Replace with several cursors panicking or leaving the
  cursors in the wrong places. `a`, `A`, `I` and `gI` enter at each cursor's
  own place, `o`, `O`, `s` and `S` run at each cursor, Replace overwrites
  under each, line breaks keep the cursors in order, a counted or empty
  insert and `.` finish at each cursor, `<Esc>` steps each back on its own,
  and the primary cursor stays where the host cursor is. A counted Replace
  repeats over the characters it replaces, as in Vim.
- Fixed the commands of a `|` line running on the text as it was before the
  line: a later command used stale positions, so `:2 | d` deleted line 1,
  and some lines could crash the engine. Each command now runs on the text,
  cursor and marks the one before left.
- Fixed `:g` and `:v` running their command on the text as it was before the
  `:g`, which could corrupt the text or crash the engine. They now take the
  rest of the line, every `|` command in it, and run it on each marked line
  that is left, one line at a time, so `:g/^/m0` reverses the lines and
  `:g/x/s/a/b/|d` changes and deletes each line.
- Fixed commands nested without a bound, typed, from a register or from a
  mapping, crashing the engine on a small stack or never stopping. A command
  that `:g`, `:v`, `:sx`, `:sy`, `:windo`, `:bufdo` or `:tabdo` runs, a `:g`
  or `:@r` command list, `:normal`, `@:` and `:@:` each count a level, and
  past 30 levels the command gives `E169: Command too recursive` and does
  not run. The old limit of 10 on `:g` inside `:g`, and its E5101, are gone.
- Fixed a command line that runs `@:` running itself without end and
  crashing the engine. `@:` now runs the line before it, or gives E30.
- Fixed `:m` and `:t` that reach a last line with no newline after it
  joining two lines or losing a line break: `:2,3m0` on `a\nb\nc` gives
  `b\nc\na`. `:m` to just after its own lines, as `:2m2`, does nothing,
  where it gave E134.
- Fixed the cursor landing inside a Tab or a multi-byte character after a
  linewise delete such as `dd` with 'nostartofline'. It goes to the
  character at its screen column, or the last one of a shorter line.
- Fixed `)`, `e` and `E` that run off the end of a text ending in a newline
  leaving the cursor on that newline, from where a later motion could crash
  the engine. The cursor stops on the empty line after it, as in Vim.
- Fixed `<Esc>` typed while Insert mode waited for the argument of `<C-r>`,
  `<C-r>=`, `<C-k>` or `<C-g>` leaving the engine waiting, so the next
  Normal-mode key could crash it. The `<Esc>` is used up and Insert mode
  stays, as in Vim.
- Fixed Visual `*` and `#` with 'visualstar' not finding a selection that
  holds a backslash or a slash. The selection is now searched literally,
  line breaks included.
- Fixed `:mark {m}` and `:k{m}` setting no mark: `:mark` listed the marks
  and `:k` was unknown. They set the mark at the range's last line, with
  Vim's E471, E488 and E191.
- Fixed a command with trailing blanks, such as `t. ` or `@a `, being read
  as an unknown command and sent to the host.
- Fixed `:setglobal` in a config also writing the local value, which lost a
  local value a host had set.
- Fixed `:normal` in a `<Cmd>` mapping doing nothing.

### Known Limits

Where vim-core still differs from Vim 9.1:

- Command names are read in lowercase, so `:Set ic` is `:set` and `:N` is
  `:next`. A few short forms name other commands than in Vim: `:sm` is
  `:smap`, `:sn` `:snoremap`, `:su` `:sunmap`, `:sy on` is the engine's
  structural `:sy` rather than `:syntax on`, and `:kee` is the engine's
  multi-cursor `:keep`.
- `:s` takes `|` and `"` as its delimiter and refuses `_`, where Vim does
  the opposite. A delimiter inside `[...]` ends the pattern of `:s`, `:g`
  and similar commands. In rare cases `:syntax`, `:sort` with a bad
  argument, `:delfunction` and `:autocmd` end at a different `|` than in
  Vim, and an empty command between two bars, as in `:w||q`, is skipped
  where Vim prints the line.
- Typed `:if`, `:while`, `:for` and `:try` give E319, and a typed `:break`,
  `:continue`, `:endfunction`, `:return` or `:throw` goes to the host.
- In a `|` line or a `:g`, the commands after `:undo`, `:redo`, `:earlier`
  or `:later` do not run; a command the host runs, such as `:r` or a `:!`
  filter, runs after the rest of its line, which does not see its change;
  and `:normal` inside `:g` runs after the `:g`, on the lines it named, so
  `:g/a/normal dd` on `a`, `a`, `b` leaves `a` where Vim leaves `b`.
- Sourced files nest 200 deep and Ex commands 30 deep, each on its own, with
  E169 past either; Vim shares one budget of 200 and gives E192 for
  `:normal` past 'maxmapdepth'.
- In a config, `:while`, `:for` and `:try` give E319 and their lines never
  run, and every Vim command vim-core lacks, `:syntax`, `:colorscheme`,
  `:highlight`, `:autocmd`, `:command`, `:function`, `:call` and `:execute`
  among them, gives E319 and ends its line and, inside a block, the rest of
  the outermost block. So `if has('eval')`, `syntax on`, `set sw=2`, `endif`
  leaves 'shiftwidth' as it was. `:vim9script` gives E319 and ends the file,
  `:scriptencoding` does nothing, and a command that is not Vim's goes to
  the host where Vim gives E492.
- Expressions support what a vimrc's conditions and `:let` lines need.
  Lists, Dictionaries, lambdas, registers, `->` and the like give E319; only
  `has()` and `exists()` can be called; `has()` knows a few features;
  `$NAME` is always empty; of the `v:` variables only `v:version`,
  `v:versionlong`, `v:true` and `v:false` exist; `"\<F5>"` keeps its `<...>`
  text; groups and calls nest at most 300 deep.
- In a config, `:let` and `:unlet` handle only `g:`, `b:` and plain
  variables and options, and `:setlocal` acts like `:set`, as there is no
  buffer or window. Typed, `:unlet` and a `:let` of anything but the leaders
  still go to the host, and `:echo` shows its argument as written. A scope
  holds at most 10 000 variables.
- `:set` shows a value without Vim's indent, refuses a number out of range
  where Vim stores a fallback with the error, gives E319 for the `&`,
  `&vim`, `&vi` and `<` forms, and `:setglobal wrap!` inverts the value in
  use rather than the global one.
- An option Vim has and vim-core lacks, such as 'mouse', acts as one the
  build lacks: setting it does nothing and asking for it gives E519, where
  Vim shows its value. A terminal key code such as `t_ku` is no option and
  gives E518.
- `<buffer>` in a config gives E523, as there is no buffer. Abbreviations
  have no `<buffer>` or `<expr>` form, a `<script>` mapping does not remap
  at all, a map command without a right-hand side lists nothing, an
  abbreviation's replacement is inserted as text (`<CR>` in it is four
  characters), command-line abbreviations never expand, and a listing of
  abbreviations is laid out differently.
- In a config, `:verbose`, `:noautocmd`, `:keepmarks`, `:leftabove`,
  `:rightbelow` and `:unsilent` change nothing, and a command after
  `:filter`, `:sandbox`, `:noswapfile`, `:hide`, `:legacy` or `:vim9cmd`
  gives E319.
- A `:source` the host defers, which every typed `:source` is and which a
  `ConfigHost` gives by default, runs its file when the host answers with
  the text: the commands after the `:source` run first and its errors do not
  skip them. A bare `:source` asks the host for a file, where Vim 9.1
  sources the current buffer. A sourced file is named by its path as typed,
  not its full path.
- `source_config_text`, `HostSession::source_config` and a `:source` the
  host answers with the text end with the message `Config file sourced`,
  which Vim does not give, and a config without a name gets line labels
  before its errors.
- A register recorded with `q` holds the keys as 'langmap' translated them,
  so with 'langremap' on `@q` translates them again, and a typed key that
  waited as the start of a mapping and matched none goes through 'langmap' a
  second time.

### Tests

- Four multi-cursor Insert cases that were pinned as known failures now
  pass: `mc_A_appends_at_each_line_end`, `mc_A_different_line_lengths`,
  `mc_dot_repeats_append_semicolon_at_new_positions` and
  `mc_dot_repeats_substitute`. 78 known failures remain, all as recorded.
- New suites cover the config loader against Vim's sources, `|` lines and
  `:g` with a property test that runs a line whole and command by command,
  nesting at the 30-level limit on a 1 MiB stack, every mapping of a corpus
  of 1,608 configs pressed in each mode and checked against `mapping_reach`,
  and random tagged mappings pressed under judges that refuse or allow
  everything.

## v0.9.1

### Bug Fixes

- Fixed `>` and `<` after `f`, `t`, `F`, `T`, a mark (`'a`, `` `a ``) or a
  sneak motion ignoring 'shiftwidth', 'tabstop' and 'expandtab'. They
  counted a Tab as 8 columns and always indented with spaces, so with
  'tabstop' and 'shiftwidth' both at 4, `>f(` wrote 12 spaces where Vim
  writes two Tabs (8 spaces under 'expandtab'). Other motions, `>>`, and
  `>` on a characterwise or linewise Visual selection were right.
- Fixed `>` and `<` on a blockwise Visual selection ignoring 'expandtab' and
  mishandling Tabs. `>` always added spaces, where Vim indents with Tabs
  under 'noexpandtab', and spaces added in front of a Tab could vanish into
  it, so a line indented with a Tab often did not move. `<` took out only
  spaces and left a Tab in. Both now follow Vim: they rebuild the
  whitespace at the block's left edge, and they also shift a line that ends
  right at that edge.
- Fixed a range whose mark is a non-ASCII character, as in `:'é`, `:1,'éd`
  or a `<Cmd>'é<CR>` mapping, crashing the engine. It now gives the mark
  error.
- Fixed a search or `:s` pattern with deeply nested groups or nested `\%[`
  crashing the engine with a stack overflow (about 120 levels of `\%(` on a
  1 MiB stack). Groups now nest at most 10 deep and a deeper pattern gives
  E339. A group or another `\%[` inside `\%[` gives E369, as Vim's
  backtracking engine does.

### Tests

- 265 more cases recorded from Vim 9.1 and Neovim now guard behaviour the
  engine already matches. Every recorded case also runs with an empty fold
  provider, as a host that supports folds has when nothing is folded.
