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
