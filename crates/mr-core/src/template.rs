//! Note templates: the kind of meeting changes the LLM guidance and adds one
//! section to the note.

use serde::{Deserialize, Serialize};

use crate::transcript::SpeakerNames;

/// Kind of meeting, chosen by the user.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingType {
    #[default]
    General,
    Standup,
    OneOnOne,
    RequirementReview,
    Customer,
}

impl MeetingType {
    pub const ALL: [MeetingType; 5] = [
        MeetingType::General,
        MeetingType::Standup,
        MeetingType::OneOnOne,
        MeetingType::RequirementReview,
        MeetingType::Customer,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MeetingType::General => "Chung",
            MeetingType::Standup => "Daily standup",
            MeetingType::OneOnOne => "1-1",
            MeetingType::RequirementReview => "Review yêu cầu",
            MeetingType::Customer => "Gặp khách hàng",
        }
    }

    /// Extra instruction for the LLM, if any.
    pub fn guidance(self) -> Option<&'static str> {
        match self {
            MeetingType::General => None,
            MeetingType::Standup => Some(
                "Đây là daily standup: \"tom_tat\" nêu ngắn gọn mỗi người đã làm gì và sẽ làm gì; \
\"muc_rieng\" liệt kê các vướng mắc (blocker) được nêu ra.",
            ),
            MeetingType::OneOnOne => Some(
                "Đây là buổi 1-1: \"muc_rieng\" liệt kê các phản hồi, mong muốn và định hướng phát triển được nêu ra.",
            ),
            MeetingType::RequirementReview => Some(
                "Đây là buổi review yêu cầu: \"muc_rieng\" liệt kê các yêu cầu, tiêu chí chấp nhận \
(acceptance criteria) và thay đổi phạm vi được chốt hoặc còn tranh luận.",
            ),
            MeetingType::Customer => Some(
                "Đây là buổi gặp khách hàng: \"muc_rieng\" liệt kê các yêu cầu, vấn đề và cam kết với khách hàng.",
            ),
        }
    }

    /// Heading of the template's extra note section, if any.
    pub fn extra_heading(self) -> Option<&'static str> {
        match self {
            MeetingType::General => None,
            MeetingType::Standup => Some("Vướng mắc"),
            MeetingType::OneOnOne => Some("Phản hồi & phát triển"),
            MeetingType::RequirementReview => Some("Yêu cầu & tiêu chí chấp nhận"),
            MeetingType::Customer => Some("Yêu cầu của khách hàng"),
        }
    }
}

/// What shapes the summary besides the transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SummaryOptions {
    pub meeting_type: MeetingType,
    pub speakers: SpeakerNames,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_non_general_type_has_guidance_and_heading() {
        for t in MeetingType::ALL {
            assert_eq!(t.guidance().is_some(), t != MeetingType::General);
            assert_eq!(t.extra_heading().is_some(), t != MeetingType::General);
        }
        let json = serde_json::to_string(&MeetingType::RequirementReview).unwrap();
        assert_eq!(json, "\"requirement_review\"");
    }
}
