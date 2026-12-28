use crate::descriptors::{
    event_descriptor_loop_truncated_diagnostic, parse_event_descriptors, DescriptorDiagnostic,
    DescriptorParseStatus, EventDescriptors, TruncatedDescriptorLoop,
};
use crate::sections::parse_section_header;

pub const H_EIT_PID: u16 = 0x0012;
pub const M_EIT_PID: u16 = 0x0026;
pub const L_EIT_PID: u16 = 0x0027;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EitScope {
    PresentFollowingActual,
    PresentFollowingOther,
    ScheduleActual,
    ScheduleOther,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EitTimingState {
    Defined,
    UndefinedTime,
    BothTimingUndefined,
    MalformedTiming,
}

impl EitTimingState {
    pub fn has_stable_identity(self) -> bool {
        matches!(self, Self::Defined | Self::UndefinedTime)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Defined => "DEFINED",
            Self::UndefinedTime => "UNDEFINED_TIME",
            Self::BothTimingUndefined => "BOTH_TIMING_UNDEFINED",
            Self::MalformedTiming => "MALFORMED_TIMING",
        }
    }
}

impl EitScope {
    pub fn as_str(self) -> &'static str {
        match self {
            EitScope::PresentFollowingActual => "present_following_actual",
            EitScope::PresentFollowingOther => "present_following_other",
            EitScope::ScheduleActual => "schedule_actual",
            EitScope::ScheduleOther => "schedule_other",
            EitScope::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EitEvent {
    pub pid: u16,
    pub diagnostics: Vec<EitEventDiagnostic>,
    pub table_id: u8,
    pub version: u8,
    pub section_number: u8,
    pub last_section_number: u8,
    pub scope: EitScope,
    pub service_id: u16,
    pub transport_stream_id: u16,
    pub original_network_id: u16,
    pub event_id: u16,
    pub timing_state: EitTimingState,
    pub raw_start_time: [u8; 5],
    pub raw_duration: [u8; 3],
    pub start_time_millis: i64,
    pub duration_millis: i64,
    pub free_ca_mode: bool,
    pub descriptors: EventDescriptors,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct EitStableEventIdentity {
    pub original_network_id: u16,
    pub transport_stream_id: u16,
    pub service_id: u16,
    pub event_id: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EitEventDiagnostic {
    pub event_identity: Option<EitStableEventIdentity>,
    pub parse_status: DescriptorParseStatus,
    pub reason: String,
    pub descriptor_diagnostics: Vec<DescriptorDiagnostic>,
    pub malformed_descriptor_count: usize,
}

pub fn classify_table_id(table_id: u8) -> EitScope {
    match table_id {
        0x4e => EitScope::PresentFollowingActual,
        0x4f => EitScope::PresentFollowingOther,
        0x50..=0x5f => EitScope::ScheduleActual,
        0x60..=0x6f => EitScope::ScheduleOther,
        _ => EitScope::Unknown,
    }
}

#[derive(Default)]
pub struct EitSectionFacts {
    pub events: Vec<EitEvent>,
    pub event_loop_complete: bool,
}

pub fn parse_eit_section(pid: u16, section: &[u8]) -> Vec<EitEvent> {
    parse_eit_section_facts(pid, section).events
}

pub fn parse_eit_section_facts(pid: u16, section: &[u8]) -> EitSectionFacts {
    let Some(header) = parse_section_header(section) else {
        return EitSectionFacts::default();
    };
    if !(0x4e..=0x6f).contains(&header.table_id)
        || header.total_length > section.len()
        || header.section_length < 4
    {
        return EitSectionFacts::default();
    }
    let body_end = 3 + header.section_length - 4;
    if section.len() < 14 || body_end < 14 {
        return EitSectionFacts::default();
    }
    let service_id = u16_at(section, 3);
    let tsid = u16_at(section, 8);
    let onid = u16_at(section, 10);
    let scope = classify_table_id(header.table_id);
    let mut out = Vec::new();
    let mut cursor = 14usize;
    while cursor + 12 <= body_end {
        let event_id = u16_at(section, cursor);
        let mut raw_start_time = [0u8; 5];
        raw_start_time.copy_from_slice(&section[cursor + 2..cursor + 7]);
        let mut raw_duration = [0u8; 3];
        raw_duration.copy_from_slice(&section[cursor + 7..cursor + 10]);
        let (timing_state, start, duration) = classify_timing(section, cursor + 2, cursor + 7);
        let free_ca_mode = (section[cursor + 10] & 0x10) != 0;
        let desc_len =
            (((section[cursor + 10] & 0x0f) as usize) << 8) | section[cursor + 11] as usize;
        let desc_start = cursor + 12;
        let Some(desc_end) = desc_start.checked_add(desc_len) else {
            break;
        };
        let descriptor_truncated = desc_end > body_end;
        // CRC手前の受信範囲だけを共通parserへ渡し、読める記述子事実を保持する。
        let available = &section[desc_start..desc_end.min(body_end)];
        let mut descriptors = parse_event_descriptors(available, onid);
        if descriptor_truncated {
            descriptors.truncated_loop = Some(TruncatedDescriptorLoop {
                declared_length: desc_len,
                raw_bytes: available.to_vec(),
            });
            descriptors
                .diagnostics
                .push(event_descriptor_loop_truncated_diagnostic(
                    desc_start,
                    desc_len,
                    body_end.saturating_sub(desc_start),
                    &section[desc_start..body_end],
                ));
        }
        let identity = timing_state
            .has_stable_identity()
            .then_some(EitStableEventIdentity {
                original_network_id: onid,
                transport_stream_id: tsid,
                service_id,
                event_id,
            });
        let mut diagnostics = Vec::new();
        if timing_state == EitTimingState::MalformedTiming {
            diagnostics.push(EitEventDiagnostic {
                event_identity: None,
                parse_status: DescriptorParseStatus::InvalidSequence,
                reason: "EITの開始時刻または継続時間に不正なBCD・時刻欄があります".to_string(),
                malformed_descriptor_count: 0,
                descriptor_diagnostics: Vec::new(),
            });
        }
        for diagnostic in &descriptors.diagnostics {
            diagnostics.push(EitEventDiagnostic {
                event_identity: identity,
                parse_status: diagnostic.parse_status,
                reason: diagnostic.message.clone(),
                malformed_descriptor_count: usize::from(
                    diagnostic.parse_status.is_structural_error(),
                ),
                descriptor_diagnostics: vec![diagnostic.clone()],
            });
        }
        out.push(EitEvent {
            pid,
            diagnostics,
            table_id: header.table_id,
            version: header.version.unwrap_or(0),
            section_number: header.section_number.unwrap_or(0),
            last_section_number: header.last_section_number.unwrap_or(0),
            scope,
            service_id,
            transport_stream_id: tsid,
            original_network_id: onid,
            event_id,
            timing_state,
            raw_start_time,
            raw_duration,
            start_time_millis: start.unwrap_or(0),
            duration_millis: duration.unwrap_or(0),
            free_ca_mode,
            descriptors,
        });
        if descriptor_truncated {
            break;
        }
        cursor = desc_end;
    }
    EitSectionFacts {
        events: out,
        event_loop_complete: cursor == body_end,
    }
}

pub(crate) fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}
fn decode_bcd2(v: u8) -> Option<i32> {
    let hi = (v >> 4) & 0x0f;
    let lo = v & 0x0f;
    (hi <= 9 && lo <= 9).then_some((hi as i32) * 10 + lo as i32)
}
pub(crate) fn classify_timing(
    bytes: &[u8],
    start_offset: usize,
    duration_offset: usize,
) -> (EitTimingState, Option<i64>, Option<i64>) {
    let start_undefined = bytes[start_offset..start_offset + 5]
        .iter()
        .all(|byte| *byte == 0xff);
    let duration_undefined = bytes[duration_offset..duration_offset + 3]
        .iter()
        .all(|byte| *byte == 0xff);
    if start_undefined && duration_undefined {
        return (EitTimingState::BothTimingUndefined, None, None);
    }
    if start_undefined || duration_undefined {
        let start = (!start_undefined)
            .then(|| decode_mjd_bcd_millis(bytes, start_offset))
            .flatten();
        let duration = (!duration_undefined)
            .then(|| decode_duration_millis(bytes, duration_offset))
            .flatten();
        if (!start_undefined && start.is_none()) || (!duration_undefined && duration.is_none()) {
            return (EitTimingState::MalformedTiming, start, duration);
        }
        return (EitTimingState::UndefinedTime, start, duration);
    }
    let start = decode_mjd_bcd_millis(bytes, start_offset);
    let duration = decode_duration_millis(bytes, duration_offset);
    if start.is_none() || duration.is_none() {
        (EitTimingState::MalformedTiming, start, duration)
    } else {
        (EitTimingState::Defined, start, duration)
    }
}
fn decode_duration_millis(bytes: &[u8], offset: usize) -> Option<i64> {
    let h = decode_bcd2(bytes[offset])?;
    let m = decode_bcd2(bytes[offset + 1])?;
    let s = decode_bcd2(bytes[offset + 2])?;
    if m > 59 || s > 59 {
        return None;
    }
    Some(((h * 3600 + m * 60 + s) as i64) * 1000)
}
fn decode_mjd_bcd_millis(bytes: &[u8], offset: usize) -> Option<i64> {
    let mjd = u16_at(bytes, offset) as i32;
    if mjd == 0xffff {
        return None;
    }
    let (year, month, day) = mjd_to_ymd(mjd);
    let h = decode_bcd2(bytes[offset + 2])?;
    let m = decode_bcd2(bytes[offset + 3])?;
    let s = decode_bcd2(bytes[offset + 4])?;
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    Some(civil_to_unix_millis(year, month, day, h, m, s) - 9 * 60 * 60 * 1000)
}
fn mjd_to_ymd(mjd: i32) -> (i32, i32, i32) {
    let jd = mjd + 2400001;
    let mut l = jd + 68569;
    let n = 4 * l / 146097;
    l -= (146097 * n + 3) / 4;
    let i = 4000 * (l + 1) / 1461001;
    l = l - 1461 * i / 4 + 31;
    let j = 80 * l / 2447;
    let day = l - 2447 * j / 80;
    l = j / 11;
    let month = j + 2 - 12 * l;
    let year = 100 * (n - 49) + i + l;
    (year, month, day)
}
fn civil_to_unix_millis(
    year: i32,
    month: i32,
    day: i32,
    hour: i32,
    minute: i32,
    second: i32,
) -> i64 {
    let y = year - (month <= 2) as i32;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    ((days as i64) * 86400 + (hour as i64) * 3600 + (minute as i64) * 60 + second as i64) * 1000
}

#[cfg(test)]
mod eit_scope_contract_tests {
    use super::{classify_table_id, parse_eit_section_facts, EitScope, H_EIT_PID};
    use crate::descriptors::{event_provider_fields, DescriptorParseStatus};
    use crate::sections::{crc32_mpeg, section_crc_valid};

    #[test]
    fn classifies_eit_scope_from_arib_table_identity_only() {
        assert_eq!(classify_table_id(0x4e), EitScope::PresentFollowingActual);
        assert_eq!(classify_table_id(0x4f), EitScope::PresentFollowingOther);
        assert_eq!(classify_table_id(0x50), EitScope::ScheduleActual);
        assert_eq!(classify_table_id(0x5f), EitScope::ScheduleActual);
        assert_eq!(classify_table_id(0x60), EitScope::ScheduleOther);
        assert_eq!(classify_table_id(0x6f), EitScope::ScheduleOther);
        assert_eq!(classify_table_id(0x70), EitScope::Unknown);
    }

    fn short_event_section(title: &[u8], description: &[u8], onid: u16) -> Vec<u8> {
        let descriptor_length =
            u8::try_from(5 + title.len() + description.len()).expect("短形式記述子長は8ビット");
        let descriptors_loop_length = 2 + u16::from(descriptor_length);
        let section_length = 11 + 12 + descriptors_loop_length + 4;
        let mut section = vec![0x4e];
        section.extend_from_slice(&(0xf000 | section_length).to_be_bytes());
        section.extend_from_slice(b"\x00\x97\xc1\x00\x01\x40\x10");
        section.extend_from_slice(&onid.to_be_bytes());
        section.extend_from_slice(b"\x01\x4e");
        section.extend_from_slice(b"\x12\x34\xef\xd2\x14\x00\x00\x01\x00\x00");
        section.extend_from_slice(&descriptors_loop_length.to_be_bytes());
        section.extend([0x4d, descriptor_length]);
        section.extend_from_slice(b"jpn");
        section.push(title.len() as u8);
        section.extend_from_slice(title);
        section.push(description.len() as u8);
        section.extend_from_slice(description);
        section.extend(crc32_mpeg(&section).to_be_bytes());
        section
    }

    #[test]
    fn decodes_kanji_plane_designations_in_short_event_title() {
        let title = b"\x1b$;\x7a\x56\x0e7\x0f\x1b$9\x3f\x4d\xce\x1b$9\x3d\x77\x4a\x5b\x38\x6e\x3b\x4e\x0e#6";
        let section = short_event_section(title, b"\x0eEPG summary", 0x0004);
        assert!(section_crc_valid(&section));
        let facts = parse_eit_section_facts(H_EIT_PID, &section);
        assert!(facts.event_loop_complete);
        let [event] = facts.events.as_slice() else {
            panic!("expected one event");
        };
        let fields = event_provider_fields(&event.descriptors);
        assert_eq!(fields.title, "🈑7人の女弁護士#6");
        assert_eq!(fields.description, "EPG summary");
        assert!(event.diagnostics.is_empty());
    }

    #[test]
    fn short_event_title_preserves_graphics_after_an_invalid_control() {
        for (title, expected, reason) in [
            (&b"\x1b$* @?M"[..], "�人", "unsupported_escape"),
            (
                &b"\x0eA\x9b0 \x1b$9\x0f?M"[..],
                "A�人",
                "malformed_or_truncated_csi",
            ),
            (
                &b"\x0eA\x9b0 \x0eB"[..],
                "A�B",
                "malformed_or_truncated_csi",
            ),
            (
                &b"\x0eA\x9b0 fALT\x9b2 fX\x9b1 fB"[..],
                "A�B",
                "malformed_or_truncated_csi",
            ),
        ] {
            let section = short_event_section(title, b"", 0x0004);
            let facts = parse_eit_section_facts(H_EIT_PID, &section);
            assert!(facts.event_loop_complete);
            let [event] = facts.events.as_slice() else {
                panic!("番組情報は1件");
            };
            assert_eq!(event_provider_fields(&event.descriptors).title, expected);
            let [diagnostic] = event.descriptors.diagnostics.as_slice() else {
                panic!("文字列の診断は1件");
            };
            assert!(diagnostic.message.contains(reason));
        }
    }

    #[test]
    fn terrestrial_short_event_byte_limits_preserve_the_next_field() {
        let mut name = b"?M".to_vec();
        name.extend([0x0f; 94]);
        name.push(0xf4);
        let mut description = b"?M".to_vec();
        description.extend([0x0f; 190]);
        description.push(0xf4);
        let split_kanji = [[0x0f; 95].as_slice(), b"?M"].concat();
        for (name, description, expected_name, expected_description) in [
            (name.as_slice(), b"\x0eB".as_slice(), "人", "B"),
            (b"\x0eA".as_slice(), description.as_slice(), "A", "人"),
            (split_kanji.as_slice(), b"\x0eB".as_slice(), "", "B"),
        ] {
            let section = short_event_section(name, description, 0x7fe0);
            assert!(section_crc_valid(&section));
            let facts = parse_eit_section_facts(H_EIT_PID, &section);
            assert!(facts.event_loop_complete);
            let [event] = facts.events.as_slice() else {
                panic!("番組情報は1件");
            };
            let fields = event_provider_fields(&event.descriptors);
            assert_eq!(fields.title, expected_name);
            assert_eq!(fields.description, expected_description);
            assert!(event.diagnostics.is_empty());
        }
    }

    #[test]
    fn terrestrial_short_event_csi_diagnostics_depend_only_on_bytes_within_the_limit() {
        for (is_title, limit) in [(true, 96), (false, 192)] {
            for (csi, expected, count) in [(&b"\x9b0 "[..], "人", 0), (&b"\x9b1 f"[..], "人�", 1)]
            {
                let mut text = b"?M".to_vec();
                text.resize(limit - csi.len(), 0x0f);
                text.extend_from_slice(csi);
                text.push(0);
                for outside in 0..=u8::MAX {
                    text[limit] = outside;
                    let (title, description) = if is_title {
                        (text.as_slice(), b"\x0eB".as_slice())
                    } else {
                        (b"\x0eB".as_slice(), text.as_slice())
                    };
                    let section = short_event_section(title, description, 0x7fe0);
                    let facts = parse_eit_section_facts(H_EIT_PID, &section);
                    assert!(facts.event_loop_complete);
                    let [event] = facts.events.as_slice() else {
                        panic!("番組情報は1件");
                    };
                    let fields = event_provider_fields(&event.descriptors);
                    if is_title {
                        assert_eq!(fields.title, expected);
                        assert_eq!(fields.description, "B");
                    } else {
                        assert_eq!(fields.title, "B");
                        assert_eq!(fields.description, expected);
                    }
                    assert_eq!(event.diagnostics.len(), count);
                }
            }
        }
    }

    #[test]
    fn terrestrial_short_event_diagnostic_preview_stops_at_the_character_limit() {
        for (is_title, limit) in [(true, 40), (false, 80)] {
            for outside in [&b"\xa2"[..], b"\xa3", b"\x9b1 X", b"\x9b2 X"] {
                let mut text = b"?M".repeat(limit - 1);
                text.push(0xf4);
                text.extend_from_slice(outside);
                let (title, description) = if is_title {
                    (text.as_slice(), b"\x0eB".as_slice())
                } else {
                    (b"\x0eB".as_slice(), text.as_slice())
                };
                let section = short_event_section(title, description, 0x7fe0);
                let facts = parse_eit_section_facts(H_EIT_PID, &section);
                let [event] = facts.events.as_slice() else {
                    panic!("番組情報は1件");
                };
                let [diagnostic] = event.descriptors.diagnostics.as_slice() else {
                    panic!("未割当の診断は1件");
                };
                assert!(diagnostic.message.contains("input_prefix_hex:f4 code:GR"));
                assert!(diagnostic.raw_prefix.starts_with(&[0x4d]));
                let fields = event_provider_fields(&event.descriptors);
                let decoded = if is_title {
                    fields.title
                } else {
                    fields.description
                };
                assert_eq!(decoded, format!("{}�", "人".repeat(limit - 1)));
            }
        }
    }

    #[test]
    fn crc_eit_xcs_uses_remaining_width_before_substituting_the_unassigned_graphic() {
        for (is_title, limit) in [(true, 40), (false, 80)] {
            let mut text = vec![0xa2; limit - 1];
            text.extend_from_slice(b"\x89\x0eA\x8a\x0f$|\x9b0 f\x89\x0eZ\x8a\x0f\x9b1 f?M");
            let (title, description) = if is_title {
                (text.as_slice(), b"".as_slice())
            } else {
                (b"".as_slice(), text.as_slice())
            };
            let section = short_event_section(title, description, 0x7fe0);
            assert!(section_crc_valid(&section));
            let facts = parse_eit_section_facts(H_EIT_PID, &section);
            let [event] = facts.events.as_slice() else {
                panic!("番組情報は1件");
            };
            let fields = event_provider_fields(&event.descriptors);
            let decoded = if is_title {
                fields.title
            } else {
                fields.description
            };
            assert!(decoded.ends_with("AZ"), "{decoded}");
            let [diagnostic] = event.descriptors.diagnostics.as_slice() else {
                panic!("未割当の診断は1件");
            };
            assert!(diagnostic.message.contains("replacement_count=0"));
        }
    }

    #[test]
    fn crc_eit_xcs_diagnostic_preview_stops_inside_the_alternative() {
        for (is_title, limit) in [(true, 40), (false, 80)] {
            for outside in [0xa3, 0xa4] {
                for (mut text, visible, expected_prefix) in [
                    (b"?M".repeat(limit - 1), "あ", Some("f49b302066a2")),
                    (
                        [vec![0xa2; limit - 1], b"\x89\x0eA\x8a\x0f".to_vec()].concat(),
                        "A",
                        None,
                    ),
                ] {
                    text.extend_from_slice(b"\xf4\x9b0 f");
                    if visible == "あ" {
                        text.push(0xa2);
                    }
                    text.push(outside);
                    text.extend_from_slice(b"\x9b1 f\x89\x0eQ");
                    let (title, description) = if is_title {
                        (text.as_slice(), b"".as_slice())
                    } else {
                        (b"".as_slice(), text.as_slice())
                    };
                    let section = short_event_section(title, description, 0x7fe0);
                    assert!(section_crc_valid(&section));
                    let [event] = &parse_eit_section_facts(H_EIT_PID, &section).events[..] else {
                        panic!("番組情報は1件");
                    };
                    if let Some(expected_prefix) = expected_prefix {
                        let [diagnostic] = event.descriptors.diagnostics.as_slice() else {
                            panic!("表示された代替の未割当診断は1件");
                        };
                        assert!(diagnostic
                            .message
                            .contains(&format!("input_prefix_hex:{expected_prefix} code:GR")));
                    } else {
                        assert!(event.descriptors.diagnostics.is_empty());
                    }
                    let fields = event_provider_fields(&event.descriptors);
                    let decoded = if is_title {
                        fields.title
                    } else {
                        fields.description
                    };
                    assert!(decoded.ends_with(visible), "{decoded}");
                }
            }
        }
    }

    #[test]
    fn crc_eit_audio_xcs_cannot_resume_after_the_first_alternative_apr_exceeds_the_limit() {
        let mut descriptor = b"\xc4\0\xf2\x03\x01\x0f\xff\x4fjpn".to_vec();
        descriptor.extend_from_slice(b"\x0eA\rB\x0f$|\x9b0 f\r\x0eC\x0f\x9b1 f?M");
        descriptor[1] = (descriptor.len() - 2) as u8;
        for onid in [4, 0x7fe0] {
            let section = extended_event_section(onid, &descriptor);
            assert!(section_crc_valid(&section));
            let facts = parse_eit_section_facts(H_EIT_PID, &section);
            let [event] = facts.events.as_slice() else {
                panic!("番組情報は1件");
            };
            assert_eq!(event.descriptors.audio_components[0].text, "A\nB");
            assert!(event.descriptors.diagnostics[0]
                .message
                .contains("replacement_count=0"));
        }
    }

    #[test]
    fn terrestrial_short_event_display_limit_counts_control_and_graphic_replacements() {
        for (is_title, limit) in [(true, 40), (false, 80)] {
            for invalid in [&b"\x9b1 f"[..], b"\x1b$X", b"\x01", b"\xf4"] {
                let mut text = b"?M".repeat(limit - 1);
                text.extend_from_slice(invalid);
                text.extend_from_slice(b"\x0eB");
                let (title, description) = if is_title {
                    (text.as_slice(), b"".as_slice())
                } else {
                    (b"".as_slice(), text.as_slice())
                };
                let section = short_event_section(title, description, 0x7fe0);
                let facts = parse_eit_section_facts(H_EIT_PID, &section);
                let [event] = facts.events.as_slice() else {
                    panic!("番組情報は1件");
                };
                let fields = event_provider_fields(&event.descriptors);
                let decoded = if is_title {
                    fields.title
                } else {
                    fields.description
                };
                assert_eq!(decoded, format!("{}�", "人".repeat(limit - 1)));
                assert_eq!(event.diagnostics.len(), 1);
            }
        }
    }

    #[test]
    fn terrestrial_short_event_keeps_both_fields_at_their_display_limits() {
        let mut title = vec![0x0f; 10];
        title.extend(b"?M".repeat(40));
        let description = b"?M".repeat(80);
        let section = short_event_section(&title, &description, 0x7fe0);
        assert!(section_crc_valid(&section));
        let facts = parse_eit_section_facts(H_EIT_PID, &section);
        assert!(facts.event_loop_complete);
        let [event] = facts.events.as_slice() else {
            panic!("番組情報は1件");
        };
        let fields = event_provider_fields(&event.descriptors);
        assert_eq!(fields.title, "人".repeat(40));
        assert_eq!(fields.description, "人".repeat(80));
        assert!(event.diagnostics.is_empty());
    }

    #[test]
    fn terrestrial_short_event_counts_standard_and_middle_size_in_arib_units() {
        let mut composed_name = b"?M".repeat(39);
        composed_name.extend_from_slice(b"\x24\x77\xf4");
        let expected_composed_name = format!("{}か\u{309a}", "人".repeat(39));
        let middle_size = [b"\x89\x0e".as_slice(), &[b'A'; 81]].concat();
        let expected_middle_size = "A".repeat(80);
        let description = b"?M".repeat(81);
        let expected_description = "人".repeat(80);
        for (name, description, expected_name, expected_description) in [
            (
                composed_name.as_slice(),
                b"".as_slice(),
                expected_composed_name.as_str(),
                "",
            ),
            (
                middle_size.as_slice(),
                b"".as_slice(),
                expected_middle_size.as_str(),
                "",
            ),
            (
                b"\x0eA".as_slice(),
                description.as_slice(),
                "A",
                expected_description.as_str(),
            ),
        ] {
            let section = short_event_section(name, description, 0x7fe0);
            let facts = parse_eit_section_facts(H_EIT_PID, &section);
            assert!(facts.event_loop_complete);
            let [event] = facts.events.as_slice() else {
                panic!("番組情報は1件");
            };
            let fields = event_provider_fields(&event.descriptors);
            assert_eq!(fields.title, expected_name);
            assert_eq!(fields.description, expected_description);
            assert!(event.diagnostics.is_empty());
        }
    }

    fn extended_event_section(onid: u16, descriptors: &[u8]) -> Vec<u8> {
        let title_section = short_event_section(b"\x0eA", b"", onid);
        let mut bytes = title_section[..26].to_vec();
        bytes[24..26].copy_from_slice(&(descriptors.len() as u16).to_be_bytes());
        bytes.extend_from_slice(descriptors);
        let section_length = 0xf000 | (bytes.len() as u16 + 1);
        bytes[1..3].copy_from_slice(&section_length.to_be_bytes());
        bytes.extend_from_slice(&crc32_mpeg(&bytes).to_be_bytes());
        bytes
    }

    #[test]
    fn crc_eit_preserves_unknown_detail_authority_and_ignores_empty_short_fallbacks() {
        use crate::descriptors::extended_item;
        let empty_short = b"\x4d\x05\x00\x00\x00\x00\x00";
        let recoverable_short = b"\x4d\x0c\xff\xff\xff\x05\x1b\x24\x39?M\x02\x0eB";
        let english = extended_item(0, b"eng", b"\x0eA", b"\x0eB");
        let japanese = extended_item(0, b"jpn", b"\x0eC", b"\x0eD");
        let unknown = extended_item(0, b"\0\0\0", b"\x0eE", b"\x0eF");
        let ambiguous = extended_item(0, b"\xff\xff\xff", b"\x0eG", b"\x0eH");
        for onid in [0x0004, 0x7fe0] {
            let decode = |descriptors: &[u8]| {
                let facts =
                    parse_eit_section_facts(H_EIT_PID, &extended_event_section(onid, descriptors));
                assert!(facts.event_loop_complete);
                facts.events.into_iter().next().unwrap().descriptors
            };
            for order in [
                [&empty_short[..], &recoverable_short[..]],
                [&recoverable_short[..], &empty_short[..]],
            ] {
                let decoded = decode(&order.concat());
                assert_eq!(
                    (decoded.title.as_str(), decoded.description.as_str()),
                    ("人", "B")
                );
            }
            let decoded = decode(&[&empty_short[..], english.as_slice()].concat());
            assert!(decoded.short_events.is_empty());
            assert_eq!(decoded.extended_items[0].language_code, "eng");
            for (wire, unknown_language, expected_count) in [
                ([unknown.as_slice(), ambiguous.as_slice()].concat(), true, 0),
                ([unknown.as_slice(), japanese.as_slice()].concat(), true, 1),
                (unknown.clone(), true, 1),
                (Vec::new(), false, 0),
            ] {
                let decoded = decode(&wire);
                assert_eq!(decoded.unknown_extended_language, unknown_language);
                assert_eq!(decoded.extended_items.len(), expected_count);
            }
        }
    }

    #[test]
    fn extended_item_internal_length_is_structural_but_missing_continuation_is_not() {
        use crate::{descriptors::extended_item, eit_instances::EitInstances};
        use std::time::Instant;
        let english = extended_item(0, b"eng", b"\x0eA", b"\x0eB");
        let missing = extended_item(0, b"jpn", b"", b"\x0eC");
        let mut broken = extended_item(0, b"jpn", b"\x0eA", b"\x0eB");
        broken[10] = 3; // item_length: 2 -> 3, 外枠・項目領域長・text_length は変更しない。
        for onid in [4, 0x7fe0] {
            for (japanese, expected_safe) in [(&broken, false), (&missing, true)] {
                for order in [[japanese, &english], [&english, japanese]] {
                    let descriptors = [order[0].as_slice(), order[1].as_slice()].concat();
                    let mut section = extended_event_section(onid, &descriptors);
                    section.truncate(section.len() - 4);
                    let mut next = extended_event_section(onid, b"\x4d\x07jpn\x02\x0eD\x00");
                    next[14..16].copy_from_slice(&[0x12, 0x35]);
                    section.extend_from_slice(&next[14..next.len() - 4]);
                    let section_length = 0xf000 | (section.len() as u16 + 1);
                    section[1..3].copy_from_slice(&section_length.to_be_bytes());
                    section.extend_from_slice(&crc32_mpeg(&section).to_be_bytes());
                    let facts = parse_eit_section_facts(H_EIT_PID, &section);
                    assert_eq!(facts.events.len(), 2);
                    assert_eq!(
                        facts.events[0].descriptors.extended_items[0].language_code,
                        "eng"
                    );
                    assert_eq!(facts.events[1].descriptors.title, "D");
                    assert_eq!(
                        facts.events[0]
                            .diagnostics
                            .iter()
                            .any(|d| d.parse_status == DescriptorParseStatus::MalformedLength),
                        !expected_safe
                    );
                    let mut store = EitInstances::default();
                    store.ingest_at(H_EIT_PID, &section, Instant::now(), 0);
                    assert_eq!(
                        store.states()[0].safe_sections,
                        if expected_safe { vec![0] } else { vec![] }
                    );
                }
            }
        }
    }

    #[test]
    fn invalid_component_fields_do_not_publish_their_text() {
        let video = b"\x50\x08\xf1\xb3\x01jpn\x0eB";
        let audio = b"\xc4\x0b\xf2\x03\x10\x0f\xff\x4feng\x0eB";
        for onid in [0x0004, 0x7fe0] {
            for (invalid, valid) in [
                (&b"\x50\x0b\xff\xb3\x00jpn\x1b$9?M"[..], video.as_slice()),
                (
                    &b"\xc4\x0e\xff\x03\x10\x0f\xff\x4feng\x1b$9?M"[..],
                    audio.as_slice(),
                ),
                (
                    &b"\xc4\x0e\xf2\x03\x10\xff\xff\x4feng\x1b$9?M"[..],
                    audio.as_slice(),
                ),
            ] {
                let bytes = extended_event_section(onid, &[invalid, valid].concat());
                let facts = parse_eit_section_facts(H_EIT_PID, &bytes);
                assert!(facts.event_loop_complete);
                let [event] = facts.events.as_slice() else {
                    panic!("後続の有効な記述子を含む番組は公開される");
                };
                if invalid[0] == 0x50 {
                    let [component] = event.descriptors.components.as_slice() else {
                        panic!("有効な映像記述子は1件");
                    };
                    assert_eq!(component.text, "B");
                } else {
                    let [component] = event.descriptors.audio_components.as_slice() else {
                        panic!("有効な音声記述子は1件");
                    };
                    assert_eq!(component.text, "B");
                }
                let [diagnostic] = event.descriptors.diagnostics.as_slice() else {
                    panic!("無効な固定欄の診断は1件");
                };
                assert_eq!(
                    diagnostic.parse_status,
                    DescriptorParseStatus::UnsupportedValue
                );
                assert_eq!(diagnostic.raw_prefix, invalid);
            }
        }
    }

    #[test]
    fn missing_audio_language_is_structural_even_with_an_invalid_stream() {
        use crate::eit_instances::EitInstances;
        use std::time::Instant;

        let title = b"\x4d\x07jpn\x02\x0eA\x00";
        for onid in [0x0004, 0x7fe0] {
            for (content, stream_type) in [(0x22, 0x0f), (0x20, 0x0f), (0x22, 0xff)] {
                let body = [
                    content,
                    3,
                    8,
                    stream_type,
                    0,
                    0x80,
                    b'j',
                    b'p',
                    b'n',
                    b'e',
                    b'n',
                    b'g',
                ];
                for len in 8..=12 {
                    let descriptors = [title.as_slice(), &[0xc4, len as u8], &body[..len]].concat();
                    let first = extended_event_section(onid, &descriptors);
                    let mut second = first[..14].to_vec();
                    second[2] = 15;
                    second[6] = 1;
                    second.extend(crc32_mpeg(&second).to_be_bytes());
                    let facts = parse_eit_section_facts(H_EIT_PID, &first);
                    let expected_status = if len < 12 {
                        Some(DescriptorParseStatus::MalformedLength)
                    } else if content == 0x22 && stream_type == 0x0f {
                        None
                    } else {
                        Some(DescriptorParseStatus::UnsupportedValue)
                    };
                    assert_eq!(
                        facts.events[0].diagnostics.first().map(|d| d.parse_status),
                        expected_status
                    );

                    let now = Instant::now();
                    let mut store = EitInstances::default();
                    store.ingest_at(H_EIT_PID, &first, now, 0);
                    store.ingest_at(H_EIT_PID, &second, now, 1);
                    let states = store.states();
                    assert!(states[0].complete);
                    let safe = if len < 12 { &[1][..] } else { &[0, 1][..] };
                    assert_eq!(states[0].safe_sections, safe);
                }
            }
        }
    }

    #[test]
    fn extended_item_limits_follow_the_originating_network() {
        use crate::descriptors::extended_item;
        for (onid, limit) in [
            (0x0004u16, 200),
            (0x0006, 200),
            (0x0007, 200),
            (0x7fe0, 220),
        ] {
            let width_boundary = [b"\x0e".as_slice(), &[b'A'; 16]].concat();
            let byte_boundary = [[0x0f; 14].as_slice(), b"?M\xf4"].concat();
            for (item_name, expected) in [(width_boundary, "AAAAAAAA"), (byte_boundary, "人")] {
                for oversized in [false, true] {
                    let mut head = vec![0x0f; limit - 1 + usize::from(oversized)];
                    head.push(0x3f);
                    let mut tail = vec![0x4d];
                    tail.extend(vec![0x0f; limit - 1]);
                    tail.push(b'?');
                    let descriptors = [
                        extended_item(0x01, b"jpn", &item_name, &head),
                        extended_item(0x11, b"jpn", b"", &tail),
                    ]
                    .concat();
                    let bytes = extended_event_section(onid, &descriptors);
                    let facts = parse_eit_section_facts(H_EIT_PID, &bytes);
                    assert!(facts.event_loop_complete);
                    let descriptors = &facts.events[0].descriptors;
                    if oversized {
                        assert!(descriptors.extended_items.is_empty());
                        assert!(descriptors.incomplete_extended_languages.contains("jpn"));
                    } else {
                        assert_eq!(descriptors.extended_items[0].item_description, expected);
                        assert_eq!(descriptors.extended_items[0].item_text, "人");
                        assert!(descriptors.incomplete_extended_languages.is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn satellite_item_xcs_overflow_leaves_the_continuation_diagnostic() {
        use crate::descriptors::extended_item;
        let tail = [b"\x9b0 f\xa2\x9b1 f".as_slice(), &[0xa2; 99], b"\xf4"].concat();
        for onid in [4, 6, 7] {
            for last in [0xa2, 0xf4] {
                let mut head = vec![0xa2; 100];
                head.push(last);
                let bytes = extended_event_section(
                    onid,
                    &[
                        extended_item(0x01, b"jpn", b"\x0eA", &head),
                        extended_item(0x11, b"jpn", b"", &tail),
                    ]
                    .concat(),
                );
                assert!(section_crc_valid(&bytes));
                let facts = parse_eit_section_facts(H_EIT_PID, &bytes);
                let decoded = &facts.events[0].descriptors;
                assert!(decoded.incomplete_extended_languages.contains("jpn"));
                assert!(decoded.extended_items.is_empty());
                assert!(
                    decoded.diagnostics.iter().any(|diagnostic| {
                        diagnostic.message.contains("offset:209")
                            && diagnostic.message.contains("replacement_count=1")
                            && !diagnostic.message.contains("offset:100 ")
                    }),
                    "{:?}",
                    decoded.diagnostics
                );
            }
        }
    }

    #[test]
    fn satellite_item_suppresses_overflow_without_losing_symbol_boundaries_or_state() {
        use crate::descriptors::extended_item;
        let hundredth = [b"?M".repeat(99).as_slice(), &[0xa2]].concat();
        for (head, tail, expected) in [
            (
                [hundredth.as_slice(), b"?"].concat(),
                &b"M\x0eB"[..],
                format!("{}あB", "人".repeat(99)),
            ),
            (
                [hundredth.as_slice(), b"\x19"].concat(),
                &b"\x22\x0eB"[..],
                format!("{}あB", "人".repeat(99)),
            ),
            (
                [hundredth.as_slice(), b"\x1d"].concat(),
                &b"\x22\x0eB"[..],
                format!("{}あB", "人".repeat(99)),
            ),
            (
                [b"?M".repeat(98).as_slice(), b"\xa2\xa2\xa2\x0e"].concat(),
                &b"B"[..],
                format!("{}ああB", "人".repeat(98)),
            ),
            (
                [
                    b"?M".repeat(95).as_slice(),
                    b"\xa2\xa2\xa2\xa2\xa2\x89\x0eA\x8a\x0f",
                ]
                .concat(),
                &b"?M"[..],
                format!("{}あああああ人", "人".repeat(95)),
            ),
            (
                [[0xa2; 100].as_slice(), b"\x1b$X\x0e"].concat(),
                &b"B"[..],
                format!("{}B", "あ".repeat(100)),
            ),
            (
                [[0xa2; 100].as_slice(), b"\x9b1 f\x0e"].concat(),
                &b"B"[..],
                format!("{}B", "あ".repeat(100)),
            ),
        ] {
            let descriptors = [
                extended_item(0x01, b"jpn", b"\x0eA", &head),
                extended_item(0x11, b"jpn", b"", tail),
            ]
            .concat();
            let bytes = extended_event_section(0x0004, &descriptors);
            let facts = parse_eit_section_facts(H_EIT_PID, &bytes);
            assert!(facts.event_loop_complete);
            let descriptors = &facts.events[0].descriptors;
            assert!(descriptors.diagnostics.is_empty());
            assert!(descriptors.incomplete_extended_languages.is_empty());
            assert_eq!(descriptors.extended_items[0].item_text, expected);
        }
    }

    #[test]
    fn clipped_item_symbol_does_not_consume_continuation_width() {
        use crate::descriptors::extended_item;
        let near_width_limit =
            [[0xa2; 199].as_slice(), b"\x89\x0eA\x8a", &[0x0f; 16], b"?M"].concat();
        for (onid, head, tail, expected) in [
            (
                0x7fe0,
                near_width_limit,
                &b"\x89\x0eB"[..],
                format!("{}AB", "あ".repeat(199)),
            ),
            (
                0x7fe0,
                [b"?M".as_slice(), &[0x0f; 217], b"?M"].concat(),
                &b"?M"[..],
                "人人".to_string(),
            ),
            (
                0x0004,
                [b"?M".as_slice(), &[0x0f; 197], b"?M"].concat(),
                &b"?M"[..],
                "人人".to_string(),
            ),
        ] {
            let first = extended_item(0x01, b"jpn", b"\x0eA", &head);
            let second = extended_item(0x11, b"jpn", b"", tail);
            for descriptors in [
                [first.as_slice(), &second].concat(),
                [second.as_slice(), &first].concat(),
            ] {
                let bytes = extended_event_section(onid, &descriptors);
                let facts = parse_eit_section_facts(H_EIT_PID, &bytes);
                let descriptors = &facts.events[0].descriptors;
                assert!(descriptors.diagnostics.is_empty());
                assert!(descriptors.incomplete_extended_languages.is_empty());
                assert_eq!(descriptors.extended_items[0].item_text, expected);
            }
        }
    }

    #[test]
    fn decodes_middle_size_two_byte_alphanumerics_and_space_in_eit() {
        let title = b"\x0eX\x0f\x89\x23\x41\x21\x21\x23\x32\x8a\x23\x42";
        let section = short_event_section(title, b"\x0eEPG summary", 0x0004);
        assert!(section_crc_valid(&section));
        let facts = parse_eit_section_facts(H_EIT_PID, &section);
        assert!(facts.event_loop_complete);
        let [event] = facts.events.as_slice() else {
            panic!("expected one event");
        };
        let fields = event_provider_fields(&event.descriptors);
        assert_eq!(fields.title, "XA 2Ｂ");
        assert_eq!(fields.description, "EPG summary");
        assert!(event.diagnostics.is_empty());
    }
}
