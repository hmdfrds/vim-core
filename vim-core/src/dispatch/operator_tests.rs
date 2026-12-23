use super::*;
use crate::primitives::{MotionType, Offset, Range};

#[test]
fn test_dispatch_delete() {
    let text = "hello world";
    let range = Range::from_raw(0, 5);
    let ctx = OperatorContext::new(text, range, MotionType::CharWise, None, 1, Offset::new(0));

    let result = dispatch_operator(Operator::Delete, &ctx);
    assert!(!result.is_empty());
    assert!(
        result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::Delete { .. })),
        "delete should produce Delete effect"
    );
}

#[test]
fn test_dispatch_yank() {
    let text = "hello world";
    let range = Range::from_raw(0, 5);
    let ctx = OperatorContext::new(text, range, MotionType::CharWise, None, 1, Offset::new(0));

    let result = dispatch_operator(Operator::Yank, &ctx);
    assert!(!result.is_empty());
    assert!(
        result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::SetRegister { .. })),
        "yank should produce SetRegister effect"
    );
}

// ── dispatch_operator_textobject ────────────────────────────────────

#[test]
fn test_operator_textobject_delete_word() {
    use crate::grammar::types::{TextObject, TextObjectKind, TextObjectScope};

    let text = "hello world";
    let result = dispatch_operator_textobject(&OperatorTextObjectInput {
        operator: Operator::Delete,
        textobject: TextObject {
            scope: TextObjectScope::Inner,
            kind: TextObjectKind::Word,
            seek: None,
        },
        count: 1,
        register: None,
        text,
        options: &crate::primitives::VimOptions::default(),
        cursor: 0, // cursor on 'h'
        shiftwidth: 4,
        tabstop: 4,
        expandtab: true,
        textwidth: 80,
        providers: crate::document::Providers::new(),
        commentstring: "// %s",
        custom_operators: None,
    });
    assert!(!result.is_empty(), "diw on 'hello' should produce effects");
}

#[test]
fn test_operator_textobject_yank_paren() {
    use crate::grammar::types::{TextObject, TextObjectKind, TextObjectScope};

    let text = "foo(bar)baz";
    let result = dispatch_operator_textobject(&OperatorTextObjectInput {
        operator: Operator::Yank,
        textobject: TextObject {
            scope: TextObjectScope::Inner,
            kind: TextObjectKind::Paren,
            seek: None,
        },
        count: 1,
        register: None,
        text,
        options: &crate::primitives::VimOptions::default(),
        cursor: 4, // cursor on 'b' inside parens
        shiftwidth: 4,
        tabstop: 4,
        expandtab: true,
        textwidth: 80,
        providers: crate::document::Providers::new(),
        commentstring: "// %s",
        custom_operators: None,
    });
    assert!(!result.is_empty(), "yi( on 'bar' should produce effects");
}

#[test]
fn test_operator_textobject_no_match_empty() {
    use crate::grammar::types::{TextObject, TextObjectKind, TextObjectScope};

    let text = "hello";
    let result = dispatch_operator_textobject(&OperatorTextObjectInput {
        operator: Operator::Delete,
        textobject: TextObject {
            scope: TextObjectScope::Inner,
            kind: TextObjectKind::Paren,
            seek: None,
        },
        count: 1,
        register: None,
        text,
        options: &crate::primitives::VimOptions::default(),
        cursor: 0,
        shiftwidth: 4,
        tabstop: 4,
        expandtab: true,
        textwidth: 80,
        providers: crate::document::Providers::new(),
        commentstring: "// %s",
        custom_operators: None,
    });
    assert!(
        result.is_empty(),
        "di( with no parens should produce empty effects"
    );
}

// ── Custom operator dispatch ──────────────────────────────────────

#[test]
fn custom_operator_without_provider_falls_back_to_call_operator_func() {
    let text = "hello world";
    let range = Range::from_raw(0, 5);
    let ctx = OperatorContext::new(text, range, MotionType::CharWise, None, 1, Offset::new(0));

    let result = dispatch_operator(Operator::Custom(42), &ctx);
    assert!(!result.is_empty());
    // Should produce CallOperatorFunc effect
    assert!(
        result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::CallOperatorFunc { .. })),
        "Custom without provider should fall back to CallOperatorFunc"
    );
}

#[test]
fn custom_operator_with_provider_replace() {
    use crate::document::{CustomOperatorProvider, CustomOperatorResult};

    struct ReplaceProvider;
    impl CustomOperatorProvider for ReplaceProvider {
        fn compute_operator(
            &self,
            _id: u32,
            _text: &str,
            _range: (usize, usize),
            _count: u32,
        ) -> Option<CustomOperatorResult> {
            Some(CustomOperatorResult::Replace("REPLACED".into()))
        }
    }

    let text = "hello world";
    let range = Range::from_raw(0, 5);
    let provider = ReplaceProvider;
    let ctx = OperatorContext::new(text, range, MotionType::CharWise, None, 1, Offset::new(0))
        .with_custom_operators(&provider);

    let result = dispatch_operator(Operator::Custom(1), &ctx);
    assert!(
        result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::Replace { .. })),
        "Replace result should produce Replace effect"
    );
}

#[test]
fn custom_operator_with_provider_delete() {
    use crate::document::{CustomOperatorProvider, CustomOperatorResult};

    struct DeleteProvider;
    impl CustomOperatorProvider for DeleteProvider {
        fn compute_operator(
            &self,
            _id: u32,
            _text: &str,
            _range: (usize, usize),
            _count: u32,
        ) -> Option<CustomOperatorResult> {
            Some(CustomOperatorResult::Delete)
        }
    }

    let text = "hello world";
    let range = Range::from_raw(0, 5);
    let provider = DeleteProvider;
    let ctx = OperatorContext::new(text, range, MotionType::CharWise, None, 1, Offset::new(0))
        .with_custom_operators(&provider);

    let result = dispatch_operator(Operator::Custom(1), &ctx);
    assert!(
        result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::Delete { .. })),
        "Delete result should produce Delete effect"
    );
}

#[test]
fn custom_operator_with_provider_defer() {
    use crate::document::{CustomOperatorProvider, CustomOperatorResult};

    struct DeferProvider;
    impl CustomOperatorProvider for DeferProvider {
        fn compute_operator(
            &self,
            _id: u32,
            _text: &str,
            _range: (usize, usize),
            _count: u32,
        ) -> Option<CustomOperatorResult> {
            Some(CustomOperatorResult::Defer)
        }
    }

    let text = "hello world";
    let range = Range::from_raw(0, 5);
    let provider = DeferProvider;
    let ctx = OperatorContext::new(text, range, MotionType::CharWise, None, 1, Offset::new(0))
        .with_custom_operators(&provider);

    let result = dispatch_operator(Operator::Custom(1), &ctx);
    assert!(
        result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::CallOperatorFunc { .. })),
        "Defer result should fall back to CallOperatorFunc"
    );
}

#[test]
fn custom_operator_provider_returns_none_falls_back() {
    use crate::document::{CustomOperatorProvider, CustomOperatorResult};

    struct NoneProvider;
    impl CustomOperatorProvider for NoneProvider {
        fn compute_operator(
            &self,
            _id: u32,
            _text: &str,
            _range: (usize, usize),
            _count: u32,
        ) -> Option<CustomOperatorResult> {
            None // Don't handle this ID
        }
    }

    let text = "hello world";
    let range = Range::from_raw(0, 5);
    let provider = NoneProvider;
    let ctx = OperatorContext::new(text, range, MotionType::CharWise, None, 1, Offset::new(0))
        .with_custom_operators(&provider);

    let result = dispatch_operator(Operator::Custom(99), &ctx);
    assert!(
        result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::CallOperatorFunc { .. })),
        "Provider returning None should fall back to CallOperatorFunc"
    );
}

// ── Rot47 operator dispatch ─────────────────────────────────────

#[test]
fn dispatch_rot47_transforms_text() {
    let text = "Hello";
    let range = Range::from_raw(0, 5);
    let ctx = OperatorContext::new(text, range, MotionType::CharWise, None, 1, Offset::new(0));

    let result = dispatch_operator(Operator::Rot47, &ctx);
    assert!(!result.is_empty());
    let has_replace = result.effects.iter().any(|e| {
        if let crate::effects::Effect::Replace { text, .. } = e {
            text.as_str() == "w6==@"
        } else {
            false
        }
    });
    assert!(
        has_replace,
        "dispatch_operator(Rot47) should produce Replace with ROT47-encoded text"
    );
}

#[test]
fn dispatch_rot47_involution_via_dispatch() {
    // Applying Rot47 twice via dispatch should round-trip to original text.
    let text = "Hello, World! 123";
    let range = Range::from_raw(0, text.len());
    let ctx = OperatorContext::new(text, range, MotionType::CharWise, None, 1, Offset::new(0));

    let result = dispatch_operator(Operator::Rot47, &ctx);
    let first_pass = result.effects.iter().find_map(|e| {
        if let crate::effects::Effect::Replace { text, .. } = e {
            Some(text.as_str().to_owned())
        } else {
            None
        }
    });
    let first_pass = first_pass.expect("First Rot47 pass should produce Replace effect");

    // Apply Rot47 again on the transformed text
    let range2 = Range::from_raw(0, first_pass.len());
    let ctx2 = OperatorContext::new(
        &first_pass,
        range2,
        MotionType::CharWise,
        None,
        1,
        Offset::new(0),
    );
    let result2 = dispatch_operator(Operator::Rot47, &ctx2);
    let second_pass = result2.effects.iter().find_map(|e| {
        if let crate::effects::Effect::Replace { text, .. } = e {
            Some(text.as_str().to_owned())
        } else {
            None
        }
    });
    let second_pass = second_pass.expect("Second Rot47 pass should produce Replace effect");
    assert_eq!(
        second_pass, text,
        "Rot47 applied twice via dispatch should return original text"
    );
}

#[test]
fn dispatch_rot47_is_mutating() {
    assert!(
        Operator::Rot47.is_mutating(),
        "Rot47 must report is_mutating() = true"
    );
}

// ── Fold-aware operator range tests ───────────────────────────────

mod fold_aware_operator {
    use crate::commands::operators::OperatorMotionInput;
    use crate::dispatch::operator::dispatch_operator_with_motion;
    use crate::document::FoldProvider;
    use crate::grammar::types::{Motion, Operator};
    use crate::primitives::{Direction, LineNumber, Offset, VimOptions};

    /// Test fold: lines 2-4 are folded (0-indexed).
    struct FoldLines2To4;
    impl FoldProvider for FoldLines2To4 {
        fn next_visible_line(&self, line: LineNumber, dir: Direction) -> LineNumber {
            if (2..=4).contains(&line.get()) {
                match dir {
                    Direction::Forward => LineNumber::new(5),
                    Direction::Backward => LineNumber::new(1),
                }
            } else {
                line
            }
        }
        fn is_folded(&self, line: LineNumber) -> bool {
            (2..=4).contains(&line.get())
        }
    }

    #[test]
    fn operator_range_expands_to_include_fold() {
        // "L0\nL1\nL2\nL3\nL4\nL5\n"
        // Cursor on L1 (offset 3), delete down (dj) targets L2 which is folded.
        // Without fold awareness: range = L1..L2 (3..8)
        // With fold awareness: range should expand to include L2-L4.
        let text = "L0\nL1\nL2\nL3\nL4\nL5\n";
        let opts = VimOptions::default();
        let fold = FoldLines2To4;

        let result = dispatch_operator_with_motion(&OperatorMotionInput {
            operator: Operator::Yank,
            motion: Motion::Down,
            count: 1,
            register: None,
            text,
            cursor: Offset::new(3), // 'L' of L1
            search: None,
            last_find: None,
            shiftwidth: 4,
            textwidth: 80,
            options: &opts,
            force_type: None,
            custom_operators: None,
            viewport: None,
            sticky_column: None,
            fold_provider: Some(&fold),
        });

        // The yank should produce a SetRegister effect with text that
        // includes lines L1 through L4 (since L2-L4 are folded together).
        let has_register = result.effects.iter().any(|e| {
            if let crate::effects::Effect::SetRegister { text: yanked, .. } = e {
                // Should include L1, L2, L3, L4
                yanked.contains("L1") && yanked.contains("L4")
            } else {
                false
            }
        });
        assert!(
            has_register,
            "Yank should include fold-expanded range (L1 through L4)"
        );
    }

    /// The text a yank with `motion` takes, and whether it is linewise.
    fn yanked(motion: Motion, from: usize, count: u32) -> (String, bool) {
        run(Operator::Yank, motion, from, count)
            .effects
            .iter()
            .find_map(|e| match e {
                crate::effects::Effect::SetRegister {
                    text, motion_type, ..
                } => Some((text.to_string(), motion_type.is_line_wise())),
                _ => None,
            })
            .expect("a yank")
    }

    /// The text a delete or change leaves.
    fn left(operator: Operator, motion: Motion, from: usize, count: u32) -> String {
        apply(FOLDED, &run(operator, motion, from, count))
    }

    fn apply(text: &str, result: &crate::commands::CommandResult) -> String {
        let mut text = text.to_owned();
        for effect in &result.effects {
            match effect {
                crate::effects::Effect::Delete { range } => {
                    text.drain(range.start().get()..range.end().get());
                }
                crate::effects::Effect::Replace { range, text: with } => {
                    text.replace_range(range.start().get()..range.end().get(), with);
                }
                crate::effects::Effect::Insert { offset, text: with } => {
                    text.insert_str(offset.get(), with);
                }
                _ => {}
            }
        }
        text
    }

    /// Lines 2-4 are hidden below line 1.
    const FOLDED: &str = "aa bb\nL1 x\nL2\nL3\nL4\nL5 y\n";

    fn run(
        operator: Operator,
        motion: Motion,
        from: usize,
        count: u32,
    ) -> crate::commands::CommandResult {
        run_on(FOLDED, operator, motion, from, count, Some(&FoldLines2To4))
    }

    fn run_on(
        text: &str,
        operator: Operator,
        motion: Motion,
        from: usize,
        count: u32,
        fold_provider: Option<&dyn FoldProvider>,
    ) -> crate::commands::CommandResult {
        dispatch_operator_with_motion(&OperatorMotionInput {
            operator,
            motion,
            count,
            register: None,
            text,
            cursor: Offset::new(from),
            search: None,
            last_find: None,
            shiftwidth: 4,
            textwidth: 80,
            options: &VimOptions::default(),
            force_type: None,
            custom_operators: None,
            viewport: None,
            sticky_column: None,
            fold_provider,
        })
    }

    /// The line shown for a fold is text a host lets the user edit, so an
    /// operator that stays on it takes that text only. The last `w` stops at
    /// its end (textobject.c `fwd_word()` with `eol`).
    #[test]
    fn a_word_operator_on_the_shown_line_takes_its_text_only() {
        for motion in [Motion::WordForward, Motion::WORDForward] {
            let without = |gone: &str, with: &str| FOLDED.replacen(gone, with, 1);
            assert_eq!(left(Operator::Delete, motion, 6, 1), without("L1 ", ""));
            assert_eq!(left(Operator::Change, motion, 6, 1), without("L1", ""));
            assert_eq!(left(Operator::Change, motion, 6, 2), without("L1 x", ""));
            assert_eq!(left(Operator::Delete, motion, 9, 1), without("x", ""));
            assert_eq!(left(Operator::Change, motion, 9, 1), without("x", ""));
            assert_eq!(yanked(motion, 9, 1), ("x".to_owned(), false));
            assert_eq!(left(Operator::Uppercase, motion, 9, 1), without("x", "X"));
            // Up to and from the line above.
            assert_eq!(left(Operator::Delete, motion, 3, 1), without("bb", ""));
            assert_eq!(left(Operator::Delete, motion, 3, 2), without("bb\nL1 ", ""));
        }
        for motion in [Motion::WordEnd, Motion::WORDEnd] {
            assert_eq!(yanked(motion, 6, 1), ("L1".to_owned(), false));
            assert_eq!(yanked(motion, 6, 2), ("L1 x".to_owned(), false));
        }
    }

    /// A closed fold changes nothing while the motion stays on the line shown
    /// for it, its indent included.
    #[test]
    fn a_word_operator_on_the_shown_line_is_as_with_the_fold_open() {
        use crate::commands::helpers::line_of;
        use crate::commands::motions::{MotionContext, MotionResult};
        let options = VimOptions::default();
        let mut compared = 0;
        for header in ["\telse:", "\tpass_it", "func f():", "  a b"] {
            let text = format!("x\n{header}\n\t\tpass\n\n\t\ty\n\tnext()\n");
            for (motion, count) in [
                Motion::WordForward,
                Motion::WORDForward,
                Motion::WordEnd,
                Motion::WORDEnd,
            ]
            .into_iter()
            .flat_map(|motion| (1..=5).map(move |count| (motion, count)))
            {
                for from in 2..2 + header.len() {
                    // The last `w` stops at the line end, so only the steps
                    // before it have to stay.
                    let is_w = matches!(motion, Motion::WordForward | Motion::WORDForward);
                    let steps = if is_w { count - 1 } else { count };
                    let ctx = MotionContext::new(&text, Offset::new(from), steps, &options);
                    let stays = steps == 0
                        || matches!(
                            crate::dispatch::dispatch_motion(motion, &ctx),
                            MotionResult::Position(to) if line_of(&text, to.get()) == 1
                        );
                    if !stays {
                        continue;
                    }
                    for operator in [
                        Operator::Delete,
                        Operator::Change,
                        Operator::Yank,
                        Operator::Indent,
                    ] {
                        let run = |fold| run_on(&text, operator, motion, from, count, fold);
                        let (open, closed) = (run(None), run(Some(&FoldLines2To4)));
                        let tag = format!("{header:?} {operator:?} {count} {motion:?} at {from}");
                        assert_eq!(closed.effects, open.effects, "{tag}");
                        assert_eq!(closed.cursor, open.cursor, "{tag}");
                        compared += 1;
                    }
                }
            }
        }
        assert!(compared > 500, "{compared}");
    }

    /// One that would go on past the hidden lines ends at the end of the
    /// shown line, whatever the operator and the count.
    #[test]
    fn a_word_operator_stops_before_the_hidden_lines() {
        for motion in [
            Motion::WordForward,
            Motion::WORDForward,
            Motion::WordEnd,
            Motion::WORDEnd,
        ] {
            for count in 2..6 {
                assert_eq!(yanked(motion, 9, count), ("x".to_owned(), false));
                assert_eq!(yanked(motion, 7, 1 + count), ("1 x".to_owned(), false));
                let delete = left(Operator::Delete, motion, 9, count);
                assert_eq!(delete, FOLDED.replacen('x', "", 1), "{motion:?} {count}");
                assert_eq!(left(Operator::Change, motion, 9, count), delete);
                let upper = left(Operator::Uppercase, motion, 9, count);
                assert_eq!(upper, FOLDED.replacen('x', "X", 1), "{motion:?} {count}");
            }
            for operator in [Operator::Indent, Operator::Outdent] {
                let one = run(operator, Motion::LineEnd, 9, 1);
                let result = run(operator, motion, 9, 4);
                assert_eq!(result.effects, one.effects, "{operator:?} {motion:?}");
            }
        }
        assert_eq!(yanked(Motion::WordEnd, 9, 1), ("x".to_owned(), false));
    }

    /// An empty shown line, and a fold at the end of the text.
    #[test]
    fn a_word_operator_at_the_edges_of_a_closed_fold() {
        let text = "aa\n\nL2\nL3\nL4\nL5\n";
        let plain = run_on(text, Operator::Delete, Motion::WordForward, 3, 1, None);
        for motion in [Motion::WordForward, Motion::WordEnd] {
            for count in [1, 3] {
                let fold = Some(&FoldLines2To4 as &dyn FoldProvider);
                let folded = run_on(text, Operator::Delete, motion, 3, count, fold);
                assert_eq!(
                    apply(text, &folded),
                    apply(text, &plain),
                    "as one w on any empty line"
                );
            }
        }

        let text = "aa\nL1 x\nL2\nL3\nL4";
        let to_end = |motion, count| {
            let result = run_on(
                text,
                Operator::Delete,
                motion,
                6,
                count,
                Some(&FoldLines2To4),
            );
            apply(text, &result)
        };
        assert_eq!(to_end(Motion::WordForward, 1), "aa\nL1 \nL2\nL3\nL4");
        assert_eq!(to_end(Motion::WordForward, 2), "aa\nL1 \nL2\nL3\nL4");
        assert_eq!(to_end(Motion::WordEnd, 1), "aa\nL1 \nL2\nL3\nL4");
    }

    /// A backward charwise motion takes the words only: the other branch of
    /// ops.c `do_pending_operator()` asks for `MLINE`.
    #[test]
    fn a_word_operator_back_into_a_closed_fold_takes_the_words() {
        assert_eq!(
            yanked(Motion::WordBackward, 20, 1),
            ("L4\n".to_owned(), true),
            "`:help exclusive-linewise`"
        );
        assert_eq!(
            yanked(Motion::WordBackward, 23, 2),
            ("L4\nL5 ".to_owned(), false)
        );
        assert_eq!(
            yanked(Motion::WordBackward, 9, 1),
            ("L1 ".to_owned(), false)
        );
        assert_eq!(
            yanked(Motion::WordEndBackward, 23, 2),
            ("4\nL5 y".to_owned(), false)
        );
    }
}

// ── Ctrl-V force operator block path tests ─────────────────────────

mod ctrl_v_force_block {
    use crate::commands::operators::OperatorMotionInput;
    use crate::dispatch::operator::dispatch_operator_with_motion;
    use crate::grammar::types::{Motion, Operator};
    use crate::primitives::{MotionType, Offset, VimOptions};

    /// `d<C-v>j` on "hello\nworld" with cursor on 'l' (offset 2) should delete
    /// a block rectangle: column 2 on both lines, producing "helo\nwold".
    ///
    /// Without the BlockWise intercept, this would fall through to the charwise
    /// delete path and delete "llo\nwo" (a linear range), which is wrong.
    #[test]
    fn ctrl_v_force_delete_produces_block_delete_effects() {
        let text = "hello\nworld";
        let opts = VimOptions::default();

        let result = dispatch_operator_with_motion(&OperatorMotionInput {
            operator: Operator::Delete,
            motion: Motion::Down,
            count: 1,
            register: None,
            text,
            cursor: Offset::new(2), // 'l' of "hello"
            search: None,
            last_find: None,
            shiftwidth: 4,
            textwidth: 80,
            options: &opts,
            force_type: Some(MotionType::BlockWise),
            custom_operators: None,
            viewport: None,
            sticky_column: None,
            fold_provider: None,
        });

        // Block delete should produce Delete effects (one per line).
        let delete_count = result
            .effects
            .iter()
            .filter(|e| matches!(e, crate::effects::Effect::Delete { .. }))
            .count();
        assert!(
            delete_count >= 2,
            "d<C-v>j should produce at least 2 Delete effects (one per line), got {delete_count}"
        );

        // Block operations should produce ClearSelection (from block visual exit).
        let has_clear = result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::ClearSelection));
        assert!(
            has_clear,
            "d<C-v>j block path should produce ClearSelection"
        );
    }

    /// `y<C-v>j` should yank a block region and set the register with
    /// MotionType::BlockWise.
    #[test]
    fn ctrl_v_force_yank_produces_block_register() {
        let text = "hello\nworld";
        let opts = VimOptions::default();

        let result = dispatch_operator_with_motion(&OperatorMotionInput {
            operator: Operator::Yank,
            motion: Motion::Down,
            count: 1,
            register: None,
            text,
            cursor: Offset::new(2), // 'l' of "hello"
            search: None,
            last_find: None,
            shiftwidth: 4,
            textwidth: 80,
            options: &opts,
            force_type: Some(MotionType::BlockWise),
            custom_operators: None,
            viewport: None,
            sticky_column: None,
            fold_provider: None,
        });

        // Block yank should produce SetRegister effects.
        let has_register = result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::SetRegister { .. }));
        assert!(
            has_register,
            "y<C-v>j should produce SetRegister effect for block yank"
        );
    }

    /// Without force_type, `dj` should NOT produce block effects — it should
    /// produce a single linewise delete, verifying the BlockWise intercept
    /// only fires for Ctrl-V forced motions.
    #[test]
    fn non_forced_dj_does_not_produce_block_effects() {
        let text = "hello\nworld";
        let opts = VimOptions::default();

        let result = dispatch_operator_with_motion(&OperatorMotionInput {
            operator: Operator::Delete,
            motion: Motion::Down,
            count: 1,
            register: None,
            text,
            cursor: Offset::new(2), // 'l' of "hello"
            search: None,
            last_find: None,
            shiftwidth: 4,
            textwidth: 80,
            options: &opts,
            force_type: None, // No force — natural linewise
            custom_operators: None,
            viewport: None,
            sticky_column: None,
            fold_provider: None,
        });

        // Without force, dj is linewise: should NOT produce ClearSelection.
        let has_clear = result
            .effects
            .iter()
            .any(|e| matches!(e, crate::effects::Effect::ClearSelection));
        assert!(
            !has_clear,
            "dj (no force) must NOT produce ClearSelection (not block path)"
        );
    }
}

// ── The indent options reach every built context ──────────────────

mod indent_options {
    use super::*;
    use crate::commands::operators::{OperatorMotionInput, SelectionOperatorContext};
    use crate::effects::Effect;
    use crate::grammar::types::{
        CharCommand, MarkType, Motion, TextObject, TextObjectKind, TextObjectScope,
    };
    use crate::primitives::{MotionType, Offset, Range, VimOptions};

    /// With sw=2, ts=4 and noexpandtab, `>` on this line gives two Tabs. A
    /// context left at its defaults (sw 4, ts 8, expandtab) gives 14 spaces.
    const TEXT: &str = "\t  ab cd";
    const SHIFTED: &str = "\t\tab cd";
    const CURSOR: usize = 3;

    fn options() -> VimOptions {
        let mut options = VimOptions::default();
        options.set_shiftwidth(2);
        options.set_tabstop(4);
        options.set_expandtab(false);
        options
    }

    fn shifted(result: &CommandResult) -> String {
        let mut out = TEXT.to_owned();
        for effect in result.effects.as_slice() {
            match effect {
                Effect::Insert { offset, text } => out.insert_str(offset.get(), text),
                Effect::Delete { range } => {
                    out.replace_range(range.start().get()..range.end().get(), "")
                }
                Effect::Replace { range, text } => {
                    out.replace_range(range.start().get()..range.end().get(), text);
                }
                _ => {}
            }
        }
        out
    }

    #[test]
    fn with_motion() {
        let opts = options();
        let result = dispatch_operator_with_motion(&OperatorMotionInput {
            operator: Operator::Indent,
            motion: Motion::Right,
            count: 1,
            register: None,
            text: TEXT,
            cursor: Offset::new(CURSOR),
            search: None,
            last_find: None,
            shiftwidth: opts.shiftwidth(),
            textwidth: opts.textwidth(),
            options: &opts,
            force_type: None,
            custom_operators: None,
            viewport: None,
            sticky_column: None,
            fold_provider: None,
        });
        assert_eq!(shifted(&result), SHIFTED);
    }

    #[test]
    fn line() {
        let opts = options();
        let result = dispatch_operator_line(&OperatorLineInput {
            operator: Operator::Indent,
            count: 1,
            register: None,
            text: TEXT,
            cursor: CURSOR,
            shiftwidth: opts.shiftwidth(),
            tabstop: opts.tabstop(),
            expandtab: opts.expandtab(),
            textwidth: opts.textwidth(),
            options: &opts,
            commentstring: opts.commentstring(),
            custom_operators: None,
            sticky_column: None,
            fold_provider: None,
        });
        assert_eq!(shifted(&result), SHIFTED);
    }

    #[test]
    fn find() {
        let opts = options();
        let result = dispatch_operator_find(&OperatorFindInput {
            operator: Operator::Indent,
            cmd: CharCommand::FindForward,
            char: 'c',
            count: 1,
            register: None,
            text: TEXT,
            cursor: CURSOR,
            options: &opts,
            custom_operators: None,
        });
        assert_eq!(shifted(&result), SHIFTED);
    }

    #[test]
    fn mark() {
        let opts = options();
        let result = dispatch_operator_mark(&OperatorMarkInput {
            operator: Operator::Indent,
            text: TEXT,
            cursor: CURSOR,
            mark_offset: 6,
            mark_type: MarkType::JumpExact,
            register: None,
            options: &opts,
            custom_operators: None,
            fold_provider: None,
        });
        assert_eq!(shifted(&result), SHIFTED);
    }

    #[test]
    fn textobject() {
        let opts = options();
        let result = dispatch_operator_textobject(&OperatorTextObjectInput {
            operator: Operator::Indent,
            textobject: TextObject {
                scope: TextObjectScope::Inner,
                kind: TextObjectKind::Word,
                seek: None,
            },
            count: 1,
            register: None,
            text: TEXT,
            options: &opts,
            cursor: CURSOR,
            shiftwidth: opts.shiftwidth(),
            tabstop: opts.tabstop(),
            expandtab: opts.expandtab(),
            textwidth: opts.textwidth(),
            providers: crate::document::Providers::new(),
            commentstring: opts.commentstring(),
            custom_operators: None,
        });
        assert_eq!(shifted(&result), SHIFTED);
    }

    #[test]
    fn selection() {
        let opts = options();
        let result = dispatch_operator_selection(&SelectionOperatorContext {
            text: TEXT,
            range: Range::from_raw(CURSOR, CURSOR + 2),
            motion_type: MotionType::CharWise,
            register: None,
            cursor_pos: Offset::new(CURSOR),
            operator: Operator::Indent,
            visual_exit: None,
            commentstring: opts.commentstring(),
            custom_operators: None,
            viewport: None,
            shiftwidth: opts.shiftwidth(),
            tabstop: opts.tabstop(),
            expandtab: opts.expandtab(),
            options: &opts,
            sticky_column: None,
            line_ends: None,
        });
        assert_eq!(shifted(&result), SHIFTED);
    }
}
