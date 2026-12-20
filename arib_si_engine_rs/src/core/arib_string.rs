include!("arib_jis_x0208_table.rs");
include!("arib_jis_x0213_table.rs");
include!("arib_extended_graphic_table.rs");

pub const ARIB_STRING_DECODER_SCOPE: &str = "mirakc_scope_non_caption_si_epg_only";

fn bytes_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AribStringDecodeError {
    TruncatedEscape,
    TruncatedGraphic,
    UnsupportedEscape,
    UnsupportedControl,
    MalformedCsi,
    MiddleSizeGraphic,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ErrorPolicy {
    Strict,
    Replace,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AribStringDecodeDiagnostic {
    pub replacement_count: usize,
    pub unsupported_escape_count: usize,
    pub truncated_escape_count: usize,
    pub truncated_graphic_count: usize,
    pub entries: Vec<AribStringDecodeDiagnosticEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AribStringDecodeDiagnosticEntry {
    pub offset: usize,
    pub input_prefix_hex: String,
    pub code_set_or_control: String,
    pub reason: String,
    pub replacement_emitted: bool,
}

impl AribStringDecodeDiagnostic {
    fn record_entry(
        &mut self,
        bytes: &[u8],
        offset: usize,
        code_set_or_control: &str,
        reason: &str,
        replacement_emitted: bool,
    ) {
        self.entries.push(AribStringDecodeDiagnosticEntry {
            offset,
            input_prefix_hex: {
                let remaining = bytes.get(offset..).unwrap_or_default();
                bytes_hex_lower(&remaining[..remaining.len().min(8)])
            },
            code_set_or_control: code_set_or_control.to_string(),
            reason: reason.to_string(),
            replacement_emitted,
        });
    }

    pub fn summary(&self) -> String {
        let entries = self
            .entries
            .iter()
            .map(|entry| {
                format!(
                    "{{offset:{} input_prefix_hex:{} code:{} reason:{} replacement:{}}}",
                    entry.offset,
                    entry.input_prefix_hex,
                    entry.code_set_or_control,
                    entry.reason,
                    entry.replacement_emitted
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "scope={} replacement_count={} unsupported_escape_count={} truncated_escape_count={} truncated_graphic_count={} entries=[{}]",
            ARIB_STRING_DECODER_SCOPE,
            self.replacement_count,
            self.unsupported_escape_count,
            self.truncated_escape_count,
            self.truncated_graphic_count,
            entries
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GraphicSet {
    Alnum,
    Hiragana,
    Katakana,
    JisX0201Katakana,
    Kanji(KanjiSet),
    AdditionalSymbols,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KanjiSet {
    Legacy,
    Plane1,
    Plane2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GraphicSlot {
    G0,
    G1,
    G2,
    G3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct InvocationState {
    g0: GraphicSet,
    g1: GraphicSet,
    g2: GraphicSet,
    g3: GraphicSet,
    gl: GraphicSlot,
    gr: GraphicSlot,
    middle_size: bool,
}

impl InvocationState {
    fn graphic_set(self, slot: GraphicSlot) -> GraphicSet {
        match slot {
            GraphicSlot::G0 => self.g0,
            GraphicSlot::G1 => self.g1,
            GraphicSlot::G2 => self.g2,
            GraphicSlot::G3 => self.g3,
        }
    }
}

impl Default for InvocationState {
    fn default() -> Self {
        // SI運用profileの従来8単位符号初期状態に合わせ、G0/GLは漢字第1面とする。
        // G1は英数字、G2はひらがな、G3はカタカナ、GRはLS2R(G2)。
        Self {
            g0: GraphicSet::Kanji(KanjiSet::Plane1),
            g1: GraphicSet::Alnum,
            g2: GraphicSet::Hiragana,
            g3: GraphicSet::Katakana,
            gl: GraphicSlot::G0,
            gr: GraphicSlot::G2,
            middle_size: false,
        }
    }
}

fn decode_single_shift(
    set: GraphicSet,
    bytes: &[u8],
    index: usize,
) -> Result<(String, usize), AribStringDecodeError> {
    let first = *bytes
        .get(index + 1)
        .ok_or(AribStringDecodeError::TruncatedGraphic)?;
    let value = match set {
        GraphicSet::Alnum => (first as char).to_string(),
        GraphicSet::Hiragana => map_hiragana(first).to_string(),
        GraphicSet::Katakana => map_katakana(first).to_string(),
        GraphicSet::JisX0201Katakana => map_jis_x0201_katakana(first).to_string(),
        GraphicSet::Kanji(_) | GraphicSet::AdditionalSymbols => {
            let second = *bytes
                .get(index + 2)
                .ok_or(AribStringDecodeError::TruncatedGraphic)?;
            map_two_byte_graphic(set, first, second).to_string()
        }
    };
    let consumed_after_control = if is_two_byte_graphic(set) { 2 } else { 1 };
    Ok((value, consumed_after_control))
}

fn consume_csi(bytes: &[u8]) -> Result<usize, AribStringDecodeError> {
    if bytes.first() != Some(&0x9b) {
        return Err(AribStringDecodeError::MalformedCsi);
    }
    for (index, byte) in bytes.iter().copied().enumerate().skip(1) {
        if (0x40..=0x7e).contains(&byte) {
            return Ok(index + 1);
        }
        if !(0x20..=0x3f).contains(&byte) {
            return Err(AribStringDecodeError::MalformedCsi);
        }
    }
    Err(AribStringDecodeError::MalformedCsi)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum XcsMarker {
    Start,
    End,
}

fn csi_xcs_marker(bytes: &[u8]) -> Result<(usize, Option<XcsMarker>), AribStringDecodeError> {
    let consumed = consume_csi(bytes)?;
    let marker = if consumed == 4 && bytes.get(2) == Some(&0x20) && bytes.get(3) == Some(&b'f') {
        match bytes.get(1) {
            Some(b'0') => Some(XcsMarker::Start),
            Some(b'1') => Some(XcsMarker::End),
            _ => None,
        }
    } else {
        None
    };
    Ok((consumed, marker))
}

fn consume_xcs_block(bytes: &[u8]) -> Result<Option<usize>, AribStringDecodeError> {
    let (start_len, marker) = csi_xcs_marker(bytes)?;
    if marker != Some(XcsMarker::Start) {
        return Ok(None);
    }
    let mut cursor = start_len;
    while cursor < bytes.len() {
        if bytes[cursor] != 0x9b {
            cursor += 1;
            continue;
        }
        let (consumed, nested_marker) = csi_xcs_marker(&bytes[cursor..])?;
        match nested_marker {
            Some(XcsMarker::End) => return Ok(Some(cursor + consumed)),
            Some(XcsMarker::Start) => return Err(AribStringDecodeError::MalformedCsi),
            None => cursor += consumed,
        }
    }
    Err(AribStringDecodeError::MalformedCsi)
}

/// 字幕以外の ARIB SI/EPG 文字列を復号する。
/// サービス名、番組名、短形式イベント、長形式イベント用であり、字幕描画器ではない。
pub(crate) fn decode_arib_string(bytes: &[u8]) -> Result<String, AribStringDecodeError> {
    decode_arib_string_with_policy(bytes, ErrorPolicy::Strict).map(|(decoded, _)| decoded)
}

/// 字幕以外の SI/EPG 文字列向けの劣化許容復号を行う。
/// 不正な放送データで設定処理や EPG スキャンを停止させないため、未対応バイトは置換文字にする。
pub fn decode_arib_string_lossy(bytes: &[u8]) -> (String, AribStringDecodeDiagnostic) {
    match decode_arib_string_with_policy(bytes, ErrorPolicy::Replace) {
        Ok(result) => result,
        Err(error) => {
            let mut diagnostic = AribStringDecodeDiagnostic {
                replacement_count: 1,
                ..Default::default()
            };
            diagnostic.record_entry(
                bytes,
                0,
                "decoder",
                &format!("replacement_policy_failure:{error:?}"),
                true,
            );
            ("�".to_string(), diagnostic)
        }
    }
}

fn decode_arib_string_with_policy(
    bytes: &[u8],
    error_policy: ErrorPolicy,
) -> Result<(String, AribStringDecodeDiagnostic), AribStringDecodeError> {
    let mut state = InvocationState::default();
    let mut out = String::new();
    let mut diagnostic = AribStringDecodeDiagnostic::default();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            0x00 => {}
            0x0d => out.push('\n'),             // APR
            0x0e => state.gl = GraphicSlot::G1, // LS1
            0x0f => state.gl = GraphicSlot::G0, // LS0
            0x19 | 0x1d => {
                let set = if byte == 0x19 { state.g2 } else { state.g3 };
                if state.middle_size && set != GraphicSet::Alnum {
                    if let Some(character) = middle_size_kanji(set, &bytes[index + 1..], 0x21) {
                        out.push(character);
                        index += 3;
                        continue;
                    }
                    if error_policy == ErrorPolicy::Strict {
                        return Err(AribStringDecodeError::MiddleSizeGraphic);
                    }
                    diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                    diagnostic.record_entry(
                        bytes,
                        index,
                        "MSZ/single_shift",
                        "middle_size_non_alphanumeric",
                        true,
                    );
                    out.push('�');
                    index += if is_two_byte_graphic(set) { 3 } else { 2 };
                    continue;
                }
                match decode_single_shift(set, bytes, index) {
                    Ok((value, consumed)) => {
                        out.push_str(&value);
                        index += consumed;
                    }
                    Err(AribStringDecodeError::TruncatedGraphic) => {
                        if error_policy == ErrorPolicy::Strict {
                            return Err(AribStringDecodeError::TruncatedGraphic);
                        }
                        diagnostic.truncated_graphic_count =
                            diagnostic.truncated_graphic_count.saturating_add(1);
                        diagnostic.replacement_count =
                            diagnostic.replacement_count.saturating_add(1);
                        diagnostic.record_entry(bytes, index, "graphic", "truncated_graphic", true);
                        out.push('�');
                        break;
                    }
                    Err(error) => {
                        if error_policy == ErrorPolicy::Strict {
                            return Err(error);
                        }
                        diagnostic.replacement_count =
                            diagnostic.replacement_count.saturating_add(1);
                        diagnostic.record_entry(
                            bytes,
                            index,
                            "single_shift",
                            "unsupported_or_truncated_single_shift",
                            true,
                        );
                        out.push('�');
                        break;
                    }
                }
            }
            0x1b => match apply_escape(&mut state, &bytes[index..]) {
                Ok(consumed) => index += consumed.saturating_sub(1),
                Err(AribStringDecodeError::TruncatedEscape) => {
                    if error_policy == ErrorPolicy::Strict {
                        return Err(AribStringDecodeError::TruncatedEscape);
                    }
                    diagnostic.truncated_escape_count =
                        diagnostic.truncated_escape_count.saturating_add(1);
                    diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                    diagnostic.record_entry(bytes, index, "ESC", "truncated_escape", true);
                    out.push('�');
                    break;
                }
                Err(AribStringDecodeError::TruncatedGraphic) => {
                    if error_policy == ErrorPolicy::Strict {
                        return Err(AribStringDecodeError::TruncatedGraphic);
                    }
                    diagnostic.truncated_graphic_count =
                        diagnostic.truncated_graphic_count.saturating_add(1);
                    diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                    diagnostic.record_entry(bytes, index, "ESC/graphic", "truncated_graphic", true);
                    out.push('�');
                    break;
                }
                Err(AribStringDecodeError::UnsupportedEscape) => {
                    if error_policy == ErrorPolicy::Strict {
                        return Err(AribStringDecodeError::UnsupportedEscape);
                    }
                    diagnostic.unsupported_escape_count =
                        diagnostic.unsupported_escape_count.saturating_add(1);
                    diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                    diagnostic.record_entry(bytes, index, "ESC", "unsupported_escape", true);
                    out.push('�');
                    index += unsupported_escape_sequence_length(&bytes[index..]).saturating_sub(1);
                }
                Err(error) => {
                    if error_policy == ErrorPolicy::Strict {
                        return Err(error);
                    }
                    diagnostic.unsupported_escape_count =
                        diagnostic.unsupported_escape_count.saturating_add(1);
                    diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                    diagnostic.record_entry(bytes, index, "ESC", "unsupported_escape", true);
                    out.push('�');
                    index += unsupported_escape_sequence_length(&bytes[index..]).saturating_sub(1);
                }
            },
            0x20 => out.push(' '),
            0x89 => state.middle_size = true,
            0x8a => state.middle_size = false,
            0x9b => match consume_xcs_block(&bytes[index..]) {
                Ok(Some(consumed)) => {
                    index += consumed.saturating_sub(1);
                }
                Ok(None) => match consume_csi(&bytes[index..]) {
                    Ok(consumed) => {
                        index += consumed.saturating_sub(1);
                    }
                    Err(error) => {
                        if error_policy == ErrorPolicy::Strict {
                            return Err(error);
                        }
                        diagnostic.replacement_count =
                            diagnostic.replacement_count.saturating_add(1);
                        diagnostic.record_entry(
                            bytes,
                            index,
                            "CSI/XCS",
                            "malformed_or_truncated_csi",
                            true,
                        );
                        out.push('�');
                        break;
                    }
                },
                Err(error) => {
                    if error_policy == ErrorPolicy::Strict {
                        return Err(error);
                    }
                    diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                    diagnostic.record_entry(
                        bytes,
                        index,
                        "CSI/XCS",
                        "malformed_or_truncated_csi",
                        true,
                    );
                    out.push('�');
                    break;
                }
            },
            0x21..=0x7e
                if state.middle_size && state.graphic_set(state.gl) != GraphicSet::Alnum =>
            {
                if let Some(character) =
                    middle_size_kanji(state.graphic_set(state.gl), &bytes[index..], 0x21)
                {
                    out.push(character);
                    index += 2;
                    continue;
                }
                if error_policy == ErrorPolicy::Strict {
                    return Err(AribStringDecodeError::MiddleSizeGraphic);
                }
                diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                diagnostic.record_entry(
                    bytes,
                    index,
                    "MSZ/GL",
                    "middle_size_non_alphanumeric",
                    true,
                );
                out.push('�');
                if is_two_byte_graphic(state.graphic_set(state.gl))
                    && bytes.get(index + 1).is_some()
                {
                    index += 1;
                }
            }
            0x21..=0x7e => match state.graphic_set(state.gl) {
                GraphicSet::Alnum => out.push(byte as char),
                GraphicSet::Hiragana => out.push_str(map_hiragana(byte)),
                GraphicSet::Katakana => out.push_str(map_katakana(byte)),
                GraphicSet::JisX0201Katakana => out.push_str(map_jis_x0201_katakana(byte)),
                GraphicSet::Kanji(_) | GraphicSet::AdditionalSymbols => {
                    let Some(next) = bytes.get(index + 1).copied() else {
                        if error_policy == ErrorPolicy::Strict {
                            return Err(AribStringDecodeError::TruncatedGraphic);
                        }
                        diagnostic.truncated_graphic_count =
                            diagnostic.truncated_graphic_count.saturating_add(1);
                        diagnostic.replacement_count =
                            diagnostic.replacement_count.saturating_add(1);
                        diagnostic.record_entry(
                            bytes,
                            index,
                            "GL/Kanji",
                            "truncated_graphic",
                            true,
                        );
                        out.push('�');
                        break;
                    };
                    if !(0x21..=0x7e).contains(&next) {
                        if error_policy == ErrorPolicy::Strict {
                            return Err(AribStringDecodeError::UnsupportedControl);
                        }
                        diagnostic.replacement_count =
                            diagnostic.replacement_count.saturating_add(1);
                        diagnostic.record_entry(bytes, index, "GL/Kanji", "不正な2バイト目", true);
                        out.push('�');
                    } else {
                        let mapped = map_two_byte_graphic(state.graphic_set(state.gl), byte, next);
                        out.push_str(mapped);
                        index += 1;
                    }
                }
            },
            0xa1..=0xfe
                if state.middle_size && state.graphic_set(state.gr) != GraphicSet::Alnum =>
            {
                if let Some(character) =
                    middle_size_kanji(state.graphic_set(state.gr), &bytes[index..], 0xa1)
                {
                    out.push(character);
                    index += 2;
                    continue;
                }
                if error_policy == ErrorPolicy::Strict {
                    return Err(AribStringDecodeError::MiddleSizeGraphic);
                }
                diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                diagnostic.record_entry(
                    bytes,
                    index,
                    "MSZ/GR",
                    "middle_size_non_alphanumeric",
                    true,
                );
                out.push('�');
                if is_two_byte_graphic(state.graphic_set(state.gr))
                    && bytes.get(index + 1).is_some()
                {
                    index += 1;
                }
            }
            0xa1..=0xfe => {
                let normalized = byte & 0x7f;
                match state.graphic_set(state.gr) {
                    GraphicSet::Alnum => out.push(normalized as char),
                    GraphicSet::Hiragana => out.push_str(map_hiragana(normalized)),
                    GraphicSet::Katakana => out.push_str(map_katakana(normalized)),
                    GraphicSet::JisX0201Katakana => {
                        out.push_str(map_jis_x0201_katakana(normalized))
                    }
                    GraphicSet::Kanji(_) | GraphicSet::AdditionalSymbols => {
                        let Some(next) = bytes.get(index + 1).copied() else {
                            if error_policy == ErrorPolicy::Strict {
                                return Err(AribStringDecodeError::TruncatedGraphic);
                            }
                            diagnostic.truncated_graphic_count =
                                diagnostic.truncated_graphic_count.saturating_add(1);
                            diagnostic.replacement_count =
                                diagnostic.replacement_count.saturating_add(1);
                            diagnostic.record_entry(
                                bytes,
                                index,
                                "GR/Kanji",
                                "truncated_graphic",
                                true,
                            );
                            out.push('�');
                            break;
                        };
                        if !(0xa1..=0xfe).contains(&next) && !(0x21..=0x7e).contains(&next) {
                            if error_policy == ErrorPolicy::Strict {
                                return Err(AribStringDecodeError::UnsupportedControl);
                            }
                            diagnostic.replacement_count =
                                diagnostic.replacement_count.saturating_add(1);
                            diagnostic.record_entry(
                                bytes,
                                index,
                                "GR/Kanji",
                                "不正な2バイト目",
                                true,
                            );
                            out.push('�');
                        } else {
                            let mapped = map_two_byte_graphic(
                                state.graphic_set(state.gr),
                                normalized,
                                next & 0x7f,
                            );
                            out.push_str(mapped);
                            index += 1;
                        }
                    }
                }
            }
            _ => {
                if error_policy == ErrorPolicy::Strict {
                    return Err(AribStringDecodeError::UnsupportedControl);
                }
                diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                diagnostic.record_entry(
                    bytes,
                    index,
                    "control_or_private",
                    "unsupported_byte",
                    true,
                );
                out.push('�');
            }
        }
        index += 1;
    }
    Ok((out.trim_matches('\0').to_string(), diagnostic))
}

fn unsupported_escape_sequence_length(bytes: &[u8]) -> usize {
    match bytes.get(1).copied() {
        Some(b'$') if matches!(bytes.get(2), Some(b'(' | b')' | b'*' | b'+')) => bytes.len().min(4),
        Some(b'$' | b'(' | b')' | b'*' | b'+') => bytes.len().min(3),
        Some(_) => bytes.len().min(2),
        None => 1,
    }
}

fn apply_escape(state: &mut InvocationState, bytes: &[u8]) -> Result<usize, AribStringDecodeError> {
    if bytes.len() < 2 {
        return Err(AribStringDecodeError::TruncatedEscape);
    }
    let consumed = match bytes[1] {
        b'n' => {
            state.gl = GraphicSlot::G2;
            2
        } // LS2
        b'o' => {
            state.gl = GraphicSlot::G3;
            2
        } // LS3
        b'~' => {
            state.gr = GraphicSlot::G1;
            2
        } // LS1R
        b'}' => {
            state.gr = GraphicSlot::G2;
            2
        } // LS2R
        b'|' => {
            state.gr = GraphicSlot::G3;
            2
        } // LS3R
        _ => {
            if bytes.len() < 3 {
                return Err(AribStringDecodeError::TruncatedEscape);
            }
            if bytes[1] == b'$' && matches!(bytes[2], b'(' | b')' | b'*' | b'+') && bytes.len() < 4
            {
                return Err(AribStringDecodeError::TruncatedEscape);
            }
            match (bytes[1], bytes[2]) {
                (b'(', b'B' | b'J') => {
                    state.g0 = GraphicSet::Alnum;
                    3
                }
                (b'(', b'1' | b'8') => {
                    state.g0 = GraphicSet::Katakana;
                    3
                }
                (b'(', b'I') => {
                    state.g0 = GraphicSet::JisX0201Katakana;
                    3
                }
                (b'(', b'0' | b'7') => {
                    state.g0 = GraphicSet::Hiragana;
                    3
                }
                (b')', b'B' | b'J') => {
                    state.g1 = GraphicSet::Alnum;
                    3
                }
                (b')', b'1' | b'8') => {
                    state.g1 = GraphicSet::Katakana;
                    3
                }
                (b')', b'I') => {
                    state.g1 = GraphicSet::JisX0201Katakana;
                    3
                }
                (b')', b'0' | b'7') => {
                    state.g1 = GraphicSet::Hiragana;
                    3
                }
                (b'*', b'B' | b'J') => {
                    state.g2 = GraphicSet::Alnum;
                    3
                }
                (b'*', b'1' | b'8') => {
                    state.g2 = GraphicSet::Katakana;
                    3
                }
                (b'*', b'I') => {
                    state.g2 = GraphicSet::JisX0201Katakana;
                    3
                }
                (b'*', b'0' | b'7') => {
                    state.g2 = GraphicSet::Hiragana;
                    3
                }
                (b'+', b'B' | b'J') => {
                    state.g3 = GraphicSet::Alnum;
                    3
                }
                (b'+', b'1' | b'8') => {
                    state.g3 = GraphicSet::Katakana;
                    3
                }
                (b'+', b'I') => {
                    state.g3 = GraphicSet::JisX0201Katakana;
                    3
                }
                (b'+', b'0' | b'7') => {
                    state.g3 = GraphicSet::Hiragana;
                    3
                }
                (b'$', b'(') => {
                    state.g0 = two_byte_graphic_set(bytes[3])?;
                    4
                }
                (b'$', b')') => {
                    state.g1 = two_byte_graphic_set(bytes[3])?;
                    4
                }
                (b'$', b'*') => {
                    state.g2 = two_byte_graphic_set(bytes[3])?;
                    4
                }
                (b'$', b'+') => {
                    state.g3 = two_byte_graphic_set(bytes[3])?;
                    4
                }
                (b'$', final_byte) => {
                    state.g0 = two_byte_graphic_set(final_byte)?;
                    3
                }
                _ => return Err(AribStringDecodeError::UnsupportedEscape),
            }
        }
    };
    Ok(consumed)
}

fn is_two_byte_graphic(set: GraphicSet) -> bool {
    matches!(set, GraphicSet::Kanji(_) | GraphicSet::AdditionalSymbols)
}

fn middle_size_kanji(set: GraphicSet, bytes: &[u8], first_graphic: u8) -> Option<char> {
    if !matches!(set, GraphicSet::Kanji(KanjiSet::Legacy | KanjiSet::Plane1)) {
        return None;
    }
    let &[first, second, ..] = bytes else {
        return None;
    };
    if !(first_graphic..=first_graphic + 93).contains(&first) {
        return None;
    }
    // The legacy GR path can use a low or high second graphic byte.
    // GL and single shifts use low graphic bytes only.
    let second = if first_graphic == 0xa1 {
        second & 0x7f
    } else {
        second
    };
    match (first & 0x7f, second) {
        (0x21, 0x21) => Some(' '),
        (0x23, alphanumeric) if alphanumeric.is_ascii_alphanumeric() => {
            Some(char::from(alphanumeric))
        }
        _ => None,
    }
}

fn two_byte_graphic_set(final_byte: u8) -> Result<GraphicSet, AribStringDecodeError> {
    match final_byte {
        b'B' | b'@' => Ok(GraphicSet::Kanji(KanjiSet::Legacy)),
        b'9' => Ok(GraphicSet::Kanji(KanjiSet::Plane1)),
        b':' => Ok(GraphicSet::Kanji(KanjiSet::Plane2)),
        b';' => Ok(GraphicSet::AdditionalSymbols),
        _ => Err(AribStringDecodeError::UnsupportedEscape),
    }
}

fn map_two_byte_graphic(set: GraphicSet, first: u8, second: u8) -> &'static str {
    match set {
        GraphicSet::Kanji(KanjiSet::Legacy) => map_jis_x0208(first, second),
        GraphicSet::Kanji(KanjiSet::Plane1) => map_jis_x0213(0, first, second),
        GraphicSet::Kanji(KanjiSet::Plane2) => map_jis_x0213(1, first, second),
        GraphicSet::AdditionalSymbols => map_arib_additional_symbol(first, second),
        _ => "�",
    }
}

fn map_hiragana(byte: u8) -> &'static str {
    const TABLE: &[&str] = &[
        "ぁ", "あ", "ぃ", "い", "ぅ", "う", "ぇ", "え", "ぉ", "お", "か", "が", "き", "ぎ", "く",
        "ぐ", "け", "げ", "こ", "ご", "さ", "ざ", "し", "じ", "す", "ず", "せ", "ぜ", "そ", "ぞ",
        "た", "だ", "ち", "ぢ", "っ", "つ", "づ", "て", "で", "と", "ど", "な", "に", "ぬ", "ね",
        "の", "は", "ば", "ぱ", "ひ", "び", "ぴ", "ふ", "ぶ", "ぷ", "へ", "べ", "ぺ", "ほ", "ぼ",
        "ぽ", "ま", "み", "む", "め", "も", "ゃ", "や", "ゅ", "ゆ", "ょ", "よ", "ら", "り", "る",
        "れ", "ろ", "ゎ", "わ", "ゐ", "ゑ", "を", "ん", "�", "�", "�", "ゝ", "ゞ", "ー", "。",
        "「", "」", "、", "・",
    ];
    TABLE
        .get((byte.saturating_sub(0x21)) as usize)
        .copied()
        .unwrap_or("�")
}

fn map_katakana(byte: u8) -> &'static str {
    const TABLE: &[&str] = &[
        "ァ", "ア", "ィ", "イ", "ゥ", "ウ", "ェ", "エ", "ォ", "オ", "カ", "ガ", "キ", "ギ", "ク",
        "グ", "ケ", "ゲ", "コ", "ゴ", "サ", "ザ", "シ", "ジ", "ス", "ズ", "セ", "ゼ", "ソ", "ゾ",
        "タ", "ダ", "チ", "ヂ", "ッ", "ツ", "ヅ", "テ", "デ", "ト", "ド", "ナ", "ニ", "ヌ", "ネ",
        "ノ", "ハ", "バ", "パ", "ヒ", "ビ", "ピ", "フ", "ブ", "プ", "ヘ", "ベ", "ペ", "ホ", "ボ",
        "ポ", "マ", "ミ", "ム", "メ", "モ", "ャ", "ヤ", "ュ", "ユ", "ョ", "ヨ", "ラ", "リ", "ル",
        "レ", "ロ", "ヮ", "ワ", "ヰ", "ヱ", "ヲ", "ン", "ヴ", "ヵ", "ヶ", "ヽ", "ヾ", "ー", "。",
        "「", "」", "、", "・",
    ];
    TABLE
        .get((byte.saturating_sub(0x21)) as usize)
        .copied()
        .unwrap_or("�")
}

fn map_jis_x0201_katakana(byte: u8) -> &'static str {
    // ESC ( Iで指定されるJIS X 0201片仮名は、ARIBのESC ( 1と別の符号表。
    const TABLE: &[&str] = &[
        "｡", "｢", "｣", "､", "･", "ｦ", "ｧ", "ｨ", "ｩ", "ｪ", "ｫ", "ｬ", "ｭ", "ｮ", "ｯ", "ｰ", "ｱ", "ｲ",
        "ｳ", "ｴ", "ｵ", "ｶ", "ｷ", "ｸ", "ｹ", "ｺ", "ｻ", "ｼ", "ｽ", "ｾ", "ｿ", "ﾀ", "ﾁ", "ﾂ", "ﾃ", "ﾄ",
        "ﾅ", "ﾆ", "ﾇ", "ﾈ", "ﾉ", "ﾊ", "ﾋ", "ﾌ", "ﾍ", "ﾎ", "ﾏ", "ﾐ", "ﾑ", "ﾒ", "ﾓ", "ﾔ", "ﾕ", "ﾖ",
        "ﾗ", "ﾘ", "ﾙ", "ﾚ", "ﾛ", "ﾜ", "ﾝ", "ﾞ", "ﾟ",
    ];
    TABLE
        .get(usize::from(byte.saturating_sub(0x21)))
        .copied()
        .unwrap_or("�")
}

#[cfg(test)]
mod tests {
    #[test]
    fn designation_preserves_invoked_slot_and_updates_its_graphic_set() {
        for (bytes, expected) in [
            (&[0x0e, 0x1b, 0x28, 0x31, 0x22][..], "\""),
            (&[0x0e, 0x1b, 0x29, 0x31, 0x22][..], "ア"),
            (&[0x1b, 0x7e, 0x1b, 0x29, 0x31, 0xa2][..], "ア"),
            (&[0x1b, 0x7e, 0x1b, 0x28, 0x31, 0xa2][..], "\""),
            (&[0x1b, 0x6e, 0x1b, 0x2a, 0x31, 0x22][..], "ア"),
            (&[0x1b, 0x6f, 0x1b, 0x2b, 0x30, 0x22][..], "あ"),
        ] {
            assert_eq!(super::decode_arib_string(bytes).unwrap(), expected);
        }
    }

    use super::{
        decode_arib_string, decode_arib_string_lossy, AribStringDecodeError,
        ARIB_STRING_DECODER_SCOPE,
    };

    #[test]
    fn b24_hiragana_and_katakana_last_cells_match_the_broadcast_code_chart() {
        // ARIB SI/EPGで現れる0x79の長音符を句読点へ取り違えない。
        let punctuation = ["ヽ", "ヾ", "ー", "。", "「", "」", "、", "・"];
        for (offset, expected) in punctuation.iter().enumerate() {
            let b = 0x77 + u8::try_from(offset).unwrap();
            assert_eq!(
                decode_arib_string_lossy(&[0x1b, b'(', b'1', b]).0,
                *expected
            );
            assert_eq!(
                decode_arib_string_lossy(&[0x1b, b'(', b'0', b]).0,
                ["ゝ", "ゞ", "ー", "。", "「", "」", "、", "・"][offset]
            );
        }
        assert_eq!(decode_arib_string_lossy(&[0x1b, b'(', b'0', 0x74]).0, "�");
        assert_eq!(decode_arib_string_lossy(&[0x1b, b'(', b'0', 0x76]).0, "�");
    }

    #[test]
    fn b24_arib_and_jis_x0201_katakana_are_distinct() {
        assert_eq!(
            decode_arib_string_lossy(&[0x1b, b'(', b'1', 0x22, 0x79]).0,
            "アー"
        );
        assert_eq!(
            decode_arib_string_lossy(&[0x1b, b'(', b'I', 0x31, 0x30]).0,
            "ｱｰ"
        );
        assert_eq!(
            decode_arib_string_lossy(&[0x1b, b'(', b'8', 0x22, 0x79]).0,
            "アー"
        );
        assert_eq!(
            decode_arib_string_lossy(&[0x1b, b')', b'1', 0x0e, 0x22, 0x79]).0,
            "アー"
        );
    }

    #[test]
    fn arib_string_decodes_basic_katakana() {
        let bytes = [0x1b, b'(', b'1', 0x22, 0x24, 0x26];
        assert_eq!(decode_arib_string_lossy(&bytes).0, "アイウ");
    }

    #[test]
    fn arib_string_decodes_service_name_descriptor_payload() {
        let descriptor_body = [0x00, 0x05, 0x1b, b'(', b'1', 0x22, 0x24];
        let service_name = &descriptor_body[2..];
        assert_eq!(decode_arib_string_lossy(service_name).0, "アイ");
    }

    #[test]
    fn arib_string_accepts_jis_x0208_esc_dollar_paren_b() {
        let bytes = [0x1b, b'$', b'(', b'B', 0x46, 0x7c];
        let out = decode_arib_string_lossy(&bytes).0;
        assert!(!out.is_empty());
    }

    #[test]
    fn jis_x0213_plane_designations_select_distinct_two_byte_sets() {
        for (bytes, expected) in [
            (&b"\x24\x77"[..], "か\u{309a}"), // 初期G0は第1面
            (&b"\x1b$9\x2e\x22"[..], "𠀋"),
            (&b"\x1b$(9\x21\x21"[..], "　"),
            (&b"\x1b$:\x21\x21"[..], "𠂉"),
            (&b"\x1b$):\x0e\x21\x21"[..], "𠂉"), // LS1 → G1をGLに呼び出す
            (&b"\x1b$*9\x19\x24\x77"[..], "か\u{309a}"), // SS2
            (&b"\x1b$*:\xa1\xa1"[..], "𠂉"),     // 初期GRのG2を再指示
            (&b"\x1b$+9\x1d\x24\x77"[..], "か\u{309a}"), // SS3
            (&b"\x1b$+9\x1b|\xa4\xf7"[..], "か\u{309a}"), // LS3R
        ] {
            assert_eq!(decode_arib_string(bytes).unwrap(), expected);
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, expected);
            assert_eq!(diagnostic, Default::default());
        }
    }

    #[test]
    fn jis_x0213_plane_two_omits_empty_rows_without_shifting_later_rows() {
        assert_eq!(decode_arib_string_lossy(b"\x1b$:\x22\x21").0, "�");
        assert_eq!(decode_arib_string(b"\x1b$:\x7e\x76").unwrap(), "𪚲");
        assert_eq!(decode_arib_string_lossy(b"\x1b$:\x7e\x7e").0, "�");
    }

    #[test]
    fn arib_string_decodes_additional_symbol_without_replacement() {
        let bytes = [0x1b, b'$', b'(', b';', 0x75, 0x21];
        let (decoded, diagnostic) = decode_arib_string_lossy(&bytes);
        assert_eq!(decoded, "\u{3402}");
        assert_eq!(diagnostic.replacement_count, 0);
    }

    #[test]
    fn arib_string_decodes_basic_kanji() {
        let bytes = [0x1b, b'$', b'B', b'E', b'l', b'5', b'~', 0x1b, b'(', b'B'];
        assert_eq!(decode_arib_string_lossy(&bytes).0, "東京");
    }

    #[test]
    fn arib_string_decodes_mixed_katakana_kanji_service_name() {
        let bytes = [
            0x1b, b'$', b'B', b'#', b'N', b'#', b'H', b'#', b'K', b'A', b'm', b'9', b'g', 0x1b,
            b'(', b'B',
        ];
        assert_eq!(decode_arib_string_lossy(&bytes).0, "ＮＨＫ総合");
    }

    #[test]
    fn arib_string_does_not_fallback_to_utf8_lossy() {
        assert_eq!(decode_arib_string_lossy(&[0xff, 0xff]).0, "��");
    }

    #[test]
    fn arib_string_decoder_scope_excludes_caption_renderer_claim() {
        assert_eq!(
            ARIB_STRING_DECODER_SCOPE,
            "mirakc_scope_non_caption_si_epg_only"
        );
        assert_eq!(
            decode_arib_string_lossy(&[0x1b, b'(', b'B', b'E', b'P', b'G']).0,
            "EPG"
        );
    }

    #[test]
    fn strict_and_lossy_decoders_match_for_valid_si_inputs() {
        let valid_inputs: &[&[u8]] = &[
            b"El5~",
            &[0x1b, b'(', b'1', 0x22, 0x24, 0x26],
            &[0x1b, b'(', b'B', b'A', 0x19, 0x22, b'B'],
            &[0x1b, b'(', b'B', b'A', 0x9b, b'1', b';', b'2', b'X', b'B'],
        ];
        for bytes in valid_inputs {
            let strict = decode_arib_string(bytes).unwrap();
            let (lossy, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(lossy, strict);
            assert_eq!(diagnostic, Default::default());
        }
    }

    #[test]
    fn arib_string_lossy_preserves_prefix_on_truncated_escape() {
        assert_eq!(
            decode_arib_string_lossy(&[0x1b, b'(', b'B', b'A', 0x1b, b'(']).0,
            "A�"
        );
    }

    #[test]
    fn arib_string_lossy_preserves_prefix_on_truncated_kanji() {
        let bytes = [0x1b, b'(', b'B', b'A', 0x1b, b'$', b'B', b'E'];
        assert_eq!(decode_arib_string_lossy(&bytes).0, "A�");
    }
    #[test]
    fn arib_string_reports_non_caption_diagnostic_counts() {
        let (_decoded, diagnostic) = decode_arib_string_lossy(&[0x1b, b'$', b'X', b'A']);
        assert_eq!(diagnostic.unsupported_escape_count, 1);
        assert!(diagnostic.replacement_count >= 1);
        assert!(diagnostic.summary().contains(ARIB_STRING_DECODER_SCOPE));
    }

    #[test]
    fn arib_string_initial_state_decodes_kanji_without_escape() {
        let bytes = [b'E', b'l', b'5', b'~'];
        assert_eq!(decode_arib_string_lossy(&bytes).0, "東京");
    }

    #[test]
    fn arib_string_initial_gr_decodes_hiragana() {
        let bytes = [0xa2, 0xa4];
        assert_eq!(decode_arib_string_lossy(&bytes).0, "あい");
    }

    #[test]
    fn arib_string_ss2_decodes_one_hiragana_character() {
        let bytes = [0x1b, b'(', b'B', b'A', 0x19, 0x22, b'B'];
        assert_eq!(decode_arib_string_lossy(&bytes).0, "AあB");
    }

    #[test]
    fn initial_g3_single_shift_decodes_katakana_not_macro() {
        assert_eq!(decode_arib_string(&[0x1d, 0x22]).unwrap(), "ア");
    }

    #[test]
    fn apr_space_and_middle_size_transitions_follow_si_text_contract() {
        let normal = [
            0x1b, b'(', b'B', b'A', 0x20, b'B', 0x0d, 0x89, b'C', 0x8a, b'D',
        ];
        assert_eq!(decode_arib_string(&normal).unwrap(), "A B\nCD");

        let unsupported_middle_size = [0x1b, b'(', b'0', 0x89, 0x22, 0x8a, 0x24];
        assert_eq!(
            decode_arib_string(&unsupported_middle_size),
            Err(AribStringDecodeError::MiddleSizeGraphic)
        );
        let (lossy, diagnostic) = decode_arib_string_lossy(&unsupported_middle_size);
        assert_eq!(lossy, "�い");
        assert!(diagnostic
            .entries
            .iter()
            .any(|entry| entry.reason == "middle_size_non_alphanumeric"));
    }

    #[test]
    fn middle_size_uses_the_invoked_set_for_two_byte_graphics() {
        for (bytes, expected) in [
            (&b"\x1b$B\x89\x23\x61\x8a\x23\x61"[..], "aａ"),
            (&b"\x1b$*9\x89\xa3\xc1\xa1\xa1\x8a\xa3\xc2"[..], "A Ｂ"),
            (
                &b"\x1b$+9\x89\x1d\x23\x30\x1d\x21\x21\x8a\x1d\x23\x42"[..],
                "0 Ｂ",
            ),
        ] {
            assert_eq!(decode_arib_string(bytes).unwrap(), expected);
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, expected);
            assert_eq!(diagnostic, Default::default());
        }
        // Plane 2 at the same code point contains a kanji, not the 2-byte space.
        assert_eq!(
            decode_arib_string(b"\x1b$:\x89\x21\x21"),
            Err(AribStringDecodeError::MiddleSizeGraphic)
        );
    }

    #[test]
    fn csi_xcs_is_consumed_without_output_or_invocation_state_change() {
        let bytes = [0x1b, b'(', b'B', b'A', 0x9b, b'1', b';', b'2', b'X', b'B'];
        assert_eq!(decode_arib_string(&bytes).unwrap(), "AB");

        let malformed = [0x1b, b'(', b'B', b'A', 0x9b, b'1'];
        assert_eq!(
            decode_arib_string(&malformed),
            Err(AribStringDecodeError::MalformedCsi)
        );
        let (lossy, diagnostic) = decode_arib_string_lossy(&malformed);
        assert_eq!(lossy, "A�");
        assert!(diagnostic.entries.iter().any(|entry| {
            entry.code_set_or_control == "CSI/XCS" && entry.reason == "malformed_or_truncated_csi"
        }));
    }

    #[test]
    fn arib_string_diagnostic_entries_include_offset_reason_and_replacement_flag() {
        let (_decoded, diagnostic) = decode_arib_string_lossy(&[0x1b, b'$', b'X']);
        assert_eq!(diagnostic.entries.len(), 1);
        assert_eq!(diagnostic.entries[0].offset, 0);
        assert_eq!(diagnostic.entries[0].input_prefix_hex, "1b2458");
        assert_eq!(diagnostic.entries[0].code_set_or_control, "ESC");
        assert_eq!(diagnostic.entries[0].reason, "unsupported_escape");
        assert!(diagnostic.entries[0].replacement_emitted);
    }

    #[test]
    fn xcs_block_is_noop_and_preserves_invocation_state() {
        let bytes = [
            0x1b, b'(', b'B', b'A', 0x9b, b'0', 0x20, b'f', 0x1b, b'$', b'B', b'E', b'l', 0x9b,
            b'1', 0x20, b'f', b'B',
        ];
        assert_eq!(decode_arib_string(&bytes), Ok("AB".to_string()));

        let malformed = [0x1b, b'(', b'B', b'A', 0x9b, b'0', 0x20, b'f', b'X'];
        assert_eq!(
            decode_arib_string(&malformed),
            Err(AribStringDecodeError::MalformedCsi)
        );
        let (lossy, diagnostic) = decode_arib_string_lossy(&malformed);
        assert_eq!(lossy, "A�");
        assert!(diagnostic.entries.iter().any(|entry| {
            entry.code_set_or_control == "CSI/XCS" && entry.reason == "malformed_or_truncated_csi"
        }));
    }
}
