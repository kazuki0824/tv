use super::packet_pipeline::{PacketPid, PesDropBoundary, PesPacketObservation};
use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;
use std::collections::BTreeMap;

pub const MAX_PES_BUFFER_BYTES: usize = 1024 * 1024;
pub(crate) const PES_START_CODE_PREFIX: [u8; 3] = [0x00, 0x00, 0x01];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContinuityOutcome {
    FirstPacket,
    InOrder,
    Duplicate { original_counter_gap: bool },
    DuplicatePcrUpdated { original_counter_gap: bool },
    CounterCollision,
    Discontinuity,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ContinuityState {
    last_counter: Option<u8>,
    last_packet: Option<RetransmissionCandidate>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RetransmissionCandidate {
    packet: [u8; TS_PACKET_SIZE],
    // 再送で初めて録画した場合にも、初回と同じCC不連続を適用する。
    original_counter_gap: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ContinuityTracker {
    states: BTreeMap<PacketPid, ContinuityState>,
}

// H.222.0 2.4.3.3: 再送はPCRの有効値だけを更新できる。
fn duplicate_packet_matches(
    previous: &[u8; TS_PACKET_SIZE],
    packet: &[u8; TS_PACKET_SIZE],
) -> bool {
    if previous == packet {
        return true;
    }
    // AFC=3、adaptation長とPCR flagを含む先頭6バイトが一致する場合だけ、直後のPCRを比較対象から除く。
    if previous[..6] != packet[..6]
        || packet[3] & 0x30 != 0x30
        || packet[4] < 7
        || packet[5] & 0x10 == 0
    {
        return false;
    }
    let valid_pcr = |bytes: &[u8; TS_PACKET_SIZE]| {
        let extension = (u16::from(bytes[10] & 1) << 8) | u16::from(bytes[11]);
        bytes[10] & 0x7e == 0x7e && extension < 300
    };
    valid_pcr(previous) && valid_pcr(packet) && previous[12..] == packet[12..]
}

impl ContinuityTracker {
    pub fn observe(
        &mut self,
        pid: PacketPid,
        continuity_counter: u8,
        has_payload: bool,
        packet: &[u8; TS_PACKET_SIZE],
    ) -> ContinuityOutcome {
        if !has_payload {
            if let Some(state) = self.states.get_mut(&pid) {
                // 同じPIDの別packetを挟むと再送候補だけを失効させる。
                state.last_packet = None;
            }
            return ContinuityOutcome::InOrder;
        }
        let state = self.states.entry(pid).or_default();
        let Some(last_counter) = state.last_counter else {
            state.last_counter = Some(continuity_counter);
            state.last_packet = Some(RetransmissionCandidate {
                packet: *packet,
                original_counter_gap: false,
            });
            return ContinuityOutcome::FirstPacket;
        };
        if continuity_counter == last_counter {
            // 同一PIDで連続する2個まで。認識後の3個目を再送にしない。
            if let Some(previous) = state.last_packet.take() {
                if duplicate_packet_matches(&previous.packet, packet) {
                    let original_counter_gap = previous.original_counter_gap;
                    return if &previous.packet == packet {
                        ContinuityOutcome::Duplicate {
                            original_counter_gap,
                        }
                    } else {
                        ContinuityOutcome::DuplicatePcrUpdated {
                            original_counter_gap,
                        }
                    };
                }
            }
            return ContinuityOutcome::CounterCollision;
        }
        let expected = (last_counter + 1) & 0x0f;
        state.last_counter = Some(continuity_counter);
        let original_counter_gap = continuity_counter != expected;
        state.last_packet = Some(RetransmissionCandidate {
            packet: *packet,
            original_counter_gap,
        });
        if !original_counter_gap {
            ContinuityOutcome::InOrder
        } else {
            ContinuityOutcome::Discontinuity
        }
    }

    pub(crate) fn is_duplicate(&self, pid: PacketPid, packet: &[u8; TS_PACKET_SIZE]) -> bool {
        self.states
            .get(&pid)
            .and_then(|state| state.last_packet.as_ref())
            .is_some_and(|previous| duplicate_packet_matches(&previous.packet, packet))
    }

    pub fn reset_pid(&mut self, pid: PacketPid) {
        self.states.remove(&pid);
    }
}

// TS byte stream の分割・resync は common の TsPacketCompletionBuffer だけを正とする。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PesPacket {
    pub pid: PacketPid,
    pub stream_id: u8,
    pub pts_90khz: Option<u64>,
    pub dts_90khz: Option<u64>,
    pub is_pes_private_data: bool,
    pub data_alignment_indicator: bool,
    pub raw_bytes: Vec<u8>,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PesHeaderSummary {
    pub stream_id: u8,
    pub payload_offset: usize,
    pub pts_90khz: Option<u64>,
    pub dts_90khz: Option<u64>,
    pub is_pes_private_data: bool,
    pub data_alignment_indicator: bool,
    pub expected_len: Option<usize>,
}

fn pes_stream_has_optional_header(stream_id: u8) -> bool {
    !matches!(
        stream_id,
        0xbc | 0xbe | 0xbf | 0xf0 | 0xf1 | 0xf2 | 0xf8 | 0xff
    )
}

fn pts_dts_field_value(field: &[u8], expected_prefix: u8) -> Option<u64> {
    if field.len() < 5 {
        return None;
    }
    if (field[0] >> 4) != expected_prefix {
        return None;
    }
    if (field[0] & 0x01) == 0 || (field[2] & 0x01) == 0 || (field[4] & 0x01) == 0 {
        return None;
    }
    let value = (((field[0] >> 1) as u64) & 0x07) << 30
        | ((field[1] as u64) << 22)
        | (((field[2] >> 1) as u64) << 15)
        | ((field[3] as u64) << 7)
        | ((field[4] >> 1) as u64);
    Some(value)
}

fn advance_optional_field(cursor: &mut usize, length: usize, header_len: usize) -> Option<()> {
    let end = cursor.checked_add(length)?;
    if end > header_len {
        return None;
    }
    *cursor = end;
    Some(())
}

#[cfg(test)]
std::thread_local! {
    static PACK_HEADER_VALIDATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PackFormat {
    Mpeg1,
    Mpeg2,
}

// 同一PES内の照合に必要な分類だけ返し、過去のpackや個別ES番号は保持しない。
#[derive(Default)]
struct SystemHeaderStreamBounds {
    audio: Option<u32>,
    video: Option<u32>,
    known_coding: [Option<u32>; KnownStreamCoding::COUNT],
    non_audio_video: Option<u32>,
    video_bound_nonzero: bool,
    csps: bool,
}

struct PstdBufferSize {
    scale_1024: bool,
    bytes: u32,
}

fn parse_p_std_buffer(field: [u8; 2], prefix: u16) -> Option<PstdBufferSize> {
    let raw = u16::from_be_bytes(field);
    if raw & 0xc000 != prefix {
        return None;
    }
    let scale_1024 = raw & 0x2000 != 0;
    // §§2.4.3.7, 2.5.3.6: 同じ13bit値も尺度により実際のbyte数が異なる。
    let bytes = u32::from(raw & 0x1fff) * if scale_1024 { 1024 } else { 128 };
    Some(PstdBufferSize { scale_1024, bytes })
}

struct PackHeaderSummary {
    format: PackFormat,
    stream_bounds: Option<SystemHeaderStreamBounds>,
}

const MAX_MPEG2_PES_STUFFING_BYTES: usize = 32;
// H.222.0 §2.7.9: CSPSの音声入力バッファはADTSの例外でも8976 B以下。
const MAX_CSPS_AUDIO_BUFFER_BYTES: u32 = 8976;

fn validated_pack_header(field: &[u8]) -> Option<PackHeaderSummary> {
    #[cfg(test)]
    PACK_HEADER_VALIDATIONS.set(PACK_HEADER_VALIDATIONS.get() + 1);
    // H.222.0 表2-39、および ISO/IEC 11172-1 のpack headerを宣言長内で判別する。
    if !field.starts_with(&[0, 0, 1, 0xba]) {
        return None;
    }
    let (header_len, mux_rate, format) = match field.get(4) {
        Some(first) if first & 0xc0 == 0x40 => {
            let header = field.get(..14)?;
            let stuffing_len = usize::from(header[13] & 7);
            let mux_rate = (u32::from(header[10]) << 14)
                | (u32::from(header[11]) << 6)
                | u32::from(header[12] >> 2);
            if header[4] & 4 == 0
                || header[6] & 4 == 0
                || header[8] & 4 == 0
                || header[9] & 1 == 0
                || header[12] & 3 != 3
                || mux_rate == 0
                || header[13] & 0xf8 != 0xf8
                || ((u16::from(header[8] & 3) << 7) | u16::from(header[9] >> 1)) >= 300
                || !field
                    .get(14..14 + stuffing_len)
                    .is_some_and(|bytes| bytes.iter().all(|&byte| byte == 0xff))
            {
                return None;
            }
            (14 + stuffing_len, mux_rate, PackFormat::Mpeg2)
        }
        Some(first) if first & 0xf0 == 0x20 => {
            let header = field.get(..12)?;
            let mux_rate = (u32::from(header[9] & 0x7f) << 15)
                | (u32::from(header[10]) << 7)
                | u32::from(header[11] >> 1);
            if header[4] & 1 == 0
                || header[6] & 1 == 0
                || header[8] & 1 == 0
                || header[9] & 0x80 == 0
                || header[11] & 1 == 0
                || mux_rate == 0
            {
                return None;
            }
            (12, mux_rate, PackFormat::Mpeg1)
        }
        _ => return None,
    };
    let rest = &field[header_len..];
    // pack_header() は任意のsystem_header()を含み得る（表2-40）。
    if rest.is_empty() {
        return Some(PackHeaderSummary {
            format,
            stream_bounds: None,
        });
    }
    let header = rest.get(..12)?;
    let mpeg2 = format == PackFormat::Mpeg2;
    let rate_bound = (u32::from(header[6] & 0x7f) << 15)
        | (u32::from(header[7]) << 7)
        | u32::from(header[8] >> 1);
    if !rest.starts_with(&[0, 0, 1, 0xbb])
        || rest.len() != 6 + usize::from(u16::from_be_bytes([header[4], header[5]]))
        || header[6] & 0x80 == 0
        || header[8] & 1 == 0
        || header[10] & 0x20 == 0
        || header[11] & 0x7f != 0x7f
        || (!mpeg2 && header[11] != 0xff)
        || rate_bound < mux_rate
        || header[9] >> 2 > 32
        || header[10] & 0x1f > 16
    {
        return None;
    }
    // 同一packの構文だけを検査し、再多重化のための値や過去のpack状態は保持しない。
    let mut entries = &rest[12..];
    let mut seen = [false; 256];
    let mut seen_extended = [false; 128];
    let mut bounds = SystemHeaderStreamBounds {
        video_bound_nonzero: header[10] & 0x1f != 0,
        csps: mpeg2 && header[9] & 1 != 0,
        ..SystemHeaderStreamBounds::default()
    };
    while let Some(&stream_id) = entries.first() {
        let length = if mpeg2 && stream_id == 0xb7 { 6 } else { 3 };
        let entry = entries.get(..length)?;
        if !(stream_id >= 0xbc || matches!(stream_id, 0xb8 | 0xb9) || (mpeg2 && stream_id == 0xb7))
        {
            return None;
        }
        if length == 6 && (entry[1] != 0xc0 || entry[2] & 0x80 != 0 || entry[3] != 0xb6) {
            return None;
        }
        // §2.5.3.6: 同じstreamのP-STD境界は一つのsystem header内で一度だけ指定する。
        let extension = (length == 6).then(|| usize::from(entry[2]));
        let known_coding = if let Some(selector) = extension {
            KnownStreamCoding::from_selector(selector)
        } else {
            KnownStreamCoding::from_stream_id(stream_id)
        };
        let auxiliary_video = known_coding == Some(KnownStreamCoding::AuxiliaryVideo);
        let duplicate = if let Some(extension) = extension {
            let duplicate =
                seen_extended[extension] || seen[0xfd] || (auxiliary_video && seen[0xb9]);
            seen_extended[extension] = true;
            duplicate
        } else {
            let id = usize::from(stream_id);
            let overlap = match stream_id {
                0xb8 => seen[0xc0..=0xdf].iter().any(|&value| value),
                0xb9 => {
                    seen[0xe0..=0xef].iter().any(|&value| value)
                        || seen_extended[AUXILIARY_VIDEO_EXTENSIONS]
                            .iter()
                            .any(|&value| value)
                }
                0xc0..=0xdf => seen[0xb8],
                0xe0..=0xef => seen[0xb9],
                0xfd if mpeg2 => seen_extended.iter().any(|&value| value),
                _ => false,
            };
            let duplicate = seen[id] || overlap;
            seen[id] = true;
            duplicate
        };
        if duplicate {
            return None;
        }
        let bound = parse_p_std_buffer([entry[length - 2], entry[length - 1]], 0xc000)?;
        let audio = matches!(stream_id, 0xb8 | 0xc0..=0xdf);
        let video = matches!(stream_id, 0xb9 | 0xe0..=0xef);
        // §2.5.3.6: 音声は128バイト単位、映像は1024バイト単位。
        if (audio && bound.scale_1024) || ((video || auxiliary_video) && !bound.scale_1024) {
            return None;
        }
        // ES番号の一致を仮定しないため、該当し得る指定の最大値を同一PES内で照合する。
        // §2.4.3.8: これらの原PSのpacketはTSではancillary_streamに収容される。
        // 表2-22注7のF9もTS専用なので、直接収容するESの候補には含めない。
        if !audio
            && !video
            && !auxiliary_video
            && !matches!(
                stream_id,
                0xbc | 0xbe | 0xbf | 0xf0 | 0xf1 | 0xf2 | 0xf9 | 0xff
            )
        {
            bounds.non_audio_video = bounds.non_audio_video.max(Some(bound.bytes));
        }
        if audio {
            bounds.audio = bounds.audio.max(Some(bound.bytes));
        }
        if video {
            bounds.video = bounds.video.max(Some(bound.bytes));
        }
        if stream_id == 0xfd {
            for candidate in &mut bounds.known_coding[..KnownStreamCoding::EXTENDED_COUNT] {
                *candidate = (*candidate).max(Some(bound.bytes));
            }
        } else if let Some(kind) =
            known_coding.or((stream_id == 0xb9).then_some(KnownStreamCoding::AuxiliaryVideo))
        {
            let candidate = &mut bounds.known_coding[kind as usize];
            *candidate = (*candidate).max(Some(bound.bytes));
        }
        entries = &entries[length..];
    }
    // B9とFDは既知の補助映像が存在する場合に同じstreamを覆う。
    if seen[0xb9] && seen[0xfd] {
        bounds.known_coding[KnownStreamCoding::AuxiliaryVideo as usize] = None;
    }
    Some(PackHeaderSummary {
        format,
        stream_bounds: Some(bounds),
    })
}

const AUXILIARY_VIDEO_EXTENSIONS: std::ops::RangeInclusive<usize> = 0x10..=0x1f;

// H.222.0 表2-22/27: stream codingが特定される種別だけを分類する。
// reserved/privateのcodecや原streamの個別番号は推定しない。
#[derive(Clone, Copy, PartialEq, Eq)]
enum KnownStreamCoding {
    IpmpControl,
    Ipmp,
    Text,
    AuxiliaryVideo,
    Iso13522,
    H2221TypeA,
    H2221TypeB,
    H2221TypeC,
    H2221TypeD,
    SlPacketized,
    M4Mux,
    Metadata,
}

impl KnownStreamCoding {
    // FD一括指定の対象は表2-27の拡張種別に限られる。
    const EXTENDED_COUNT: usize = Self::AuxiliaryVideo as usize + 1;
    const COUNT: usize = Self::Metadata as usize + 1;

    fn from_stream_id(stream_id: u8) -> Option<Self> {
        match stream_id {
            0xf3 => Some(Self::Iso13522),
            0xf4 => Some(Self::H2221TypeA),
            0xf5 => Some(Self::H2221TypeB),
            0xf6 => Some(Self::H2221TypeC),
            0xf7 => Some(Self::H2221TypeD),
            // F8は任意PESヘッダーを持たないため、ここで照合する種別に含めない。
            0xfa => Some(Self::SlPacketized),
            0xfb => Some(Self::M4Mux),
            0xfc => Some(Self::Metadata),
            _ => None,
        }
    }

    fn from_selector(selector: usize) -> Option<Self> {
        match selector {
            0x00 => Some(Self::IpmpControl),
            0x01 => Some(Self::Ipmp),
            0x02..=0x0f => Some(Self::Text),
            _ if AUXILIARY_VIDEO_EXTENSIONS.contains(&selector) => Some(Self::AuxiliaryVideo),
            _ => None,
        }
    }
}

fn valid_video_trick_mode(field: u8) -> bool {
    // H.222.0 表2-21/24
    match field >> 5 {
        0b010 => field & 7 == 7,
        0b001 | 0b100 => field & 0x1f != 0,
        0b101..=0b111 => field & 0x1f == 0x1f,
        _ => true,
    }
}

struct PesOptionalFields {
    private_data: Option<std::ops::Range<usize>>,
    requires_empty_payload: bool,
}

fn parse_pes_optional_fields(
    stream_id: u8,
    flags2: u8,
    optional_header: &[u8],
) -> Option<PesOptionalFields> {
    let mut cursor = match (flags2 >> 6) & 0x03 {
        0b00 => 0,
        0b10 => 5,
        0b11 => 10,
        _ => return None,
    };
    advance_optional_field(&mut cursor, 0, optional_header.len())?;

    let mut trick_mode = None;
    let mut video = (0xe0..=0xef).contains(&stream_id);
    let mut known_coding = KnownStreamCoding::from_stream_id(stream_id);
    for (flag, length) in [(0x20, 6), (0x10, 3), (0x08, 1), (0x04, 1), (0x02, 2)] {
        if (flags2 & flag) != 0 {
            let start = cursor;
            advance_optional_field(&mut cursor, length, optional_header.len())?;
            let field = &optional_header[start..cursor];
            // H.222.0 表2-21の必須マーカーを長さの検査と同じ位置で確認する。
            let markers_valid = match flag {
                0x20 => {
                    field[0] & 0xc0 == 0xc0
                        && field[0] & 0x04 != 0
                        && field[2] & 0x04 != 0
                        && field[4] & 0x04 != 0
                        && field[5] & 0x01 != 0
                        && ((u16::from(field[4] & 0x03) << 7) | u16::from(field[5] >> 1)) < 300
                }
                0x10 => {
                    field[0] & 0x80 != 0
                        && field[2] & 0x01 != 0
                        && (field[0] & 0x7f != 0 || field[1] != 0 || field[2] & 0xfe != 0)
                }
                0x08 => {
                    trick_mode = Some(field[0]);
                    true
                }
                0x04 => field[0] & 0x80 != 0,
                _ => true,
            };
            if !markers_valid {
                return None;
            }
        }
    }
    if (flags2 & 0x01) == 0 {
        return (valid_pes_stuffing(&optional_header[cursor..])
            && (!video || trick_mode.map_or(true, valid_video_trick_mode)))
        .then_some(PesOptionalFields {
            private_data: None,
            requires_empty_payload: false,
        });
    }

    let extension_flags = *optional_header.get(cursor)?;
    cursor = cursor.checked_add(1)?;
    if (extension_flags & 0x0e) != 0x0e {
        return None;
    }
    let private_data = if (extension_flags & 0x80) != 0 {
        let start = cursor;
        advance_optional_field(&mut cursor, 16, optional_header.len())?;
        Some(start..cursor)
    } else {
        None
    };
    let pack_header = if (extension_flags & 0x40) != 0 {
        let pack_header_len = usize::from(*optional_header.get(cursor)?);
        cursor = cursor.checked_add(1)?;
        let start = cursor;
        advance_optional_field(&mut cursor, pack_header_len, optional_header.len())?;
        Some(validated_pack_header(&optional_header[start..cursor])?)
    } else {
        None
    };
    let original_format = if (extension_flags & 0x20) != 0 {
        let start = cursor;
        advance_optional_field(&mut cursor, 2, optional_header.len())?;
        let identifier_and_stuff = optional_header[start + 1];
        if optional_header[start] & 0x80 == 0 || identifier_and_stuff & 0x80 == 0 {
            return None;
        }
        // H.222.0 §2.4.3.7: 原streamの識別子と同じPES内のpack形式を照合する。
        // original_stuff_lengthは原streamの上限（ISO/IEC 11172-1:16、H.222.0:32）に従う。
        let (original_format, max_stuff_length) = if identifier_and_stuff & 0x40 != 0 {
            (PackFormat::Mpeg1, 16)
        } else {
            (PackFormat::Mpeg2, MAX_MPEG2_PES_STUFFING_BYTES)
        };
        if pack_header
            .as_ref()
            .is_some_and(|pack| pack.format != original_format)
            || usize::from(identifier_and_stuff & 0x3f) > max_stuff_length
        {
            return None;
        }
        Some(original_format)
    } else {
        None
    };
    let pes_buffer = if (extension_flags & 0x10) != 0 {
        let start = cursor;
        advance_optional_field(&mut cursor, 2, optional_header.len())?;
        Some(parse_p_std_buffer(
            [optional_header[start], optional_header[start + 1]],
            0x4000,
        )?)
    } else {
        None
    };
    if (extension_flags & 0x01) != 0 {
        let extension_length = *optional_header.get(cursor)?;
        if (extension_length & 0x80) == 0 {
            return None;
        }
        cursor = cursor.checked_add(1)?;
        let start = cursor;
        advance_optional_field(
            &mut cursor,
            usize::from(extension_length & 0x7f),
            optional_header.len(),
        )?;
        // H.222.0 表2-21の拡張欄は宣言長内で必須項目を検証する。予約bitは2.1.111に従う。
        let extension = &optional_header[start..cursor];
        let selector = *extension.first()?;
        let mut used = 1;
        if selector & 0x80 != 0 {
            if selector & 0x7e != 0x7e {
                return None;
            }
            if selector & 0x01 == 0 {
                let tref = extension.get(1..6)?;
                if tref[0] & 0xf0 != 0xf0
                    || tref[0] & 1 == 0
                    || tref[2] & 1 == 0
                    || tref[4] & 1 == 0
                {
                    return None;
                }
                used += tref.len();
            }
        } else if stream_id != 0xfd {
            return None;
        } else {
            known_coding = KnownStreamCoding::from_selector(usize::from(selector));
            video = known_coding == Some(KnownStreamCoding::AuxiliaryVideo);
        }
        if extension[used..].iter().any(|&byte| byte != 0xff) {
            return None;
        }
    }
    // H.222.0 §§2.4.3.7–8, 2.5.3.6: 原streamの識別子がMPEG-2 PSを示す場合だけ、
    // 既知種別のPES自身の尺度と、同一PES内のsystem headerの上限を照合する。
    // TS/PS変換後の個別ES番号の同一性やprivate streamの種別は仮定しない。
    let audio = (0xc0..=0xdf).contains(&stream_id);
    let mut requires_empty_payload = false;
    // §2.4.3.8: F9は原PSの補助packetを収容するためTS用に新設されるPES。
    // 外側のP-STD欄は構文だけ検査し、原PSのESに対する容量・上限の照合から除外する。
    if original_format == Some(PackFormat::Mpeg2) && stream_id != 0xf9 {
        // §§2.4.3.7, 2.5.2.3: 0byteの入力バッファにはES本文を入れられない。
        requires_empty_payload = pes_buffer.as_ref().is_some_and(|buffer| buffer.bytes == 0);
        if (audio || video)
            && pes_buffer
                .as_ref()
                .is_some_and(|buffer| buffer.scale_1024 != video)
        {
            return None;
        }
        if let Some(PackHeaderSummary {
            stream_bounds: Some(bounds),
            ..
        }) = pack_header
        {
            // §2.5.3.6: 映像ESデータがあればP-STDバッファは動作し、
            // video_bound=0とは両立しない。ただし空PESだけでは矛盾を確定できない。
            // audio_boundはC0..DFのうちMPEG-1/2 audioだけを数えるため、
            // 音声codecを特定しないこの解析器では同じ判定を音声に適用しない。
            requires_empty_payload |= video && !bounds.video_bound_nonzero;
            // §2.7.9: CSPSの音声codecが不明でも、PES自身の実サイズは最大の例外を超えられない。
            // system headerの宣言上限は実サイズ以上の値なので、この絶対上限を適用しない。
            if audio
                && bounds.csps
                && pes_buffer
                    .as_ref()
                    .is_some_and(|buffer| buffer.bytes > MAX_CSPS_AUDIO_BUFFER_BYTES)
            {
                return None;
            }
            let applicable = if audio {
                bounds.audio
            } else if let Some(kind) = known_coding {
                // §2.5.3.6: 非拡張は同じstream coding、拡張はFD一括または同種のB7が該当する。
                // TS側の識別子から原PSの個別ES番号の一致までは要求しない。
                bounds.known_coding[kind as usize]
            } else if video {
                bounds.video
            } else {
                // 原ESを特定せず、各候補に適用される制約を満たせる最大実容量で照合する。
                // §2.7.9のCSPS音声実容量上限は宣言上限の妥当性とは区別する。
                let audio = bounds.audio.map(|bytes| {
                    if bounds.csps {
                        bytes.min(MAX_CSPS_AUDIO_BUFFER_BYTES)
                    } else {
                        bytes
                    }
                });
                let nonvideo = bounds.non_audio_video.max(audio);
                let video = bounds
                    .video
                    .max(bounds.known_coding[KnownStreamCoding::AuxiliaryVideo as usize]);
                let applicable = nonvideo.max(video);
                // §2.5.3.6: video_bound=0の映像候補は空本文だけに使用できる。
                // 非映像候補と映像候補の最大を取る前に、本文を許せる容量を確定する。
                if !bounds.video_bound_nonzero {
                    requires_empty_payload |= !nonvideo.is_some_and(|max_bytes| {
                        max_bytes != 0
                            && pes_buffer
                                .as_ref()
                                .map_or(true, |buffer| buffer.bytes <= max_bytes)
                    });
                }
                applicable
            };
            if (audio || video || pes_buffer.is_some())
                && !applicable.is_some_and(|max_bytes| {
                    pes_buffer
                        .as_ref()
                        .map_or(true, |buffer| buffer.bytes <= max_bytes)
                })
            {
                return None;
            }
            // §2.5.3.6: 適用可能な上限がないか最大値が0のsystem headerは
            // ES本文とは両立しない。本文のないPESだけからESの存在を確定しない。
            requires_empty_payload |= applicable.is_none() || applicable == Some(0);
        }
    }
    (valid_pes_stuffing(&optional_header[cursor..])
        && (!video || trick_mode.map_or(true, valid_video_trick_mode)))
    .then_some(PesOptionalFields {
        private_data,
        requires_empty_payload,
    })
}

fn valid_pes_stuffing(bytes: &[u8]) -> bool {
    // H.222.0 §2.4.3.7: 外側のPESヘッダーのstuffing_byteは最大32個の0xff。
    bytes.len() <= MAX_MPEG2_PES_STUFFING_BYTES && bytes.iter().all(|&byte| byte == 0xff)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PesHeaderError {
    StartCodePrefix,
    InvalidStreamId,
    ZeroLengthNonVideo,
    FixedFlags,
    PacketLength,
    ForbiddenPtsDtsFlags,
    ShortTimestampFields,
    InvalidPts,
    InvalidDts,
    OptionalFields,
    InterruptedByStart,
    PidChanged,
}

pub(crate) enum PesHeaderParseStatus {
    Incomplete,
    Malformed(PesHeaderError),
    Complete(PesHeaderSummary),
}

pub(crate) fn is_pes_stream_id(stream_id: u8) -> bool {
    // H.222.0 表2-22: 下位の開始符号はES/PS構文であり、PES stream_idではない。
    (0xbc..=0xff).contains(&stream_id)
}

pub(crate) fn parse_pes_header_at_boundary(
    bytes: &[u8],
    end_of_packet: bool,
) -> PesHeaderParseStatus {
    if bytes.len() < 6 {
        return PesHeaderParseStatus::Incomplete;
    }
    if bytes[..3] != PES_START_CODE_PREFIX {
        return PesHeaderParseStatus::Malformed(PesHeaderError::StartCodePrefix);
    }
    let stream_id = bytes[3];
    if !is_pes_stream_id(stream_id) {
        return PesHeaderParseStatus::Malformed(PesHeaderError::InvalidStreamId);
    }
    let packet_length = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    if packet_length == 0 && !(0xe0..=0xef).contains(&stream_id) {
        return PesHeaderParseStatus::Malformed(PesHeaderError::ZeroLengthNonVideo);
    }
    let expected_len = (packet_length != 0).then_some(6 + packet_length);
    if !pes_stream_has_optional_header(stream_id) {
        return PesHeaderParseStatus::Complete(PesHeaderSummary {
            stream_id,
            payload_offset: 6,
            pts_90khz: None,
            dts_90khz: None,
            is_pes_private_data: false,
            data_alignment_indicator: false,
            expected_len,
        });
    }
    if bytes.len() < 9 {
        // 次PUSIで宣言長全体が到着済みと確定した場合だけ、短い固定欄を棄却する。
        return if end_of_packet && reached_short_pes_length(bytes) {
            PesHeaderParseStatus::Malformed(PesHeaderError::PacketLength)
        } else {
            PesHeaderParseStatus::Incomplete
        };
    }
    let flags1 = bytes[6];
    let flags2 = bytes[7];
    let header_data_len = bytes[8] as usize;
    let payload_offset = 9 + header_data_len;
    if (flags1 & 0xc0) != 0x80 {
        return PesHeaderParseStatus::Malformed(PesHeaderError::FixedFlags);
    }
    if packet_length != 0 && packet_length < 3 + header_data_len {
        return PesHeaderParseStatus::Malformed(PesHeaderError::PacketLength);
    }
    let pts_dts_flags = (flags2 >> 6) & 0x03;
    if pts_dts_flags == 0b01 {
        return PesHeaderParseStatus::Malformed(PesHeaderError::ForbiddenPtsDtsFlags);
    }
    match pts_dts_flags {
        0b10 if header_data_len < 5 => {
            return PesHeaderParseStatus::Malformed(PesHeaderError::ShortTimestampFields)
        }
        0b11 if header_data_len < 10 => {
            return PesHeaderParseStatus::Malformed(PesHeaderError::ShortTimestampFields)
        }
        _ => {}
    }
    if bytes.len() < payload_offset {
        return PesHeaderParseStatus::Incomplete;
    }
    let data_alignment_indicator = (flags1 & 0x04) != 0;
    let pts_90khz = match pts_dts_flags {
        0b10 => match pts_dts_field_value(&bytes[9..14], 0b0010) {
            Some(value) => Some(value),
            None => return PesHeaderParseStatus::Malformed(PesHeaderError::InvalidPts),
        },
        0b11 => match pts_dts_field_value(&bytes[9..14], 0b0011) {
            Some(value) => Some(value),
            None => return PesHeaderParseStatus::Malformed(PesHeaderError::InvalidPts),
        },
        _ => None,
    };
    let dts_90khz = match pts_dts_flags {
        0b11 => match pts_dts_field_value(&bytes[14..19], 0b0001) {
            Some(value) => Some(value),
            None => return PesHeaderParseStatus::Malformed(PesHeaderError::InvalidDts),
        },
        _ => None,
    };
    let Some(optional_fields) =
        parse_pes_optional_fields(stream_id, flags2, &bytes[9..payload_offset])
    else {
        return PesHeaderParseStatus::Malformed(PesHeaderError::OptionalFields);
    };
    if optional_fields.requires_empty_payload {
        match expected_len {
            Some(end) if end > payload_offset => {
                return PesHeaderParseStatus::Malformed(PesHeaderError::OptionalFields);
            }
            None if bytes.len() > payload_offset => {
                return PesHeaderParseStatus::Malformed(PesHeaderError::OptionalFields);
            }
            // 無界PESは先頭本文byteまたはPUSI終端で空かを確認する。別状態は保持しない。
            None if !end_of_packet => return PesHeaderParseStatus::Incomplete,
            _ => {}
        }
    }
    if let Some(range) = &optional_fields.private_data {
        // §2.4.3.7: private dataに重なる開始符号のみ、同一PES本文の先頭まで調べる。
        // 途中の候補は3byte揃うまで確定しない。宣言終端・次PUSIの外側は参照しない。
        let limit = expected_len.unwrap_or(usize::MAX);
        let available = bytes.len().min(limit);
        for start in (9 + range.start).saturating_sub(2)..9 + range.end {
            if start + 3 > limit {
                continue;
            }
            let candidate = &bytes[start..(start + 3).min(available)];
            if PES_START_CODE_PREFIX.starts_with(candidate) {
                if candidate.len() == 3 {
                    return PesHeaderParseStatus::Malformed(PesHeaderError::OptionalFields);
                }
                if !end_of_packet {
                    return PesHeaderParseStatus::Incomplete;
                }
            }
        }
    }
    let is_pes_private_data = optional_fields.private_data.is_some();
    PesHeaderParseStatus::Complete(PesHeaderSummary {
        stream_id,
        payload_offset,
        pts_90khz,
        dts_90khz,
        is_pes_private_data,
        data_alignment_indicator,
        expected_len,
    })
}

#[cfg(test)]
fn parse_pes_header(bytes: &[u8]) -> Option<PesHeaderSummary> {
    match parse_pes_header_at_boundary(bytes, false) {
        PesHeaderParseStatus::Complete(summary) => Some(summary),
        PesHeaderParseStatus::Incomplete | PesHeaderParseStatus::Malformed(_) => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PesDropReason {
    ContinuationWithoutStart,
    MalformedPes(PesHeaderError),
    // 次の開始で破棄する旧バッファの診断。新しいPESの配送は継続する。
    MalformedBufferedPes(PesHeaderError),
    // 長さ未指定の直前PESも次の開始位置を検証できなければ破棄する。
    MalformedNextPes {
        cause: PesHeaderError,
        discarded_pts_90khz: Option<u64>,
    },
    InterruptedPes {
        discarded_pts_90khz: Option<u64>,
        discarded_payload: bool,
    },
    OversizedPes,
    AllocationFailed,
    FlushDiscard,
}

impl PesDropReason {
    pub(crate) fn invalidates_timestamp(self) -> bool {
        self.counts_against_delivery()
            // 宣言長だけが短く本文を持たない旧PESでは、従来の時刻対応を保持する。
            // 終端で確定した他の構文異常は旧AUとの連結を許さない。
            || matches!(self, Self::MalformedBufferedPes(cause) if cause != PesHeaderError::PacketLength)
            || matches!(
                self,
                Self::InterruptedPes {
                    discarded_payload: true,
                    ..
                }
            )
    }

    pub(crate) fn counts_against_delivery(self) -> bool {
        !matches!(
            self,
            Self::InterruptedPes { .. } | Self::MalformedBufferedPes(_)
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PesAssemblyDrop {
    pub(crate) reason: PesDropReason,
    pub(crate) generation: u64,
    pub(crate) boundary: Option<PesDropBoundary>,
    pub(crate) completed_before: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PesAssembler {
    pid: Option<PacketPid>,
    buf: Vec<u8>,
    header_summary: Option<PesHeaderSummary>,
    next_header: Option<Vec<u8>>,
    drop_generation: u64,
    drop_generation_saturation_reported: bool,
    drop_diagnostics: [Option<PesAssemblyDrop>; 3],
    start_observation: Option<PesPacketObservation>,
    next_start_observation: Option<PesPacketObservation>,
    detected_observation: Option<PesPacketObservation>,
}

// 固定欄3バイト未満の宣言でも、次のPUSIまでに宣言分が届けば長さ矛盾と分かる。
fn reached_short_pes_length(bytes: &[u8]) -> bool {
    bytes.get(3..6).is_some_and(|header| {
        let declared = u16::from_be_bytes([header[1], header[2]]) as usize;
        pes_stream_has_optional_header(header[0])
            && (1..3).contains(&declared)
            && bytes.len() >= 6 + declared
    })
}

#[cfg(test)]
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum PesReservationForTest {
    Payload,
    NextHeader,
}

#[cfg(test)]
std::thread_local! {
    static FAIL_NEXT_PES_RESERVATION: std::cell::Cell<Option<PesReservationForTest>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(super) fn with_failed_next_pes_reservation_for_test<T>(
    reservation: PesReservationForTest,
    run: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<PesReservationForTest>);
    impl Drop for Restore {
        fn drop(&mut self) {
            FAIL_NEXT_PES_RESERVATION.set(self.0);
        }
    }
    let _restore = Restore(FAIL_NEXT_PES_RESERVATION.replace(Some(reservation)));
    run()
}

#[cfg(test)]
fn fail_pes_reservation_for_test(reservation: PesReservationForTest) -> bool {
    if FAIL_NEXT_PES_RESERVATION.get() == Some(reservation) {
        FAIL_NEXT_PES_RESERVATION.set(None);
        true
    } else {
        false
    }
}

impl PesAssembler {
    #[cfg(test)]
    pub fn push(
        &mut self,
        pid: PacketPid,
        payload_unit_start: bool,
        payload: &[u8],
    ) -> Vec<PesPacket> {
        self.push_observed(pid, payload_unit_start, payload, false, None)
    }

    #[cfg(test)]
    pub(crate) fn push_av(
        &mut self,
        pid: PacketPid,
        payload_unit_start: bool,
        payload: &[u8],
    ) -> Vec<PesPacket> {
        self.push_observed(pid, payload_unit_start, payload, true, None)
    }

    pub(crate) fn push_observed(
        &mut self,
        pid: PacketPid,
        payload_unit_start: bool,
        payload: &[u8],
        av: bool,
        observation: Option<PesPacketObservation>,
    ) -> Vec<PesPacket> {
        let max_bytes = (!av).then_some(MAX_PES_BUFFER_BYTES);
        self.detected_observation = observation;
        let mut out = Vec::new();
        if payload_unit_start {
            // private data直後の短い本文では、次PUSIでヘッダー確認範囲が確定する。
            if self.pid == Some(pid) {
                if let Some(header) = self.next_header.as_ref() {
                    match parse_pes_header_at_boundary(header, true) {
                        PesHeaderParseStatus::Complete(summary) => {
                            if let Some(header) = self.next_header.take() {
                                out.extend(self.promote_next_header(
                                    pid,
                                    header,
                                    summary,
                                    out.len(),
                                ));
                            }
                        }
                        PesHeaderParseStatus::Malformed(cause) => {
                            self.reset_with_drop(
                                PesDropReason::MalformedNextPes {
                                    cause,
                                    discarded_pts_90khz: self
                                        .header_summary
                                        .and_then(|pes| pes.pts_90khz),
                                },
                                out.len(),
                            );
                        }
                        PesHeaderParseStatus::Incomplete => {}
                    }
                } else if self.header_summary.is_none() {
                    match parse_pes_header_at_boundary(&self.buf, true) {
                        PesHeaderParseStatus::Complete(summary) => {
                            self.header_summary = Some(summary)
                        }
                        PesHeaderParseStatus::Malformed(cause) => {
                            self.reset_with_drop(
                                PesDropReason::MalformedBufferedPes(cause),
                                out.len(),
                            );
                        }
                        PesHeaderParseStatus::Incomplete => {}
                    }
                }
            }
            if self
                .header_summary
                .is_some_and(|summary| summary.expected_len.is_none())
                && self.pid == Some(pid)
                && self.next_header.is_none()
            {
                self.next_header = Some(Vec::new());
                self.next_start_observation = observation;
            } else {
                if let Some(previous) = self
                    .header_summary
                    .filter(|summary| summary.expected_len.is_none())
                {
                    self.reset_with_drop(
                        PesDropReason::MalformedNextPes {
                            cause: if self.pid != Some(pid) {
                                PesHeaderError::PidChanged
                            } else if self
                                .next_header
                                .as_deref()
                                .is_some_and(reached_short_pes_length)
                            {
                                PesHeaderError::PacketLength
                            } else {
                                PesHeaderError::InterruptedByStart
                            },
                            discarded_pts_90khz: previous.pts_90khz,
                        },
                        out.len(),
                    );
                } else if !self.buf.is_empty() {
                    let reason = if reached_short_pes_length(&self.buf) {
                        PesDropReason::MalformedBufferedPes(PesHeaderError::PacketLength)
                    } else {
                        let summary = self.header_summary.or_else(|| {
                            if self.pid == Some(pid) {
                                return None;
                            }
                            match parse_pes_header_at_boundary(&self.buf, true) {
                                PesHeaderParseStatus::Complete(summary) => Some(summary),
                                _ => None,
                            }
                        });
                        PesDropReason::InterruptedPes {
                            discarded_pts_90khz: summary.and_then(|pes| pes.pts_90khz),
                            discarded_payload: summary
                                .is_some_and(|pes| self.buf.len() > pes.payload_offset),
                        }
                    };
                    self.reset_with_drop(reason, out.len());
                } else {
                    self.reset_state_only();
                }
                self.pid = Some(pid);
                self.start_observation = observation;
            }
        } else if self.pid != Some(pid) {
            self.reset_with_drop(PesDropReason::ContinuationWithoutStart, out.len());
            return out;
        }

        if let Some(mut header) = self.next_header.take() {
            // 次のPESヘッダーが分割されても、検証前に旧PESを完成へ昇格しない。
            // 固定9バイト、最大255バイトの追加ヘッダーと境界検査用最大2byteを保持する。
            let copied = (266 - header.len()).min(payload.len());
            #[cfg(test)]
            let force_failure = fail_pes_reservation_for_test(PesReservationForTest::NextHeader);
            #[cfg(not(test))]
            let force_failure = false;
            if force_failure || header.try_reserve(copied).is_err() {
                self.reset_with_drop(PesDropReason::AllocationFailed, out.len());
                return out;
            }
            header.extend_from_slice(&payload[..copied]);
            match parse_pes_header_at_boundary(&header, false) {
                PesHeaderParseStatus::Incomplete => {
                    self.next_header = Some(header);
                    return out;
                }
                PesHeaderParseStatus::Malformed(cause) => {
                    self.reset_with_drop(
                        PesDropReason::MalformedNextPes {
                            cause,
                            discarded_pts_90khz: self.header_summary.and_then(|pes| pes.pts_90khz),
                        },
                        out.len(),
                    );
                    return out;
                }
                PesHeaderParseStatus::Complete(summary) => {
                    out.extend(self.promote_next_header(pid, header, summary, out.len()));
                    if self.buf.try_reserve(payload.len() - copied).is_err() {
                        self.reset_with_drop(PesDropReason::AllocationFailed, out.len());
                        return out;
                    }
                    self.buf.extend_from_slice(&payload[copied..]);
                }
            }
        } else {
            if self.buf.try_reserve(payload.len()).is_err() {
                self.reset_with_drop(PesDropReason::AllocationFailed, out.len());
                return out;
            }
            self.buf.extend_from_slice(payload);
        }
        if self.header_summary.is_none() {
            match parse_pes_header_at_boundary(&self.buf, false) {
                PesHeaderParseStatus::Complete(summary) => {
                    self.header_summary = Some(summary);
                }
                PesHeaderParseStatus::Incomplete => {}
                PesHeaderParseStatus::Malformed(cause) => {
                    self.reset_with_drop(PesDropReason::MalformedPes(cause), out.len());
                    return out;
                }
            }
        }
        if max_bytes.is_some_and(|limit| self.buf.len() > limit) {
            self.reset_with_drop(PesDropReason::OversizedPes, out.len());
            return out;
        }
        if let Some(expected_len) = self.header_summary.and_then(|summary| summary.expected_len) {
            if self.buf.len() >= expected_len {
                if let Some(packet) = self.take_completed(out.len()) {
                    out.push(packet);
                }
            }
        }
        out
    }

    fn promote_next_header(
        &mut self,
        pid: PacketPid,
        header: Vec<u8>,
        summary: PesHeaderSummary,
        completed_before: usize,
    ) -> Option<PesPacket> {
        // 旧PESの完了割当が失敗しても、次の開始情報を破棄診断まで残す。
        let next_start = self.next_start_observation;
        let completed = self.take_completed(completed_before);
        self.next_start_observation = None;
        self.pid = Some(pid);
        self.start_observation = next_start;
        self.buf = header;
        self.header_summary = Some(summary);
        completed
    }

    #[cfg(test)]
    fn flush(&mut self) -> Option<PesPacket> {
        self.reset_with_drop(PesDropReason::FlushDiscard, 0);
        None
    }

    fn reset_state_only(&mut self) {
        self.pid = None;
        self.buf.clear();
        self.header_summary = None;
        self.next_header = None;
        self.start_observation = None;
        self.next_start_observation = None;
    }

    fn reset_with_drop(&mut self, reason: PesDropReason, completed_before: usize) {
        if self.pid.is_some() || !self.buf.is_empty() || self.header_summary.is_some() {
            self.drop_generation = self.drop_generation.saturating_add(1);
            // 1入力で旧PESの取り出し失敗・中間PESの中断・新規PESの異常が最大各1件。各push後に取り出す。
            let boundary = self.detected_observation.map(|detected| PesDropBoundary {
                start: self.start_observation,
                next_start: self.next_start_observation,
                detected,
            });
            if let Some(slot) = self.drop_diagnostics.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some(PesAssemblyDrop {
                    reason,
                    generation: self.drop_generation,
                    boundary,
                    completed_before,
                });
            }
        }
        self.reset_state_only();
        if reason == PesDropReason::AllocationFailed {
            self.buf = Vec::new();
        }
    }

    #[cfg(test)]
    pub fn take_drop_diagnostic(&mut self) -> Option<(PesDropReason, u64)> {
        self.take_drop_diagnostic_with_boundary()
            .map(|drop| (drop.reason, drop.generation))
    }

    pub(crate) fn take_drop_diagnostic_with_boundary(&mut self) -> Option<PesAssemblyDrop> {
        let diagnostic = self.drop_diagnostics[0].take()?;
        self.drop_diagnostics.rotate_left(1);
        Some(diagnostic)
    }

    pub fn take_drop_generation_saturation(&mut self) -> bool {
        let reached_limit =
            self.drop_generation == u64::MAX && !self.drop_generation_saturation_reported;
        self.drop_generation_saturation_reported |= reached_limit;
        reached_limit
    }

    fn take_completed(&mut self, completed_before: usize) -> Option<PesPacket> {
        let pid = self.pid?;
        let summary = self.header_summary?;
        if let Some(expected_len) = summary.expected_len {
            if self.buf.len() < expected_len {
                return None;
            }
        }
        let mut raw_bytes = std::mem::take(&mut self.buf);
        if let Some(expected_len) = summary.expected_len {
            raw_bytes.truncate(expected_len);
        }
        let payload_bytes = &raw_bytes[summary.payload_offset.min(raw_bytes.len())..];
        let mut payload = Vec::new();
        #[cfg(test)]
        let force_failure = fail_pes_reservation_for_test(PesReservationForTest::Payload);
        #[cfg(not(test))]
        let force_failure = false;
        if force_failure || payload.try_reserve_exact(payload_bytes.len()).is_err() {
            self.reset_with_drop(PesDropReason::AllocationFailed, completed_before);
            return None;
        }
        payload.extend_from_slice(payload_bytes);
        self.header_summary = None;
        self.pid = None;
        self.start_observation = None;
        Some(PesPacket {
            pid,
            stream_id: summary.stream_id,
            pts_90khz: summary.pts_90khz,
            dts_90khz: summary.dts_90khz,
            is_pes_private_data: summary.is_pes_private_data,
            data_alignment_indicator: summary.data_alignment_indicator,
            raw_bytes,
            payload,
        })
    }
}

#[cfg(test)]
fn packet_pid_for_test(pid: i32) -> PacketPid {
    PacketPid::from_config_pid(
        crate::config::ConfigInputPid::validate_tpid(pid).expect("valid test pid"),
    )
}

#[cfg(test)]
mod tests {

    use super::super::packet_pipeline::PacketPid;
    use super::{ContinuityOutcome, ContinuityTracker, PesAssembler};
    use crate::config::ConfigInputPid;
    use maleicacid_tuner_hal2_common::TsPacketCompletionBuffer;
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    fn packet_pid(pid: i32) -> PacketPid {
        PacketPid::from_config_pid(ConfigInputPid::validate_tpid(pid).expect("valid test pid"))
    }

    fn make_packet(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xff; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        packet[2] = pid as u8;
        packet[3] = 0x10 | (cc & 0x0f);
        packet
    }

    #[test]
    fn completion_buffer_requires_three_syncs_after_garbage_prefix() {
        let mut resync = TsPacketCompletionBuffer::default();
        let mut input = vec![0x00, 0x11, 0x22];
        input.extend_from_slice(&make_packet(0x30, 0));
        input.extend_from_slice(&make_packet(0x30, 1));
        let first = resync.push(&input);
        assert!(first.packets.is_empty());
        assert_eq!(first.malformed_bytes, 3);
        let tail = resync.push(&make_packet(0x30, 2));
        assert_eq!(tail.packets.len(), 3);
        assert_eq!(tail.malformed_bytes, 0);
    }

    #[test]
    fn completion_buffer_returns_complete_aligned_tail_without_next_sync() {
        let mut buffer = TsPacketCompletionBuffer::default();
        let packet = make_packet(0x0123, 7);
        let out = buffer.push(&packet);
        assert_eq!(out.packets, vec![packet]);
    }

    #[test]
    fn completion_buffer_does_not_sync_on_single_stray_sync_byte() {
        let mut resync = TsPacketCompletionBuffer::default();
        let mut input = vec![0x00, 0x47, 0x22];
        input.extend_from_slice(&make_packet(0x31, 0));
        input.extend_from_slice(&make_packet(0x31, 1));
        assert!(resync.push(&input).packets.is_empty());
    }

    #[test]
    fn continuity_tracker_flags_duplicate_and_gap() {
        let mut tracker = ContinuityTracker::default();
        let packet_0 = make_packet(256, 0);
        let packet_1 = make_packet(256, 1);
        let packet_3 = make_packet(256, 3);
        assert_eq!(
            tracker.observe(packet_pid(256), 0, true, &packet_0),
            ContinuityOutcome::FirstPacket
        );
        assert_eq!(
            tracker.observe(packet_pid(256), 1, true, &packet_1),
            ContinuityOutcome::InOrder
        );
        assert_eq!(
            tracker.observe(packet_pid(256), 1, true, &packet_1),
            ContinuityOutcome::Duplicate {
                original_counter_gap: false,
            }
        );
        assert_eq!(
            tracker.observe(packet_pid(256), 3, true, &packet_3),
            ContinuityOutcome::Discontinuity
        );
    }

    #[test]
    fn continuity_tracker_retains_counter_gap_only_with_original_candidate() {
        let pid = packet_pid(256);
        for (intervening, expected) in [
            (
                None,
                ContinuityOutcome::Duplicate {
                    original_counter_gap: true,
                },
            ),
            (
                Some(0),
                ContinuityOutcome::Duplicate {
                    original_counter_gap: true,
                },
            ),
            (Some(1), ContinuityOutcome::CounterCollision),
            (Some(2), ContinuityOutcome::CounterCollision),
            (Some(3), ContinuityOutcome::FirstPacket),
        ] {
            let mut tracker = ContinuityTracker::default();
            let first = make_packet(256, 3);
            let gap = make_packet(256, 8);
            assert_eq!(
                tracker.observe(pid, 3, true, &first),
                ContinuityOutcome::FirstPacket
            );
            assert_eq!(
                tracker.observe(pid, 8, true, &gap),
                ContinuityOutcome::Discontinuity
            );
            match intervening {
                Some(0) => {
                    let other = make_packet(257, 1);
                    tracker.observe(packet_pid(257), 1, true, &other);
                }
                Some(1) => {
                    tracker.observe(pid, 8, false, &gap);
                }
                Some(2) => {
                    let mut collision = gap;
                    collision[20] ^= 0x01;
                    assert_eq!(
                        tracker.observe(pid, 8, true, &collision),
                        ContinuityOutcome::CounterCollision
                    );
                }
                Some(3) => tracker.reset_pid(pid),
                _ => {}
            }
            assert_eq!(
                tracker.observe(pid, 8, true, &gap),
                expected,
                "intervening={intervening:?}"
            );
            let next = make_packet(256, 9);
            assert_eq!(
                tracker.observe(pid, 9, true, &next),
                ContinuityOutcome::InOrder
            );
            assert_eq!(
                tracker.observe(pid, 9, true, &next),
                ContinuityOutcome::Duplicate {
                    original_counter_gap: false
                }
            );
            assert_eq!(
                tracker.observe(pid, 9, true, &next),
                ContinuityOutcome::CounterCollision
            );
        }
    }

    #[test]
    fn continuity_tracker_rejects_payload_change_without_pcr() {
        let mut tracker = ContinuityTracker::default();
        let first = make_packet(256, 5);
        let mut changed = first;
        changed[20] ^= 0x01;

        assert_eq!(
            tracker.observe(packet_pid(256), 5, true, &first),
            ContinuityOutcome::FirstPacket
        );
        assert_eq!(
            tracker.observe(packet_pid(256), 5, true, &changed),
            ContinuityOutcome::CounterCollision
        );
    }

    #[test]
    fn continuity_tracker_does_not_exempt_opcr_from_duplicate_comparison() {
        let pid = packet_pid(256);
        let mut original = make_packet(256, 5);
        original[3] = 0x35;
        original[4] = 13;
        original[5] = 0x18; // PCRとOPCRを両方含む。
        original[6..18].copy_from_slice(&[0, 0, 0, 1, 0x7e, 0, 0, 0, 0, 2, 0x7e, 0]);
        let mut pcr_updated = original;
        pcr_updated[11] = 150;
        let mut opcr_updated = pcr_updated;
        opcr_updated[17] = 150;
        for (candidate, expected) in [
            (
                pcr_updated,
                ContinuityOutcome::DuplicatePcrUpdated {
                    original_counter_gap: false,
                },
            ),
            (opcr_updated, ContinuityOutcome::CounterCollision),
        ] {
            let mut tracker = ContinuityTracker::default();
            assert_eq!(
                tracker.observe(pid, 5, true, &original),
                ContinuityOutcome::FirstPacket
            );
            assert_eq!(
                tracker.is_duplicate(pid, &candidate),
                matches!(expected, ContinuityOutcome::DuplicatePcrUpdated { .. })
            );
            assert_eq!(tracker.observe(pid, 5, true, &candidate), expected);
        }
    }

    #[test]
    fn continuity_tracker_ignores_adaptation_only_packets() {
        let mut tracker = ContinuityTracker::default();
        let packet_256_0 = make_packet(256, 0);
        let packet_256_1 = make_packet(256, 1);
        assert_eq!(
            tracker.observe(packet_pid(256), 0, true, &packet_256_0),
            ContinuityOutcome::FirstPacket
        );
        assert_eq!(
            tracker.observe(packet_pid(256), 1, false, &packet_256_1),
            ContinuityOutcome::InOrder
        );
        assert_eq!(
            tracker.observe(packet_pid(256), 1, true, &packet_256_1),
            ContinuityOutcome::InOrder
        );

        let mut tracker = ContinuityTracker::default();
        let packet_300_7 = make_packet(300, 7);
        let packet_300_0 = make_packet(300, 0);
        assert_eq!(
            tracker.observe(packet_pid(300), 7, false, &packet_300_7),
            ContinuityOutcome::InOrder
        );
        assert_eq!(
            tracker.observe(packet_pid(300), 0, true, &packet_300_0),
            ContinuityOutcome::FirstPacket
        );

        let mut tracker = ContinuityTracker::default();
        let packet_301_0 = make_packet(301, 0);
        let packet_301_1 = make_packet(301, 1);
        assert_eq!(
            tracker.observe(packet_pid(301), 0, true, &packet_301_0),
            ContinuityOutcome::FirstPacket
        );
        assert_eq!(
            tracker.observe(packet_pid(301), 0, false, &packet_301_0),
            ContinuityOutcome::InOrder
        );
        assert_eq!(
            tracker.observe(packet_pid(301), 1, true, &packet_301_1),
            ContinuityOutcome::InOrder
        );
    }

    #[test]
    fn pes_assembler_collects_complete_packet() {
        let mut assembler = PesAssembler::default();
        let pes = [
            0x00, 0x00, 0x01, 0xbd, 0x00, 0x08, 0x84, 0x00, 0x00, b'A', b'R', b'I', b'B', 0x24,
            0x01, 0x02,
        ];
        let packets = assembler.push(packet_pid(0x0123), true, &pes);
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].stream_id, 0xbd);
        assert_eq!(packets[0].payload, b"ARIB$".to_vec());
    }
}

#[cfg(test)]
mod pes_flush_tests {
    use super::{packet_pid_for_test, PesAssembler, PesDropReason};

    #[test]
    fn length_zero_video_pes_completes_at_the_next_start_boundary() {
        let mut assembler = PesAssembler::default();
        let first = [
            0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x00, 0x00, 0xaa, 0xbb,
        ];
        assert!(assembler
            .push(packet_pid_for_test(0x0100), true, &first)
            .is_empty());

        assert!(assembler
            .push(packet_pid_for_test(0x0100), true, &[0x00, 0x00, 0x01, 0xe1])
            .is_empty());
        let packets = assembler.push(
            packet_pid_for_test(0x0100),
            false,
            &[0x00, 0x00, 0x80, 0x00, 0x00],
        );
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].stream_id, 0xe0);
        assert_eq!(packets[0].payload, vec![0xaa, 0xbb]);
    }

    #[test]
    fn length_zero_non_video_pes_is_malformed() {
        let mut assembler = PesAssembler::default();
        let private_stream = [0x00, 0x00, 0x01, 0xbd, 0x00, 0x00, 0x80, 0x00, 0x00, 0xaa];

        assert!(assembler
            .push(packet_pid_for_test(0x0100), true, &private_stream)
            .is_empty());
        assert_eq!(
            assembler.take_drop_diagnostic(),
            Some((
                PesDropReason::MalformedPes(super::PesHeaderError::ZeroLengthNonVideo),
                1
            ))
        );
    }

    #[test]
    fn length_zero_pes_is_discarded_on_lifecycle_boundary() {
        let mut assembler = PesAssembler::default();
        let mut payload = vec![0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x00, 0x00];
        payload.extend_from_slice(&[0xaa, 0xbb, 0xcc]);
        let out = assembler.push(packet_pid_for_test(0x0100), true, &payload);
        assert!(out.is_empty());
        assert!(assembler.flush().is_none());
        assert_eq!(
            assembler.take_drop_diagnostic(),
            Some((PesDropReason::FlushDiscard, 1))
        );
    }
}

#[cfg(test)]
mod pes_optional_header_contract_tests {
    use super::{
        packet_pid_for_test, parse_pes_header, parse_pes_header_at_boundary, PesAssembler,
        PesDropReason, PesHeaderError, PesHeaderParseStatus,
    };

    fn pes_with_optional(
        stream_id: u8,
        flags1: u8,
        flags2: u8,
        header: &[u8],
        payload: &[u8],
    ) -> Vec<u8> {
        let packet_length = (3 + header.len() + payload.len()) as u16;
        let mut bytes = vec![
            0x00,
            0x00,
            0x01,
            stream_id,
            (packet_length >> 8) as u8,
            packet_length as u8,
            flags1,
            flags2,
            header.len() as u8,
        ];
        bytes.extend_from_slice(header);
        bytes.extend_from_slice(payload);
        bytes
    }

    fn pes_without_optional(stream_id: u8, payload: &[u8]) -> Vec<u8> {
        let packet_length = payload.len() as u16;
        let mut bytes = vec![
            0x00,
            0x00,
            0x01,
            stream_id,
            (packet_length >> 8) as u8,
            packet_length as u8,
        ];
        bytes.extend_from_slice(payload);
        bytes
    }

    fn pts_only_field() -> [u8; 5] {
        [0x21, 0x00, 0x01, 0x00, 0x01]
    }
    fn pts_dts_pts_field() -> [u8; 5] {
        [0x31, 0x00, 0x01, 0x00, 0x01]
    }
    fn dts_field() -> [u8; 5] {
        [0x11, 0x00, 0x01, 0x00, 0x01]
    }

    fn assert_header_error(bytes: &[u8], expected: PesHeaderError) {
        match parse_pes_header_at_boundary(bytes, false) {
            PesHeaderParseStatus::Malformed(actual) => assert_eq!(actual, expected),
            _ => panic!("ヘッダー異常が必要です: {expected:?}"),
        }
    }

    #[test]
    fn declared_length_and_timestamp_shortage_have_distinct_errors() {
        let mut short_packet_length =
            pes_with_optional(0xe0, 0x80, 0x80, &pts_only_field(), &[0xaa]);
        short_packet_length[5] = 7;
        assert_header_error(&short_packet_length, PesHeaderError::PacketLength);

        let short_timestamp = pes_with_optional(0xe0, 0x80, 0x80, &pts_only_field()[..4], &[0xaa]);
        assert_header_error(&short_timestamp, PesHeaderError::ShortTimestampFields);
    }

    #[test]
    fn c06_accepts_optional_header_marker_pattern_for_video_stream() {
        let bytes = pes_with_optional(0xe0, 0x80, 0x80, &pts_only_field(), &[0xaa]);
        assert!(parse_pes_header(&bytes).is_some());
    }

    #[test]
    fn c06_rejects_invalid_optional_header_marker_pattern() {
        let bytes = pes_with_optional(0xe0, 0x40, 0x80, &pts_only_field(), &[0xaa]);
        assert_header_error(&bytes, PesHeaderError::FixedFlags);
    }

    #[test]
    fn c06_rejects_forbidden_pts_dts_flags() {
        let bytes = pes_with_optional(0xe0, 0x80, 0x40, &[], &[0xaa]);
        assert_header_error(&bytes, PesHeaderError::ForbiddenPtsDtsFlags);
    }

    #[test]
    fn c09_optional_header_absent_stream_does_not_require_marker_bytes() {
        for stream_id in [0xbe, 0xbf, 0xf0, 0xf1, 0xf2, 0xf8, 0xff] {
            let bytes = pes_without_optional(stream_id, &[0x00, 0x11, 0x22]);
            let summary = parse_pes_header(&bytes)
                .expect("optional-header-absent stream must parse without marker bytes");
            assert_eq!(summary.stream_id, stream_id);
            assert_eq!(summary.payload_offset, 6);
        }
    }

    #[test]
    fn c09_optional_header_present_stream_rejects_missing_optional_header() {
        let bytes = pes_without_optional(0xe0, &[0x00, 0x11, 0x22]);
        assert!(parse_pes_header(&bytes).is_none());
    }

    #[test]
    fn c07_accepts_pts_only_prefix_and_marker_bits() {
        let bytes = pes_with_optional(0xe0, 0x80, 0x80, &pts_only_field(), &[0xaa]);
        assert!(parse_pes_header(&bytes).unwrap().pts_90khz.is_some());
    }

    #[test]
    fn c07_rejects_wrong_pts_only_prefix() {
        let bytes = pes_with_optional(0xe0, 0x80, 0x80, &[0x31, 0x00, 0x01, 0x00, 0x01], &[0xaa]);
        assert!(parse_pes_header(&bytes).is_none());
    }

    #[test]
    fn c07_accepts_pts_dts_prefixes() {
        let mut header = Vec::new();
        header.extend_from_slice(&pts_dts_pts_field());
        header.extend_from_slice(&dts_field());
        let bytes = pes_with_optional(0xe0, 0x80, 0xc0, &header, &[0xaa]);
        let summary = parse_pes_header(&bytes).unwrap();
        assert!(summary.pts_90khz.is_some());
        assert!(summary.dts_90khz.is_some());
    }

    #[test]
    fn c07_rejects_wrong_dts_prefix() {
        let mut header = Vec::new();
        header.extend_from_slice(&pts_dts_pts_field());
        header.extend_from_slice(&[0x21, 0x00, 0x01, 0x00, 0x01]);
        let bytes = pes_with_optional(0xe0, 0x80, 0xc0, &header, &[0xaa]);
        assert_header_error(&bytes, PesHeaderError::InvalidDts);
    }

    #[test]
    fn c07_rejects_marker_bit_failures() {
        for bad in [
            [0x20, 0x00, 0x01, 0x00, 0x01],
            [0x21, 0x00, 0x00, 0x00, 0x01],
            [0x21, 0x00, 0x01, 0x00, 0x00],
        ] {
            let bytes = pes_with_optional(0xe0, 0x80, 0x80, &bad, &[0xaa]);
            assert!(parse_pes_header(&bytes).is_none());
        }
    }

    #[test]
    fn pes_extension_private_data_presence_is_parsed_from_the_header() {
        let mut header = vec![0x8e];
        header.extend_from_slice(&[0x5a; 16]);
        let bytes = pes_with_optional(0xe0, 0x80, 0x01, &header, &[0xaa]);
        let summary = parse_pes_header(&bytes).expect("valid PES private data extension");
        assert!(summary.is_pes_private_data);

        let packets = PesAssembler::default().push(packet_pid_for_test(0x0100), true, &bytes);
        assert_eq!(packets.len(), 1);
        assert!(packets[0].is_pes_private_data);
    }

    #[test]
    fn private_stream_id_does_not_imply_pes_private_data() {
        let bytes = pes_with_optional(0xbd, 0x80, 0x00, &[], &[0xaa]);
        let summary = parse_pes_header(&bytes).expect("valid private_stream_1 PES");
        assert!(!summary.is_pes_private_data);
    }

    #[test]
    fn truncated_pes_private_data_extension_is_rejected() {
        let mut header = vec![0x8e];
        header.extend_from_slice(&[0x5a; 15]);
        let bytes = pes_with_optional(0xe0, 0x80, 0x01, &header, &[0xaa]);
        assert_header_error(&bytes, PesHeaderError::OptionalFields);

        let mut assembler = PesAssembler::default();
        assert!(assembler
            .push(packet_pid_for_test(0x0100), true, &bytes)
            .is_empty());
    }

    #[test]
    fn c09_padding_stream_is_not_rejected_by_optional_marker_in_assembler() {
        let bytes = pes_without_optional(0xbe, &[0x00, 0x11, 0x22]);
        let mut assembler = PesAssembler::default();
        let packets = assembler.push(packet_pid_for_test(0x0100), true, &bytes);
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].stream_id, 0xbe);
    }

    #[test]
    fn private_data_lookahead_preserves_interrupted_payload_diagnostic() {
        let pid = packet_pid_for_test(0x100);
        let next = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xaa];
        let mut optional = pts_only_field().to_vec();
        optional.push(0x8e);
        optional.extend_from_slice(&[0x55; 15]);
        optional.push(0);
        let full = pes_with_optional(0xe0, 0x80, 0x81, &optional, &[0, 0, 0x55]);
        let body_offset = 9 + optional.len();
        for (prefix, discarded_payload) in [
            (&full[..body_offset], false),
            (&full[..body_offset + 1], true),
        ] {
            let mut assembler = PesAssembler::default();
            assert!(assembler.push(pid, true, prefix).is_empty());
            assert_eq!(assembler.push(pid, true, &next).len(), 1);
            assert_eq!(
                assembler.take_drop_diagnostic(),
                Some((
                    PesDropReason::InterruptedPes {
                        discarded_pts_90khz: Some(0),
                        discarded_payload,
                    },
                    1
                ))
            );
        }
    }
}

#[cfg(test)]
mod pes_boundary_tests {
    use super::{packet_pid_for_test, PesAssembler, PesDropReason};

    #[test]
    fn unbounded_pes_with_pack_header_preserves_long_payload() {
        let pid = packet_pid_for_test(0x100);
        let mut first = vec![
            0, 0, 1, 0xe0, 0, 0, 0x80, 1, 16, 0x4e, 14, 0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0,
            7, 0xf8,
        ];
        first.resize(184, 0x55);
        let continuation = [0x55; 184];
        let previous = [0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0xff];
        let next = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xaa];
        let mut complete = first.clone();
        complete.resize(184_000, 0x55);
        for prior in [false, true] {
            super::PACK_HEADER_VALIDATIONS.set(0);
            let mut assembler = PesAssembler::default();
            if prior {
                assert!(assembler.push(pid, true, &previous).is_empty());
            }
            let packets = assembler.push(pid, true, &first);
            if prior {
                assert_eq!(packets.len(), 1);
                assert_eq!(packets[0].raw_bytes, previous);
            } else {
                assert!(packets.is_empty());
            }
            for _ in 1..1000 {
                assert!(assembler.push(pid, false, &continuation).is_empty());
            }
            let packets = assembler.push(pid, true, &next);
            assert_eq!(packets.len(), 2);
            assert_eq!(packets[0].raw_bytes, complete);
            assert_eq!(packets[1].raw_bytes, next);
            assert_eq!(super::PACK_HEADER_VALIDATIONS.get(), 1, "prior={prior}");
        }
    }

    #[test]
    fn bounded_pes_with_pack_header_reuses_confirmed_header() {
        let pid = packet_pid_for_test(0x100);
        // pack headerと本文1byteを持つ完結PES。分割に依らず確定済みヘッダーを再利用する。
        let pes = [
            0, 0, 1, 0xe0, 0, 20, 0x80, 1, 16, 0x4e, 14, 0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0,
            7, 0xf8, 0x55,
        ];
        let previous = [0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0xff];
        for prior in [false, true] {
            for split in [None, Some(14), Some(25)] {
                super::PACK_HEADER_VALIDATIONS.set(0);
                let mut assembler = PesAssembler::default();
                if prior {
                    assert!(assembler.push(pid, true, &previous).is_empty());
                }
                let mut packets = if let Some(split) = split {
                    let mut packets = assembler.push(pid, true, &pes[..split]);
                    packets.extend(assembler.push(pid, false, &pes[split..]));
                    packets
                } else {
                    assembler.push(pid, true, &pes)
                };
                if prior {
                    assert_eq!(packets.remove(0).raw_bytes, previous);
                }
                assert_eq!(packets.len(), 1);
                assert_eq!(packets[0].raw_bytes, pes);
                assert_eq!(
                    super::PACK_HEADER_VALIDATIONS.get(),
                    1,
                    "prior={prior}, split={split:?}"
                );
            }
        }
    }

    #[test]
    fn invalid_or_other_pid_start_does_not_complete_unbounded_pes() {
        use super::PesHeaderError;
        let first = [0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5, 0x21, 0, 1, 0, 3, 0xaa];
        for (pid, next, cause) in [
            (
                0x0100,
                vec![0, 0, 2, 0xe0, 0, 0, 0x80, 0, 0],
                PesHeaderError::StartCodePrefix,
            ),
            (0x0101, first.to_vec(), PesHeaderError::PidChanged),
        ] {
            let mut assembler = PesAssembler::default();
            assert!(assembler
                .push(packet_pid_for_test(0x0100), true, &first)
                .is_empty());
            assert!(assembler
                .push(packet_pid_for_test(pid), true, &next)
                .is_empty());
            assert_eq!(
                assembler.take_drop_diagnostic(),
                Some((
                    PesDropReason::MalformedNextPes {
                        cause,
                        discarded_pts_90khz: Some(1)
                    },
                    1
                ))
            );
        }
    }

    #[test]
    fn one_start_retains_the_previous_pes_and_new_header_failures() {
        use super::PesHeaderError;
        let pid = packet_pid_for_test(0x100);
        let first = [0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5, 0x21, 0, 1, 0, 3, 0xaa];
        let mut invalid = first;
        invalid[9] = 0x20;
        let mut assembler = PesAssembler::default();
        assert!(assembler.push(pid, true, &first).is_empty());
        assert!(assembler.push(pid, true, &first[..5]).is_empty());
        assert!(assembler.push(pid, true, &invalid).is_empty());
        assert_eq!(
            assembler.take_drop_diagnostic(),
            Some((
                PesDropReason::MalformedNextPes {
                    cause: PesHeaderError::InterruptedByStart,
                    discarded_pts_90khz: Some(1)
                },
                1,
            ))
        );
        assert_eq!(
            assembler.take_drop_diagnostic(),
            Some((PesDropReason::MalformedPes(PesHeaderError::InvalidPts), 2))
        );
        assert_eq!(assembler.take_drop_diagnostic(), None);
    }

    #[test]
    fn bounded_pes_interruption_records_available_pts_and_saturates_once() {
        let pid = packet_pid_for_test(0x100);
        let bounded = [0, 0, 1, 0xe0, 0, 9, 0x80, 0x80, 5, 0x21, 0, 1, 0, 3, 0xaa];
        for (bytes, pts) in [(&bounded[..5], None), (&bounded[..14], Some(1))] {
            let mut assembler = PesAssembler {
                drop_generation: u64::MAX - 1,
                ..Default::default()
            };
            assert!(assembler.push(pid, true, bytes).is_empty());
            assert_eq!(assembler.push(pid, true, &bounded).len(), 1);
            assert_eq!(
                assembler.take_drop_diagnostic(),
                Some((
                    PesDropReason::InterruptedPes {
                        discarded_pts_90khz: pts,
                        discarded_payload: false,
                    },
                    u64::MAX,
                ))
            );
            assert!(assembler.take_drop_generation_saturation());
            assert!(!assembler.take_drop_generation_saturation());
            assert_eq!(assembler.push(pid, true, &bounded).len(), 1);
            assert_eq!(assembler.take_drop_diagnostic(), None);
        }
    }

    #[test]
    fn short_bounded_pes_distinguishes_reached_length_from_interruption() {
        let pid = packet_pid_for_test(0x100);
        let next = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xaa];
        for length in [1u8, 2] {
            let short = [0, 0, 1, 0xe0, 0, length, 0x80, 0];
            for reached in [true, false] {
                let mut assembler = PesAssembler::default();
                let len = 6 + usize::from(length) - usize::from(!reached);
                assert!(assembler.push(pid, true, &short[..len]).is_empty());
                let packets = assembler.push(pid, true, &next);
                assert_eq!(packets.len(), 1);
                assert_eq!(packets[0].raw_bytes, next);
                let expected = if reached {
                    PesDropReason::MalformedBufferedPes(super::PesHeaderError::PacketLength)
                } else {
                    PesDropReason::InterruptedPes {
                        discarded_pts_90khz: None,
                        discarded_payload: false,
                    }
                };
                assert_eq!(assembler.take_drop_diagnostic(), Some((expected, 1)));
                assert_eq!(assembler.take_drop_diagnostic(), None);

                let unbounded = [0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5, 0x21, 0, 1, 0, 3, 0xbb];
                for next_pid in [pid, packet_pid_for_test(0x101)] {
                    let mut assembler = PesAssembler::default();
                    assert!(assembler.push(pid, true, &unbounded).is_empty());
                    assert!(assembler.push(pid, true, &short[..len]).is_empty());
                    let packets = assembler.push(next_pid, true, &next);
                    assert_eq!(packets.len(), 1);
                    assert_eq!(packets[0].raw_bytes, next);
                    let cause = if next_pid != pid {
                        super::PesHeaderError::PidChanged
                    } else if reached {
                        super::PesHeaderError::PacketLength
                    } else {
                        super::PesHeaderError::InterruptedByStart
                    };
                    assert_eq!(
                        assembler.take_drop_diagnostic(),
                        Some((
                            PesDropReason::MalformedNextPes {
                                cause,
                                discarded_pts_90khz: Some(1),
                            },
                            1,
                        ))
                    );
                    assert_eq!(assembler.take_drop_diagnostic(), None);
                }
            }
        }
    }

    #[test]
    fn every_next_header_split_preserves_order_and_exact_payloads() {
        let first = [0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0xaa];
        let next = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xbb];
        for split in 0..9 {
            let mut assembler = PesAssembler::default();
            assert!(assembler
                .push(packet_pid_for_test(0x0100), true, &first)
                .is_empty());
            assert!(assembler
                .push(packet_pid_for_test(0x0100), true, &next[..split])
                .is_empty());
            let packets = assembler.push(packet_pid_for_test(0x0100), false, &next[split..]);
            assert_eq!(packets.len(), 2, "split={split}");
            assert_eq!(packets[0].raw_bytes, first);
            assert_eq!(packets[1].raw_bytes, next);
        }
    }

    #[test]
    fn unbounded_pes_is_discarded_on_flush_boundary() {
        let mut assembler = PesAssembler::default();
        let mut pes = vec![0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x00, 0x00];
        pes.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        assert!(assembler
            .push(packet_pid_for_test(0x0100), true, &pes)
            .is_empty());
        assert!(assembler.flush().is_none());
        assert_eq!(
            assembler.take_drop_diagnostic(),
            Some((PesDropReason::FlushDiscard, 1))
        );
    }

    #[test]
    fn continuation_without_start_is_dropped_until_next_pusi() {
        let mut assembler = PesAssembler::default();
        assert!(assembler
            .push(packet_pid_for_test(0x0100), false, &[0xaa, 0xbb])
            .is_empty());
        assert_eq!(assembler.take_drop_diagnostic(), None);
        let pes = vec![0x00, 0x00, 0x01, 0xe0, 0x00, 0x04, 0x80, 0x00, 0x00, 0xde];
        let packets = assembler.push(packet_pid_for_test(0x0100), true, &pes);
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].stream_id, 0xe0);
    }
}

#[cfg(test)]
mod pes_oversized_tests {
    use super::{packet_pid_for_test, PesAssembler, PesDropReason, MAX_PES_BUFFER_BYTES};

    #[test]
    fn av_assembly_is_not_limited_by_the_ts_pes_budget() {
        let pid = packet_pid_for_test(0x0100);
        let mut assembler = PesAssembler::default();
        let mut pes = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0];
        pes.resize(MAX_PES_BUFFER_BYTES + 100, 0xaa);
        assert!(assembler.push_av(pid, true, &pes).is_empty());
        let next = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xde];
        let packets = assembler.push_av(pid, true, &next);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].raw_bytes, pes);
        assert_eq!(packets[0].payload, pes[9..]);
        assert_eq!(packets[1].payload, [0xde]);
        assert_eq!(assembler.take_drop_diagnostic(), None);
    }

    #[test]
    fn unbounded_pes_over_limit_is_dropped_and_next_pusi_recovers() {
        let mut assembler = PesAssembler::default();
        let mut oversized = vec![0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x00, 0x00];
        oversized.resize(MAX_PES_BUFFER_BYTES + 1, 0xaa);
        assert!(assembler
            .push(packet_pid_for_test(0x0100), true, &oversized)
            .is_empty());
        assert_eq!(
            assembler.take_drop_diagnostic(),
            Some((PesDropReason::OversizedPes, 1))
        );

        let pes = vec![0x00, 0x00, 0x01, 0xe0, 0x00, 0x04, 0x80, 0x00, 0x00, 0xde];
        let packets = assembler.push(packet_pid_for_test(0x0100), true, &pes);
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].stream_id, 0xe0);
    }
}

#[cfg(test)]
mod pes_split_and_recovery_tests {
    use super::{packet_pid_for_test, PesAssembler, PesDropReason};

    fn bounded_video_pes(payload: &[u8]) -> Vec<u8> {
        let packet_length = (3 + payload.len()) as u16;
        let mut bytes = vec![
            0x00,
            0x00,
            0x01,
            0xe0,
            (packet_length >> 8) as u8,
            packet_length as u8,
            0x80,
            0x00,
            0x00,
        ];
        bytes.extend_from_slice(payload);
        bytes
    }

    #[test]
    fn pes_header_split_across_ts_payloads_completes_bounded_packet() {
        let mut assembler = PesAssembler::default();
        let pes = bounded_video_pes(&[0xaa, 0xbb, 0xcc]);
        assert!(assembler
            .push(packet_pid_for_test(0x0100), true, &pes[..5])
            .is_empty());
        assert!(assembler
            .push(packet_pid_for_test(0x0100), false, &pes[5..9])
            .is_empty());
        let out = assembler.push(packet_pid_for_test(0x0100), false, &pes[9..]);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0].payload, vec![0xaa, 0xbb, 0xcc]);
    }

    #[test]
    fn bounded_pes_excludes_trailing_ts_payload_stuffing() {
        let mut assembler = PesAssembler::default();
        let mut pes = bounded_video_pes(&[0xaa]);
        pes.extend_from_slice(&[0xff; 32]);

        let out = assembler.push(packet_pid_for_test(0x0100), true, &pes);

        assert_eq!(out.len(), 1);
        assert_eq!(out[0].payload, vec![0xaa]);
        assert_eq!(out[0].raw_bytes, bounded_video_pes(&[0xaa]));
    }

    #[test]
    fn malformed_pes_resets_and_next_pusi_recovers() {
        let mut assembler = PesAssembler::default();
        let malformed = [0x00, 0x00, 0x02, 0xe0, 0x00, 0x04];
        assert!(assembler
            .push(packet_pid_for_test(0x0100), true, &malformed)
            .is_empty());
        assert_eq!(
            assembler.take_drop_diagnostic(),
            Some((
                PesDropReason::MalformedPes(super::PesHeaderError::StartCodePrefix),
                1
            ))
        );

        let out = assembler.push(
            packet_pid_for_test(0x0100),
            true,
            &bounded_video_pes(&[0x55]),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].payload, vec![0x55]);
    }
}
