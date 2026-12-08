use super::*;

fn item(v: &str, who: Option<&str>, han: Option<&str>) -> ActionItem {
    ActionItem {
        viec: v.into(),
        nguoi_phu_trach: who.map(Into::into),
        han: han.map(Into::into),
    }
}
fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn token_estimate_is_ceil_chars_over_2_5() {
    assert_eq!(estimate_tokens(""), 0);
    assert_eq!(estimate_tokens("a"), 1);
    assert_eq!(estimate_tokens("abc"), 2);
    assert_eq!(estimate_tokens("abcde"), 2);
    assert_eq!(estimate_tokens("abcdef"), 3);
    // counts chars, not bytes
    assert_eq!(estimate_tokens("ệệệệệ"), 2);
}

#[test]
fn split_respects_budget_and_line_boundaries() {
    // each line "xxxx\n" = 5 chars = 2 tokens
    let t = "aaaa\nbbbb\ncccc\ndddd\n";
    assert_eq!(split_into_parts(t, 4), ["aaaa\nbbbb\n", "cccc\ndddd\n"]);
    assert_eq!(
        split_into_parts(t, 3),
        ["aaaa\n", "bbbb\n", "cccc\n", "dddd\n"]
    );
    assert_eq!(split_into_parts(t, 100), [t]);
}

#[test]
fn split_hard_splits_oversized_line_at_word_boundary() {
    assert_eq!(
        split_into_parts("aaa bbb ccc ddd\n", 4),
        ["aaa bbb\n", "ccc ddd\n"]
    );
}

#[test]
fn split_guarantees_budget_even_for_one_huge_word() {
    let long = "x".repeat(100);
    let t = format!("a\n{long}\n[00:00:01] Tôi: một câu rất dài về deploy và API\nb\n");
    for budget in [1, 2, 5, 13] {
        let parts = split_into_parts(&t, budget);
        for p in &parts {
            assert!(estimate_tokens(p) <= budget, "{budget}: {p:?}");
            assert!(p.ends_with('\n'));
        }
        let strip = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        assert_eq!(strip(&parts.concat()), strip(&t), "no content lost");
    }
}

#[test]
fn split_is_prefix_stable_except_the_last_part() {
    // a growing transcript keeps its closed parts byte-identical (map results can be cached)
    let line = |i: usize| {
        format!(
            "[00:{:02}:{:02}] Tôi: câu số {i} về deploy\n",
            i / 60,
            i % 60
        )
    };
    let full: String = (0..400).map(line).collect();
    let parts_full = split_into_parts(&full, 200);
    for n in [1, 37, 150, 399] {
        let prefix: String = (0..n).map(line).collect();
        let parts = split_into_parts(&prefix, 200);
        let closed = &parts[..parts.len() - 1];
        assert_eq!(closed, &parts_full[..closed.len()], "prefix of {n} lines");
    }
}

#[test]
fn split_drops_blank_lines_and_handles_missing_trailing_newline() {
    assert_eq!(split_into_parts("a\n\n   \nb", 100), ["a\nb\n"]);
    assert!(split_into_parts("", 100).is_empty());
}

#[test]
fn plan_single_when_it_fits() {
    assert_eq!(
        plan_summary("abc\n", 10),
        SummaryPlan::Single("abc\n".into())
    );
}

#[test]
fn plan_map_reduce_when_too_long() {
    assert_eq!(
        plan_summary("aaaa\nbbbb\n", 2),
        SummaryPlan::MapReduce {
            parts: strings(&["aaaa\n", "bbbb\n"])
        }
    );
}

const VALID: &str = r#"{"tom_tat":"Họp sprint","quyet_dinh":["Dùng Rust"],"viec_can_lam":[{"viec":"Viết test","nguoi_phu_trach":"Đức","han":null}],"cau_hoi_mo":[],"chu_de":["Sprint planning"]}"#;

fn expected_valid() -> MapResult {
    MapResult {
        noi_dung: Vec::new(),
        tom_tat: "Họp sprint".into(),
        quyet_dinh: strings(&["Dùng Rust"]),
        viec_can_lam: vec![item("Viết test", Some("Đức"), None)],
        cau_hoi_mo: vec![],
        chu_de: strings(&["Sprint planning"]),
        muc_rieng: vec![],
    }
}

#[test]
fn parse_plain_json() {
    assert_eq!(parse_map_result(VALID).ok(), Some(expected_valid()));
}

#[test]
fn parse_fenced_json_with_prose() {
    let raw = format!("Đây là kết quả {{theo yêu cầu}}:\n```json\n{VALID}\n```\nHy vọng hữu ích!");
    assert_eq!(parse_map_result(&raw).ok(), Some(expected_valid()));
}

#[test]
fn parse_fills_missing_fields_and_cleans_values() {
    let raw = r#"{"tom_tat":"  x ","viec_can_lam":[{"viec":" a ","nguoi_phu_trach":"  ","han":""},{"viec":"  "}],"chu_de":["", " b "]}"#;
    let r = parse_map_result(raw).unwrap_or_default();
    assert_eq!(
        r,
        MapResult {
            tom_tat: "x".into(),
            viec_can_lam: vec![item("a", None, None)],
            chu_de: strings(&["b"]),
            ..Default::default()
        }
    );
}

#[test]
fn parse_rejects_garbage() {
    for raw in [
        "",
        "không có json",
        "{ not json",
        "[1,2,3]",
        r#"{"quyet_dinh": 42}"#,
    ] {
        assert!(
            matches!(parse_map_result(raw), Err(CoreError::InvalidLlmOutput(_))),
            "{raw}"
        );
    }
}

#[test]
fn reduce_empty_is_default() {
    assert_eq!(reduce(&[]), MapResult::default());
}

#[test]
fn reduce_single_is_identity() {
    assert_eq!(reduce(&[expected_valid()]), expected_valid());
}

#[test]
fn reduce_merges_and_dedups_case_insensitively() {
    let a = MapResult {
        noi_dung: Vec::new(),
        tom_tat: "Phần 1.".into(),
        quyet_dinh: strings(&["Dùng Rust", "Release thứ Sáu"]),
        viec_can_lam: vec![
            item("Viết test", None, None),
            item("Fix bug login", Some("An"), None),
        ],
        cau_hoi_mo: strings(&["Ai review?"]),
        chu_de: strings(&["Sprint"]),
        muc_rieng: vec![],
    };
    let b = MapResult {
        noi_dung: Vec::new(),
        tom_tat: "  ".into(),
        quyet_dinh: strings(&["dùng rust.", "Hoãn migration"]),
        viec_can_lam: vec![
            item("viết TEST", Some("Đức"), Some("thứ Hai")),
            item("Fix bug login", Some("Bình"), None),
        ],
        cau_hoi_mo: strings(&["ai review"]),
        chu_de: strings(&["sprint", "CI"]),
        muc_rieng: vec![],
    };
    let c = MapResult {
        tom_tat: "Phần 3.".into(),
        ..Default::default()
    };
    let r = reduce(&[a, b, c]);
    assert_eq!(r.tom_tat, "Phần 1.\n\nPhần 3.");
    assert_eq!(
        r.quyet_dinh,
        strings(&["Dùng Rust", "Release thứ Sáu", "Hoãn migration"])
    );
    assert_eq!(
        r.viec_can_lam,
        vec![
            item("Viết test", Some("Đức"), Some("thứ Hai")),
            item("Fix bug login", Some("An"), None)
        ]
    );
    assert_eq!(r.cau_hoi_mo, strings(&["Ai review?"]));
    assert_eq!(r.chu_de, strings(&["Sprint", "CI"]));
}

#[test]
fn map_result_serde_roundtrip() {
    let v = expected_valid();
    let json = serde_json::to_string(&v).unwrap_or_default();
    assert_eq!(parse_map_result(&json).ok(), Some(v));
}

#[test]
fn parse_does_not_accept_nested_object_when_outer_is_invalid() {
    let raw = r#"{"quyet_dinh": {"x": 1}, "viec_can_lam": [{"viec": "x"}]}"#;
    assert!(parse_map_result(raw).is_err());
}

#[test]
fn parse_tolerates_null_fields() {
    let r = parse_map_result(
        r#"{"tom_tat": null, "quyet_dinh": null, "viec_can_lam": null, "cau_hoi_mo": null, "chu_de": null}"#,
    );
    assert_eq!(r, Ok(MapResult::default()));
}

#[test]
fn parse_tolerates_single_string_instead_of_list() {
    let r = parse_map_result(r#"{"tom_tat": "x", "quyet_dinh": "Dùng Rust", "chu_de": "CI"}"#);
    assert_eq!(
        r,
        Ok(MapResult {
            tom_tat: "x".into(),
            quyet_dinh: strings(&["Dùng Rust"]),
            chu_de: strings(&["CI"]),
            ..Default::default()
        })
    );
}

#[test]
fn parse_tolerates_plain_string_action_items() {
    let r = parse_map_result(
        r#"{"viec_can_lam": ["Viết test", {"viec": "Fix bug", "han": "thứ Hai"}]}"#,
    );
    assert_eq!(
        r.map(|m| m.viec_can_lam),
        Ok(vec![
            item("Viết test", None, None),
            item("Fix bug", None, Some("thứ Hai"))
        ])
    );
    let single = parse_map_result(r#"{"viec_can_lam": "Viết test"}"#);
    assert_eq!(
        single.map(|m| m.viec_can_lam),
        Ok(vec![item("Viết test", None, None)])
    );
}

#[test]
fn parse_rejects_oversized_input() {
    let raw = format!("{{\"tom_tat\": \"{}\"}}", "a".repeat(MAX_LLM_OUTPUT_BYTES));
    assert_eq!(
        parse_map_result(&raw),
        Err(CoreError::TooLarge {
            limit: MAX_LLM_OUTPUT_BYTES
        })
    );
}

#[test]
fn parse_gives_up_after_max_candidates() {
    let mut raw = "{".repeat(MAX_JSON_CANDIDATES);
    raw.push_str(VALID);
    assert!(parse_map_result(&raw).is_err());
    let mut ok = "{".repeat(MAX_JSON_CANDIDATES - 1);
    ok.push_str(VALID);
    assert_eq!(parse_map_result(&ok), Ok(expected_valid()));
}

#[test]
fn parse_error_message_does_not_contain_input() {
    let raw = r#"{"quyet_dinh": {"mật khẩu": "hunter2"}}"#;
    let msg = parse_map_result(raw)
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(!msg.is_empty());
    assert!(
        !msg.contains("hunter2") && !msg.contains("mật khẩu"),
        "{msg}"
    );
}

#[test]
fn agreed_items_lose_a_leading_da_chot() {
    let r = clean(MapResult {
        noi_dung: vec![TopicNotes {
            chu_de: "Discount".into(),
            chot: vec![
                "Đã chốt mức discount là 5%".into(),
                "Thống nhất: ghi ĐVT là bộ".into(),
                "Chốt".into(),
                "Giảm 5% từ Q1".into(),
            ],
            ..Default::default()
        }],
        ..Default::default()
    });
    assert_eq!(
        r.noi_dung[0].chot,
        [
            "Mức discount là 5%",
            "Ghi ĐVT là bộ",
            "Chốt",
            "Giảm 5% từ Q1"
        ]
    );
}

#[test]
fn placeholder_owner_and_deadline_become_none() {
    let r = clean(MapResult {
        viec_can_lam: vec![
            item("Sửa logic", Some("null"), Some("Không rõ.")),
            item("Gửi báo giá", Some("Anh Trung"), Some("thứ 6")),
        ],
        ..Default::default()
    });
    assert_eq!(r.viec_can_lam[0], item("Sửa logic", None, None));
    assert_eq!(
        r.viec_can_lam[1],
        item("Gửi báo giá", Some("Anh Trung"), Some("thứ 6"))
    );
}

#[test]
fn a_hollow_consolidation_falls_back_to_the_merged_parts() {
    // seen with qwen3:8b on a 90-minute meeting: the reduce call kept only the topic
    let merged = MapResult {
        tom_tat: "Bàn về extend ổ đĩa và quota.".into(),
        quyet_dinh: strings(&["Các team tích hợp check quota"]),
        chu_de: strings(&["Extend ổ đĩa", "Quota storage"]),
        noi_dung: vec![TopicNotes {
            chu_de: "Extend ổ đĩa".into(),
            y: strings(&["Hợp đồng quyết định có extend được không"]),
            chot: vec![],
        }],
        ..Default::default()
    };
    let hollow = MapResult {
        chu_de: strings(&["Quy trình extend ổ đĩa"]),
        ..Default::default()
    };
    assert_eq!(keep_consolidated(hollow, merged.clone()), merged);
}

#[test]
fn a_consolidation_keeps_its_wording_and_gets_lost_fields_back() {
    let merged = MapResult {
        tom_tat: "a. b.".into(),
        quyet_dinh: strings(&["Chốt A"]),
        cau_hoi_mo: strings(&["Hỏi B?"]),
        chu_de: strings(&["X"]),
        ..Default::default()
    };
    let reduced = MapResult {
        tom_tat: "Tóm gọn.".into(),
        quyet_dinh: strings(&["Chốt A gọn"]),
        chu_de: strings(&["X gọn"]),
        ..Default::default()
    };
    let kept = keep_consolidated(reduced, merged);
    assert_eq!(kept.tom_tat, "Tóm gọn.");
    assert_eq!(kept.quyet_dinh, strings(&["Chốt A gọn"]));
    assert_eq!(kept.chu_de, strings(&["X gọn"]));
    assert_eq!(kept.cau_hoi_mo, strings(&["Hỏi B?"]));
}
