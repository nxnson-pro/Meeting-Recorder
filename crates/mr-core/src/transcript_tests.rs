use super::*;

fn raw(s: Millis, e: Millis, t: &str) -> RawSegment {
    RawSegment {
        start_ms: s,
        end_ms: e,
        text: t.into(),
    }
}
fn gap(ms: Millis) -> CoalesceConfig {
    CoalesceConfig {
        max_gap_ms: ms,
        max_len_ms: Millis::MAX,
        max_chars: usize::MAX,
    }
}
fn seg(sp: Speaker, s: Millis, e: Millis, t: &str) -> Segment {
    Segment {
        speaker: sp,
        start_ms: s,
        end_ms: e,
        text: t.into(),
    }
}

#[test]
fn labels_are_vietnamese() {
    assert_eq!(Speaker::Me.label(), "Tôi");
    assert_eq!(Speaker::Others.label(), "Người khác");
}

#[test]
fn offset_adds_chunk_start_and_sync_offset() {
    let out = offset_segments(&[raw(1_000, 2_000, "xin chào")], Speaker::Me, 90_000, 250);
    assert_eq!(out, vec![seg(Speaker::Me, 91_250, 92_250, "xin chào")]);
}

#[test]
fn negative_sync_offset_clamps_at_zero() {
    let out = offset_segments(
        &[raw(100, 800, "a"), raw(2_000, 3_000, "b")],
        Speaker::Others,
        0,
        -500,
    );
    assert_eq!(
        out,
        vec![
            seg(Speaker::Others, 0, 300, "a"),
            seg(Speaker::Others, 1_500, 2_500, "b")
        ]
    );
}

#[test]
fn offset_trims_and_drops_empty_text() {
    let out = offset_segments(
        &[raw(0, 1, "  hi  "), raw(1, 2, "   "), raw(2, 3, "")],
        Speaker::Me,
        0,
        0,
    );
    assert_eq!(out, vec![seg(Speaker::Me, 0, 1, "hi")]);
}

#[test]
fn offset_fixes_inverted_end() {
    let out = offset_segments(&[raw(500, 100, "x")], Speaker::Me, 0, 0);
    assert_eq!((out[0].start_ms, out[0].end_ms), (500, 500));
}

#[test]
fn huge_offsets_do_not_overflow() {
    let out = offset_segments(
        &[raw(u64::MAX, u64::MAX, "x")],
        Speaker::Me,
        u64::MAX,
        i64::MAX,
    );
    assert_eq!(out[0].start_ms, u64::MAX);
}

#[test]
fn merge_sorts_by_start_and_mic_first_on_ties() {
    let mic = vec![
        seg(Speaker::Me, 0, 1_000, "a"),
        seg(Speaker::Me, 5_000, 6_000, "c"),
    ];
    let sys = vec![
        seg(Speaker::Others, 2_000, 3_000, "b"),
        seg(Speaker::Others, 5_000, 5_500, "d"),
    ];
    let texts: Vec<_> = merge(mic, sys).into_iter().map(|s| s.text).collect();
    assert_eq!(texts, ["a", "b", "d", "c"]);
}

#[test]
fn merge_tie_on_start_and_end_keeps_mic_first() {
    let out = merge(
        vec![seg(Speaker::Me, 0, 1, "m")],
        vec![seg(Speaker::Others, 0, 1, "s")],
    );
    assert_eq!(out[0].speaker, Speaker::Me);
}

#[test]
fn merge_of_empty_is_empty() {
    assert!(merge(vec![], vec![]).is_empty());
}

#[test]
fn coalesce_default_config() {
    assert_eq!(
        CoalesceConfig::default(),
        CoalesceConfig {
            max_gap_ms: 1_000,
            max_len_ms: 60_000,
            max_chars: 1_000
        }
    );
}

#[test]
fn coalesce_one_hour_monologue_is_bounded() {
    // 1 h of one speaker, 2 s segments separated by 500 ms gaps.
    let segs: Vec<Segment> = (0..1_440u64)
        .map(|i| seg(Speaker::Me, i * 2_500, i * 2_500 + 2_000, "nói tiếp nhé"))
        .collect();
    let cfg = CoalesceConfig::default();
    let out = coalesce(segs, &cfg);
    assert!(out.len() >= 60, "{}", out.len());
    for s in &out {
        assert!(s.end_ms - s.start_ms <= cfg.max_len_ms);
        assert!(s.text.chars().count() <= cfg.max_chars);
    }
    assert_eq!(out.last().map(|s| s.end_ms), Some(1_439 * 2_500 + 2_000));
}

#[test]
fn coalesce_splits_on_max_len() {
    let cfg = CoalesceConfig {
        max_gap_ms: 1_000,
        max_len_ms: 3_000,
        max_chars: 1_000,
    };
    let out = coalesce(
        vec![
            seg(Speaker::Me, 0, 1_000, "a"),
            seg(Speaker::Me, 1_000, 3_000, "b"),
            seg(Speaker::Me, 3_000, 3_500, "c"),
        ],
        &cfg,
    );
    assert_eq!(
        out,
        vec![
            seg(Speaker::Me, 0, 3_000, "a b"),
            seg(Speaker::Me, 3_000, 3_500, "c")
        ]
    );
}

#[test]
fn coalesce_splits_on_max_chars() {
    let cfg = CoalesceConfig {
        max_gap_ms: 1_000,
        max_len_ms: 60_000,
        max_chars: 5,
    };
    let out = coalesce(
        vec![
            seg(Speaker::Me, 0, 1, "ab"),
            seg(Speaker::Me, 1, 2, "cd"),
            seg(Speaker::Me, 2, 3, "ef"),
        ],
        &cfg,
    );
    assert_eq!(texts_of(&out), ["ab cd", "ef"]);
}

fn texts_of(v: &[Segment]) -> Vec<&str> {
    v.iter().map(|s| s.text.as_str()).collect()
}

#[test]
fn offset_flattens_inner_whitespace() {
    let out = offset_segments(&[raw(0, 1, " a \n\t b\r\nc ")], Speaker::Me, 0, 0);
    assert_eq!(out[0].text, "a b c");
}

#[test]
fn coalesce_joins_same_speaker_within_gap() {
    let out = coalesce(
        vec![
            seg(Speaker::Me, 0, 1_000, "một"),
            seg(Speaker::Me, 1_500, 2_000, "hai"),
            seg(Speaker::Me, 3_001, 4_000, "ba"),
        ],
        &gap(1_000),
    );
    assert_eq!(
        out,
        vec![
            seg(Speaker::Me, 0, 2_000, "một hai"),
            seg(Speaker::Me, 3_001, 4_000, "ba")
        ]
    );
}

#[test]
fn coalesce_gap_boundary_is_inclusive() {
    let out = coalesce(
        vec![
            seg(Speaker::Me, 0, 1_000, "a"),
            seg(Speaker::Me, 2_000, 3_000, "b"),
        ],
        &gap(1_000),
    );
    assert_eq!(out.len(), 1);
}

#[test]
fn coalesce_does_not_cross_speakers() {
    let input = vec![
        seg(Speaker::Me, 0, 1_000, "a"),
        seg(Speaker::Others, 1_000, 2_000, "b"),
        seg(Speaker::Me, 2_000, 3_000, "c"),
    ];
    assert_eq!(coalesce(input.clone(), &gap(10_000)), input);
}

#[test]
fn coalesce_overlap_counts_as_zero_gap_and_keeps_max_end() {
    let out = coalesce(
        vec![
            seg(Speaker::Me, 0, 5_000, "a"),
            seg(Speaker::Me, 1_000, 2_000, "b"),
        ],
        &gap(0),
    );
    assert_eq!(out, vec![seg(Speaker::Me, 0, 5_000, "a b")]);
}

#[test]
fn plain_text_format() {
    let out = to_plain_text(&[
        seg(Speaker::Me, 62_000, 63_000, "Chào mọi người"),
        seg(
            Speaker::Others,
            3_723_500,
            3_724_000,
            "OK, deploy lên staging nhé",
        ),
    ]);
    assert_eq!(
        out,
        "[00:01:02] Tôi: Chào mọi người\n[01:02:03] Người khác: OK, deploy lên staging nhé\n"
    );
    assert_eq!(to_plain_text(&[]), "");
}

#[test]
fn relabel_changes_only_speaker_prefixes() {
    let names = SpeakerNames {
        me: "Sơn".into(),
        others: String::new(),
    };
    let text = "[00:00:01] Tôi: chào Người khác: không đổi\n[00:00:02] Người khác: ok\nghi chú\n";
    assert_eq!(
        relabel_plain_text(text, &names),
        "[00:00:01] Sơn: chào Người khác: không đổi\n[00:00:02] Người khác: ok\nghi chú\n"
    );
    assert_eq!(relabel_plain_text(text, &SpeakerNames::default()), text);
}

#[test]
fn speaker_names_are_cleaned() {
    assert_eq!(clean_speaker_name("  Anh\n [Minh]: QA  "), "Anh Minh QA");
    assert_eq!(
        clean_speaker_name(&"a".repeat(100)).chars().count(),
        MAX_SPEAKER_NAME_CHARS
    );
    let names = SpeakerNames {
        me: " ".into(),
        others: "Khách".into(),
    };
    assert_eq!(names.label(Speaker::Me), "Tôi");
    assert_eq!(names.label(Speaker::Others), "Khách");
}
