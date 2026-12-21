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
    UnassignedGraphic,
    UnsupportedEscape,
    UnsupportedControl,
    MalformedCsi,
    MiddleSizeGraphic,
}

pub(crate) struct AribStringDecodeFailure {
    pub error: AribStringDecodeError,
    pub offset: usize,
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

    fn limit_preview(&mut self, end: usize) {
        for entry in &mut self.entries {
            let prefix_len = end.saturating_sub(entry.offset).saturating_mul(2);
            entry.input_prefix_hex.truncate(prefix_len);
        }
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
    Ascii,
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

// エラー時の消費数には、次の制御や文字の先頭となる可能性があるバイトを含めない。
fn decode_graphic(
    out: &mut String,
    set: GraphicSet,
    bytes: &[u8],
    right: bool,
    middle_size: bool,
) -> Result<usize, (AribStringDecodeError, usize)> {
    let area = if right { 0xa1..=0xfe } else { 0x21..=0x7e };
    let first = *bytes
        .first()
        .ok_or((AribStringDecodeError::TruncatedGraphic, 0))?;
    if !area.contains(&first) {
        return Err((AribStringDecodeError::UnsupportedControl, 0));
    }
    let first = first & 0x7f;
    let text = match set {
        GraphicSet::Kanji(_) | GraphicSet::AdditionalSymbols => {
            let second = *bytes
                .get(1)
                .ok_or((AribStringDecodeError::TruncatedGraphic, 1))?;
            if !area.contains(&second) {
                return Err((AribStringDecodeError::UnsupportedControl, 1));
            }
            let second = second & 0x7f;
            let text = map_two_byte_graphic(set, first, second)
                .ok_or((AribStringDecodeError::UnassignedGraphic, 2))?;
            if middle_size {
                let character = middle_size_kanji(set, first, second)
                    .ok_or((AribStringDecodeError::MiddleSizeGraphic, 2))?;
                out.push(character);
            } else {
                out.push_str(text);
            }
            return Ok(2);
        }
        GraphicSet::Alnum => {
            out.push(match first {
                0x5c => '¥',
                _ => char::from(first),
            });
            return Ok(1);
        }
        GraphicSet::Ascii => {
            out.push(char::from(first));
            return Ok(1);
        }
        _ if middle_size => return Err((AribStringDecodeError::MiddleSizeGraphic, 1)),
        GraphicSet::Hiragana => map_hiragana(first),
        GraphicSet::Katakana => map_katakana(first),
        GraphicSet::JisX0201Katakana => map_jis_x0201_katakana(first),
    };
    out.push_str(text.ok_or((AribStringDecodeError::UnassignedGraphic, 1))?);
    Ok(1)
}

enum CsiError {
    Malformed(usize),
    IncompleteAtEnd,
    UnclosedXcs,
}

// 構文異常では消費した長さを返す。範囲外バイトは次の入力として残す。
fn consume_csi(bytes: &[u8]) -> Result<usize, CsiError> {
    let mut seen_intermediate = false;
    let private_parameters = matches!(bytes.get(1), Some(0x3c..=0x3f));
    let mut invalid_order = false;
    for (index, byte) in bytes.iter().copied().enumerate().skip(1) {
        match byte {
            0x20..=0x2f => seen_intermediate = true,
            0x30..=0x3f => {
                invalid_order |= seen_intermediate || (byte >= 0x3c && !private_parameters);
            }
            0x40..=0x7e if invalid_order => return Err(CsiError::Malformed(index + 1)),
            0x40..=0x7e => return Ok(index + 1),
            _ => return Err(CsiError::Malformed(index)),
        }
    }
    Err(CsiError::IncompleteAtEnd)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum XcsMarker {
    Start,
    End,
}

fn csi_xcs_marker(sequence: &[u8]) -> Result<Option<XcsMarker>, AribStringDecodeError> {
    match sequence {
        [0x9b, b'0', 0x20, b'f'] => Ok(Some(XcsMarker::Start)),
        [0x9b, b'1', 0x20, b'f'] => Ok(Some(XcsMarker::End)),
        [.., b'f'] => Err(AribStringDecodeError::MalformedCsi),
        _ => Ok(None),
    }
}

// エラー時は置換する範囲を返す。未完の代替文字列は表示しない。
fn consume_csi_or_xcs(
    bytes: &[u8],
    cut: Option<usize>,
) -> Result<(usize, Option<std::ops::Range<usize>>), CsiError> {
    let first_len = consume_csi(&bytes[..cut.unwrap_or(bytes.len())])?;
    match csi_xcs_marker(&bytes[..first_len]) {
        Ok(None) => return Ok((first_len, None)),
        Ok(Some(XcsMarker::End)) | Err(_) => return Err(CsiError::Malformed(first_len)),
        Ok(Some(XcsMarker::Start)) => {}
    }
    let mut cursor = first_len;
    let mut depth = 1;
    let mut malformed = false;
    while cursor < bytes.len() {
        if bytes[cursor] != 0x9b {
            cursor += 1;
            continue;
        }
        let limit = cut.filter(|cut| cursor < *cut).unwrap_or(bytes.len());
        match consume_csi(&bytes[cursor..limit]) {
            Ok(consumed) => {
                let end = cursor + consumed;
                match csi_xcs_marker(&bytes[cursor..end]) {
                    Ok(Some(XcsMarker::End)) => {
                        depth -= 1;
                        if depth == 0 {
                            return if malformed {
                                Err(CsiError::Malformed(end))
                            } else {
                                Ok((end, Some(first_len..cursor)))
                            };
                        }
                    }
                    Ok(Some(XcsMarker::Start)) => {
                        depth += 1;
                        malformed = true;
                    }
                    Ok(None) => {}
                    Err(_) => malformed = true,
                }
                cursor = end;
            }
            Err(CsiError::Malformed(consumed)) => {
                malformed = true;
                cursor += consumed;
            }
            Err(CsiError::IncompleteAtEnd) if limit < bytes.len() => cursor = limit,
            Err(CsiError::IncompleteAtEnd | CsiError::UnclosedXcs) => {
                return Err(CsiError::UnclosedXcs);
            }
        }
    }
    Err(CsiError::UnclosedXcs)
}

#[derive(Clone, Copy)]
pub(crate) struct AribTextLimits {
    pub byte_count: usize,
    pub standard_chars: usize,
    pub line_breaks: usize,
    pub cut_between_fragments: Option<usize>,
    pub reset_width_at: Option<usize>,
    pub omit_width_clipped_xcs_diagnostic: bool,
    pub cut_at_end: bool,
}

impl Default for AribTextLimits {
    fn default() -> Self {
        Self {
            byte_count: usize::MAX,
            standard_chars: usize::MAX,
            line_breaks: usize::MAX,
            cut_between_fragments: None,
            reset_width_at: None,
            omit_width_clipped_xcs_diagnostic: false,
            cut_at_end: false,
        }
    }
}

/// 字幕以外の ARIB SI/EPG 文字列を復号する。
#[cfg(test)]
pub(crate) fn decode_arib_string(bytes: &[u8]) -> Result<String, AribStringDecodeError> {
    decode_arib_string_with_limits(bytes, AribTextLimits::default())
        .map_err(|failure| failure.error)
}

pub(crate) fn decode_arib_string_with_limits(
    bytes: &[u8],
    limits: AribTextLimits,
) -> Result<String, AribStringDecodeFailure> {
    decode_arib_string_with_policy(bytes, ErrorPolicy::Strict, limits).map(|(decoded, _)| decoded)
}

/// 字幕以外の SI/EPG 文字列を復号し、未対応の符号は置換して診断を残す。
pub fn decode_arib_string_lossy(bytes: &[u8]) -> (String, AribStringDecodeDiagnostic) {
    decode_arib_string_lossy_with_limits(bytes, AribTextLimits::default())
}

pub(crate) fn decode_arib_string_lossy_with_limits(
    bytes: &[u8],
    limits: AribTextLimits,
) -> (String, AribStringDecodeDiagnostic) {
    match decode_arib_string_with_policy(bytes, ErrorPolicy::Replace, limits) {
        Ok(result) => result,
        Err(failure) => {
            let mut diagnostic = AribStringDecodeDiagnostic {
                replacement_count: 1,
                ..Default::default()
            };
            diagnostic.record_entry(
                bytes,
                failure.offset,
                "decoder",
                &format!("replacement_policy_failure:{:?}", failure.error),
                true,
            );
            ("�".to_string(), diagnostic)
        }
    }
}

fn decode_arib_string_with_policy(
    input: &[u8],
    error_policy: ErrorPolicy,
    limits: AribTextLimits,
) -> Result<(String, AribStringDecodeDiagnostic), AribStringDecodeFailure> {
    decode_arib_string_from_state(
        input,
        error_policy,
        limits,
        InvocationState::default(),
        limits.standard_chars.saturating_mul(2),
    )
    .map(|(text, diagnostic, _)| (text, diagnostic))
}

struct RemainingTextBudget {
    width: usize,
    line_breaks: usize,
    width_exceeded: bool,
    line_breaks_exceeded: bool,
    preview_cut: Option<usize>,
}

fn decode_arib_string_from_state(
    input: &[u8],
    error_policy: ErrorPolicy,
    limits: AribTextLimits,
    mut state: InvocationState,
    width_limit: usize,
) -> Result<(String, AribStringDecodeDiagnostic, RemainingTextBudget), AribStringDecodeFailure> {
    let input_prefix = &input[..input.len().min(limits.byte_count)];
    let clipped = input_prefix.len() < input.len() || limits.cut_at_end;
    let mut remaining_width = width_limit;
    let mut reset_width_at = limits.reset_width_at;
    let mut hidden_from = None;
    let mut remaining_line_breaks = limits.line_breaks;
    let mut line_breaks_exceeded = false;
    let mut out = String::new();
    let mut diagnostic = AribStringDecodeDiagnostic::default();
    let mut index = 0usize;
    while index < input_prefix.len() {
        if let Some(boundary) = reset_width_at {
            if index >= boundary {
                if let Some(end) = hidden_from.take() {
                    diagnostic.limit_preview(end);
                }
                remaining_width = width_limit;
                reset_width_at = None;
            }
        }
        if remaining_width == 0 && reset_width_at.is_some() {
            // 継続へ呼出状態は渡すが、残幅を使い切った後の制御を先頭記述子の診断へ含めない。
            hidden_from.get_or_insert(index);
        }
        if reset_width_at.is_none() && (remaining_width == 0 || hidden_from.is_some()) {
            break;
        }
        let fragment_cut = limits
            .cut_between_fragments
            .filter(|cut| index < *cut && *cut < input_prefix.len());
        let bytes = &input_prefix[..fragment_cut.unwrap_or(input_prefix.len())];
        let clipped_fragment = fragment_cut.is_some() || clipped;
        let byte = bytes[index];
        // 図形文字・SP・置換に同じ幅を使う。正常な制御は表示幅を消費しない。
        let width = if state.middle_size { 1 } else { 2 };
        let token_start = index;
        let hidden = hidden_from.is_some();
        let consume_width = |remaining_width: &mut usize, hidden_from: &mut Option<usize>| {
            if hidden_from.is_some() {
                return false;
            }
            let Some(remaining) = remaining_width.checked_sub(width) else {
                *hidden_from = Some(token_start);
                return false;
            };
            *remaining_width = remaining;
            true
        };
        match byte {
            0x00 => {}
            0x0d if !hidden => {
                let Some(remaining) = remaining_line_breaks.checked_sub(1) else {
                    line_breaks_exceeded = true;
                    break;
                };
                remaining_line_breaks = remaining;
                out.push('\n');
            }
            0x0d => {}
            0x0e => state.gl = GraphicSlot::G1, // LS1
            0x0f => state.gl = GraphicSlot::G0, // LS0
            0x1b => {
                let (consumed, result) = match escape_sequence_length(&bytes[index..]) {
                    Ok(consumed) => (
                        consumed,
                        apply_escape(&mut state, &bytes[index..index + consumed]),
                    ),
                    Err(consumed) if clipped_fragment && index + consumed == bytes.len() => {
                        if fragment_cut.is_none() {
                            break;
                        }
                        index = bytes.len();
                        continue;
                    }
                    Err(consumed) => (consumed, Err(AribStringDecodeError::TruncatedEscape)),
                };
                if let Err(error) = result {
                    if !consume_width(&mut remaining_width, &mut hidden_from) {
                        index += consumed;
                        continue;
                    }
                    if error_policy == ErrorPolicy::Strict {
                        return Err(AribStringDecodeFailure {
                            error,
                            offset: index,
                        });
                    }
                    let reason = if error == AribStringDecodeError::TruncatedEscape {
                        diagnostic.truncated_escape_count =
                            diagnostic.truncated_escape_count.saturating_add(1);
                        "truncated_escape"
                    } else {
                        diagnostic.unsupported_escape_count =
                            diagnostic.unsupported_escape_count.saturating_add(1);
                        "unsupported_escape"
                    };
                    diagnostic.replacement_count = diagnostic.replacement_count.saturating_add(1);
                    diagnostic.record_entry(bytes, index, "ESC", reason, true);
                    out.push('�');
                }
                index += consumed - 1;
            }
            0x20 => {
                if consume_width(&mut remaining_width, &mut hidden_from) {
                    out.push(' ');
                }
            }
            0x89 => state.middle_size = true,
            0x8a => state.middle_size = false,
            0x9b => {
                let cut = fragment_cut.map(|cut| cut - index);
                let consumed = match consume_csi_or_xcs(&input_prefix[index..], cut) {
                    Ok((consumed, _)) => consumed,
                    Err(CsiError::UnclosedXcs) if clipped => break,
                    Err(CsiError::IncompleteAtEnd) if clipped_fragment => {
                        if fragment_cut.is_none() {
                            break;
                        }
                        index = bytes.len();
                        continue;
                    }
                    Err(error) => {
                        let consumed = match error {
                            CsiError::Malformed(consumed) => consumed,
                            CsiError::IncompleteAtEnd => bytes.len() - index,
                            CsiError::UnclosedXcs => input_prefix.len() - index,
                        };
                        if !consume_width(&mut remaining_width, &mut hidden_from) {
                            index += consumed;
                            continue;
                        }
                        if error_policy == ErrorPolicy::Strict {
                            return Err(AribStringDecodeFailure {
                                error: AribStringDecodeError::MalformedCsi,
                                offset: index,
                            });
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
                        consumed
                    }
                };
                index += consumed - 1;
            }
            0x19 | 0x1d | 0x21..=0x7e | 0xa1..=0xfe => {
                let (slot, shift, right, context) = match byte {
                    0x19 => (GraphicSlot::G2, 1, false, "SS2"),
                    0x1d => (GraphicSlot::G3, 1, false, "SS3"),
                    0xa1..=0xfe => (state.gr, 0, true, "GR"),
                    _ => (state.gl, 0, false, "GL"),
                };
                let offset = index + shift;
                let output_start = out.len();
                let consumed = match decode_graphic(
                    &mut out,
                    state.graphic_set(slot),
                    &bytes[offset..],
                    right,
                    state.middle_size,
                ) {
                    Ok(consumed) => {
                        if !consume_width(&mut remaining_width, &mut hidden_from) {
                            out.truncate(output_start);
                        }
                        consumed
                    }
                    Err((AribStringDecodeError::TruncatedGraphic, _)) if clipped_fragment => {
                        if fragment_cut.is_none() {
                            break;
                        }
                        index = bytes.len();
                        continue;
                    }
                    Err((error, consumed)) => {
                        let diagnostic_offset = if consumed == 0 { index } else { offset };
                        let graphic_end = offset + consumed;
                        if error == AribStringDecodeError::UnassignedGraphic
                            && error_policy == ErrorPolicy::Replace
                            && !hidden
                            && remaining_width > 0
                        {
                            let alternative_limits = AribTextLimits {
                                line_breaks: remaining_line_breaks,
                                cut_between_fragments: fragment_cut
                                    .filter(|cut| graphic_end < *cut)
                                    .map(|cut| cut - graphic_end),
                                ..AribTextLimits::default()
                            };
                            if let Some((length, text, budget)) = decode_xcs_alternative(
                                &input_prefix[graphic_end..],
                                alternative_limits,
                                state,
                                remaining_width,
                            ) {
                                let clipped_at_boundary = budget.width_exceeded
                                    && text.is_empty()
                                    && limits.omit_width_clipped_xcs_diagnostic;
                                if !clipped_at_boundary {
                                    diagnostic.record_entry(
                                        bytes,
                                        diagnostic_offset,
                                        context,
                                        "unassigned_graphic",
                                        false,
                                    );
                                    if let Some(cut) = budget.preview_cut {
                                        diagnostic.limit_preview(graphic_end + cut);
                                    }
                                }
                                out.push_str(&text);
                                remaining_width = budget.width;
                                remaining_line_breaks = budget.line_breaks;
                                index = graphic_end + length;
                                if budget.width_exceeded {
                                    hidden_from = Some(if clipped_at_boundary {
                                        token_start
                                    } else {
                                        index
                                    });
                                }
                                if budget.line_breaks_exceeded {
                                    line_breaks_exceeded = true;
                                    break;
                                }
                                continue;
                            }
                        }
                        if !consume_width(&mut remaining_width, &mut hidden_from) {
                            index = graphic_end;
                            continue;
                        }
                        if error_policy == ErrorPolicy::Strict {
                            return Err(AribStringDecodeFailure {
                                error,
                                offset: diagnostic_offset,
                            });
                        }
                        let reason = match error {
                            AribStringDecodeError::TruncatedGraphic => {
                                diagnostic.truncated_graphic_count =
                                    diagnostic.truncated_graphic_count.saturating_add(1);
                                "truncated_graphic"
                            }
                            AribStringDecodeError::UnassignedGraphic => "unassigned_graphic",
                            AribStringDecodeError::MiddleSizeGraphic => {
                                "middle_size_non_alphanumeric"
                            }
                            _ => "graphic_byte_outside_area",
                        };
                        diagnostic.replacement_count =
                            diagnostic.replacement_count.saturating_add(1);
                        diagnostic.record_entry(bytes, diagnostic_offset, context, reason, true);
                        out.push('�');
                        consumed
                    }
                };
                index = offset + consumed;
                continue;
            }
            _ => {
                if !consume_width(&mut remaining_width, &mut hidden_from) {
                    index += 1;
                    continue;
                }
                if error_policy == ErrorPolicy::Strict {
                    return Err(AribStringDecodeFailure {
                        error: AribStringDecodeError::UnsupportedControl,
                        offset: index,
                    });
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
    // 文字幅で打ち切った位置以降は、診断の16進プレビューにも含めない。
    let decoded_end = hidden_from.unwrap_or(index);
    let preview_cut = (decoded_end < input_prefix.len()).then_some(decoded_end);
    if let Some(cut) = preview_cut {
        diagnostic.limit_preview(cut);
    }
    let budget = RemainingTextBudget {
        width: remaining_width,
        line_breaks: remaining_line_breaks,
        width_exceeded: hidden_from.is_some(),
        line_breaks_exceeded,
        preview_cut,
    };
    Ok((out, diagnostic, budget))
}

// 未割当図形を置換する前に、直後のXCSを親の残り枠で評価する。
fn decode_xcs_alternative(
    bytes: &[u8],
    mut limits: AribTextLimits,
    state: InvocationState,
    width: usize,
) -> Option<(usize, String, RemainingTextBudget)> {
    if !bytes.starts_with(b"\x9b0 f") {
        return None;
    }
    let (consumed, alternative) = consume_csi_or_xcs(bytes, limits.cut_between_fragments).ok()?;
    let range = alternative?;
    limits.cut_between_fragments = limits
        .cut_between_fragments
        .filter(|cut| range.start < *cut && *cut < range.end)
        .map(|cut| cut - range.start);
    // 書字状態はコピーして渡し、代替表記の中に閉じる。
    let start = range.start;
    let (text, _, mut budget) =
        decode_arib_string_from_state(&bytes[range], ErrorPolicy::Strict, limits, state, width)
            .ok()?;
    budget.preview_cut = budget.preview_cut.map(|cut| start + cut);
    (!text.is_empty() || budget.width_exceeded || budget.line_breaks_exceeded)
        .then_some((consumed, text, budget))
}

// ESCの中間バイトは0x20–0x2f、終端は0x30–0x7e。途中切れの後の制御は再評価する。
fn escape_sequence_length(bytes: &[u8]) -> Result<usize, usize> {
    let mut consumed = 1;
    for byte in bytes.iter().copied().skip(1) {
        match byte {
            0x20..=0x2f => consumed += 1,
            0x30..=0x7e => return Ok(consumed + 1),
            _ => break,
        }
    }
    Err(consumed)
}

fn apply_escape(state: &mut InvocationState, sequence: &[u8]) -> Result<(), AribStringDecodeError> {
    match sequence {
        [0x1b, b'n'] => state.gl = GraphicSlot::G2,
        [0x1b, b'o'] => state.gl = GraphicSlot::G3,
        [0x1b, b'~'] => state.gr = GraphicSlot::G1,
        [0x1b, b'}'] => state.gr = GraphicSlot::G2,
        [0x1b, b'|'] => state.gr = GraphicSlot::G3,
        [0x1b, b'(', final_byte] => state.g0 = one_byte_graphic_set(*final_byte)?,
        [0x1b, b')', final_byte] => state.g1 = one_byte_graphic_set(*final_byte)?,
        [0x1b, b'*', final_byte] => state.g2 = one_byte_graphic_set(*final_byte)?,
        [0x1b, b'+', final_byte] => state.g3 = one_byte_graphic_set(*final_byte)?,
        [0x1b, b'$', final_byte] | [0x1b, b'$', b'(', final_byte] => {
            state.g0 = two_byte_graphic_set(*final_byte)?;
        }
        [0x1b, b'$', b')', final_byte] => state.g1 = two_byte_graphic_set(*final_byte)?,
        [0x1b, b'$', b'*', final_byte] => state.g2 = two_byte_graphic_set(*final_byte)?,
        [0x1b, b'$', b'+', final_byte] => state.g3 = two_byte_graphic_set(*final_byte)?,
        _ => return Err(AribStringDecodeError::UnsupportedEscape),
    }
    Ok(())
}

fn one_byte_graphic_set(final_byte: u8) -> Result<GraphicSet, AribStringDecodeError> {
    match final_byte {
        b'J' => Ok(GraphicSet::Alnum),
        b'B' => Ok(GraphicSet::Ascii),
        b'1' | b'8' => Ok(GraphicSet::Katakana),
        b'I' => Ok(GraphicSet::JisX0201Katakana),
        b'0' | b'7' => Ok(GraphicSet::Hiragana),
        _ => Err(AribStringDecodeError::UnsupportedEscape),
    }
}

fn middle_size_kanji(set: GraphicSet, first: u8, second: u8) -> Option<char> {
    if !matches!(set, GraphicSet::Kanji(KanjiSet::Legacy | KanjiSet::Plane1)) {
        return None;
    }
    match (first, second) {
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

fn map_two_byte_graphic(set: GraphicSet, first: u8, second: u8) -> Option<&'static str> {
    let text = match set {
        GraphicSet::Kanji(set) => return map_jis_kanji(set, first, second),
        GraphicSet::AdditionalSymbols => map_arib_additional_symbol(first, second),
        _ => return None,
    };
    (text != "�").then_some(text)
}

fn map_hiragana(byte: u8) -> Option<&'static str> {
    const TABLE: &[&str] = &[
        "ぁ", "あ", "ぃ", "い", "ぅ", "う", "ぇ", "え", "ぉ", "お", "か", "が", "き", "ぎ", "く",
        "ぐ", "け", "げ", "こ", "ご", "さ", "ざ", "し", "じ", "す", "ず", "せ", "ぜ", "そ", "ぞ",
        "た", "だ", "ち", "ぢ", "っ", "つ", "づ", "て", "で", "と", "ど", "な", "に", "ぬ", "ね",
        "の", "は", "ば", "ぱ", "ひ", "び", "ぴ", "ふ", "ぶ", "ぷ", "へ", "べ", "ぺ", "ほ", "ぼ",
        "ぽ", "ま", "み", "む", "め", "も", "ゃ", "や", "ゅ", "ゆ", "ょ", "よ", "ら", "り", "る",
        "れ", "ろ", "ゎ", "わ", "ゐ", "ゑ", "を", "ん", "", "", "", "ゝ", "ゞ", "ー", "。", "「",
        "」", "、", "・",
    ];
    TABLE
        .get((byte.saturating_sub(0x21)) as usize)
        .copied()
        .filter(|text| !text.is_empty())
}

fn map_katakana(byte: u8) -> Option<&'static str> {
    const TABLE: &[&str] = &[
        "ァ", "ア", "ィ", "イ", "ゥ", "ウ", "ェ", "エ", "ォ", "オ", "カ", "ガ", "キ", "ギ", "ク",
        "グ", "ケ", "ゲ", "コ", "ゴ", "サ", "ザ", "シ", "ジ", "ス", "ズ", "セ", "ゼ", "ソ", "ゾ",
        "タ", "ダ", "チ", "ヂ", "ッ", "ツ", "ヅ", "テ", "デ", "ト", "ド", "ナ", "ニ", "ヌ", "ネ",
        "ノ", "ハ", "バ", "パ", "ヒ", "ビ", "ピ", "フ", "ブ", "プ", "ヘ", "ベ", "ペ", "ホ", "ボ",
        "ポ", "マ", "ミ", "ム", "メ", "モ", "ャ", "ヤ", "ュ", "ユ", "ョ", "ヨ", "ラ", "リ", "ル",
        "レ", "ロ", "ヮ", "ワ", "ヰ", "ヱ", "ヲ", "ン", "ヴ", "ヵ", "ヶ", "ヽ", "ヾ", "ー", "。",
        "「", "」", "、", "・",
    ];
    TABLE.get((byte.saturating_sub(0x21)) as usize).copied()
}

fn map_jis_x0201_katakana(byte: u8) -> Option<&'static str> {
    // ESC ( Iで指定されるJIS X 0201片仮名は、ARIBのESC ( 1と別の符号表。
    const TABLE: &[&str] = &[
        "｡", "｢", "｣", "､", "･", "ｦ", "ｧ", "ｨ", "ｩ", "ｪ", "ｫ", "ｬ", "ｭ", "ｮ", "ｯ", "ｰ", "ｱ", "ｲ",
        "ｳ", "ｴ", "ｵ", "ｶ", "ｷ", "ｸ", "ｹ", "ｺ", "ｻ", "ｼ", "ｽ", "ｾ", "ｿ", "ﾀ", "ﾁ", "ﾂ", "ﾃ", "ﾄ",
        "ﾅ", "ﾆ", "ﾇ", "ﾈ", "ﾉ", "ﾊ", "ﾋ", "ﾌ", "ﾍ", "ﾎ", "ﾏ", "ﾐ", "ﾑ", "ﾒ", "ﾓ", "ﾔ", "ﾕ", "ﾖ",
        "ﾗ", "ﾘ", "ﾙ", "ﾚ", "ﾛ", "ﾜ", "ﾝ", "ﾞ", "ﾟ",
    ];
    TABLE.get(usize::from(byte.saturating_sub(0x21))).copied()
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
        decode_arib_string, decode_arib_string_lossy, decode_arib_string_lossy_with_limits,
        decode_arib_string_with_limits, AribStringDecodeError, AribTextLimits,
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
    fn b24_alphanumeric_symbols_are_distinct_from_compatibility_ascii() {
        for (bytes, expected) in [
            (&b"\x0e\\100~"[..], "¥100~"),
            (&b"\x1b(J\\~"[..], "¥~"),
            (&b"\x1b~\xdc\xfe"[..], "¥~"),
            (&b"\x1b*J\x19\\\x19~"[..], "¥~"),
            (&b"\x89\x1b+J\x1d\\\x1d~"[..], "¥~"),
            (&b"\x1b(B\\~"[..], "\\~"),
        ] {
            assert_eq!(decode_arib_string(bytes).unwrap(), expected);
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, expected);
            assert!(diagnostic.entries.is_empty());
        }
    }

    #[test]
    fn invalid_single_shift_reports_the_consumed_byte() {
        for (bytes, expected, offsets) in [
            (&b"\x19\x19\x22"[..], "�あ", &[0][..]),
            (&b"\x19\x19"[..], "��", &[0, 1][..]),
            (&b"\x1d\x0d"[..], "�\n", &[0][..]),
        ] {
            assert!(decode_arib_string(bytes).is_err());
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, expected);
            assert_eq!(
                diagnostic
                    .entries
                    .iter()
                    .map(|entry| entry.offset)
                    .collect::<Vec<_>>(),
                offsets,
            );
        }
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
    fn unassigned_one_byte_graphics_are_reported_for_each_invocation() {
        for (bytes, offset) in [
            (&b"\x1b(0\x74\x0d\x0eA"[..], 3),
            (&b"\xf5\x0d\x0eA"[..], 0),
            (&b"\x19\x76\x0d\x0eA"[..], 1),
            (&b"\x1b+I\x1d\x60\x0d\x0eA"[..], 4),
        ] {
            assert_eq!(
                decode_arib_string(bytes),
                Err(AribStringDecodeError::UnassignedGraphic)
            );
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, "�\nA");
            assert_eq!(diagnostic.replacement_count, 1);
            let [entry] = diagnostic.entries.as_slice() else {
                panic!("置換診断は1件");
            };
            assert_eq!(entry.offset, offset);
            assert_eq!(entry.reason, "unassigned_graphic");
        }
        assert_eq!(decode_arib_string(b"\x1b(I\x5f").unwrap(), "ﾟ");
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
        assert_eq!(decode_arib_string(&bytes).unwrap(), "日");
    }

    #[test]
    fn legacy_kanji_shares_the_plane_one_table_only_for_legacy_code_points() {
        for designation in [b'B', b'@', b'9'] {
            let bytes = [
                0x1b,
                b'$',
                designation,
                0x21,
                0x31,
                0x21,
                0x3d,
                0x21,
                0x6f,
                0x46,
                0x7c,
            ];
            assert_eq!(decode_arib_string(&bytes).unwrap(), "￣―￥日");
        }
        assert_eq!(
            decode_arib_string(b"\x1b$9\x2e\x21\x2e\x22").unwrap(),
            "俱𠀋"
        );
        for designation in [b'B', b'@'] {
            // [2004] と [2000] の追加区点を旧JISの割当に含めない。
            let bytes = [0x1b, b'$', designation, 0x2e, 0x21, 0x2e, 0x22];
            assert_eq!(
                decode_arib_string(&bytes),
                Err(AribStringDecodeError::UnassignedGraphic)
            );
            let (decoded, diagnostic) = decode_arib_string_lossy(&bytes);
            assert_eq!(decoded, "��");
            assert_eq!(diagnostic.replacement_count, 2);
            assert_eq!(
                diagnostic
                    .entries
                    .iter()
                    .map(|entry| entry.offset)
                    .collect::<Vec<_>>(),
                [3, 5]
            );
        }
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
    fn same_kanji_cell_decodes_across_gl_gr_and_single_shifts() {
        for (plane, first, second, expected) in [
            (b'B', 0x3f, 0x4d, "人"),
            (b'9', 0x3f, 0x4d, "人"),
            (b'9', 0x24, 0x77, "か\u{309a}"),
            (b':', 0x21, 0x21, "𠂉"),
            (b':', 0x7e, 0x76, "𪚲"),
            (b';', 0x7a, 0x56, "🈑"),
        ] {
            for (designation, invocation, bias) in [
                (b'(', &b""[..], 0),
                (b')', &b"\x0e"[..], 0),
                (b'*', &b"\x1bn"[..], 0),
                (b'+', &b"\x1bo"[..], 0),
                (b')', &b"\x1b~"[..], 0x80),
                (b'*', &b"\x1b}"[..], 0x80),
                (b'+', &b"\x1b|"[..], 0x80),
                (b'*', &b"\x19"[..], 0),
                (b'+', &b"\x1d"[..], 0),
            ] {
                let mut bytes = vec![0x1b, b'$', designation, plane];
                bytes.extend_from_slice(invocation);
                bytes.extend([first | bias, second | bias]);
                assert_eq!(
                    decode_arib_string(&bytes).unwrap(),
                    expected,
                    "{bytes:02x?}"
                );
                assert_eq!(
                    decode_arib_string_lossy(&bytes),
                    (expected.to_string(), Default::default()),
                    "{bytes:02x?}",
                );
            }
        }
    }

    #[test]
    fn single_shift_returns_to_the_previous_gl_set() {
        for bytes in [b"\x0e\x1b$+9\x1d?MB", b"\x0e\x1b$*9\x19?MB"] {
            assert_eq!(decode_arib_string(bytes).unwrap(), "人B");
            assert_eq!(
                decode_arib_string_lossy(bytes),
                ("人B".into(), Default::default())
            );
        }
    }

    #[test]
    fn kanji_and_additional_symbols_keep_unassigned_cells_distinct() {
        assert_eq!(decode_arib_string(b"\x1b$:\x7e\x76").unwrap(), "𪚲");
        for (bytes, offset) in [
            (&b"\x1b$9\x24\x7c"[..], 3), // 第1面の未割当セル
            (&b"\x1b$:\x22\x21"[..], 3), // 第2面の空行
            (&b"\x1b$:\x7e\x7e"[..], 3), // 第2面の割当済み行内の空きセル
            (&b"\x1b$*:\xa2\xa1"[..], 4),
            (&b"\x1b$*:\x19\x22\x21"[..], 5),
            (&b"\x1b$;\x77\x21"[..], 3), // 追加記号の未割当セル
        ] {
            assert_eq!(
                decode_arib_string(bytes),
                Err(AribStringDecodeError::UnassignedGraphic)
            );
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, "�");
            assert_eq!(diagnostic.replacement_count, 1);
            let [entry] = diagnostic.entries.as_slice() else {
                panic!("置換診断は1件")
            };
            assert_eq!(entry.offset, offset);
            assert_eq!(entry.reason, "unassigned_graphic");
        }
    }

    #[test]
    fn two_byte_graphics_stay_in_the_invoked_area_and_preserve_following_controls() {
        for (bytes, expected, error, reason, offset) in [
            (
                &b"\x1b$*9\x19\x21\x0d\x0eA"[..],
                "�\nA",
                AribStringDecodeError::UnsupportedControl,
                "graphic_byte_outside_area",
                5,
            ),
            (
                &b"\x1b$*:\xa1\x21\x21"[..],
                "�　",
                AribStringDecodeError::UnsupportedControl,
                "graphic_byte_outside_area",
                4,
            ),
            (
                &b"\x1b$+9\x1d\x21"[..],
                "�",
                AribStringDecodeError::TruncatedGraphic,
                "truncated_graphic",
                5,
            ),
            (
                &b"\x1b$*:\xa1"[..],
                "�",
                AribStringDecodeError::TruncatedGraphic,
                "truncated_graphic",
                4,
            ),
        ] {
            assert_eq!(decode_arib_string(bytes), Err(error));
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, expected);
            assert_eq!(diagnostic.replacement_count, 1);
            let [entry] = diagnostic.entries.as_slice() else {
                panic!("置換診断は1件")
            };
            assert_eq!(entry.offset, offset);
            assert_eq!(entry.reason, reason);
        }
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
    fn unsupported_drcs_designations_do_not_output_their_final_byte() {
        for (bytes, expected, error, offset) in [
            (
                &b"\x1b$* @?M"[..],
                "�人",
                AribStringDecodeError::UnsupportedEscape,
                0,
            ),
            (
                &b"\x0e\x1b* AB"[..],
                "�B",
                AribStringDecodeError::UnsupportedEscape,
                1,
            ),
            (
                &b"\x1b$* "[..],
                "�",
                AribStringDecodeError::TruncatedEscape,
                0,
            ),
            (
                &b"\x1b$* \r?M"[..],
                "�\n人",
                AribStringDecodeError::TruncatedEscape,
                0,
            ),
            (
                &b"\x1b* \x1b(BA"[..],
                "�A",
                AribStringDecodeError::TruncatedEscape,
                0,
            ),
        ] {
            let is_truncated = error == AribStringDecodeError::TruncatedEscape;
            assert_eq!(decode_arib_string(bytes), Err(error));
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, expected);
            let [entry] = diagnostic.entries.as_slice() else {
                panic!("文字集合指定の診断は1件");
            };
            assert_eq!(entry.offset, offset);
            assert_eq!(diagnostic.truncated_escape_count, usize::from(is_truncated));
            assert_eq!(
                diagnostic.unsupported_escape_count,
                usize::from(!is_truncated)
            );
        }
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
            (&b"\x89\x21\x21\x8a\x3f\x4d"[..], " 人"),
            (&b"\x1b$9\x89\x23\x41\x8a\x3f\x4d"[..], "A人"),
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
        // 第2面の同じ区点は漢字に割り当てられており、2バイト空白としては扱わない。
        assert_eq!(
            decode_arib_string(b"\x1b$:\x89\x21\x21"),
            Err(AribStringDecodeError::MiddleSizeGraphic)
        );
        let normal_kanji = b"\x89\x3f\x4d\x8a\x3f\x4d";
        assert_eq!(
            decode_arib_string(normal_kanji),
            Err(AribStringDecodeError::MiddleSizeGraphic)
        );
        assert_eq!(decode_arib_string_lossy(normal_kanji).0, "�人");
    }

    #[test]
    fn xcs_alternative_uses_the_parent_line_and_width_budget() {
        let with_break = b"$|\x9b0 f\x0eA\rB\x0f\x9b1 f?M";
        let inline_break = b"\x0eA\rB\x0f?M";
        for (line_breaks, expected) in [(1, "A\nB人"), (0, "A")] {
            let limits = AribTextLimits {
                line_breaks,
                ..AribTextLimits::default()
            };
            assert_eq!(
                decode_arib_string_lossy_with_limits(with_break, limits).0,
                expected
            );
            assert_eq!(
                decode_arib_string_lossy_with_limits(inline_break, limits).0,
                expected
            );
        }
        let alternate = b"$|\x9b0 f\x89\x0eA\x8aB\x0f\x9b1 f\x89\x0eZ";
        let inline = b"\x89\x0eA\x8aB\x0f\x89\x0eZ";
        let limits = AribTextLimits {
            standard_chars: 40,
            ..AribTextLimits::default()
        };
        for (prefix_len, expected) in [(38, "ABZ"), (39, "A")] {
            let prefix = vec![0xa2; prefix_len];
            let decoded = |tail: &[u8]| {
                decode_arib_string_lossy_with_limits(&[&prefix, tail].concat(), limits).0
            };
            assert!(
                decoded(alternate).ends_with(expected),
                "{}",
                decoded(alternate)
            );
            assert_eq!(decoded(alternate), decoded(inline));
        }
    }

    #[test]
    fn xcs_keeps_the_width_of_the_fragment_where_the_graphic_starts() {
        let continuation = [b"\x9b0 f\xa2\x9b1 f".as_slice(), &[0xa2; 99], b"\xf4"].concat();
        for (last, printed) in [(b"\xf4".as_slice(), 100), (b"\x89 \x8a\xf4", 99)] {
            let mut prefix = vec![0xa2; printed];
            prefix.extend_from_slice(last);
            let limits = AribTextLimits {
                standard_chars: 100,
                reset_width_at: Some(prefix.len()),
                omit_width_clipped_xcs_diagnostic: true,
                ..AribTextLimits::default()
            };
            let (text, diagnostic) = decode_arib_string_lossy_with_limits(
                &[&prefix, continuation.as_slice()].concat(),
                limits,
            );
            assert_eq!(
                text,
                format!(
                    "{}{}{}�",
                    "あ".repeat(printed),
                    if printed == 99 { " " } else { "" },
                    "あ".repeat(99)
                )
            );
            assert_eq!(diagnostic.replacement_count, 1);
            assert_eq!(diagnostic.entries.len(), 1);
            assert_eq!(diagnostic.entries[0].offset, prefix.len() + 108);
        }
    }

    #[test]
    fn width_exhaustion_clips_diagnostics_before_continuation_controls() {
        for graphic in [b"\xf4".as_slice(), b"$|", b"\x19\x74"] {
            for controls in [b"\x9b1 X".as_slice(), b"\x9b2 X", b"\xa3"] {
                let mut bytes = vec![0xa2; 99];
                bytes.extend(graphic);
                bytes.extend(controls);
                let boundary = bytes.len();
                bytes.push(0x0f);
                let limits = AribTextLimits {
                    standard_chars: 100,
                    ..AribTextLimits::default()
                };
                let (_, standalone) = decode_arib_string_lossy_with_limits(&bytes, limits);
                let (_, continued) = decode_arib_string_lossy_with_limits(
                    &bytes,
                    AribTextLimits {
                        reset_width_at: Some(boundary),
                        ..limits
                    },
                );
                assert_eq!(standalone.entries.len(), 1);
                assert_eq!(continued.entries, standalone.entries);
            }
        }
    }

    #[test]
    fn satellite_xcs_diagnostic_keeps_only_an_alternative_that_fits() {
        for graphic in [b"\xf4".as_slice(), b"$|", b"\x19\x74"] {
            for (alternative, fits) in [(b"\xa2".as_slice(), false), (b"\x89\x0eA\x8a", true)] {
                let mut bytes = vec![0xa2; 99];
                bytes.extend_from_slice(b"\x89 \x8a");
                bytes.extend_from_slice(graphic);
                bytes.extend_from_slice(b"\x9b0 f");
                bytes.extend_from_slice(alternative);
                bytes.extend_from_slice(b"\x9b1 f\x0f");
                let boundary = bytes.len();
                bytes.extend_from_slice(&[0xa2; 99]);
                bytes.push(0xf4);
                for reset in [boundary - 1, boundary] {
                    let limits = AribTextLimits {
                        standard_chars: 100,
                        reset_width_at: Some(reset),
                        omit_width_clipped_xcs_diagnostic: true,
                        ..AribTextLimits::default()
                    };
                    let (text, diagnostic) = decode_arib_string_lossy_with_limits(&bytes, limits);
                    assert_eq!(text.contains('A'), fits);
                    assert_eq!(diagnostic.replacement_count, 1);
                    assert_eq!(diagnostic.entries.len(), 1 + usize::from(fits));
                    assert_eq!(diagnostic.entries.last().unwrap().offset, bytes.len() - 1);
                }
            }
        }
    }

    #[test]
    fn xcs_falls_back_only_for_unassigned_graphics_and_keeps_the_diagnostic() {
        let alternate = b"\x9b0 f\x0eALT\x0f\x9b1 f?M";
        let unassigned = [&b"$|"[..], alternate].concat();
        let (text, diagnostic) = decode_arib_string_lossy(&unassigned);
        assert_eq!(text, "ALT人");
        assert_eq!(diagnostic.replacement_count, 0);
        assert_eq!(diagnostic.entries.len(), 1);
        assert_eq!(diagnostic.entries[0].reason, "unassigned_graphic");
        assert!(!diagnostic.entries[0].replacement_emitted);
        assert_eq!(
            decode_arib_string(&unassigned),
            Err(AribStringDecodeError::UnassignedGraphic)
        );
        let valid = [&b".!"[..], alternate].concat();
        assert_eq!(decode_arib_string(&valid).unwrap(), "俱人");

        let limits = AribTextLimits {
            cut_between_fragments: Some(10),
            ..Default::default()
        };
        assert_eq!(
            decode_arib_string_with_limits(&valid, limits)
                .ok()
                .as_deref(),
            Some("俱人")
        );
        let unclosed = b".!\x9b0 f\x0eALTMORE";
        assert!(decode_arib_string_with_limits(unclosed, limits).is_err());
    }

    #[test]
    fn csi_rejects_reserved_parameter_bytes_in_a_public_sequence() {
        for byte in 0x3c..=0x3f {
            let input = [0x0e, b'A', 0x9b, b'1', byte, b' ', b'X', b'B'];
            assert_eq!(
                decode_arib_string(&input),
                Err(AribStringDecodeError::MalformedCsi)
            );
            let (text, diagnostic) = decode_arib_string_lossy(&input);
            assert_eq!(text, "A�B");
            assert_eq!(diagnostic.replacement_count, 1);
        }
        assert_eq!(decode_arib_string(b"\x0eA\x9b11 XB").unwrap(), "AB");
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
    fn csi_preserves_following_control_and_rejects_parameters_after_intermediates() {
        assert_eq!(decode_arib_string(b"\x0eA\x9b1 XB").unwrap(), "AB");
        for (bytes, expected) in [
            (&b"\x0eA\x9b 1XB"[..], "A�B"),
            (&b"\x0eA\x9b0 \x1b$9\x0f?M"[..], "A�人"),
            (&b"\x0eA\x9b0 \x0eB"[..], "A�B"),
            (&b"\x0eA\x9b0 "[..], "A�"),
        ] {
            assert_eq!(
                decode_arib_string(bytes),
                Err(AribStringDecodeError::MalformedCsi)
            );
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, expected);
            assert_eq!(diagnostic.replacement_count, 1);
            let [entry] = diagnostic.entries.as_slice() else {
                panic!("CSIの診断は1件");
            };
            assert_eq!(entry.offset, 2);
            assert_eq!(entry.reason, "malformed_or_truncated_csi");
        }
    }

    #[test]
    fn malformed_xcs_recovers_at_the_matching_end_without_outputting_fallback() {
        for (bytes, expected) in [
            (&b"\x0eA\x9b0 fALT\x9b2 fX\x9b1 fB"[..], "A�B"),
            (&b"\x0eA\x9b0 fALT\x9b 1XX\x9b1 fB"[..], "A�B"),
            (&b"\x0eA\x9b0 fALT\x9b0 \x9b1 fB"[..], "A�B"),
            (&b"\x0eA\x9b0 fALT\x9b2 fX"[..], "A�"),
        ] {
            assert_eq!(
                decode_arib_string(bytes),
                Err(AribStringDecodeError::MalformedCsi)
            );
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, expected);
            assert_eq!(diagnostic.replacement_count, 1);
            let [entry] = diagnostic.entries.as_slice() else {
                panic!("XCSの診断は1件");
            };
            assert_eq!(entry.offset, 2);
            assert_eq!(entry.reason, "malformed_or_truncated_csi");
        }
    }

    #[test]
    fn xcs_preserves_following_text_only_when_all_starts_are_closed() {
        for starts in 1..=4 {
            for ends in 0..=starts {
                for (suffix, text) in [(&b"B"[..], "B"), (&b"\x0f?M"[..], "人")] {
                    let mut bytes = b"\x0eA".to_vec();
                    for _ in 0..starts {
                        bytes.extend_from_slice(b"\x9b0 fX");
                    }
                    for _ in 0..ends {
                        bytes.extend_from_slice(b"\x9b1 f");
                    }
                    bytes.extend_from_slice(suffix);
                    let closed = starts == ends;
                    let malformed = starts > 1 || !closed;
                    let expected = format!(
                        "A{}{}",
                        if malformed { "�" } else { "" },
                        if closed { text } else { "" }
                    );
                    let (decoded, diagnostic) = decode_arib_string_lossy(&bytes);
                    assert_eq!(decoded, expected);
                    assert_eq!(diagnostic.replacement_count, usize::from(malformed));
                    assert_eq!(diagnostic.entries.len(), usize::from(malformed));
                    if malformed {
                        assert_eq!(
                            decode_arib_string(&bytes),
                            Err(AribStringDecodeError::MalformedCsi)
                        );
                        assert_eq!(diagnostic.entries[0].offset, 2);
                    } else {
                        assert_eq!(decode_arib_string(&bytes).unwrap(), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn malformed_or_unpaired_xcs_marker_does_not_hide_following_graphics() {
        for bytes in [
            &b"\x0eA\x9b2 fB"[..],
            &b"\x0eA\x9b1 fB"[..],
            &b"\x0eA\x9b00 fB"[..],
            &b"\x0eA\x9b0fB"[..],
        ] {
            assert_eq!(
                decode_arib_string(bytes),
                Err(AribStringDecodeError::MalformedCsi)
            );
            let (decoded, diagnostic) = decode_arib_string_lossy(bytes);
            assert_eq!(decoded, "A�B");
            let [entry] = diagnostic.entries.as_slice() else {
                panic!("XCSの診断は1件");
            };
            assert_eq!(entry.offset, 2);
            assert_eq!(entry.reason, "malformed_or_truncated_csi");
        }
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
