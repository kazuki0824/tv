use std::borrow::Cow;

use crate::arib_string::{
    decode_arib_string_lossy, decode_arib_string_lossy_with_limits, decode_arib_string_with_limits,
    AribStringDecodeDiagnostic, AribTextLimits,
};
use crate::provider_data::{DescriptorDiagnosticV1, DescriptorScopeV1, SectionScopeV1};
use crate::service_discovery::is_satellite_original_network;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventDescriptors {
    pub truncated_loop: Option<TruncatedDescriptorLoop>,
    pub diagnostics: Vec<DescriptorDiagnostic>,
    pub title: String,
    /// short_event_descriptor.text。TvProvider の SHORT_DESCRIPTION に対応する。
    pub description: String,
    pub short_events: Vec<ShortEventText>,
    pub incomplete_extended_languages: std::collections::BTreeSet<String>,
    pub unknown_extended_language: bool,
    pub contents: Vec<ContentDescriptorItem>,
    pub components: Vec<ComponentDescriptor>,
    pub audio_components: Vec<AudioComponentDescriptor>,
    pub parental_ratings: Vec<ParentalRating>,
    pub parental_rating_descriptors: Vec<ParentalRatingDescriptor>,
    pub series: Vec<SeriesDescriptor>,
    pub event_groups: Vec<EventGroupDescriptor>,
    pub component_groups: Vec<ComponentGroupDescriptor>,
    pub linkages: Vec<LinkageDescriptor>,
    pub extended_items: Vec<ExtendedEventItem>,
    pub unknown: Vec<(u8, Vec<u8>)>,
}

/// section境界で切れたevent loopの受信済みbytes。未受信部分を補完しない。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TruncatedDescriptorLoop {
    pub declared_length: usize,
    pub raw_bytes: Vec<u8>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventProviderFields {
    pub title: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EventDescriptorDiagnostic {
    pub content_count: usize,
    pub component_count: usize,
    pub audio_component_count: usize,
    pub parental_rating_count: usize,
    pub series_count: usize,
    pub event_group_count: usize,
    pub component_group_count: usize,
    pub linkage_count: usize,
    pub unknown_count: usize,
}

pub fn event_provider_fields(desc: &EventDescriptors) -> EventProviderFields {
    EventProviderFields {
        title: desc.title.clone(),
        description: desc.description.clone(),
    }
}

pub fn event_descriptor_diagnostic(desc: &EventDescriptors) -> EventDescriptorDiagnostic {
    EventDescriptorDiagnostic {
        content_count: desc.contents.len(),
        component_count: desc.components.len(),
        audio_component_count: desc.audio_components.len(),
        parental_rating_count: desc.parental_ratings.len(),
        series_count: desc.series.len(),
        event_group_count: desc.event_groups.len(),
        component_group_count: desc.component_groups.len(),
        linkage_count: desc.linkages.len(),
        unknown_count: desc.unknown.len(),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DescriptorParseStatus {
    Ok,
    MalformedLength,
    TruncatedDescriptor,
    UnsupportedValue,
    InvalidSequence,
}

impl DescriptorParseStatus {
    pub fn is_structural_error(self) -> bool {
        matches!(
            self,
            Self::MalformedLength | Self::TruncatedDescriptor | Self::InvalidSequence
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "Ok",
            Self::MalformedLength => "MalformedLength",
            Self::TruncatedDescriptor => "TruncatedDescriptor",
            Self::UnsupportedValue => "UnsupportedValue",
            Self::InvalidSequence => "InvalidSequence",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DescriptorDiagnostic {
    pub parse_status: DescriptorParseStatus,
    pub descriptor_tag: u8,
    pub offset: usize,
    pub declared_length: usize,
    pub remaining_length: usize,
    pub raw_prefix: Vec<u8>,
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RawExtendedEventDescriptor<'a> {
    body: &'a [u8],
    tag: u8,
    offset: usize,
    declared_length: usize,
}

fn descriptor_diagnostic(
    status: DescriptorParseStatus,
    tag: u8,
    offset: usize,
    declared_length: usize,
    remaining_length: usize,
    raw_body: &[u8],
    message: &str,
) -> DescriptorDiagnostic {
    descriptor_diagnostic_from_prefix(
        status,
        tag,
        offset,
        declared_length,
        remaining_length,
        [tag, declared_length as u8]
            .into_iter()
            .chain(raw_body.iter().copied()),
        message,
    )
}

fn descriptor_diagnostic_from_prefix(
    status: DescriptorParseStatus,
    tag: u8,
    offset: usize,
    declared_length: usize,
    remaining_length: usize,
    prefix: impl Iterator<Item = u8>,
    message: &str,
) -> DescriptorDiagnostic {
    DescriptorDiagnostic {
        parse_status: status,
        descriptor_tag: tag,
        offset,
        declared_length,
        remaining_length,
        raw_prefix: prefix.take(16).collect(),
        message: message.to_string(),
    }
}

pub fn event_descriptor_loop_truncated_diagnostic(
    offset: usize,
    declared_length: usize,
    remaining_length: usize,
    raw_prefix: &[u8],
) -> DescriptorDiagnostic {
    descriptor_diagnostic_from_prefix(
        DescriptorParseStatus::TruncatedDescriptor,
        0xff,
        offset,
        declared_length,
        remaining_length,
        raw_prefix.iter().copied(),
        "EITのイベント記述子長がsection本文を超えています",
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtendedEventItem {
    pub language_code: String,
    pub item_description: String,
    pub item_text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShortEventText {
    pub language_code: String,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContentDescriptorItem {
    pub content_nibble_level_1: u8,
    pub content_nibble_level_2: u8,
    pub user_nibble_1: u8,
    pub user_nibble_2: u8,
    pub arib_display_name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentDescriptor {
    pub stream_content: u8,
    pub component_type: u8,
    pub component_tag: u8,
    pub language_code: String,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AudioComponentDescriptor {
    pub stream_content: u8,
    pub component_type: u8,
    pub component_tag: u8,
    pub stream_type: u8,
    pub simulcast_group_tag: u8,
    pub es_multi_lingual_flag: bool,
    pub main_component_flag: bool,
    pub quality_indicator: u8,
    pub sampling_rate: u8,
    pub language_code: String,
    pub language_code_2: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParentalRating {
    pub country_code: String,
    pub raw_rating_byte: u8,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParentalRatingDescriptor {
    pub entries: Vec<ParentalRating>,
    pub raw_descriptor_bytes: Vec<u8>,
    pub parse_status: DescriptorParseStatus,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SeriesDescriptor {
    pub series_id: u16,
    pub repeat_label: u8,
    pub program_pattern: u8,
    pub expire_date_valid: bool,
    pub expire_date: u16,
    pub episode_number: u16,
    pub last_episode_number: u16,
    pub series_name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventGroupDescriptor {
    pub group_type: u8,
    pub events: Vec<EventGroupReference>,
    pub other_network_events: Vec<OtherNetworkEventGroupReference>,
    pub private_data: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventGroupReference {
    pub service_id: u16,
    pub event_id: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OtherNetworkEventGroupReference {
    pub original_network_id: u16,
    pub transport_stream_id: u16,
    pub service_id: u16,
    pub event_id: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentGroupDescriptor {
    pub component_group_type: u8,
    pub groups: Vec<ComponentGroup>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentGroup {
    pub component_group_id: u8,
    pub component_tags: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkageDescriptor {
    pub transport_stream_id: u16,
    pub original_network_id: u16,
    pub service_id: u16,
    pub linkage_type: u8,
    pub private_data: Vec<u8>,
}

fn record_incomplete_extended(body: &[u8], out: &mut EventDescriptors) {
    match body
        .get(1..4)
        .filter(|code| code.iter().all(u8::is_ascii_alphabetic))
    {
        Some(code) => {
            out.incomplete_extended_languages.insert(language(code));
        }
        None => out.unknown_extended_language = true,
    }
}

/// EITの送出元ONIDに対応する受信基準で記述子を解析する。
pub fn parse_event_descriptors(bytes: &[u8], original_network_id: u16) -> EventDescriptors {
    // H-EITは地上・衛星で共通。BS・110度CSは番組送出元のONIDで識別する。
    let satellite = is_satellite_original_network(original_network_id);
    let mut out = EventDescriptors::default();
    let mut extended_event_bodies = Vec::new();
    let mut fallback_short_event = None;
    let mut fallback_components = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if cursor + 2 > bytes.len() {
            out.unknown_extended_language = true;
            out.diagnostics.push(descriptor_diagnostic_from_prefix(
                DescriptorParseStatus::TruncatedDescriptor,
                0xff,
                cursor,
                0,
                bytes.len().saturating_sub(cursor),
                bytes[cursor..].iter().copied(),
                "記述子ヘッダーが途中で切れています",
            ));
            break;
        }
        let tag = bytes[cursor];
        let len = bytes[cursor + 1] as usize;
        let body_start = cursor + 2;
        let Some(body_end) = body_start.checked_add(len) else {
            out.diagnostics.push(descriptor_diagnostic_from_prefix(
                DescriptorParseStatus::MalformedLength,
                tag,
                cursor,
                len,
                bytes.len().saturating_sub(body_start),
                bytes[cursor..].iter().copied(),
                "記述子長がusizeの範囲を超えています",
            ));
            break;
        };
        if body_end > bytes.len() {
            if tag == 0x4e {
                record_incomplete_extended(&bytes[body_start..], &mut out);
            } else {
                out.unknown_extended_language = true;
            }
            out.diagnostics.push(descriptor_diagnostic_from_prefix(
                DescriptorParseStatus::TruncatedDescriptor,
                tag,
                cursor,
                len,
                bytes.len().saturating_sub(body_start),
                bytes[cursor..].iter().copied(),
                "記述子本文がイベント記述子ループの範囲を超えています",
            ));
            if tag == 0x55 {
                out.parental_rating_descriptors
                    .push(ParentalRatingDescriptor {
                        entries: Vec::new(),
                        raw_descriptor_bytes: bytes[cursor..].to_vec(),
                        parse_status: DescriptorParseStatus::TruncatedDescriptor,
                    });
            }
            break;
        }
        let body = &bytes[body_start..body_end];
        match tag {
            0x4d => parse_short_event(
                body,
                &mut out,
                tag,
                cursor,
                len,
                satellite,
                &mut fallback_short_event,
            ),
            0x4e => extended_event_bodies.push(RawExtendedEventDescriptor {
                body,
                tag,
                offset: cursor,
                declared_length: len,
            }),
            0x54 => parse_content_descriptor(body, &mut out, tag, cursor, len),
            0x50 => match parse_component_descriptor(body, &mut out, tag, cursor, len) {
                Ok((component, false)) => out.components.push(component),
                Ok((component, true)) => fallback_components.push(component),
                Err(status) => out.diagnostics.push(descriptor_diagnostic(
                    status,
                    tag,
                    cursor,
                    len,
                    body.len(),
                    body,
                    "component_descriptorの固定欄またはISO 639言語が不正です",
                )),
            },
            0xc4 => match parse_audio_component_descriptor(body, &mut out, tag, cursor, len) {
                Ok(v) => out.audio_components.push(v),
                Err(status) => out.diagnostics.push(descriptor_diagnostic(
                    status,
                    tag,
                    cursor,
                    len,
                    body.len(),
                    body,
                    "audio_component_descriptorの固定欄またはISO 639言語が不正です",
                )),
            },
            0x55 => {
                let descriptor = parse_parental_rating_descriptor(body, &mut out, tag, cursor, len);
                if descriptor.parse_status == DescriptorParseStatus::Ok {
                    out.parental_ratings.extend(descriptor.entries.clone());
                }
                out.parental_rating_descriptors.push(descriptor);
            }
            0xd5 => match parse_series_descriptor(body, &mut out, tag, cursor, len, satellite) {
                Some(v) => out.series.push(v),
                None => out.diagnostics.push(descriptor_diagnostic(
                    DescriptorParseStatus::MalformedLength,
                    tag,
                    cursor,
                    len,
                    body.len(),
                    body,
                    "series_descriptorが8バイトの固定欄より短くなっています",
                )),
            },
            0xd6 => {
                if let Some(v) = parse_event_group_descriptor(body) {
                    out.event_groups.push(v);
                } else {
                    out.diagnostics.push(descriptor_diagnostic(
                        DescriptorParseStatus::MalformedLength,
                        tag,
                        cursor,
                        len,
                        body.len(),
                        body,
                        "event_group_descriptorの構造が不正です",
                    ));
                }
            }
            0xd9 => {
                if let Some(v) = parse_component_group_descriptor(body) {
                    out.component_groups.push(v);
                } else {
                    out.diagnostics.push(descriptor_diagnostic(
                        DescriptorParseStatus::MalformedLength,
                        tag,
                        cursor,
                        len,
                        body.len(),
                        body,
                        "component_group_descriptorの構造が不正です",
                    ));
                }
            }
            0x4a => {
                if let Some(v) = parse_linkage_descriptor(body) {
                    out.linkages.push(v);
                } else {
                    out.diagnostics.push(descriptor_diagnostic(
                        DescriptorParseStatus::MalformedLength,
                        tag,
                        cursor,
                        len,
                        body.len(),
                        body,
                        "linkage_descriptorが固定欄より短くなっています",
                    ));
                }
            }
            _ => {
                out.unknown.push((tag, body.to_vec()));
                out.diagnostics.push(descriptor_diagnostic(
                    DescriptorParseStatus::UnsupportedValue,
                    tag,
                    cursor,
                    len,
                    body.len(),
                    body,
                    "未知の記述子を診断用の事実として保持しています",
                ));
            }
        }
        cursor = body_end;
    }
    for component in fallback_components {
        if !component.text.is_empty()
            && !out
                .components
                .iter()
                .any(|existing| existing.component_tag == component.component_tag)
        {
            out.components.push(component);
        }
    }
    parse_extended_event_fragments(&extended_event_bodies, satellite, &mut out);
    if let Some(fallback) = fallback_short_event.filter(|_| out.short_events.is_empty()) {
        out.title.clone_from(&fallback.title);
        out.description.clone_from(&fallback.text);
        out.short_events.push(fallback);
    }
    if !out.title.is_empty() {
        for series in &mut out.series {
            if series.series_name.is_empty() {
                series.series_name.clone_from(&out.title);
            }
        }
    }
    out
}

fn parse_short_event(
    body: &[u8],
    out: &mut EventDescriptors,
    tag: u8,
    offset: usize,
    declared_length: usize,
    satellite: bool,
    fallback: &mut Option<ShortEventText>,
) {
    if body.len() < 4 {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "short_event_descriptorが固定欄より短くなっています",
        ));
        return;
    }
    let name_len = body[3] as usize;
    let name_start = 4usize;
    let Some(name_end) = name_start.checked_add(name_len) else {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "short_event_descriptorの番組名長が上限を超えています",
        ));
        return;
    };
    if name_end > body.len() {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len().saturating_sub(name_start),
            body,
            "short_event_descriptorの番組名長が本文の範囲を超えています",
        ));
        return;
    }
    if name_end >= body.len() {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            0,
            body,
            "short_event_descriptorの本文長バイトがありません",
        ));
        return;
    }
    let text_len = body[name_end] as usize;
    let text_start = name_end + 1;
    let Some(text_end) = text_start.checked_add(text_len) else {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "short_event_descriptorの本文長が上限を超えています",
        ));
        return;
    };
    if text_end != body.len() {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len().saturating_sub(text_start),
            body,
            "short_event_descriptorの本文長が実際の本文と一致しません",
        ));
        return;
    }
    let language_code = language(&body[0..3]);
    let invalid_language =
        language_code.len() != 3 || !language_code.bytes().all(|byte| byte.is_ascii_alphabetic());
    if invalid_language {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::UnsupportedValue,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "short_event_descriptorのISO_639_language_codeが不正です",
        ));
    }
    if !invalid_language
        && out
            .short_events
            .iter()
            .any(|candidate| candidate.language_code == language_code)
    {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::InvalidSequence,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            &format!("short_event_descriptorが同じ言語で重複しています language={language_code}"),
        ));
        return;
    }
    let decode_short_text = |bytes, byte_count, standard_chars| {
        if satellite {
            decode_arib_string_lossy(bytes)
        } else {
            decode_arib_string_lossy_with_limits(
                bytes,
                AribTextLimits {
                    byte_count,
                    standard_chars,
                    omit_width_clipped_xcs_diagnostic: true,
                    ..AribTextLimits::default()
                },
            )
        }
    };
    let title = record_descriptor_text_replacements(
        decode_short_text(&body[name_start..name_end], 96, 40),
        out,
        tag,
        offset,
        declared_length,
        body,
        (
            "eventName",
            offset.saturating_add(2).saturating_add(name_start),
        ),
    )
    .trim()
    .to_string();
    let text = record_descriptor_text_replacements(
        decode_short_text(&body[text_start..text_end], 192, 80),
        out,
        tag,
        offset,
        declared_length,
        body,
        ("text", offset.saturating_add(2).saturating_add(text_start)),
    )
    .trim()
    .to_string();
    if invalid_language {
        if !title.is_empty() || !text.is_empty() {
            fallback.get_or_insert(ShortEventText {
                language_code: "jpn".to_string(),
                title,
                text,
            });
        }
        return;
    }
    out.short_events.push(ShortEventText {
        language_code,
        title: title.clone(),
        text: text.clone(),
    });
    if out.short_events.len() == 1 {
        out.title = title;
        out.description = text;
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ExtendedEventFragment<'a> {
    descriptor_number: u8,
    last_descriptor_number: u8,
    language_key: [u8; 3],
    language_code: String,
    items: Vec<ExtendedEventItemFragment<'a>>,
    descriptor_offset: usize,
    declared_length: usize,
    raw_body: &'a [u8],
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ExtendedEventItemFragment<'a> {
    description: &'a [u8],
    text: &'a [u8],
    description_offset: usize,
    text_offset: usize,
    description_truncated: bool,
    text_truncated: bool,
}

struct PendingExtendedEventItem<'a> {
    first_fragment: &'a ExtendedEventFragment<'a>,
    first_item: &'a ExtendedEventItemFragment<'a>,
    continuation: Option<(
        &'a ExtendedEventFragment<'a>,
        &'a ExtendedEventItemFragment<'a>,
    )>,
}

fn parse_extended_event_fragments(
    bodies: &[RawExtendedEventDescriptor<'_>],
    satellite: bool,
    out: &mut EventDescriptors,
) {
    let item_limit = if satellite { 200 } else { 220 };
    let mut fragments = Vec::new();
    for raw in bodies {
        if let Some(fragment) = parse_extended_event_fragment(raw, item_limit, out) {
            fragments.push(fragment);
        } else {
            record_incomplete_extended(raw.body, out);
        }
    }
    if fragments.is_empty() {
        return;
    }
    let mut by_language =
        std::collections::BTreeMap::<[u8; 3], Vec<ExtendedEventFragment<'_>>>::new();
    let mut language_order = Vec::new();
    for fragment in fragments {
        if !by_language.contains_key(&fragment.language_key) {
            language_order.push(fragment.language_key);
        }
        by_language
            .entry(fragment.language_key)
            .or_default()
            .push(fragment);
    }
    // 不正な言語欄を持つ断片は、正常な日本語の番号列に混ぜない。
    let fallback_count = language_order
        .iter()
        .filter(|key| !key.iter().all(u8::is_ascii_alphabetic))
        .count();
    let use_fallback = fallback_count == 1 && !by_language.contains_key(b"jpn");
    out.unknown_extended_language |= fallback_count != 0;
    for language_key in language_order {
        if !use_fallback && !language_key.iter().all(u8::is_ascii_alphabetic) {
            continue;
        }
        let mut fragments = by_language.remove(&language_key).unwrap_or_default();
        fragments.sort_by_key(|fragment| fragment.descriptor_number);
        if !validate_extended_event_numbering(&fragments, out) {
            continue;
        }

        let mut pending_item: Option<PendingExtendedEventItem<'_>> = None;
        for fragment in &fragments {
            match fragment.items.as_slice() {
                [item] if item.description.is_empty() => {
                    if let Some(mut previous) = pending_item.take() {
                        // 1項目は連番2記述子まで。文字やESCの途中でもバイト単位で連結する。
                        previous.continuation = Some((fragment, item));
                        finish_extended_event_item(Some(previous), satellite, out);
                    } else {
                        mark_extended_event_incomplete(fragment, out, "継続元がありません");
                    }
                }
                [item] => {
                    finish_extended_event_item(pending_item.take(), satellite, out);
                    pending_item = Some(PendingExtendedEventItem {
                        first_fragment: fragment,
                        first_item: item,
                        continuation: None,
                    });
                }
                [] => {
                    finish_extended_event_item(pending_item.take(), satellite, out);
                    mark_extended_event_incomplete(fragment, out, "項目がありません");
                }
                _ => {
                    finish_extended_event_item(pending_item.take(), satellite, out);
                    mark_extended_event_incomplete(fragment, out, "1記述子に複数の項目があります");
                }
            }
        }
        finish_extended_event_item(pending_item, satellite, out);
    }
}

fn validate_extended_event_numbering(
    fragments: &[ExtendedEventFragment<'_>],
    out: &mut EventDescriptors,
) -> bool {
    let Some(first) = fragments.first() else {
        return false;
    };
    let last = first.last_descriptor_number;
    for fragment in fragments {
        if fragment.descriptor_number > fragment.last_descriptor_number {
            mark_extended_event_incomplete(
                fragment,
                out,
                &format!(
                    "番号が範囲外です last_descriptor_number={}",
                    fragment.last_descriptor_number
                ),
            );
            return false;
        }
        if fragment.last_descriptor_number != last {
            mark_extended_event_incomplete(
                fragment,
                out,
                &format!("終端番号が一致しません last_descriptor_number={} expected_last_descriptor_number={last}", fragment.last_descriptor_number),
            );
            return false;
        }
    }
    for pair in fragments.windows(2) {
        if pair[0].descriptor_number == pair[1].descriptor_number {
            mark_extended_event_incomplete(&pair[1], out, "番号が重複しています");
            return false;
        }
    }

    let missing = (0..=last)
        .zip(fragments.iter().map(Some).chain(std::iter::repeat(None)))
        .find(|(number, fragment)| {
            !fragment.is_some_and(|fragment| fragment.descriptor_number == *number)
        });
    if let Some((number, following)) = missing {
        let offset = following.map_or_else(
            || {
                fragments
                    .iter()
                    .map(|fragment| fragment.descriptor_offset + 2 + fragment.declared_length)
                    .max()
                    .unwrap_or(first.descriptor_offset)
            },
            |fragment| fragment.descriptor_offset,
        );
        out.incomplete_extended_languages
            .insert(first.language_code.clone());
        out.diagnostics.push(descriptor_diagnostic_from_prefix(
            DescriptorParseStatus::UnsupportedValue,
            0x4e,
            offset,
            0,
            0,
            std::iter::empty(),
            &format!("extended_event_descriptorの番号が欠落しています language={} missing_descriptor_number={number} last_descriptor_number={last}", first.language_code),
        ));
        return false;
    }
    true
}

fn mark_extended_event_incomplete(
    fragment: &ExtendedEventFragment<'_>,
    out: &mut EventDescriptors,
    reason: &str,
) {
    out.incomplete_extended_languages
        .insert(fragment.language_code.clone());
    // 記述子の境界を取得済みなので、同一セクションの別言語・別番組を公開できる。
    out.diagnostics.push(descriptor_diagnostic(
        DescriptorParseStatus::UnsupportedValue,
        0x4e,
        fragment.descriptor_offset,
        fragment.declared_length,
        fragment.raw_body.len(),
        fragment.raw_body,
        &format!(
            "extended_event_descriptorの{} language={} descriptor_number={}",
            reason, fragment.language_code, fragment.descriptor_number
        ),
    ));
}

fn finish_extended_event_item(
    item: Option<PendingExtendedEventItem<'_>>,
    satellite: bool,
    out: &mut EventDescriptors,
) {
    let Some(PendingExtendedEventItem {
        first_fragment,
        first_item,
        continuation,
    }) = item
    else {
        return;
    };
    let description_limits = AribTextLimits {
        standard_chars: 8,
        cut_at_end: first_item.description_truncated,
        ..AribTextLimits::default()
    };
    let description = decode_extended_event_field(
        first_item.description,
        description_limits,
        (first_fragment, first_item.description_offset),
        None,
        "itemDescription",
        out,
    );
    let text = match continuation {
        Some((_, second)) => Cow::Owned([first_item.text, second.text].concat()),
        None => Cow::Borrowed(first_item.text),
    };
    let first_len = first_item.text.len();
    let text_limits = AribTextLimits {
        standard_chars: if satellite { 100 } else { 200 },
        reset_width_at: (satellite && continuation.is_some()).then_some(first_len),
        omit_width_clipped_xcs_diagnostic: satellite,
        cut_between_fragments: (first_item.text_truncated && first_len < text.len())
            .then_some(first_len),
        cut_at_end: continuation.map_or(first_item.text_truncated, |(_, second)| {
            second.text_truncated || (second.text.is_empty() && first_item.text_truncated)
        }),
        ..AribTextLimits::default()
    };
    let text = decode_extended_event_field(
        &text,
        text_limits,
        (first_fragment, first_item.text_offset),
        continuation.map(|(fragment, item)| (first_len, fragment, item.text_offset)),
        "itemText",
        out,
    );
    if let (Some(description), Some(text)) = (description, text) {
        let description = description.trim();
        let text = text.trim();
        if !description.is_empty() || !text.is_empty() {
            out.extended_items.push(ExtendedEventItem {
                language_code: first_fragment.language_code.clone(),
                item_description: description.to_string(),
                item_text: text.to_string(),
            });
        }
    }
}

fn decode_extended_event_field(
    bytes: &[u8],
    limits: AribTextLimits,
    first: (&ExtendedEventFragment<'_>, usize),
    continuation: Option<(usize, &ExtendedEventFragment<'_>, usize)>,
    field_kind: &str,
    out: &mut EventDescriptors,
) -> Option<String> {
    match decode_arib_string_with_limits(bytes, limits) {
        Ok(text) => Some(text),
        Err(failure) => {
            let (_, text_diagnostic) = decode_arib_string_lossy_with_limits(bytes, limits);
            let relative_offset = failure.offset;
            let (fragment, field_offset, code_offset) = match continuation {
                Some((split, fragment, field_offset)) if relative_offset >= split => (
                    fragment,
                    field_offset,
                    field_offset + relative_offset - split,
                ),
                _ => (first.0, first.1, first.1 + relative_offset),
            };
            out.incomplete_extended_languages
                .insert(fragment.language_code.clone());
            out.diagnostics.push(descriptor_diagnostic(
                DescriptorParseStatus::UnsupportedValue,
                0x4e,
                fragment.descriptor_offset,
                fragment.declared_length,
                fragment.raw_body.len(),
                fragment.raw_body,
                &format!(
                    "extended_event_descriptorの厳密な文字復号に失敗しました language={} descriptor_number={} field={} field_offset={} code_offset={}: {:?}; {}",
                    fragment.language_code,
                    fragment.descriptor_number,
                    field_kind,
                    field_offset,
                    code_offset,
                    failure.error,
                    text_diagnostic.summary(),
                ),
            ));
            None
        }
    }
}

fn parse_extended_event_fragment<'a>(
    raw: &RawExtendedEventDescriptor<'a>,
    item_limit: usize,
    out: &mut EventDescriptors,
) -> Option<ExtendedEventFragment<'a>> {
    let RawExtendedEventDescriptor {
        body,
        tag,
        offset,
        declared_length,
    } = raw;
    let (tag, offset, declared_length) = (*tag, *offset, *declared_length);
    if body.len() < 6 {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "extended_event_descriptorが固定欄より短くなっています",
        ));
        return None;
    }
    let descriptor_number = (body[0] >> 4) & 0x0f;
    let last_descriptor_number = body[0] & 0x0f;
    let language_key = [body[1], body[2], body[3]];
    let language_code = validated_language(&language_key).unwrap_or_else(|status| {
        out.diagnostics.push(descriptor_diagnostic(
            status,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "extended_event_descriptorのISO_639_language_codeが不正です",
        ));
        "jpn".to_string()
    });
    let items_len = body[4] as usize;
    let mut cursor = 5usize;
    let Some(items_end) = cursor.checked_add(items_len) else {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "extended_event_descriptorの項目長が上限を超えています",
        ));
        return None;
    };
    if items_end >= body.len() {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len().saturating_sub(cursor),
            body,
            "extended_event_descriptorの項目長が本文を超えているか本文長バイトがありません",
        ));
        return None;
    }
    let mut items = Vec::new();
    while cursor < items_end {
        if cursor + 1 > items_end {
            out.diagnostics.push(descriptor_diagnostic(
                DescriptorParseStatus::MalformedLength,
                tag,
                offset,
                declared_length,
                items_end.saturating_sub(cursor),
                body,
                "extended_event_descriptorの項目説明長が途中で切れています",
            ));
            return None;
        }
        let desc_len = body[cursor] as usize;
        let desc_start = cursor + 1;
        let desc_end = desc_start.checked_add(desc_len)?;
        if desc_end >= items_end {
            out.diagnostics.push(descriptor_diagnostic(
                DescriptorParseStatus::MalformedLength,
                tag,
                offset,
                declared_length,
                items_end.saturating_sub(desc_start),
                body,
                "extended_event_descriptorの項目説明長が項目領域を超えています",
            ));
            return None;
        }
        let item_len = body[desc_end] as usize;
        let item_start = desc_end + 1;
        let item_end = item_start.checked_add(item_len)?;
        if item_end > items_end {
            out.diagnostics.push(descriptor_diagnostic(
                DescriptorParseStatus::MalformedLength,
                tag,
                offset,
                declared_length,
                items_end.saturating_sub(item_start),
                body,
                "extended_event_descriptorの項目本文長が項目領域を超えています",
            ));
            return None;
        }
        let valid_description_len = desc_len.min(16);
        let valid_item_len = item_len.min(item_limit);
        items.push(ExtendedEventItemFragment {
            description: &body[desc_start..desc_start + valid_description_len],
            text: &body[item_start..item_start + valid_item_len],
            description_offset: offset.saturating_add(2).saturating_add(desc_start),
            text_offset: offset.saturating_add(2).saturating_add(item_start),
            description_truncated: valid_description_len < desc_len,
            text_truncated: valid_item_len < item_len,
        });
        cursor = item_end;
    }
    // TR-B14 / TR-B15のtext_charは受信時に無効。記述子境界の検査だけに長さを使う。
    let text_len = body[items_end] as usize;
    let text_start = items_end + 1;
    let text_end = text_start.checked_add(text_len)?;
    if text_end != body.len() {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len().saturating_sub(text_start),
            body,
            "extended_event_descriptorの本文長が実際の本文と一致しません",
        ));
        return None;
    }
    Some(ExtendedEventFragment {
        descriptor_number,
        last_descriptor_number,
        language_key,
        language_code,
        items,
        descriptor_offset: offset,
        declared_length,
        raw_body: body,
    })
}

fn parse_content_descriptor(
    body: &[u8],
    out: &mut EventDescriptors,
    tag: u8,
    offset: usize,
    declared_length: usize,
) {
    if body.len() % 2 != 0 {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "content_descriptorの末尾に余剰バイトがあります",
        ));
        return;
    }
    out.contents.extend(body.chunks_exact(2).map(|chunk| {
        let level1 = chunk[0] >> 4;
        let level2 = chunk[0] & 0x0f;
        ContentDescriptorItem {
            content_nibble_level_1: level1,
            content_nibble_level_2: level2,
            user_nibble_1: chunk[1] >> 4,
            user_nibble_2: chunk[1] & 0x0f,
            arib_display_name: arib_content_to_display_name(level1, level2),
        }
    }));
}

fn arib_content_major_name(level1: u8) -> &'static str {
    match level1 {
        0x0 => "ニュース/報道",
        0x1 => "スポーツ",
        0x2 => "情報/ワイドショー",
        0x3 => "ドラマ",
        0x4 => "音楽",
        0x5 => "バラエティ",
        0x6 => "映画",
        0x7 => "アニメ/特撮",
        0x8 => "ドキュメンタリー/教養",
        0x9 => "劇場/公演",
        0xa => "趣味/教育",
        0xb => "福祉",
        _ => "その他",
    }
}

fn arib_content_minor_name(level1: u8, level2: u8) -> &'static str {
    match (level1, level2) {
        (0x0, 0x0) => "定時・総合",
        (0x0, 0x1) => "天気",
        (0x0, 0x2) => "特集・ドキュメント",
        (0x0, 0x3) => "政治・国会",
        (0x0, 0x4) => "経済・市況",
        (0x0, 0x5) => "海外・国際",
        (0x0, 0x6) => "解説",
        (0x0, 0x7) => "討論・会談",
        (0x0, 0x8) => "報道特番",
        (0x0, 0x9) => "ローカル・地域",
        (0x0, 0xa) => "交通",
        (0x1, 0x0) => "スポーツニュース",
        (0x1, 0x1) => "野球",
        (0x1, 0x2) => "サッカー",
        (0x1, 0x3) => "ゴルフ",
        (0x1, 0x4) => "その他の球技",
        (0x1, 0x5) => "相撲・格闘技",
        (0x1, 0x6) => "オリンピック・国際大会",
        (0x1, 0x7) => "マラソン・陸上・水泳",
        (0x1, 0x8) => "モータースポーツ",
        (0x1, 0x9) => "マリン・ウィンタースポーツ",
        (0x1, 0xa) => "競馬・公営競技",
        (0x2, 0x0) => "芸能・ワイドショー",
        (0x2, 0x1) => "ファッション",
        (0x2, 0x2) => "暮らし・住まい",
        (0x2, 0x3) => "健康・医療",
        (0x2, 0x4) => "ショッピング・通販",
        (0x2, 0x5) => "グルメ・料理",
        (0x2, 0x6) => "イベント",
        (0x2, 0x7) => "番組紹介・お知らせ",
        (0x3, 0x0) => "国内ドラマ",
        (0x3, 0x1) => "海外ドラマ",
        (0x3, 0x2) => "時代劇",
        (0x4, 0x0) => "国内ロック・ポップス",
        (0x4, 0x1) => "海外ロック・ポップス",
        (0x4, 0x2) => "クラシック・オペラ",
        (0x4, 0x3) => "ジャズ・フュージョン",
        (0x4, 0x4) => "歌謡曲・演歌",
        (0x4, 0x5) => "ライブ・コンサート",
        (0x4, 0x6) => "ランキング・リクエスト",
        (0x4, 0x7) => "カラオケ・のど自慢",
        (0x4, 0x8) => "民謡・邦楽",
        (0x4, 0x9) => "童謡・キッズ",
        (0x4, 0xa) => "民族音楽・ワールドミュージック",
        (0x5, 0x0) => "クイズ",
        (0x5, 0x1) => "ゲーム",
        (0x5, 0x2) => "トークバラエティ",
        (0x5, 0x3) => "お笑い・コメディ",
        (0x5, 0x4) => "音楽バラエティ",
        (0x5, 0x5) => "旅バラエティ",
        (0x5, 0x6) => "料理バラエティ",
        (0x6, 0x0) => "洋画",
        (0x6, 0x1) => "邦画",
        (0x6, 0x2) => "アニメ",
        (0x7, 0x0) => "国内アニメ",
        (0x7, 0x1) => "海外アニメ",
        (0x7, 0x2) => "特撮",
        (0x8, 0x0) => "社会・時事",
        (0x8, 0x1) => "歴史・紀行",
        (0x8, 0x2) => "自然・動物・環境",
        (0x8, 0x3) => "宇宙・科学・医学",
        (0x8, 0x4) => "カルチャー・伝統文化",
        (0x8, 0x5) => "文学・文芸",
        (0x8, 0x6) => "スポーツ",
        (0x8, 0x7) => "ドキュメンタリー全般",
        (0x8, 0x8) => "インタビュー・討論",
        (0x9, 0x0) => "現代劇・新劇",
        (0x9, 0x1) => "ミュージカル",
        (0x9, 0x2) => "ダンス・バレエ",
        (0x9, 0x3) => "落語・演芸",
        (0x9, 0x4) => "歌舞伎・古典",
        (0xa, 0x0) => "旅・釣り・アウトドア",
        (0xa, 0x1) => "園芸・ペット・手芸",
        (0xa, 0x2) => "音楽・美術・工芸",
        (0xa, 0x3) => "囲碁・将棋",
        (0xa, 0x4) => "麻雀・パチンコ",
        (0xa, 0x5) => "車・オートバイ",
        (0xa, 0x6) => "コンピュータ・TVゲーム",
        (0xa, 0x7) => "会話・語学",
        (0xa, 0x8) => "幼児・小学生",
        (0xa, 0x9) => "中学生・高校生",
        (0xa, 0xa) => "大学生・受験",
        (0xa, 0xb) => "生涯教育・資格",
        (0xa, 0xc) => "教育問題",
        (0xb, 0x0) => "高齢者",
        (0xb, 0x1) => "障害者",
        (0xb, 0x2) => "社会福祉",
        (0xb, 0x3) => "ボランティア",
        (0xb, 0x4) => "手話",
        (0xb, 0x5) => "文字（字幕）",
        (0xb, 0x6) => "音声解説",
        (_, 0xf) => "その他",
        _ => "未定義",
    }
}

fn arib_content_to_display_name(level1: u8, level2: u8) -> String {
    format!(
        "{}/{}",
        arib_content_major_name(level1),
        arib_content_minor_name(level1, level2)
    )
}

fn validated_language(bytes: &[u8]) -> Result<String, DescriptorParseStatus> {
    if bytes.len() != 3 || !bytes.iter().all(u8::is_ascii_alphabetic) {
        return Err(DescriptorParseStatus::UnsupportedValue);
    }
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| DescriptorParseStatus::UnsupportedValue)
}

fn parse_component_descriptor(
    body: &[u8],
    out: &mut EventDescriptors,
    tag: u8,
    offset: usize,
    declared_length: usize,
) -> Result<(ComponentDescriptor, bool), DescriptorParseStatus> {
    if body.len() < 6 {
        return Err(DescriptorParseStatus::MalformedLength);
    }
    let stream_content = body[0] & 0x0f;
    if stream_content != 1 {
        return Err(DescriptorParseStatus::UnsupportedValue);
    }
    let (language_code, recovered) = match validated_language(&body[3..6]) {
        Ok(code) => (code, false),
        Err(status) if body.len() == 6 => return Err(status),
        Err(status) => {
            out.diagnostics.push(descriptor_diagnostic(
                status,
                tag,
                offset,
                declared_length,
                body.len(),
                body,
                "component_descriptorのISO_639_language_codeが不正です",
            ));
            ("jpn".to_string(), true)
        }
    };
    Ok((
        ComponentDescriptor {
            stream_content,
            component_type: body[1],
            component_tag: body[2],
            language_code,
            text: record_descriptor_text_replacements(
                decode_event_text(&body[6..], 16, 8, usize::MAX),
                out,
                tag,
                offset,
                declared_length,
                body,
                ("text", offset.saturating_add(8)),
            )
            .trim()
            .to_string(),
        },
        recovered,
    ))
}

pub(crate) fn audio_component_fixed_length(body: &[u8]) -> Option<usize> {
    let flags = *body.get(5)?;
    let length = if flags & 0x80 != 0 { 12 } else { 9 };
    (body.len() >= length).then_some(length)
}

fn parse_audio_component_descriptor(
    body: &[u8],
    out: &mut EventDescriptors,
    tag: u8,
    offset: usize,
    declared_length: usize,
) -> Result<AudioComponentDescriptor, DescriptorParseStatus> {
    let cursor =
        audio_component_fixed_length(body).ok_or(DescriptorParseStatus::MalformedLength)?;
    let flags = body[5];
    let second_language = (flags & 0x80) != 0;
    let stream_content = body[0] & 0x0f;
    let stream_type = body[3];
    if stream_content != 2 || stream_type != 0x0f {
        return Err(DescriptorParseStatus::UnsupportedValue);
    }
    let lang2 = if second_language {
        Some(validated_language(&body[9..12])?)
    } else {
        None
    };
    Ok(AudioComponentDescriptor {
        stream_content,
        component_type: body[1],
        component_tag: body[2],
        stream_type,
        simulcast_group_tag: body[4],
        es_multi_lingual_flag: second_language,
        main_component_flag: (flags & 0x40) != 0,
        quality_indicator: (flags >> 4) & 0x03,
        sampling_rate: (flags >> 1) & 0x07,
        language_code: validated_language(&body[6..9])?,
        language_code_2: lang2,
        text: record_descriptor_text_replacements(
            decode_event_text(&body[cursor..], 33, 16, 1),
            out,
            tag,
            offset,
            declared_length,
            body,
            ("text", offset.saturating_add(2).saturating_add(cursor)),
        )
        .trim()
        .to_string(),
    })
}

fn parse_parental_rating_descriptor(
    body: &[u8],
    out: &mut EventDescriptors,
    tag: u8,
    offset: usize,
    declared_length: usize,
) -> ParentalRatingDescriptor {
    let mut parse_status = if body.len() % 4 != 0 {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::MalformedLength,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "parental_rating_descriptorの本文長が4の倍数ではありません",
        ));
        DescriptorParseStatus::MalformedLength
    } else {
        DescriptorParseStatus::Ok
    };
    let entries = if parse_status == DescriptorParseStatus::Ok {
        body.chunks_exact(4)
            .map(|chunk| {
                if !chunk[..3].iter().all(u8::is_ascii_alphabetic) {
                    parse_status = DescriptorParseStatus::UnsupportedValue;
                }
                ParentalRating {
                    country_code: chunk[..3].iter().map(|byte| char::from(*byte)).collect(),
                    raw_rating_byte: chunk[3],
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    if parse_status == DescriptorParseStatus::UnsupportedValue {
        out.diagnostics.push(descriptor_diagnostic(
            parse_status,
            tag,
            offset,
            declared_length,
            body.len(),
            body,
            "parental_rating_descriptorに未対応の国コードがあります",
        ));
    }
    let mut raw_descriptor_bytes = Vec::with_capacity(body.len() + 2);
    raw_descriptor_bytes.push(tag);
    raw_descriptor_bytes.push(declared_length as u8);
    raw_descriptor_bytes.extend_from_slice(body);
    ParentalRatingDescriptor {
        entries,
        raw_descriptor_bytes,
        parse_status,
    }
}

fn parse_series_descriptor(
    body: &[u8],
    out: &mut EventDescriptors,
    tag: u8,
    offset: usize,
    declared_length: usize,
    satellite: bool,
) -> Option<SeriesDescriptor> {
    if body.len() < 8 {
        return None;
    }
    Some(SeriesDescriptor {
        series_id: u16_at(body, 0),
        repeat_label: (body[2] >> 4) & 0x0f,
        program_pattern: (body[2] >> 1) & 0x07,
        expire_date_valid: (body[2] & 0x01) != 0,
        expire_date: u16::from_be_bytes([body[3], body[4]]),
        episode_number: u16_at(body, 5) >> 4,
        last_episode_number: u16_at(body, 6) & 0x0fff,
        series_name: if body.len() > 8 {
            record_descriptor_text_replacements(
                decode_event_text(&body[8..], if satellite { 40 } else { 48 }, 20, usize::MAX),
                out,
                tag,
                offset,
                declared_length,
                body,
                ("seriesName", offset.saturating_add(10)),
            )
            .trim()
            .to_string()
        } else {
            String::new()
        },
    })
}

fn parse_event_group_descriptor(body: &[u8]) -> Option<EventGroupDescriptor> {
    if body.is_empty() {
        return None;
    }
    let group_type = (body[0] >> 4) & 0x0f;
    let event_count = (body[0] & 0x0f) as usize;
    let mut cursor = 1usize;
    let mut events = Vec::new();
    for _ in 0..event_count {
        if cursor + 4 > body.len() {
            return None;
        }
        events.push(EventGroupReference {
            service_id: u16_at(body, cursor),
            event_id: u16_at(body, cursor + 2),
        });
        cursor += 4;
    }

    let mut other_network_events = Vec::new();
    let private_data = if matches!(group_type, 0x4 | 0x5) {
        let remaining = body.len().saturating_sub(cursor);
        if remaining % 8 != 0 {
            return None;
        }
        while cursor < body.len() {
            other_network_events.push(OtherNetworkEventGroupReference {
                original_network_id: u16_at(body, cursor),
                transport_stream_id: u16_at(body, cursor + 2),
                service_id: u16_at(body, cursor + 4),
                event_id: u16_at(body, cursor + 6),
            });
            cursor += 8;
        }
        Vec::new()
    } else {
        body[cursor..].to_vec()
    };

    Some(EventGroupDescriptor {
        group_type,
        events,
        other_network_events,
        private_data,
    })
}

fn parse_component_group_descriptor(body: &[u8]) -> Option<ComponentGroupDescriptor> {
    let first = *body.first()?;
    let component_group_type = (first >> 5) & 0x07;
    let total_bit_rate_flag = (first & 0x10) != 0;
    let num_of_group = (first & 0x0f) as usize;
    let mut cursor = 1usize;
    let mut groups = Vec::with_capacity(num_of_group);
    for _ in 0..num_of_group {
        let group_header = *body.get(cursor)?;
        cursor += 1;
        let component_group_id = (group_header >> 4) & 0x0f;
        let num_of_ca_unit = (group_header & 0x0f) as usize;
        let mut component_tags = Vec::new();
        for _ in 0..num_of_ca_unit {
            let ca_header = *body.get(cursor)?;
            cursor += 1;
            let num_of_component = (ca_header & 0x0f) as usize;
            let end = cursor.checked_add(num_of_component)?;
            let tags = body.get(cursor..end)?;
            component_tags.extend_from_slice(tags);
            cursor = end;
        }
        if total_bit_rate_flag {
            body.get(cursor)?;
            cursor += 1;
        }
        let text_length = *body.get(cursor)? as usize;
        cursor += 1;
        cursor = cursor.checked_add(text_length)?;
        body.get(..cursor)?;
        groups.push(ComponentGroup {
            component_group_id,
            component_tags,
        });
    }
    if cursor != body.len() {
        return None;
    }
    Some(ComponentGroupDescriptor {
        component_group_type,
        groups,
    })
}

fn parse_linkage_descriptor(body: &[u8]) -> Option<LinkageDescriptor> {
    if body.len() < 7 {
        return None;
    }
    Some(LinkageDescriptor {
        transport_stream_id: u16_at(body, 0),
        original_network_id: u16_at(body, 2),
        service_id: u16_at(body, 4),
        linkage_type: body[6],
        private_data: body[7..].to_vec(),
    })
}

fn language(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

type DescriptorTextField<'a> = (&'a str, usize);

fn decode_event_text(
    bytes: &[u8],
    byte_count: usize,
    standard_chars: usize,
    line_breaks: usize,
) -> (String, AribStringDecodeDiagnostic) {
    let limits = AribTextLimits {
        byte_count,
        standard_chars,
        line_breaks,
        ..AribTextLimits::default()
    };
    decode_arib_string_lossy_with_limits(bytes, limits)
}

fn record_descriptor_text_replacements(
    (decoded, diagnostic): (String, AribStringDecodeDiagnostic),
    out: &mut EventDescriptors,
    tag: u8,
    descriptor_offset: usize,
    declared_length: usize,
    descriptor_body: &[u8],
    field: DescriptorTextField<'_>,
) -> String {
    let (field_kind, field_offset) = field;
    if let Some(first) = diagnostic.entries.first() {
        out.diagnostics.push(descriptor_diagnostic(
            DescriptorParseStatus::UnsupportedValue,
            tag,
            descriptor_offset,
            declared_length,
            descriptor_body.len(),
            descriptor_body,
            &format!(
                "記述子の文字列を代替復号しました field={} field_offset={} offset={} reason={}: {}",
                field_kind,
                field_offset,
                first.offset,
                first.reason,
                diagnostic.summary(),
            ),
        ));
    }
    decoded
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

/// TvProvider の安定キーに自然に入らない記述子向けの診断専用 JSON。
/// TvProvider 向けのタイトルと説明は event_provider_fields() を使う。

pub(crate) fn event_descriptor_diagnostics_scoped(
    desc: &EventDescriptors,
    scope: Option<DescriptorSectionScope>,
) -> Vec<DescriptorDiagnosticV1> {
    desc.diagnostics
        .iter()
        .map(|d| descriptor_diagnostic_model(d, scope))
        .collect()
}

pub fn event_descriptor_diagnostics_array_json_scoped(
    desc: &EventDescriptors,
    scope: Option<DescriptorSectionScope>,
) -> String {
    serde_json::to_string(&event_descriptor_diagnostics_scoped(desc, scope))
        .unwrap_or_else(|_| "[]".to_string())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DescriptorSectionScope {
    pub pid: Option<u16>,
    pub table_id: Option<u8>,
    pub table_id_extension: Option<u16>,
    pub version: Option<u8>,
    pub section_number: Option<u8>,
    pub original_network_id: Option<u16>,
    pub transport_stream_id: Option<u16>,
    pub service_id: Option<u16>,
    pub event_id: Option<u16>,
}

#[cfg(test)]
pub(crate) fn extended_item(number: u8, language: &[u8; 3], name: &[u8], text: &[u8]) -> Vec<u8> {
    let mut body = vec![number];
    body.extend_from_slice(language);
    body.extend([(2 + name.len() + text.len()) as u8, name.len() as u8]);
    body.extend_from_slice(name);
    body.push(text.len() as u8);
    body.extend_from_slice(text);
    body.push(0);
    let mut bytes = vec![
        0x4e,
        u8::try_from(body.len()).expect("長形式記述子長は8ビット"),
    ];
    bytes.extend(body);
    bytes
}

#[cfg(test)]
fn parse_terrestrial_event_descriptors(bytes: &[u8]) -> EventDescriptors {
    parse_event_descriptors(bytes, 0x7fe0)
}

#[cfg(test)]
fn event_descriptors_to_json(desc: &EventDescriptors) -> String {
    let mut fields = Vec::new();
    fields.push("\"schemaVersion\":1".to_string());
    fields.push(format!("\"title\":\"{}\"", json_escape(&desc.title)));
    fields.push(format!(
        "\"description\":\"{}\"",
        json_escape(&desc.description)
    ));
    fields.push(format!("\"contents\":[{}]", desc.contents.iter().map(|c| format!("{{\"level1\":{},\"level2\":{},\"user1\":{},\"user2\":{},\"aribDisplayName\":\"{}\"}}", c.content_nibble_level_1, c.content_nibble_level_2, c.user_nibble_1, c.user_nibble_2, json_escape(&c.arib_display_name))).collect::<Vec<_>>().join(",")));
    fields.push(format!(
        "\"parentalRatings\":[{}]",
        desc.parental_ratings
            .iter()
            .map(|r| format!(
                "{{\"country\":\"{}\",\"rawRatingByte\":{}}}",
                json_escape(&r.country_code),
                r.raw_rating_byte
            ))
            .collect::<Vec<_>>()
            .join(",")
    ));
    fields.push(format!(
        "\"parentalRatingDescriptors\":[{}]",
        desc.parental_rating_descriptors
            .iter()
            .map(|p| format!(
                "{{\"parseStatus\":\"{}\",\"rawDescriptorHex\":\"{}\",\"entryCount\":{}}}",
                p.parse_status.as_str(),
                hex_prefix(&p.raw_descriptor_bytes, usize::MAX),
                p.entries.len()
            ))
            .collect::<Vec<_>>()
            .join(",")
    ));
    fields.push(format!("\"components\":[{}]", desc.components.iter().map(|c| format!("{{\"streamContent\":{},\"componentType\":{},\"componentTag\":{},\"language\":\"{}\",\"text\":\"{}\"}}", c.stream_content, c.component_type, c.component_tag, json_escape(&c.language_code), json_escape(&c.text))).collect::<Vec<_>>().join(",")));
    fields.push(format!("\"audioComponents\":[{}]", desc.audio_components.iter().map(|a| format!("{{\"streamContent\":{},\"componentType\":{},\"componentTag\":{},\"streamType\":{},\"simulcastGroupTag\":{},\"multiLingual\":{},\"main\":{},\"quality\":{},\"samplingRate\":{},\"language\":\"{}\",\"secondLanguage\":\"{}\",\"text\":\"{}\"}}", a.stream_content, a.component_type, a.component_tag, a.stream_type, a.simulcast_group_tag, a.es_multi_lingual_flag, a.main_component_flag, a.quality_indicator, a.sampling_rate, json_escape(&a.language_code), json_escape(a.language_code_2.as_deref().unwrap_or("")), json_escape(&a.text))).collect::<Vec<_>>().join(",")));
    fields.push(format!("\"series\":[{}]", desc.series.iter().map(|v| format!("{{\"seriesId\":{},\"repeatLabel\":{},\"programPattern\":{},\"expireDateValid\":{},\"expireDate\":{},\"episodeNumber\":{},\"lastEpisodeNumber\":{},\"name\":\"{}\"}}", v.series_id, v.repeat_label, v.program_pattern, v.expire_date_valid, v.expire_date, v.episode_number, v.last_episode_number, json_escape(&v.series_name))).collect::<Vec<_>>().join(",")));
    fields.push(format!(
        "\"eventGroups\":[{}]",
        desc.event_groups
            .iter()
            .map(event_group_to_json)
            .collect::<Vec<_>>()
            .join(",")
    ));
    fields.push(format!(
        "\"componentGroups\":[{}]",
        desc.component_groups
            .iter()
            .map(|descriptor| format!(
                "{{\"componentGroupType\":{},\"groups\":[{}]}}",
                descriptor.component_group_type,
                descriptor
                    .groups
                    .iter()
                    .map(|group| format!(
                        "{{\"componentGroupId\":{},\"componentTags\":[{}]}}",
                        group.component_group_id,
                        group
                            .component_tags
                            .iter()
                            .map(u8::to_string)
                            .collect::<Vec<_>>()
                            .join(",")
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            ))
            .collect::<Vec<_>>()
            .join(",")
    ));
    fields.push(format!("\"linkages\":[{}]", desc.linkages.iter().map(|l| format!("{{\"transportStreamId\":{},\"originalNetworkId\":{},\"serviceId\":{},\"linkageType\":{},\"privateDataHex\":\"{}\"}}", l.transport_stream_id, l.original_network_id, l.service_id, l.linkage_type, hex_prefix(&l.private_data, 32))).collect::<Vec<_>>().join(",")));
    fields.push(format!(
        "\"extendedItems\":[{}]",
        desc.extended_items
            .iter()
            .map(|i| format!(
                "{{\"description\":\"{}\",\"text\":\"{}\"}}",
                json_escape(&i.item_description),
                json_escape(&i.item_text)
            ))
            .collect::<Vec<_>>()
            .join(",")
    ));
    fields.push(format!(
        "\"unknownDescriptors\":[{}]",
        desc.unknown
            .iter()
            .map(|(tag, body)| format!(
                "{{\"tag\":{},\"length\":{},\"hexPrefix\":\"{}\"}}",
                tag,
                body.len(),
                hex_prefix(body, 16)
            ))
            .collect::<Vec<_>>()
            .join(",")
    ));
    fields.push(format!(
        "\"diagnostics\":[{}]",
        desc.diagnostics
            .iter()
            .map(descriptor_diagnostic_to_json)
            .collect::<Vec<_>>()
            .join(",")
    ));
    fields.push(format!(
        "\"malformedDescriptorCount\":{}",
        desc.diagnostics.len()
    ));
    fields.push(format!("\"unknownDescriptorCount\":{}", desc.unknown.len()));
    format!("{{{}}}", fields.join(","))
}

#[cfg(test)]
fn descriptor_diagnostic_to_json(d: &DescriptorDiagnostic) -> String {
    descriptor_diagnostic_to_json_scoped(d, None)
}

fn descriptor_diagnostic_model(
    d: &DescriptorDiagnostic,
    scope: Option<DescriptorSectionScope>,
) -> DescriptorDiagnosticV1 {
    let s = scope.unwrap_or(DescriptorSectionScope {
        pid: None,
        table_id: None,
        table_id_extension: None,
        version: None,
        section_number: None,
        original_network_id: None,
        transport_stream_id: None,
        service_id: None,
        event_id: None,
    });
    DescriptorDiagnosticV1 {
        schema: "maleicacid.tv.descriptorDiagnostic".to_string(),
        schema_version: 1,
        severity: descriptor_diagnostic_severity(d.parse_status).to_string(),
        code: descriptor_diagnostic_code(d.parse_status).to_string(),
        scope: SectionScopeV1 {
            pid: s.pid.map(i64::from),
            table_id: s.table_id.map(i64::from),
            table_id_extension: s.table_id_extension.map(i64::from),
            version: s.version.map(i64::from),
            section_number: s.section_number.map(i64::from),
            original_network_id: s.original_network_id.map(i64::from),
            transport_stream_id: s.transport_stream_id.map(i64::from),
            service_id: s.service_id.map(i64::from),
            event_id: s.event_id.map(i64::from),
        },
        descriptor: DescriptorScopeV1 {
            tag: i64::from(d.descriptor_tag),
            name: None,
            offset: d.offset as i64,
            declared_length: d.declared_length as i64,
            actual_remaining_length: d.remaining_length as i64,
            parse_status: d.parse_status.as_str().to_string(),
            raw_prefix_hex: hex_prefix(&d.raw_prefix, 16),
        },
        message: d.message.chars().take(256).collect(),
    }
}

#[cfg(test)]
fn descriptor_diagnostic_to_json_scoped(
    d: &DescriptorDiagnostic,
    scope: Option<DescriptorSectionScope>,
) -> String {
    let model = descriptor_diagnostic_model(d, scope);
    serde_json::to_string(&model).unwrap_or_else(|_| "{}".to_string())
}

fn descriptor_diagnostic_severity(status: DescriptorParseStatus) -> &'static str {
    match status {
        DescriptorParseStatus::Ok | DescriptorParseStatus::UnsupportedValue => "info",
        DescriptorParseStatus::MalformedLength
        | DescriptorParseStatus::TruncatedDescriptor
        | DescriptorParseStatus::InvalidSequence => "warning",
    }
}

fn descriptor_diagnostic_code(status: DescriptorParseStatus) -> &'static str {
    match status {
        DescriptorParseStatus::Ok => "OK",
        DescriptorParseStatus::MalformedLength => "MALFORMED_LENGTH",
        DescriptorParseStatus::TruncatedDescriptor => "TRUNCATED_DESCRIPTOR",
        DescriptorParseStatus::UnsupportedValue => "UNKNOWN_DESCRIPTOR",
        DescriptorParseStatus::InvalidSequence => "INVALID_SEQUENCE",
    }
}

#[cfg(test)]
fn event_group_to_json(group: &EventGroupDescriptor) -> String {
    let events = group
        .events
        .iter()
        .map(event_group_reference_to_json)
        .collect::<Vec<_>>()
        .join(",");
    let other = group
        .other_network_events
        .iter()
        .map(other_network_event_group_reference_to_json)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"{{"groupType":{},"events":[{}],"otherNetworkEvents":[{}],"privateDataHex":"{}"}}"#,
        group.group_type,
        events,
        other,
        hex_prefix(&group.private_data, usize::MAX),
    )
}

#[cfg(test)]
fn event_group_reference_to_json(reference: &EventGroupReference) -> String {
    format!(
        r#"{{"serviceId":{},"eventId":{}}}"#,
        reference.service_id, reference.event_id,
    )
}

#[cfg(test)]
fn other_network_event_group_reference_to_json(
    reference: &OtherNetworkEventGroupReference,
) -> String {
    format!(
        r#"{{"originalNetworkId":{},"transportStreamId":{},"serviceId":{},"eventId":{}}}"#,
        reference.original_network_id,
        reference.transport_stream_id,
        reference.service_id,
        reference.event_id,
    )
}

fn hex_prefix(bytes: &[u8], max_len: usize) -> String {
    bytes
        .iter()
        .take(max_len)
        .map(|b| format!("{:02x}", b))
        .collect::<Vec<_>>()
        .join("")
}

pub fn json_escape(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod diagnostic_json_tests {
    use super::*;

    #[test]
    fn descriptor_json_contains_major_values_and_unknown_descriptor_prefix() {
        let descriptors = EventDescriptors {
            contents: vec![ContentDescriptorItem {
                content_nibble_level_1: 1,
                content_nibble_level_2: 2,
                user_nibble_1: 3,
                user_nibble_2: 4,
                arib_display_name: "スポーツ/サッカー".to_string(),
            }],
            components: vec![ComponentDescriptor {
                stream_content: 1,
                component_type: 0xb3,
                component_tag: 7,
                language_code: "jpn".to_string(),
                text: "映像".to_string(),
            }],
            audio_components: vec![AudioComponentDescriptor {
                stream_content: 2,
                component_type: 0x03,
                component_tag: 8,
                stream_type: 0x0f,
                simulcast_group_tag: 0,
                es_multi_lingual_flag: true,
                main_component_flag: true,
                quality_indicator: 1,
                sampling_rate: 7,
                language_code: "jpn".to_string(),
                language_code_2: Some("eng".to_string()),
                text: "音声".to_string(),
            }],
            parental_ratings: vec![ParentalRating {
                country_code: "JPN".to_string(),
                raw_rating_byte: 15,
            }],
            series: vec![SeriesDescriptor {
                series_id: 0x1234,
                repeat_label: 1,
                program_pattern: 2,
                expire_date_valid: true,
                expire_date: 0x1fff,
                episode_number: 3,
                last_episode_number: 12,
                series_name: "シリーズ".to_string(),
            }],
            linkages: vec![LinkageDescriptor {
                transport_stream_id: 1,
                original_network_id: 4,
                service_id: 101,
                linkage_type: 0x0d,
                private_data: vec![0xaa, 0xbb],
            }],
            event_groups: vec![EventGroupDescriptor {
                group_type: 1,
                events: vec![EventGroupReference {
                    service_id: 101,
                    event_id: 202,
                }],
                other_network_events: vec![],
                private_data: vec![],
            }],
            unknown: vec![(0xfe, vec![0x12, 0x34, 0x56])],
            ..EventDescriptors::default()
        };
        let json = event_descriptors_to_json(&descriptors);
        assert!(json.contains("\"level1\":1"));
        assert!(json.contains("\"componentType\":179"));
        assert!(json.contains("\"linkageType\":13"));
        assert!(json.contains("\"groupType\":1"));
        assert!(json.contains("\"language\":\"jpn\""));
        assert!(json.contains("\"country\":\"JPN\""));
        assert!(json.contains("\"seriesId\":4660"));
        assert!(json.contains("\"tag\":254"));
        assert!(json.contains("\"hexPrefix\":\"123456\""));
    }

    #[test]
    fn provider_fields_are_separate_from_descriptor_diagnostic_json() {
        let descriptors = EventDescriptors {
            title: "番組".to_string(),
            description: "説明".to_string(),
            contents: vec![ContentDescriptorItem {
                content_nibble_level_1: 1,
                content_nibble_level_2: 2,
                user_nibble_1: 0,
                user_nibble_2: 0,
                arib_display_name: "スポーツ/サッカー".to_string(),
            }],
            ..EventDescriptors::default()
        };
        let provider = event_provider_fields(&descriptors);
        let diagnostic = event_descriptor_diagnostic(&descriptors);
        assert_eq!(provider.title, "番組");
        assert_eq!(provider.description, "説明");
        assert_eq!(diagnostic.content_count, 1);
    }
}

#[cfg(test)]
mod mirakc_scope_extended_event_tests {
    use super::*;

    fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag, body.len() as u8];
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn limited_extended_item_omits_only_empty_values_and_marks_missing_items() {
        for onid in [0x0004, 0x7fe0] {
            let mut descriptors = extended_item(0x01, b"jpn", b"        ?M", b" ");
            descriptors.extend(extended_item(0x11, b"jpn", b"       ?M", b" "));
            let event = parse_event_descriptors(&descriptors, onid);
            assert_eq!(event.extended_items.len(), 1);
            assert_eq!(event.extended_items[0].item_description, "人");
            assert!(event.extended_items[0].item_text.is_empty());

            let mut empty = descriptor(0x4e, b"\x01jpn\x00\x00");
            empty.extend(extended_item(0x11, b"jpn", b"?M", b""));
            let event = parse_event_descriptors(&empty, onid);
            assert!(event
                .incomplete_extended_languages
                .iter()
                .any(|code| code == "jpn"));
        }
    }

    #[test]
    fn short_event_recovers_bad_language_and_never_replaces_a_valid_candidate() {
        let invalid = descriptor(0x4d, b"\x00\x00\x00\x05\x1b$9?M\x02\x0eB");
        let valid = descriptor(0x4d, b"eng\x02\x0eA\x00");
        let series = descriptor(0xd5, b"\x12\x34\x25\xef\xd2\x00\x60\x0a");
        for onid in [0x0004, 0x7fe0] {
            let event = parse_event_descriptors(&[&invalid[..], &series].concat(), onid);
            assert_eq!(
                (event.title.as_str(), event.description.as_str()),
                ("人", "B")
            );
            assert_eq!(event.series[0].series_name, "人");
            assert_eq!(event.short_events[0].language_code, "jpn");
            assert_eq!(
                event.diagnostics[0].parse_status,
                DescriptorParseStatus::UnsupportedValue
            );
            for descriptors in [[&invalid[..], &valid], [&valid[..], &invalid]] {
                let event = parse_event_descriptors(&descriptors.concat(), onid);
                assert_eq!(event.title, "A");
                assert_eq!(event.short_events.len(), 1);
            }

            let bad_graphic = descriptor(0x4d, b"jpn\x0c\x1b$:\x22\x21\x0eABCDEF\x00");
            let event = parse_event_descriptors(&bad_graphic, onid);
            let json = descriptor_diagnostic_to_json_scoped(&event.diagnostics[0], None);
            assert!(json.contains("field=eventName"));
            assert!(json.contains("offset=3 reason=unassigned_graphic"));
        }
    }

    #[test]
    fn extended_event_ignores_text_char_without_invalidating_the_item() {
        for unused in [&b"\xf4"[..], &b"?M"[..]] {
            let mut input = extended_item(0, b"jpn", b"\x0eA", b"\x0eB");
            *input.last_mut().unwrap() = unused.len() as u8;
            input.extend_from_slice(unused);
            input[1] += unused.len() as u8;
            let parsed = parse_terrestrial_event_descriptors(&input);
            assert!(parsed.incomplete_extended_languages.is_empty());
            assert!(parsed.diagnostics.is_empty());
            assert_eq!(parsed.extended_items[0].item_text, "B");

            let mut truncated = input.clone();
            truncated.pop();
            truncated[1] -= 1;
            let mut excess = input;
            let text_length_index = excess.len() - unused.len() - 1;
            excess[text_length_index] -= 1;
            for invalid in [truncated, excess] {
                let parsed = parse_terrestrial_event_descriptors(&invalid);
                assert_eq!(
                    parsed.diagnostics[0].parse_status,
                    DescriptorParseStatus::MalformedLength
                );
                assert!(parsed.extended_items.is_empty());
            }
        }
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0x4e, b"\x00jpn\x00\x02?M"));
        assert!(parsed.extended_items.is_empty());
    }

    #[test]
    fn extended_event_accepts_only_one_item_per_descriptor_and_two_fragments_per_item() {
        let third = extended_item(0x22, b"jpn", b"", b"M");
        let first = extended_item(0x02, b"jpn", b"\x0eA", b"?M");
        let second = extended_item(0x12, b"jpn", b"", b"?");
        let parsed = parse_terrestrial_event_descriptors(&[first, second, third].concat());
        assert!(parsed.extended_items.is_empty());
        assert!(parsed.incomplete_extended_languages.contains("jpn"));

        let first = extended_item(0x02, b"jpn", b"\x0eA", b"?");
        let second = extended_item(0x12, b"jpn", b"", b"M");
        let third = extended_item(0x22, b"jpn", b"\x0eB", b"\x0eC");
        let parsed = parse_terrestrial_event_descriptors(&[third, second, first].concat());
        assert_eq!(parsed.extended_items[0].item_text, "人");
        assert_eq!(parsed.extended_items[1].item_text, "C");
        assert!(parsed.diagnostics.is_empty());

        let first = descriptor(0x4e, b"\x01jpn\x0b\x02\x0eA\x02\x0eB\x02\x0eC\x01?\x00");
        let second = extended_item(0x11, b"jpn", b"", b"M");
        let parsed = parse_terrestrial_event_descriptors(&[first, second].concat());
        assert!(parsed.extended_items.is_empty());
        assert!(parsed.incomplete_extended_languages.contains("jpn"));
        assert!(parsed
            .diagnostics
            .iter()
            .all(|entry| !entry.parse_status.is_structural_error()));
    }

    #[test]
    fn extended_event_ignores_incomplete_codes_created_only_by_byte_limits() {
        for (onid, limit) in [(0x0004, 200), (0x7fe0, 220)] {
            let first = extended_item(0x01, b"jpn", b"\x0eA", b"\x0eB");
            let mut name = b"?M".repeat(7);
            name.extend_from_slice(b"\x0f?M");
            let next = extended_item(0x11, b"jpn", &name, b"\x0eY");
            let parsed = parse_event_descriptors(&[first.clone(), next].concat(), onid);
            assert_eq!(parsed.extended_items.len(), 2);
            assert_eq!(parsed.extended_items[1].item_description, "人".repeat(7));
            assert_eq!(parsed.extended_items[1].item_text, "Y");
            assert!(parsed.incomplete_extended_languages.is_empty());

            for token in [&b"?M"[..], b"\x9b0 fX\x9b1 f", b"\x1b$9"] {
                let mut text = b"?M".to_vec();
                text.resize(limit - 1, 0x0f);
                text.extend_from_slice(token);
                let item = extended_item(0x11, b"jpn", b"\x0eC", &text);
                let parsed = parse_event_descriptors(&[first.clone(), item].concat(), onid);
                assert_eq!(parsed.extended_items.len(), 2);
                assert_eq!(parsed.extended_items[1].item_text, "人");
                assert!(parsed.diagnostics.is_empty());

                text.truncate(limit);
                let item = extended_item(0x11, b"jpn", b"\x0eC", &text);
                let parsed = parse_event_descriptors(&[first.clone(), item].concat(), onid);
                assert!(parsed.incomplete_extended_languages.contains("jpn"));
            }
        }
    }

    #[test]
    fn extended_event_limits_width_after_continuation_and_before_decoding_errors() {
        for (onid, leading) in [(0x0004, 100), (0x7fe0, 110)] {
            let name = [0xa2; 9];
            let first = extended_item(0x01, b"jpn", &name, &b"?M".repeat(leading));
            for tail in [&b"?M"[..], b"\xf4"] {
                let mut text = b"?M".repeat(200 - leading);
                text.extend_from_slice(tail);
                let next = extended_item(0x11, b"jpn", b"", &text);
                let parsed = parse_event_descriptors(&[first.clone(), next].concat(), onid);
                assert!(parsed.incomplete_extended_languages.is_empty());
                assert_eq!(parsed.extended_items[0].item_description, "あ".repeat(8));
                assert_eq!(parsed.extended_items[0].item_text, "人".repeat(200));
                assert!(parsed.diagnostics.is_empty());
            }
        }
    }

    #[test]
    fn satellite_extended_event_applies_character_limit_to_each_descriptor() {
        for over_limit in [0xf4, 0xa2] {
            let mut long = b"?M".repeat(99);
            long.extend([0xa2, over_limit]);
            for (first, second, expected) in [
                (
                    long.as_slice(),
                    &b"?M"[..],
                    format!("{}あ人", "人".repeat(99)),
                ),
                (
                    &b"?M"[..],
                    long.as_slice(),
                    format!("{}あ", "人".repeat(100)),
                ),
            ] {
                let bytes = [
                    extended_item(0x01, b"jpn", b"\x0eA", first),
                    extended_item(0x11, b"jpn", b"", second),
                ]
                .concat();
                let parsed = parse_event_descriptors(&bytes, 0x0004);
                assert!(parsed.diagnostics.is_empty());
                assert!(parsed.incomplete_extended_languages.is_empty());
                assert_eq!(parsed.extended_items[0].item_text, expected);
            }
        }
        let mut first = vec![0xa2; 100];
        first.push(0x0e);
        let bytes = [
            extended_item(0x01, b"jpn", b"\x0eA", &first),
            extended_item(0x11, b"jpn", b"", b"B"),
        ]
        .concat();
        let parsed = parse_event_descriptors(&bytes, 0x0004);
        assert!(parsed.diagnostics.is_empty());
        assert_eq!(
            parsed.extended_items[0].item_text,
            format!("{}B", "あ".repeat(100))
        );
    }

    #[test]
    fn satellite_extended_event_limits_xcs_diagnostics_with_or_without_continuation() {
        for onid in [4, 6, 7] {
            for graphic in [b"\xf4".as_slice(), b"$|", b"\x19\x74"] {
                for (alternative, expected) in [(b"\xa2".as_slice(), 1), (b"\x89\x0eA\x8a", 2)] {
                    let mut body = vec![0xf4];
                    body.extend([0xa2; 98]);
                    body.extend(b"\x89 \x8a");
                    body.extend(graphic);
                    body.extend(b"\x9b0 f");
                    body.extend(alternative);
                    body.extend(b"\x9b1 f");
                    let single =
                        extended_item(0, b"jpn", b"\x0eA", &[body.as_slice(), b"\x0f"].concat());
                    let continued = [
                        extended_item(1, b"jpn", b"\x0eA", &body),
                        extended_item(0x11, b"jpn", b"", b"\x0f"),
                    ]
                    .concat();
                    for bytes in [&single, &continued] {
                        let parsed = parse_event_descriptors(bytes, onid);
                        assert_eq!(
                            parsed
                                .diagnostics
                                .iter()
                                .map(|d| d.message.matches("reason:unassigned_graphic").count())
                                .sum::<usize>(),
                            expected
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn extended_event_continuation_diagnostic_points_to_the_failing_descriptor() {
        for (first_text, second_text, first_is_invalid) in [
            (&b"\x0eB\x1b"[..], &b"\x0eC"[..], true),
            (&b"\x0eB"[..], &b"\x1b"[..], false),
        ] {
            let first = extended_item(0x01, b"jpn", b"\x0eA", first_text);
            let second = extended_item(0x11, b"jpn", b"", second_text);
            for reverse in [false, true] {
                let (ordered, first_offset, second_offset) = if reverse {
                    ([second.as_slice(), &first], second.len(), 0)
                } else {
                    ([first.as_slice(), &second], 0, first.len())
                };
                let parsed = parse_terrestrial_event_descriptors(&ordered.concat());
                assert!(parsed.incomplete_extended_languages.contains("jpn"));
                assert!(parsed.extended_items.is_empty());
                let [diagnostic] = parsed.diagnostics.as_slice() else {
                    panic!("異常を含む記述子の診断は1件");
                };
                let (fragment, offset, field_offset, code_offset, number) = if first_is_invalid {
                    (
                        &first,
                        first_offset,
                        first_offset + 11,
                        first_offset + 13,
                        0,
                    )
                } else {
                    (
                        &second,
                        second_offset,
                        second_offset + 9,
                        second_offset + 9,
                        1,
                    )
                };
                assert_eq!(diagnostic.offset, offset);
                assert_eq!(&diagnostic.raw_prefix, fragment);
                for (label, expected) in [
                    ("descriptor_number", number),
                    ("field_offset", field_offset),
                    ("code_offset", code_offset),
                ] {
                    assert!(diagnostic.message.contains(&format!("{label}={expected}")));
                }
            }
        }
    }

    #[test]
    fn extended_event_strict_and_lossy_limits_agree_before_reporting_continuation_errors() {
        let first = extended_item(0x01, b"jpn", b"\x0eA", &[0xa2; 100]);
        for invalid in [&b"\x1b$X"[..], b"\x9b1 f", b"\x01"] {
            for middle_size_tail in [false, true] {
                let mut second_text = vec![0xa2; 99];
                if middle_size_tail {
                    second_text.extend_from_slice(b"\x89\x0eA\x8a");
                }
                let failure_offset = first.len() + 9 + second_text.len();
                second_text.extend_from_slice(invalid);
                let second = extended_item(0x11, b"jpn", b"", &second_text);
                let parsed =
                    parse_terrestrial_event_descriptors(&[first.as_slice(), &second].concat());
                if middle_size_tail {
                    assert!(parsed.incomplete_extended_languages.is_empty());
                    assert!(parsed.diagnostics.is_empty());
                    assert_eq!(
                        parsed.extended_items[0].item_text,
                        format!("{}A", "あ".repeat(199))
                    );
                } else {
                    assert!(parsed.incomplete_extended_languages.contains("jpn"));
                    assert!(parsed.extended_items.is_empty());
                    let [diagnostic] = parsed.diagnostics.as_slice() else {
                        panic!("継続側の診断は1件");
                    };
                    assert_eq!(diagnostic.offset, first.len());
                    assert!(diagnostic.message.contains("descriptor_number=1"));
                    assert!(diagnostic
                        .message
                        .contains(&format!("code_offset={failure_offset}")));
                }
            }
        }
    }

    #[test]
    fn extended_event_item_fragments_continue_until_next_description() {
        let first = extended_item(0x01, b"jpn", b"\x0eABC", b"\x0eD");
        let second = extended_item(0x11, b"jpn", b"", b"EF");
        let bytes = [first, second].concat();
        let parsed = parse_terrestrial_event_descriptors(&bytes);
        assert_eq!(parsed.extended_items.len(), 1);
        assert_eq!(parsed.extended_items[0].item_description, "ABC");
        assert_eq!(parsed.extended_items[0].item_text, "DEF");
    }

    #[test]
    fn extended_event_does_not_publish_an_item_without_its_continuation_source() {
        let orphan = |number| extended_item(number, b"jpn", b"", b"\x0eAB");
        let empty = descriptor(0x4e, b"\x01jpn\x00\x00");
        let other_language = extended_item(0, b"eng", b"\x0eA", b"\x0eB");
        for (mut bytes, offset) in [
            (orphan(0), 0),
            ([empty.as_slice(), &orphan(0x11)].concat(), empty.len()),
        ] {
            bytes.extend_from_slice(&other_language);
            let parsed = parse_terrestrial_event_descriptors(&bytes);
            assert!(parsed.incomplete_extended_languages.contains("jpn"));
            assert!(!parsed.incomplete_extended_languages.contains("eng"));
            let [item] = parsed.extended_items.as_slice() else {
                panic!("継続元のある項目だけが残る");
            };
            assert_eq!(item.language_code, "eng");
            assert_eq!(item.item_description, "A");
            assert_eq!(item.item_text, "B");
            let diagnostic = parsed
                .diagnostics
                .iter()
                .find(|diagnostic| diagnostic.offset == offset)
                .expect("継続元のない記述子を診断する");
            assert_eq!(
                diagnostic.parse_status,
                DescriptorParseStatus::UnsupportedValue
            );
            assert_eq!(diagnostic.offset, offset);
        }
    }

    #[test]
    fn extended_event_item_can_split_inside_a_kanji_or_control() {
        let text = b"\x89\x23A\x8a\x1b$:\x21\x21\x1b$+9\x1b|\xa4\xf7";
        for onid in [0x0004, 0x7fe0] {
            for split in 1..text.len() {
                let first = extended_item(0x01, b"jpn", b"\x0eA", &text[..split]);
                let second = extended_item(0x11, b"jpn", b"", &text[split..]);
                for descriptors in [[first.as_slice(), &second], [second.as_slice(), &first]] {
                    let parsed = parse_event_descriptors(&descriptors.concat(), onid);
                    assert!(
                        parsed.diagnostics.is_empty(),
                        "onid={onid:#x} split={split}"
                    );
                    assert!(parsed.incomplete_extended_languages.is_empty());
                    let [item] = parsed.extended_items.as_slice() else {
                        panic!("継続項目は1件");
                    };
                    assert_eq!(item.item_description, "A");
                    assert_eq!(item.item_text, "A𠂉か\u{309a}");
                }
            }
        }

        for (control, expected) in [
            (&b"2 f\x0eB"[..], None),
            (&b"1 f\x0eB"[..], None),
            (&b" 1XB"[..], None),
            (&b"1 XB"[..], Some("AB")),
            (&b"0 fX\x9b1 f\x0eB"[..], Some("AB")),
        ] {
            let prefix = b"\x0eA\x9b";
            let full_text = [prefix.as_slice(), control].concat();
            let single = extended_item(0x00, b"jpn", b"\x0eA", &full_text);
            let split = [
                extended_item(0x01, b"jpn", b"\x0eA", prefix),
                extended_item(0x11, b"jpn", b"", control),
            ]
            .concat();
            for bytes in [single, split] {
                let parsed = parse_terrestrial_event_descriptors(&bytes);
                if let Some(expected) = expected {
                    let [item] = parsed.extended_items.as_slice() else {
                        panic!("正当な制御を含む項目が残る");
                    };
                    assert_eq!(item.item_text, expected);
                    assert!(parsed.diagnostics.is_empty());
                    assert!(parsed.incomplete_extended_languages.is_empty());
                } else {
                    assert!(parsed.extended_items.is_empty());
                    assert!(parsed.incomplete_extended_languages.contains("jpn"));
                    assert!(parsed.diagnostics.iter().any(|diagnostic| {
                        diagnostic.message.contains("malformed_or_truncated_csi")
                    }));
                }
            }
        }
    }

    #[test]
    fn extended_event_non_continuation_item_resets_decoder_state() {
        let first = extended_item(0x01, b"jpn", b"\x0eA", b"\x0eB");
        let second = extended_item(0x11, b"jpn", b"\x0eC", b"El");
        let bytes = [first, second].concat();
        let parsed = parse_terrestrial_event_descriptors(&bytes);
        assert_eq!(parsed.extended_items.len(), 2);
        assert_eq!(parsed.extended_items[0].item_text, "B");
        assert_eq!(parsed.extended_items[1].item_text, "東");
    }

    #[test]
    fn extended_event_language_sets_are_completed_independently() {
        let jpn = extended_item(0x00, b"jpn", b"\x0eA", b"\x0eJP");
        let eng = extended_item(0x00, b"eng", b"\x0eB", b"\x0eEN");
        let parsed = parse_terrestrial_event_descriptors(&[jpn.clone(), eng.clone()].concat());
        assert_eq!(parsed.extended_items.len(), 2);
        assert_eq!(parsed.extended_items[0].language_code, "jpn");
        assert_eq!(parsed.extended_items[0].item_text, "JP");
        assert_eq!(parsed.extended_items[1].language_code, "eng");
        assert_eq!(parsed.extended_items[1].item_text, "EN");
        assert!(parsed.diagnostics.is_empty());

        let mut incomplete_eng = eng;
        incomplete_eng[2] = 0x11;
        let parsed = parse_terrestrial_event_descriptors(&[jpn, incomplete_eng].concat());
        assert_eq!(parsed.extended_items.len(), 1);
        assert_eq!(parsed.extended_items[0].item_text, "JP");
        assert!(parsed.incomplete_extended_languages.contains("eng"));
        assert!(parsed.diagnostics.iter().any(|diagnostic| {
            !diagnostic.parse_status.is_structural_error()
                && diagnostic.message.contains("language=eng")
        }));
    }

    #[test]
    fn extended_event_strict_decode_failure_is_not_promoted() {
        for (malformed_text, reason) in [
            (&b"\x1b("[..], "truncated_escape"),
            (&b"\x1b$:\x22\x21"[..], "unassigned_graphic"),
            (&b"\xf4"[..], "unassigned_graphic"),
        ] {
            let parsed = parse_terrestrial_event_descriptors(&extended_item(
                0,
                b"jpn",
                b"\x0eA",
                malformed_text,
            ));
            assert!(parsed.incomplete_extended_languages.contains("jpn"));
            assert!(!parsed.unknown_extended_language);
            assert!(parsed.extended_items.is_empty());
            assert!(parsed.diagnostics.iter().any(|diagnostic| {
                diagnostic.parse_status == DescriptorParseStatus::UnsupportedValue
                    && diagnostic.message.contains("language=jpn")
                    && diagnostic.message.contains("field=itemText")
                    && diagnostic.message.contains("field_offset=")
                    && diagnostic.message.contains(reason)
            }));
        }
    }

    #[test]
    fn either_damaged_item_marks_the_whole_language_incomplete() {
        let first = [0x1b, b'(', b'B', b'B'];
        let second = [0x1b, b'(', b'B', b'D'];
        let damaged = [0x1b, b'('];
        for (first, second, count) in [
            (&first[..], &second[..], 2),
            (&damaged[..], &second[..], 1),
            (&first[..], &damaged[..], 1),
        ] {
            let bytes = [
                extended_item(0x01, b"jpn", b"\x0eC", first),
                extended_item(0x11, b"jpn", b"\x0eA", second),
            ]
            .concat();
            let parsed = parse_terrestrial_event_descriptors(&bytes);
            assert_eq!(
                parsed.incomplete_extended_languages.contains("jpn"),
                count == 1
            );
            assert_eq!(parsed.extended_items.len(), count);
        }
    }

    #[test]
    fn extended_event_diagnostic_prefix_includes_header_even_when_body_matches_it() {
        let mut bytes = Vec::new();
        for number in 0..=14 {
            let number = (number << 4) | 14;
            if number == 0x4e {
                let mut text = vec![b' '; 90];
                text.push(0x1b);
                bytes.extend(extended_item(number, b"eng", b"\x0eA", &text));
            } else {
                bytes.extend(descriptor(0x4e, &[number, b'e', b'n', b'g', 0, 0]));
            }
        }
        let parsed = parse_terrestrial_event_descriptors(&bytes);
        assert!(parsed.incomplete_extended_languages.contains("eng"));
        let diagnostic = parsed
            .diagnostics
            .iter()
            .find(|entry| {
                entry.parse_status == DescriptorParseStatus::UnsupportedValue
                    && entry.message.contains("descriptor_number=4")
            })
            .unwrap();
        assert_eq!(
            &diagnostic.raw_prefix[..6],
            &[0x4e, 101, 0x4e, b'e', b'n', b'g']
        );
    }

    #[test]
    fn complete_unknown_descriptors_do_not_invalidate_extended_languages() {
        for tag in [0xfe, 0xff] {
            for body in [&[][..], &[0x11, 0x22][..]] {
                let parsed = parse_terrestrial_event_descriptors(&descriptor(tag, body));
                assert!(!parsed.unknown_extended_language);
                assert!(parsed.incomplete_extended_languages.is_empty());
                assert_eq!(
                    parsed.diagnostics[0].parse_status,
                    DescriptorParseStatus::UnsupportedValue
                );
            }
        }
    }

    #[test]
    fn truncated_descriptor_prefix_preserves_received_reserved_header() {
        for input in [
            &[0xff, 4, 0x12, 0x34][..],
            &[0xff, 4],
            &[0xff],
            &[0xfe, 4, 0x12, 0x34],
        ] {
            let parsed = parse_terrestrial_event_descriptors(input);
            assert!(parsed.unknown_extended_language);

            let diagnostic = &parsed.diagnostics[0];
            assert_eq!(
                diagnostic.parse_status,
                DescriptorParseStatus::TruncatedDescriptor
            );
            assert_eq!(diagnostic.raw_prefix, input);
        }
    }

    #[test]
    fn lossy_text_fields_publish_replacement_diagnostics_with_input_prefix() {
        let malformed_text = [0x1b, b'$', b'X'];
        let mut short = vec![b'j', b'p', b'n', malformed_text.len() as u8];
        short.extend_from_slice(&malformed_text);
        short.push(0);
        let mut component = vec![0x01, 0x02, 0x03, b'j', b'p', b'n'];
        component.extend_from_slice(&malformed_text);
        let mut audio = vec![0x02, 0x03, 0x04, 0x0f, 0x00, 0x40, b'j', b'p', b'n'];
        audio.extend_from_slice(&malformed_text);
        let mut series = vec![0x12, 0x34, 0x00, 0x0f, 0xff, 0x00, 0x10, 0x02];
        series.extend_from_slice(&malformed_text);

        let mut bytes = descriptor(0x4d, &short);
        bytes.extend_from_slice(&descriptor(0x50, &component));
        bytes.extend_from_slice(&descriptor(0xc4, &audio));
        bytes.extend_from_slice(&descriptor(0xd5, &series));
        let parsed = parse_terrestrial_event_descriptors(&bytes);

        for field in ["eventName", "text", "seriesName"] {
            assert!(parsed.diagnostics.iter().any(|diagnostic| {
                diagnostic.message.contains(&format!("field={}", field))
                    && diagnostic.message.contains("replacement_count=1")
                    && diagnostic.message.contains("input_prefix_hex:1b2458")
            }));
        }
        assert_eq!(parsed.title, "�");
        assert_eq!(parsed.components[0].text, "�");
        assert_eq!(parsed.audio_components[0].text, "�");
        assert_eq!(parsed.series[0].series_name, "�");
    }

    #[test]
    fn audio_component_sampling_rate_ignores_reserved_lsb() {
        let body = [0x22, 0x03, 0x08, 0x0f, 0x00, 0b0101_1111, b'j', b'p', b'n'];
        let mut diagnostics = EventDescriptors::default();
        let parsed =
            parse_audio_component_descriptor(&body, &mut diagnostics, 0xc4, 0, body.len()).unwrap();
        assert_eq!(parsed.quality_indicator, 1);
        assert_eq!(parsed.sampling_rate, 7);
        assert!(diagnostics.diagnostics.is_empty());
    }

    #[test]
    fn parental_rating_keeps_full_rating_byte_and_reports_bad_length() {
        let desc = parse_terrestrial_event_descriptors(&[0x55, 0x05, b'J', b'P', b'N', 0x8f, 0xaa]);
        assert!(desc.parental_ratings.is_empty());
        assert!(desc.parental_rating_descriptors[0].entries.is_empty());
        assert_eq!(
            desc.parental_rating_descriptors[0].raw_descriptor_bytes,
            [0x55, 0x05, b'J', b'P', b'N', 0x8f, 0xaa]
        );
        assert!(desc
            .diagnostics
            .iter()
            .any(|d| d.parse_status == DescriptorParseStatus::MalformedLength));
    }

    #[test]
    fn series_descriptor_accepts_an_eight_byte_fixed_part_without_a_name() {
        let body = [0x12, 0x34, 0x25, 0xef, 0xd2, 0x00, 0x60, 0x0a];
        let desc = parse_terrestrial_event_descriptors(&descriptor(0xd5, &body));
        assert!(desc.diagnostics.is_empty());
        let [series] = desc.series.as_slice() else {
            panic!("シリーズ記述子は1件");
        };
        assert!(series.series_name.is_empty());
        assert_eq!(series.repeat_label, 2);
        assert_eq!(series.episode_number, 6);
        assert_eq!(series.last_episode_number, 10);

        let desc = parse_terrestrial_event_descriptors(&descriptor(0xd5, &body[..7]));
        assert!(desc.series.is_empty());
        assert_eq!(
            desc.diagnostics[0].parse_status,
            DescriptorParseStatus::MalformedLength
        );
    }

    #[test]
    fn malformed_descriptor_loop_is_recorded_in_diagnostics() {
        let desc = parse_terrestrial_event_descriptors(&[0x4d, 0x10, b'j', b'p']);
        assert!(desc
            .diagnostics
            .iter()
            .any(|d| d.parse_status == DescriptorParseStatus::TruncatedDescriptor));
    }
}

#[cfg(test)]
mod r51_descriptor_coverage_tests {
    use super::*;

    fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag, body.len() as u8];
        out.extend_from_slice(body);
        out
    }

    fn arib_alnum(text: &[u8]) -> Vec<u8> {
        let mut out = vec![0x1b, b'(', b'B'];
        out.extend_from_slice(text);
        out
    }

    #[test]
    fn terrestrial_short_event_omits_only_xcs_alternatives_that_exceed_width() {
        for (prefix_len, title_field) in [(39, true), (79, false)] {
            for (tail, suffix, diagnosed) in [
                (b"\xf4".as_slice(), "A", false),
                (b"\xf4\x9b0 f\xa2\x9b1 f".as_slice(), "A", false),
                (b"\xf4\x9b0 f\x89\x0eB\x9b1 f".as_slice(), "AB", true),
            ] {
                let mut field = vec![0xa2; prefix_len];
                field.extend_from_slice(b"\x89\x0eA\x8a");
                field.extend_from_slice(tail);
                let (title, text) = if title_field {
                    (field.as_slice(), b"\x0eT".as_slice())
                } else {
                    (b"\x0eT".as_slice(), field.as_slice())
                };
                let mut body = b"jpn".to_vec();
                body.push(title.len() as u8);
                body.extend_from_slice(title);
                body.push(text.len() as u8);
                body.extend_from_slice(text);
                let parsed = parse_event_descriptors(&descriptor(0x4d, &body), 0x7fe0);
                let expected = format!("{}{suffix}", "あ".repeat(prefix_len));
                if title_field {
                    assert_eq!(parsed.title, expected);
                    assert_eq!(parsed.description, "T");
                } else {
                    assert_eq!(parsed.description, expected);
                    assert_eq!(parsed.title, "T");
                }
                assert_eq!(parsed.diagnostics.len(), usize::from(diagnosed));
                if diagnosed {
                    let diagnostic = &parsed.diagnostics[0];
                    assert_eq!(diagnostic.descriptor_tag, 0x4d);
                    assert!(diagnostic.message.contains("reason=unassigned_graphic"));
                    assert!(diagnostic.message.contains(if title_field {
                        "field=eventName"
                    } else {
                        "field=text"
                    }));
                }
            }
        }
    }

    #[test]
    fn short_event_descriptor_sets_title_and_description() {
        let title = arib_alnum(b"AB");
        let text = arib_alnum(b"CD");
        let mut body = b"jpn".to_vec();
        body.push(title.len() as u8);
        body.extend_from_slice(&title);
        body.push(text.len() as u8);
        body.extend_from_slice(&text);
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0x4d, &body));
        assert_eq!(parsed.title, "AB");
        assert_eq!(parsed.description, "CD");
        assert_eq!(parsed.short_events.len(), 1);
        assert_eq!(parsed.short_events[0].language_code, "jpn");

        let mut english = b"eng".to_vec();
        let english_title = arib_alnum(b"EF");
        let english_text = arib_alnum(b"GH");
        english.push(english_title.len() as u8);
        english.extend_from_slice(&english_title);
        english.push(english_text.len() as u8);
        english.extend_from_slice(&english_text);
        let mut multilingual = descriptor(0x4d, &body);
        multilingual.extend_from_slice(&descriptor(0x4d, &english));
        let parsed = parse_terrestrial_event_descriptors(&multilingual);
        assert_eq!(parsed.title, "AB");
        assert_eq!(parsed.description, "CD");
        assert_eq!(parsed.short_events.len(), 2);
        assert_eq!(parsed.short_events[1].language_code, "eng");
        assert_eq!(parsed.short_events[1].title, "EF");
        assert_eq!(parsed.short_events[1].text, "GH");

        let mut duplicate = descriptor(0x4d, &body);
        duplicate.extend_from_slice(&descriptor(0x4d, &body));
        let parsed = parse_terrestrial_event_descriptors(&duplicate);
        assert_eq!(parsed.short_events.len(), 1);
        assert!(parsed
            .diagnostics
            .iter()
            .any(
                |diagnostic| diagnostic.parse_status == DescriptorParseStatus::InvalidSequence
                    && diagnostic.message.contains("language=jpn")
            ));
    }

    #[test]
    fn content_descriptor_keeps_arib_classification_and_display_name() {
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0x54, &[0x12, 0x34]));
        assert_eq!(parsed.contents.len(), 1);
        assert_eq!(parsed.contents[0].content_nibble_level_1, 1);
        assert_eq!(parsed.contents[0].content_nibble_level_2, 2);
        assert_eq!(parsed.contents[0].user_nibble_1, 3);
        assert_eq!(parsed.contents[0].user_nibble_2, 4);
        assert!(parsed.contents[0].arib_display_name.contains("スポーツ"));
    }

    #[test]
    fn component_descriptor_keeps_language_and_text() {
        let mut body = vec![0x11, 0xb3, 0x07, b'j', b'p', b'n'];
        body.extend_from_slice(&arib_alnum(b"V"));
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0x50, &body));
        assert_eq!(parsed.components.len(), 1);
        assert_eq!(parsed.components[0].stream_content, 1);
        assert_eq!(parsed.components[0].component_type, 0xb3);
        assert_eq!(parsed.components[0].component_tag, 7);
        assert_eq!(parsed.components[0].language_code, "jpn");
        assert_eq!(parsed.components[0].text, "V");
    }

    #[test]
    fn malformed_component_and_extended_languages_keep_text_separate_from_japanese() {
        for invalid in [[0; 3], [0xff; 3]] {
            let component = descriptor(0x50, &[&b"\xf1\xb3\x00"[..], &invalid, b"?M"].concat());
            let valid_component = descriptor(0x50, b"\xf1\xb3\x00jpn\x0eB");
            let extended = extended_item(0, &invalid, b"\x0eA", b"?M");
            let valid_extended = extended_item(0, b"jpn", b"\x0eB", b"\x0eC");
            for onid in [4, 0x7fe0] {
                let event = parse_event_descriptors(&[&component[..], &extended].concat(), onid);
                assert_eq!(event.components[0].text, "人");
                assert_eq!(event.extended_items[0].item_text, "人");
                assert_eq!(event.diagnostics.len(), 2);
                let event = parse_event_descriptors(
                    &[&component[..], &extended, &valid_component, &valid_extended].concat(),
                    onid,
                );
                assert_eq!(event.components.len(), 1);
                assert_eq!(event.components[0].text, "B");
                assert_eq!(event.extended_items.len(), 1);
                assert_eq!(event.extended_items[0].item_text, "C");
            }
        }
    }

    #[test]
    fn invalid_component_language_is_diagnostic_only_and_next_descriptor_survives() {
        for invalid in [[0xff, b'p', b'n'], [b' ', b'p', b'n'], [b'e', b'n', b'1']] {
            let mut body = vec![0x11, 0xb3, 0x07];
            body.extend_from_slice(&invalid);
            let mut bytes = descriptor(0x50, &body);
            bytes.extend_from_slice(&descriptor(0x50, &[0x11, 0xb3, 0x08, b'j', b'p', b'n']));
            let parsed = parse_terrestrial_event_descriptors(&bytes);
            assert_eq!(parsed.components.len(), 1);
            assert_eq!(parsed.components[0].component_tag, 8);
            assert_eq!(
                parsed.diagnostics[0].parse_status,
                DescriptorParseStatus::UnsupportedValue
            );
            assert_eq!(parsed.diagnostics[0].descriptor_tag, 0x50);
        }
    }

    #[test]
    fn invalid_primary_or_secondary_audio_language_cannot_be_promoted() {
        for language_start in [6, 9] {
            let mut body = vec![
                0x12, 0x03, 0x10, 0x0f, 0, 0x80, b'j', b'p', b'n', b'e', b'n', b'g',
            ];
            body[language_start] = 0xff;
            let parsed = parse_terrestrial_event_descriptors(&descriptor(0xc4, &body));
            assert!(parsed.audio_components.is_empty());
            assert_eq!(
                parsed.diagnostics[0].parse_status,
                DescriptorParseStatus::UnsupportedValue
            );
            assert_eq!(parsed.diagnostics[0].descriptor_tag, 0xc4);
        }
    }

    #[test]
    fn event_group_descriptor_keeps_same_network_reference() {
        let body = [0x11, 0x00, 0x65, 0x01, 0x23];
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0xd6, &body));
        assert_eq!(parsed.event_groups.len(), 1);
        assert_eq!(parsed.event_groups[0].group_type, 1);
        assert_eq!(parsed.event_groups[0].events[0].service_id, 101);
        assert_eq!(parsed.event_groups[0].events[0].event_id, 0x0123);
    }

    #[test]
    fn linkage_descriptor_keeps_private_data() {
        let body = [0x00, 0x11, 0x00, 0x22, 0x00, 0x65, 0x0d, 0xaa, 0xbb];
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0x4a, &body));
        assert_eq!(parsed.linkages.len(), 1);
        assert_eq!(parsed.linkages[0].transport_stream_id, 0x0011);
        assert_eq!(parsed.linkages[0].original_network_id, 0x0022);
        assert_eq!(parsed.linkages[0].service_id, 101);
        assert_eq!(parsed.linkages[0].linkage_type, 0x0d);
        assert_eq!(parsed.linkages[0].private_data, vec![0xaa, 0xbb]);
    }

    #[test]
    fn series_name_starts_after_the_fixed_part_and_falls_back_to_the_title() {
        let fixed = b"\x12\x34\x25\xef\xd2\x00\x60\x0a";
        let short = descriptor(0x4d, b"jpn\x02\x0eA\x00");
        for onid in [0x0004, 0x0006, 0x0007, 0x7fe0] {
            for (name, expected) in [(&b"\x1b$9?M"[..], "人"), (&b""[..], "A")] {
                let series = descriptor(0xd5, &[fixed.as_slice(), name].concat());
                for (first, second) in [(&series, &short), (&short, &series)] {
                    let parsed =
                        parse_event_descriptors(&[first.as_slice(), second].concat(), onid);
                    let [series] = parsed.series.as_slice() else {
                        panic!("シリーズ記述子は1件");
                    };
                    assert_eq!(series.series_name, expected);
                    assert_eq!(series.episode_number, 6);
                    assert_eq!(series.last_episode_number, 10);
                    assert_eq!(parsed.title, "A");
                    assert!(parsed.diagnostics.is_empty());
                }
            }
        }
    }

    #[test]
    fn component_and_series_names_follow_independent_byte_and_character_limits() {
        let video = b"\x01\x02\x03jpn";
        let audio = b"\x02\x03\x04\x0f\x00\x40jpn";
        let series = b"\x12\x34\x25\xef\xd2\x00\x60\x0a";
        for (onid, series_bytes) in [(0x0004, 40), (0x0006, 40), (0x0007, 40), (0x7fe0, 48)] {
            for (tag, header, byte_count, char_count) in [
                (0x50, video.as_slice(), 16, 8),
                (0xc4, audio.as_slice(), 33, 16),
                (0xd5, series.as_slice(), series_bytes, 20),
            ] {
                let mut char_boundary = vec![0xa2; char_count];
                char_boundary.push(0xf4);
                let mut byte_boundary = vec![0x0f; byte_count];
                byte_boundary[0] = 0xa2;
                byte_boundary[byte_count - 1] = 0xa2;
                byte_boundary.push(0xf4);
                for (text, expected) in [(char_boundary, char_count), (byte_boundary, 2)] {
                    let body = [header, &text].concat();
                    let parsed = parse_event_descriptors(&descriptor(tag, &body), onid);
                    let name = match tag {
                        0x50 => &parsed.components[0].text,
                        0xc4 => &parsed.audio_components[0].text,
                        _ => &parsed.series[0].series_name,
                    };
                    assert_eq!(name, &"あ".repeat(expected));
                    assert!(parsed.diagnostics.is_empty());
                }
            }

            let audio = descriptor(0xc4, &[audio.as_slice(), b"\x0eA\rB\rC\rD"].concat());
            let parsed = parse_event_descriptors(&audio, onid);
            assert_eq!(parsed.audio_components[0].text, "A\nB");
            assert!(parsed.diagnostics.is_empty());
        }
    }

    #[test]
    fn series_descriptor_keeps_valid_flag_and_full_mjd() {
        for (flags, pattern, valid) in [(0x25, 2, true), (0x24, 2, false), (0x2a, 5, false)] {
            let body = [0x12, 0x34, flags, 0xe1, 0x23, 0x00, 0x30, 0x0c];
            let parsed = parse_terrestrial_event_descriptors(&descriptor(0xd5, &body));
            let series = parsed.series.first().expect("シリーズ記述子");
            assert_eq!(series.expire_date_valid, valid);
            assert_eq!(series.expire_date, 0xe123);
            assert_eq!(series.repeat_label, 2);
            assert_eq!(series.program_pattern, pattern);
        }
    }

    #[test]
    fn unknown_descriptor_is_preserved_for_diagnostics() {
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0xfe, &[0x12, 0x34, 0x56]));
        assert_eq!(parsed.unknown, vec![(0xfe, vec![0x12, 0x34, 0x56])]);
        assert!(parsed.diagnostics.iter().any(|d| d.descriptor_tag == 0xfe
            && d.parse_status == DescriptorParseStatus::UnsupportedValue));
        let json = event_descriptors_to_json(&parsed);
        assert!(json.contains("unknownDescriptors"));
        assert!(json.contains("\"schema\":\"maleicacid.tv.descriptorDiagnostic\""));
        assert!(json.contains("\"code\":\"UNKNOWN_DESCRIPTOR\""));
    }

    #[test]
    fn unsupported_country_bytes_remain_in_descriptor_facts_without_normal_rating_promotion() {
        let raw = descriptor(0x55, &[b'J', b'P', b'N', 12, 0xff, 0, b'X', 0x8f]);
        let parsed = parse_terrestrial_event_descriptors(&raw);
        assert!(parsed.parental_ratings.is_empty());
        let descriptor = &parsed.parental_rating_descriptors[0];
        assert_eq!(
            descriptor.parse_status,
            DescriptorParseStatus::UnsupportedValue
        );
        assert_eq!(descriptor.raw_descriptor_bytes, raw);
        assert_eq!(descriptor.entries[1].raw_rating_byte, 0x8f);
        assert_eq!(
            descriptor.entries[1]
                .country_code
                .chars()
                .map(u32::from)
                .collect::<Vec<_>>(),
            [255, 0, 88]
        );
    }

    #[test]
    fn parental_rating_descriptor_diagnostics_keep_android_rating_domain_out_of_rust_output() {
        let parsed =
            parse_terrestrial_event_descriptors(&descriptor(0x55, &[b'J', b'P', b'N', 12]));
        assert_eq!(parsed.parental_ratings.len(), 1);
        let json = event_descriptors_to_json(&parsed);
        assert!(json.contains("\"country\":\"JPN\""));
        assert!(json.contains("\"rawRatingByte\":12"));
        let android_domain = format!("{}.{}", "com.android", "tv");
        let isdb_rating = format!("{}{}", "IS", "DB_12");
        let old_rating_system = format!("{}{}", "AR", "IB_JP");
        let old_rating = format!("{}{}", "AG", "E_12");
        assert!(!json.contains(android_domain.as_str()));
        assert!(!json.contains(isdb_rating.as_str()));
        assert!(!json.contains(old_rating_system.as_str()));
        assert!(!json.contains(old_rating.as_str()));
    }

    #[test]
    fn malformed_and_truncated_parental_rating_descriptors_are_diagnostics_not_android_projection()
    {
        let malformed =
            parse_terrestrial_event_descriptors(&descriptor(0x55, &[b'J', b'P', b'N', 12, 0xaa]));
        assert!(malformed
            .diagnostics
            .iter()
            .any(|d| d.parse_status == DescriptorParseStatus::MalformedLength));
        let malformed_json = event_descriptors_to_json(&malformed);
        assert!(malformed_json.contains("MalformedLength"));
        let android_domain = format!("{}.{}", "com.android", "tv");
        let isdb_rating = format!("{}{}", "IS", "DB_12");
        assert!(!malformed_json.contains(android_domain.as_str()));
        assert!(!malformed_json.contains(isdb_rating.as_str()));

        let truncated = parse_terrestrial_event_descriptors(&[0x55, 0x04, b'J', b'P']);
        assert!(truncated
            .diagnostics
            .iter()
            .any(|d| d.parse_status == DescriptorParseStatus::TruncatedDescriptor));
        let truncated_json = event_descriptors_to_json(&truncated);
        assert!(truncated_json.contains("TruncatedDescriptor"));
        let isdb_prefix = format!("{}{}", "IS", "DB_");
        assert!(!truncated_json.contains(android_domain.as_str()));
        assert!(!truncated_json.contains(isdb_prefix.as_str()));
    }

    #[test]
    fn malformed_short_event_does_not_project_title_or_description() {
        let mut body = b"jpn".to_vec();
        body.push(10);
        body.extend_from_slice(&arib_alnum(b"A"));
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0x4d, &body));
        assert!(parsed.title.is_empty());
        assert!(parsed.description.is_empty());
        assert!(parsed
            .diagnostics
            .iter()
            .any(|d| d.parse_status == DescriptorParseStatus::MalformedLength
                && d.descriptor_tag == 0x4d));
    }

    #[test]
    fn extended_event_sequence_validates_each_number_for_each_language() {
        let english = extended_item(0, b"eng", b"\x0eC", b"\x0eD");
        for (numbers, error) in [
            ([0x01, 0x11], None),
            ([0x02, 0x12], Some(("missing_descriptor_number=2", false))),
            ([0x01, 0x12], Some(("last_descriptor_number=2", true))),
            ([0x01, 0x01], Some(("番号が重複", true))),
            ([0x01, 0x21], Some(("番号が範囲外", true))),
            ([0x02, 0x22], Some(("missing_descriptor_number=1", false))),
        ] {
            let first = extended_item(numbers[0], b"jpn", b"\x0eA", b"\x0eB");
            let second = extended_item(numbers[1], b"jpn", b"\x0eE", b"\x0eF");
            for reverse in [false, true] {
                let (left, right) = if reverse {
                    (&second, &first)
                } else {
                    (&first, &second)
                };
                let bytes = [left.as_slice(), &english, right].concat();
                let parsed = parse_terrestrial_event_descriptors(&bytes);
                let items = |lang| {
                    parsed
                        .extended_items
                        .iter()
                        .filter(|item| item.language_code == lang)
                        .map(|item| (item.item_description.as_str(), item.item_text.as_str()))
                        .collect::<Vec<_>>()
                };
                assert_eq!(items("eng"), [("C", "D")]);
                if let Some((message, offending_fragment)) = error {
                    assert!(items("jpn").is_empty());
                    assert!(parsed.incomplete_extended_languages.contains("jpn"));
                    let [diagnostic] = parsed.diagnostics.as_slice() else {
                        panic!("番号列の診断は1件");
                    };
                    assert_eq!(
                        diagnostic.parse_status,
                        DescriptorParseStatus::UnsupportedValue
                    );
                    assert!(diagnostic.message.contains(message));
                    if offending_fragment {
                        let (fragment, offset) = if reverse && numbers[0] != numbers[1] {
                            (left, 0)
                        } else {
                            (right, left.len() + english.len())
                        };
                        assert_eq!(diagnostic.offset, offset);
                        assert_eq!(&diagnostic.raw_prefix, fragment);
                    } else {
                        assert!(diagnostic.raw_prefix.is_empty());
                    }
                } else {
                    assert_eq!(items("jpn"), [("A", "B"), ("E", "F")]);
                    assert!(parsed.incomplete_extended_languages.is_empty());
                    assert!(parsed.diagnostics.is_empty());
                }
            }
        }
    }

    #[test]
    fn malformed_content_audio_and_event_group_are_not_partially_projected() {
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0x54, &[0x12]));
        assert!(parsed.contents.is_empty());
        assert!(parsed.diagnostics.iter().any(|d| d.descriptor_tag == 0x54
            && d.parse_status == DescriptorParseStatus::MalformedLength));

        let parsed = parse_terrestrial_event_descriptors(&descriptor(
            0xc4,
            &[0x22, 0x03, 0x08, 0x0f, 0x00, 0x80, b'j', b'p', b'n'],
        ));
        assert!(parsed.audio_components.is_empty());
        assert!(parsed.diagnostics.iter().any(|d| d.descriptor_tag == 0xc4
            && d.parse_status == DescriptorParseStatus::MalformedLength));

        let parsed = parse_terrestrial_event_descriptors(&descriptor(0xd6, &[0x40, 0x00]));
        assert!(parsed.event_groups.is_empty());
        assert!(parsed.diagnostics.iter().any(|d| d.descriptor_tag == 0xd6
            && d.parse_status == DescriptorParseStatus::MalformedLength));
    }

    #[test]
    fn parental_rating_raw_descriptor_hex_includes_tag_and_declared_length() {
        let parsed =
            parse_terrestrial_event_descriptors(&descriptor(0x55, &[b'J', b'P', b'N', 12]));
        let json = event_descriptors_to_json(&parsed);
        assert!(json.contains("\"rawDescriptorHex\":\"55044a504e0c\""));
    }

    #[test]
    fn descriptor_diagnostic_json_uses_v1_schema_shape() {
        let mut body = b"jpn".to_vec();
        body.push(10);
        body.extend_from_slice(&arib_alnum(b"A"));
        let parsed = parse_terrestrial_event_descriptors(&descriptor(0x4d, &body));
        let json = event_descriptors_to_json(&parsed);
        assert!(json.contains("\"schemaVersion\":1"));
        assert!(json.contains("\"diagnostics\":["));
        assert!(json.contains("\"schema\":\"maleicacid.tv.descriptorDiagnostic\""));
        assert!(json.contains("\"schemaVersion\":1"));
        assert!(json.contains("\"severity\":\"warning\""));
        assert!(json.contains("\"code\":\"MALFORMED_LENGTH\""));
        assert!(json.contains("\"descriptor\":{"));
        assert!(json.contains("\"parseStatus\":\"MalformedLength\""));
        assert!(json.contains("\"tag\":77"));
        assert!(json.contains("\"rawPrefixHex\":\"4d08"));
        assert!(json.contains("\"actualRemainingLength\":"));
        assert!(!json.contains("diagnosticCode"));
        assert!(!json.contains("descriptorOffset"));
    }
}

#[cfg(test)]
mod event_group_structure_tests {
    use super::*;

    #[test]
    fn non_other_network_group_preserves_private_data() {
        let body = [0x21, 0x00, 0x65, 0x00, 0xca, 0xde, 0xad, 0xbe];
        let group = parse_event_group_descriptor(&body).expect("valid group type 2");
        assert_eq!(group.group_type, 2);
        assert_eq!(group.events.len(), 1);
        assert_eq!(group.events[0].service_id, 101);
        assert_eq!(group.events[0].event_id, 202);
        assert!(group.other_network_events.is_empty());
        assert_eq!(group.private_data, vec![0xde, 0xad, 0xbe]);
    }

    #[test]
    fn other_network_group_uses_eight_byte_references() {
        let body = [
            0x41, 0x00, 0x65, 0x00, 0xca, 0x00, 0x06, 0x40, 0x74, 0x00, 0x68, 0x01, 0xca,
        ];
        let group = parse_event_group_descriptor(&body).expect("valid group type 4");
        assert_eq!(group.group_type, 4);
        assert_eq!(group.events.len(), 1);
        assert_eq!(group.other_network_events.len(), 1);
        let related = &group.other_network_events[0];
        assert_eq!(related.original_network_id, 6);
        assert_eq!(related.transport_stream_id, 0x4074);
        assert_eq!(related.service_id, 104);
        assert_eq!(related.event_id, 458);
        assert!(group.private_data.is_empty());
    }

    #[test]
    fn other_network_group_rejects_trailing_partial_reference() {
        let body = [0x40, 0x00];
        assert!(parse_event_group_descriptor(&body).is_none());
    }
}

#[cfg(test)]
mod component_group_structure_tests {
    use super::*;

    #[test]
    fn mvtv_main_group_preserves_component_tags() {
        // type=0 (MVTV)、total_bit_rate_flag=0、groupは1個、group id=0、CA unitは1個。
        // CA_unit_id=1で映像・音声・字幕のcomponent tagを持ち、textは空。
        let body = [0x01, 0x01, 0x13, 0x00, 0x10, 0x30, 0x00];
        let mut bytes = vec![0xd9, body.len() as u8];
        bytes.extend_from_slice(&body);
        let parsed = parse_terrestrial_event_descriptors(&bytes);
        assert!(parsed.diagnostics.is_empty());
        assert_eq!(parsed.component_groups.len(), 1);
        let descriptor = &parsed.component_groups[0];
        assert_eq!(descriptor.component_group_type, 0);
        assert_eq!(descriptor.groups.len(), 1);
        assert_eq!(descriptor.groups[0].component_group_id, 0);
        assert_eq!(descriptor.groups[0].component_tags, vec![0x00, 0x10, 0x30]);
    }
}
