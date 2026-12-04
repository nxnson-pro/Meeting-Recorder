//! End-to-end check of the pure post-processing pipeline:
//! chunk plan -> per-chunk whisper output -> offset -> merge ->
//! hallucination filter -> echo removal -> coalesce -> txt/srt -> summary plan.

use mr_core::chunking::{plan_chunks, trim_overlap, ChunkConfig};
use mr_core::dedup::{remove_echo, EchoConfig};
use mr_core::hallucination::filter_hallucinations;
use mr_core::mapreduce::{estimate_tokens, parse_map_result, plan_summary, reduce, SummaryPlan};
use mr_core::srt::to_srt;
use mr_core::transcript::{
    coalesce, merge, offset_segments, to_plain_text, CoalesceConfig, RawSegment, Speaker,
};

fn raw(s: u64, e: u64, t: &str) -> RawSegment {
    RawSegment {
        start_ms: s,
        end_ms: e,
        text: t.into(),
    }
}

#[test]
fn full_transcript_pipeline() {
    let chunks = plan_chunks(
        &[(0, 4_000), (100_000, 104_000)],
        120_000,
        &ChunkConfig::default(),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(chunks.len(), 2);

    // mic track: user speech, an echo of the other side, and a whisper loop
    let mut mic = offset_segments(
        &[raw(200, 2_000, "Chào mọi người")],
        Speaker::Me,
        chunks[0].start_ms,
        0,
    );
    mic.extend(offset_segments(
        &[
            raw(200, 3_000, "deploy lên staging trước nhé"),
            raw(3_000, 3_500, "Thanks for watching!"),
        ],
        Speaker::Me,
        chunks[1].start_ms,
        0,
    ));
    // system track, 100 ms late relative to mic
    let system = offset_segments(
        &[raw(300, 3_100, "Deploy lên staging trước nhé.")],
        Speaker::Others,
        chunks[1].start_ms,
        -100,
    );

    let merged = merge(mic, system);
    let cleaned = filter_hallucinations(merged);
    let deduped = remove_echo(cleaned, &EchoConfig::default());
    let final_segs = coalesce(deduped, &CoalesceConfig::default());

    let txt = to_plain_text(&final_segs);
    assert_eq!(
        txt,
        "[00:00:00] Tôi: Chào mọi người\n[00:01:40] Người khác: Deploy lên staging trước nhé.\n"
    );
    let srt = to_srt(&final_segs);
    assert!(srt.starts_with("1\n00:00:00,200 --> 00:00:02,000\nTôi: Chào mọi người\n\n2\n"));

    match plan_summary(&txt, 10) {
        SummaryPlan::MapReduce { parts } => {
            assert!(parts.len() > 1);
            assert!(parts.iter().all(|p| estimate_tokens(p) <= 10));
        }
        SummaryPlan::Single(_) => panic!("expected map-reduce"),
    }
    let a = parse_map_result(
        r#"```json
{"tom_tat":"A","quyet_dinh":["Deploy staging trước"],"viec_can_lam":[],"cau_hoi_mo":[],"chu_de":[]}
```"#,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let b = parse_map_result(r#"{"tom_tat":"B","quyet_dinh":["deploy staging trước"]}"#)
        .unwrap_or_else(|e| panic!("{e}"));
    let r = reduce(&[a, b]);
    assert_eq!(r.quyet_dinh, ["Deploy staging trước"]);
}

#[test]
fn hard_split_overlap_is_transcribed_once() {
    // 100 s of continuous speech on the system track -> 2 overlapping pieces
    let chunks = plan_chunks(&[(0, 100_000)], 100_000, &ChunkConfig::default())
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(chunks.len(), 2);
    assert!(chunks[1].start_ms < chunks[0].end_ms);
    let overlap_start = chunks[1].start_ms;

    // whisper hears the sentence spoken inside the overlap in both pieces
    let piece0 = vec![
        raw(0, 2_000, "mở đầu"),
        raw(
            overlap_start + 100 - chunks[0].start_ms,
            overlap_start + 600 - chunks[0].start_ms,
            "câu chồng lấn",
        ),
    ];
    let piece1 = vec![
        raw(100, 600, "câu chồng lấn"),
        raw(5_000, 6_000, "kết thúc"),
    ];

    let mut system = Vec::new();
    for (i, raw_segs) in [piece0, piece1].into_iter().enumerate() {
        let kept = trim_overlap(raw_segs, &chunks, i);
        system.extend(offset_segments(
            &kept,
            Speaker::Others,
            chunks[i].start_ms,
            0,
        ));
    }
    let merged = merge(Vec::new(), system);
    let texts: Vec<&str> = merged.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, ["mở đầu", "câu chồng lấn", "kết thúc"]);
}
