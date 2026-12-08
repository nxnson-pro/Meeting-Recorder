use super::*;
use crate::transcript::RawSegment;

fn cfg_nopad() -> ChunkConfig {
    ChunkConfig {
        pad_ms: 0,
        ..ChunkConfig::default()
    }
}
fn plan(v: &[(Millis, Millis)], total: Millis, c: &ChunkConfig) -> Vec<(Millis, Millis)> {
    plan_chunks(v, total, c)
        .unwrap_or_else(|e| panic!("{e}"))
        .into_iter()
        .map(|c| (c.start_ms, c.end_ms))
        .collect()
}

#[test]
fn default_config() {
    assert_eq!(
        ChunkConfig::default(),
        ChunkConfig {
            max_ms: 90_000,
            overlap_ms: 1_000,
            min_gap_ms: 500,
            pad_ms: 200
        }
    );
}

#[test]
fn empty_input_gives_no_chunks() {
    assert!(plan(&[], 100_000, &cfg_nopad()).is_empty());
    assert!(plan(&[(0, 1_000)], 0, &cfg_nopad()).is_empty());
}

#[test]
fn short_regions_pack_into_one_chunk() {
    assert_eq!(
        plan(&[(1_000, 5_000), (10_000, 20_000)], 60_000, &cfg_nopad()),
        [(1_000, 20_000)]
    );
}

#[test]
fn boundaries_fall_between_regions() {
    let out = plan(
        &[(0, 40_000), (45_000, 85_000), (88_000, 100_000)],
        100_000,
        &cfg_nopad(),
    );
    assert_eq!(out, [(0, 85_000), (88_000, 100_000)]);
}

#[test]
fn chunk_of_exactly_max_is_allowed() {
    let out = plan(
        &[(0, 10_000), (80_000, 90_000), (95_000, 96_000)],
        100_000,
        &cfg_nopad(),
    );
    assert_eq!(out, [(0, 90_000), (95_000, 96_000)]);
}

#[test]
fn long_region_is_hard_split_with_overlap() {
    let out = plan(&[(0, 200_000)], 200_000, &cfg_nopad());
    assert_eq!(out, [(0, 67_334), (66_334, 133_668), (132_668, 200_000)]);
}

#[test]
fn last_hard_split_piece_packs_with_following_regions() {
    let out = plan(
        &[(0, 10_000), (20_000, 120_000), (130_000, 140_000)],
        150_000,
        &cfg_nopad(),
    );
    assert_eq!(out, [(0, 10_000), (20_000, 70_500), (69_500, 140_000)]);
}

#[test]
fn micro_gaps_are_merged() {
    // 200 ms gap < min_gap 500 -> one 150 s region -> hard split.
    let out = plan(&[(0, 60_000), (60_200, 150_000)], 150_000, &cfg_nopad());
    assert_eq!(out, [(0, 75_500), (74_500, 150_000)]);
    // with min_gap 0 the pause is a valid boundary
    let c = ChunkConfig {
        min_gap_ms: 0,
        ..cfg_nopad()
    };
    assert_eq!(
        plan(&[(0, 60_000), (60_200, 150_000)], 150_000, &c),
        [(0, 60_000), (60_200, 150_000)]
    );
}

#[test]
fn unsorted_overlapping_and_out_of_range_regions_are_normalised() {
    let regions = [
        (50_000, 70_000),
        (5_000, 2_000),
        (1_000, 3_000),
        (2_500, 4_000),
        (65_000, 999_999),
        (200_000, 300_000),
    ];
    let out = plan(&regions, 100_000, &cfg_nopad());
    assert_eq!(out, [(1_000, 4_000), (50_000, 100_000)]);
}

#[test]
fn padding_extends_into_silence() {
    let c = ChunkConfig::default();
    let out = plan(&[(1_000, 5_000), (100_000, 110_000)], 120_000, &c);
    assert_eq!(out, [(800, 5_200), (99_800, 110_200)]);
}

#[test]
fn padding_clamped_to_track_bounds() {
    let c = ChunkConfig::default();
    assert_eq!(plan(&[(100, 5_000)], 5_100, &c), [(0, 5_100)]);
}

#[test]
fn padding_never_crosses_gap_midpoint() {
    let c = ChunkConfig {
        pad_ms: 500,
        min_gap_ms: 100,
        ..ChunkConfig::default()
    };
    let out = plan(&[(1_000, 50_000), (50_300, 130_000)], 130_100, &c);
    assert_eq!(out, [(500, 50_150), (50_150, 130_100)]);
}

#[test]
fn padding_never_exceeds_max_len() {
    let c = ChunkConfig::default();
    assert_eq!(plan(&[(1_000, 90_900)], 100_000, &c), [(950, 90_950)]);
}

#[test]
fn hard_split_pieces_are_not_padded_into_each_other() {
    let c = ChunkConfig::default();
    let out = plan(&[(1_000, 101_000)], 110_000, &c);
    assert_eq!(out, [(800, 51_500), (50_500, 101_200)]);
    assert!(out.iter().all(|(s, e)| e - s <= c.max_ms));
}

#[test]
fn invalid_config_is_rejected() {
    let bad = ChunkConfig {
        overlap_ms: 90_000,
        ..ChunkConfig::default()
    };
    assert!(matches!(
        plan_chunks(&[(0, 1)], 10, &bad),
        Err(CoreError::InvalidConfig(_))
    ));
    let zero = ChunkConfig {
        max_ms: 0,
        overlap_ms: 0,
        ..ChunkConfig::default()
    };
    assert!(plan_chunks(&[(0, 1)], 10, &zero).is_err());
}

#[test]
fn barely_too_long_region_splits_evenly_without_tiny_tail() {
    let out = plan(&[(0, 90_001)], 90_001, &cfg_nopad());
    assert_eq!(out, [(0, 45_501), (44_501, 90_001)]);
}

#[test]
fn hard_split_pieces_are_equal_and_bounded() {
    let c = cfg_nopad();
    for len in [90_001u64, 135_000, 179_001, 1_000_000, 3_600_000] {
        let out = plan(&[(0, len)], len, &c);
        let lens: Vec<u64> = out.iter().map(|(s, e)| e - s).collect();
        let (min, max) = (
            lens.iter().min().copied().unwrap_or(0),
            lens.iter().max().copied().unwrap_or(0),
        );
        assert!(max <= c.max_ms, "{len}: {lens:?}");
        assert!(max - min <= out.len() as u64 + 1, "{len}: {lens:?}");
        for w in out.windows(2) {
            assert_eq!(w[0].1 - w[1].0, c.overlap_ms, "{len}");
        }
        assert_eq!(out.last().map(|c| c.1), Some(len));
    }
}

fn raw(s: Millis, e: Millis, t: &str) -> RawSegment {
    RawSegment {
        start_ms: s,
        end_ms: e,
        text: t.into(),
    }
}

#[test]
fn overlap_cut_only_between_overlapping_chunks() {
    let a = Chunk {
        start_ms: 0,
        end_ms: 45_501,
    };
    let b = Chunk {
        start_ms: 44_501,
        end_ms: 90_001,
    };
    assert_eq!(overlap_cut(&a, &b), Some(45_001));
    let c = Chunk {
        start_ms: 50_000,
        end_ms: 60_000,
    };
    assert_eq!(overlap_cut(&a, &c), None);
}

#[test]
fn trim_overlap_assigns_each_segment_to_one_piece() {
    let chunks = [
        Chunk {
            start_ms: 0,
            end_ms: 45_501,
        },
        Chunk {
            start_ms: 44_501,
            end_ms: 90_001,
        },
    ];
    // cut at 45_001 on the timeline
    // piece 0 (relative == timeline): mid 44_900 kept, mid 45_100 dropped
    let p0 = vec![
        raw(44_000, 44_800, "a"),
        raw(44_800, 45_000, "keep"),
        raw(45_000, 45_200, "dup"),
    ];
    assert_eq!(
        trim_overlap(p0, &chunks, 0)
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>(),
        ["a", "keep"]
    );
    // piece 1 starts at 44_501: rel 299..499 = timeline 44_800..45_000 (mid 44_900)
    // was already kept by piece 0 -> dropped here
    let p1 = vec![
        raw(299, 499, "dup"),
        raw(499, 699, "own"),
        raw(1_000, 2_000, "b"),
    ];
    assert_eq!(
        trim_overlap(p1, &chunks, 1)
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>(),
        ["own", "b"]
    );
}

#[test]
fn trim_overlap_is_noop_without_overlap_or_bad_index() {
    let chunks = [
        Chunk {
            start_ms: 0,
            end_ms: 10,
        },
        Chunk {
            start_ms: 20,
            end_ms: 30,
        },
    ];
    let v = vec![raw(0, 10, "x")];
    assert_eq!(trim_overlap(v.clone(), &chunks, 0), v);
    assert_eq!(trim_overlap(v.clone(), &chunks, 1), v);
    assert_eq!(trim_overlap(v.clone(), &chunks, 9), v);
}

// --- plan_closed_chunks (live transcription while recording) ---

const OPEN: CloseMode = CloseMode::OPEN;

type Span = (Millis, Millis);

fn closed(
    v: &[(Millis, Millis)],
    window_start: Millis,
    available: Millis,
    mode: CloseMode,
) -> (Vec<Span>, Option<Span>, Millis) {
    let p = plan_closed_chunks(v, window_start, available, mode, &ChunkConfig::default())
        .unwrap_or_else(|e| panic!("{e}"));
    (
        p.chunks.iter().map(|c| (c.start_ms, c.end_ms)).collect(),
        p.next.map(|c| (c.start_ms, c.end_ms)),
        p.next_cursor,
    )
}

#[test]
fn open_mode_defaults() {
    assert_eq!(
        CloseMode::OPEN,
        CloseMode::Open {
            guard_ms: 3_000,
            min_commit_ms: 45_000,
            force_ms: 300_000
        }
    );
}

#[test]
fn closed_silence_only_advances_cursor_to_the_guard() {
    assert_eq!(closed(&[], 0, 60_000, OPEN), (vec![], None, 57_000));
    // never moves backwards
    assert_eq!(closed(&[], 58_000, 60_000, OPEN), (vec![], None, 58_000));
    assert_eq!(closed(&[], 0, 1_000, OPEN), (vec![], None, 0));
}

#[test]
fn closed_speech_gap_speech_commits_only_the_closed_chunk() {
    // 1–60 s and 70–130 s do not fit one 90 s chunk; the second is still being spoken
    let (chunks, next, cursor) = closed(&[(1_000, 60_000), (70_000, 130_000)], 0, 130_000, OPEN);
    assert_eq!(chunks, [(800, 60_200)]);
    assert_eq!(next, Some((69_800, 130_000)));
    assert_eq!(cursor, 69_800);
}

#[test]
fn closed_voiced_tail_is_not_committed() {
    let (chunks, next, cursor) = closed(&[(1_000, 60_000)], 0, 60_000, OPEN);
    assert!(chunks.is_empty());
    assert_eq!(next, Some((800, 60_000)));
    assert_eq!(cursor, 800);
}

#[test]
fn closed_trailing_chunk_needs_min_length_and_trailing_silence() {
    // too short
    let (chunks, _, cursor) = closed(&[(1_000, 20_000)], 0, 30_000, OPEN);
    assert!(chunks.is_empty());
    assert_eq!(cursor, 800);
    // long enough but silence after it shorter than the guard
    let (chunks, _, _) = closed(&[(1_000, 50_000)], 0, 52_000, OPEN);
    assert!(chunks.is_empty());
    // long enough and followed by real silence
    let (chunks, next, cursor) = closed(&[(1_000, 50_000)], 0, 60_000, OPEN);
    assert_eq!(chunks, [(800, 50_200)]);
    assert_eq!(next, None);
    assert_eq!(cursor, 57_000);
}

#[test]
fn closed_short_chunk_commits_once_it_can_no_longer_grow() {
    // a lone cough on a listening mic, then silence: batch can never add to that chunk once
    // the track is a full chunk length past its start, so it is closed
    let (chunks, _, _) = closed(&[(264_000, 266_000)], 260_000, 353_000, OPEN);
    assert!(chunks.is_empty());
    let (chunks, next, cursor) = closed(&[(264_000, 266_000)], 260_000, 354_000, OPEN);
    assert_eq!(chunks, [(263_800, 266_200)]);
    assert_eq!(next, None);
    assert_eq!(cursor, 351_000);
}

#[test]
fn closed_chunk_inside_the_guard_waits() {
    // the first chunk is closed by packing but its padded end is within 3 s of the end
    let (chunks, next, cursor) = closed(&[(0, 88_000), (90_000, 95_000)], 0, 90_500, OPEN);
    assert!(chunks.is_empty());
    assert_eq!(next, Some((0, 88_200)));
    assert_eq!(cursor, 0);
}

#[test]
fn closed_hard_split_waits_then_forces() {
    // 200 s monologue still going: piece sizes depend on its final length -> wait
    let (chunks, next, cursor) = closed(&[(0, 200_000)], 0, 200_000, OPEN);
    assert!(chunks.is_empty());
    assert_eq!(next, Some((0, 67_334)));
    assert_eq!(cursor, 0);
    // past 5 min: commit all but the last piece; the next window starts where that piece
    // starts and drops what lies before the overlap cut (like trim_overlap in batch)
    let p = plan_closed_chunks(&[(0, 310_000)], 0, 310_000, OPEN, &ChunkConfig::default()).unwrap();
    let spans: Vec<Span> = p.chunks.iter().map(|c| (c.start_ms, c.end_ms)).collect();
    assert_eq!(spans, [(0, 78_250), (77_250, 155_500), (154_500, 232_750)]);
    assert_eq!(
        p.next.map(|c| (c.start_ms, c.end_ms)),
        Some((231_750, 310_000))
    );
    assert_eq!(p.next_cursor, 231_750);
    assert_eq!(p.next_cut, Some(232_250));
    // the rest starts at the next piece's start
    let (chunks, next, cursor) = closed(&[(0, 320_000)], 231_750, 320_000, OPEN);
    assert!(chunks.is_empty());
    assert_eq!(next, Some((231_750, 320_000)));
    assert_eq!(cursor, 231_750);
}

#[test]
fn closed_cut_only_when_next_overlaps_the_last_commit() {
    let cfg = ChunkConfig::default();
    let p = plan_closed_chunks(
        &[(1_000, 60_000), (70_000, 130_000)],
        0,
        130_000,
        OPEN,
        &cfg,
    )
    .unwrap();
    assert_eq!(p.next_cut, None);
    let p = plan_closed_chunks(&[(0, 200_000)], 0, 200_000, CloseMode::Final, &cfg).unwrap();
    assert_eq!(p.next_cut, None);
}

#[test]
fn trim_before_keeps_segments_from_the_cut_on() {
    let segs = vec![
        RawSegment {
            start_ms: 0,
            end_ms: 1_000,
            text: "a".into(),
        },
        RawSegment {
            start_ms: 1_000,
            end_ms: 2_000,
            text: "b".into(),
        },
    ];
    // chunk at 10 s: midpoints 10.5 s and 11.5 s
    let kept = |cut| -> Vec<String> {
        trim_before(segs.clone(), 10_000, cut)
            .into_iter()
            .map(|s| s.text)
            .collect()
    };
    assert_eq!(kept(10_500), ["a", "b"]);
    assert_eq!(kept(10_501), ["b"]);
    assert_eq!(kept(12_000), Vec::<String>::new());
}

#[test]
fn closed_finished_hard_split_commits_all_pieces() {
    let (chunks, next, cursor) = closed(&[(0, 200_000), (250_000, 251_000)], 0, 251_000, OPEN);
    assert_eq!(chunks, [(0, 67_334), (66_334, 133_668), (132_668, 200_200)]);
    assert_eq!(next, Some((249_800, 251_000)));
    assert_eq!(cursor, 249_800);
}

#[test]
fn closed_window_ignores_audio_before_the_cursor() {
    let (chunks, next, cursor) =
        closed(&[(1_000, 60_000), (70_000, 130_000)], 69_800, 140_000, OPEN);
    assert_eq!(chunks, [(69_800, 130_200)]);
    assert_eq!(next, None);
    assert_eq!(cursor, 137_000);
}

#[test]
fn closed_final_from_zero_equals_plan_chunks() {
    let cfg = ChunkConfig::default();
    let cases: [(&[(Millis, Millis)], Millis); 5] = [
        (&[], 10_000),
        (&[(1_000, 5_000), (100_000, 110_000)], 120_000),
        (&[(0, 200_000)], 200_000),
        (
            &[(0, 10_000), (20_000, 120_000), (130_000, 140_000)],
            150_000,
        ),
        (&[(0, 40_000), (45_000, 85_000), (88_000, 100_000)], 100_000),
    ];
    for (v, total) in cases {
        let p = plan_closed_chunks(v, 0, total, CloseMode::Final, &cfg).unwrap();
        assert_eq!(p.chunks, plan_chunks(v, total, &cfg).unwrap(), "{v:?}");
        assert_eq!(p.next, None);
        assert_eq!(p.next_cursor, total);
    }
}

#[test]
fn closed_rejects_invalid_config() {
    let bad = ChunkConfig {
        max_ms: 0,
        ..ChunkConfig::default()
    };
    assert!(plan_closed_chunks(&[], 0, 1_000, OPEN, &bad).is_err());
}

/// Talk/silence pattern with one 400 s monologue, deterministic.
fn meeting_regions(total: Millis) -> Vec<(Millis, Millis)> {
    let mut seed: u64 = 7;
    let mut rnd = |lo: Millis, hi: Millis| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        lo + (seed >> 33) % (hi - lo)
    };
    let mut out = Vec::new();
    let mut t = rnd(0, 5_000);
    while t < total {
        let len = if out.len() == 20 {
            400_000
        } else {
            rnd(300, 40_000)
        };
        out.push((t, (t + len).min(total)));
        t += len + rnd(100, 9_000);
    }
    out
}

#[test]
fn closed_growing_track_covers_every_voiced_region_once() {
    let cfg = ChunkConfig::default();
    let total: Millis = 1_500_000;
    let voiced = meeting_regions(total);
    let mut cursor = 0;
    let mut all: Vec<Chunk> = Vec::new();
    // lower cut each chunk applies (from its own window or carried from the previous one)
    let mut cuts: Vec<Option<Millis>> = Vec::new();
    let mut carried = None;
    let mut available = 0;
    let mut forced = 0;
    loop {
        available = (available + 7_000).min(total);
        let seen: Vec<_> = voiced
            .iter()
            .map(|&(s, e)| (s, e.min(available)))
            .filter(|&(s, e)| e > s)
            .collect();
        let mode = if available == total {
            CloseMode::Final
        } else {
            OPEN
        };
        let p = plan_closed_chunks(&seen, cursor, available, mode, &cfg).unwrap();
        assert!(p.next_cursor >= cursor, "cursor moved back at {available}");
        for (i, c) in p.chunks.iter().enumerate() {
            let own = i.checked_sub(1).and_then(|j| overlap_cut(&p.chunks[j], c));
            cuts.push(if i == 0 { carried } else { own });
        }
        if !p.chunks.is_empty() || p.next_cursor > cursor {
            carried = p.next_cut;
        }
        forced += usize::from(p.next_cut.is_some());
        all.extend(&p.chunks);
        cursor = p.next_cursor;
        if mode == CloseMode::Final {
            break;
        }
    }
    assert!(forced > 0, "the monologue must be forced");

    for (i, w) in all.windows(2).enumerate() {
        assert!(w[0].start_ms < w[1].start_ms, "{w:?}");
        // only hard-split pieces overlap, and by at most the configured overlap
        assert!(w[1].start_ms + cfg.overlap_ms >= w[0].end_ms, "{w:?}");
        // overlap audio is trimmed exactly like batch
        assert_eq!(cuts[i + 1], overlap_cut(&w[0], &w[1]), "{w:?}");
    }
    for c in &all {
        assert!(
            c.end_ms > c.start_ms && c.end_ms - c.start_ms <= cfg.max_ms,
            "{c:?}"
        );
    }
    for &(s, e) in &voiced {
        let mut at = s;
        for c in &all {
            if c.start_ms <= at && c.end_ms > at {
                at = c.end_ms;
            }
        }
        assert!(at >= e, "voiced {s}..{e} not covered (stopped at {at})");
    }
}
