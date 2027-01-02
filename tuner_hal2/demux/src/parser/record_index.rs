//! record index event生成を統一する骨格。
//!
//! scrambling change、PES timestamp、H.264/H.265/VVC start code全走査をここへ集約する。

use super::bitstream::{nal_to_rbsp, BitReader};
use crate::packet_pipeline::{PacketPid, ValidatedTsPacket};
use crate::ts_core::{
    is_pes_stream_id, parse_pes_header_at_boundary, PesHeaderError, PesHeaderParseStatus,
    PesHeaderSummary,
};
use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RecordStartCodeInfo {
    pub(crate) mask: i32,
    pub(crate) first_mb_in_slice: i32,
}

pub(crate) const INVALID_FIRST_MB_IN_SLICE: i32 = -1;
pub(crate) const RECORD_INDEX_PTS_ABSENT: i64 = -1;
pub(crate) const SC_INDEX_MASK_ABSENT: i32 = 0;
pub const AVC_SC_I_SLICE: i32 = 1 << 0;
pub const AVC_SC_P_SLICE: i32 = 1 << 1;
pub const AVC_SC_B_SLICE: i32 = 1 << 2;
pub const AVC_SC_SI_SLICE: i32 = 1 << 3;
pub const AVC_SC_SP_SLICE: i32 = 1 << 4;
pub const HEVC_SC_SPS: i32 = 1 << 0;
pub const HEVC_SC_AUD: i32 = 1 << 1;
pub const HEVC_SC_BLA_W_LP: i32 = 1 << 2;
pub const HEVC_SC_BLA_W_RADL: i32 = 1 << 3;
pub const HEVC_SC_BLA_N_LP: i32 = 1 << 4;
pub const HEVC_SC_IDR_W_RADL: i32 = 1 << 5;
pub const HEVC_SC_IDR_N_LP: i32 = 1 << 6;
pub const HEVC_SC_TRAIL_CRA: i32 = 1 << 7;
pub const VVC_SC_IDR_W_RADL: i32 = 1 << 0;
pub const VVC_SC_IDR_N_LP: i32 = 1 << 1;
pub const VVC_SC_CRA: i32 = 1 << 2;
pub const VVC_SC_GDR: i32 = 1 << 3;
pub const VVC_SC_VPS: i32 = 1 << 4;
pub const VVC_SC_SPS: i32 = 1 << 5;
pub const VVC_SC_AUD: i32 = 1 << 6;
pub const RECORD_SC_TYPE_NONE: i32 = 0;
pub const RECORD_SC_TYPE_SC: i32 = 1;
pub const RECORD_SC_TYPE_SC_HEVC: i32 = 2;
pub const RECORD_SC_TYPE_SC_AVC: i32 = 3;
pub const RECORD_SC_TYPE_SC_VVC: i32 = 4;

pub const DEMUX_TS_INDEX_FIRST_PACKET: i32 = 1 << 0;
pub const DEMUX_TS_INDEX_PAYLOAD_UNIT_START: i32 = 1 << 1;
pub const DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED: i32 = 1 << 2;
pub const DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED: i32 = 1 << 3;
pub const DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED: i32 = 1 << 4;
pub const DEMUX_TS_INDEX_DISCONTINUITY: i32 = 1 << 5;
pub const DEMUX_TS_INDEX_RANDOM_ACCESS: i32 = 1 << 6;
pub const DEMUX_TS_INDEX_PRIORITY: i32 = 1 << 7;
pub const DEMUX_TS_INDEX_PCR: i32 = 1 << 8;
pub const DEMUX_TS_INDEX_OPCR: i32 = 1 << 9;
pub const DEMUX_TS_INDEX_SPLICING_POINT: i32 = 1 << 10;
pub const DEMUX_TS_INDEX_PRIVATE_DATA: i32 = 1 << 11;
pub const DEMUX_TS_INDEX_ADAPTATION_EXTENSION: i32 = 1 << 12;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PositionedByte {
    value: u8,
    offset: u64,
}

#[derive(Clone, Copy)]
struct RecordPayload<'a> {
    bytes: &'a [u8],
    offset: u64,
    pts: Option<i64>,
    held_body: Option<PositionedByte>,
    malformed: Option<PesHeaderError>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
enum PayloadState {
    #[default]
    Raw,
    Header {
        bytes: Vec<u8>,
        // raw ESと判明するまでの最長3byteの位置だけを保持する。
        first_offsets: [u64; 3],
        // private data末尾の検査で保留し得る最後の本文1byteの元位置。
        last_offset: u64,
        previous_video_stream_id: Option<u8>,
    },
    Pes {
        stream_id: u8,
        remaining: Option<usize>,
    },
    Rejected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AccessUnitPts {
    pts: Option<i64>,
    boundary_seen: bool,
    body_offset: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct RecordEventState {
    origin: Option<crate::TsInputOrigin>,
    // 同一入力PIDの直前の再送候補をこのRecordへcommitしたか。
    last_input_committed: bool,
    last_transport_scrambling_control: Option<u8>,
    // 未判定の開始符号またはprefix末尾だけを保持する。
    sc_prefix_carry: Vec<PositionedByte>,
    payload_state: PayloadState,
    // PES先頭のTS索引はヘッダーの成否が判明するまで一件だけ確定を保留する。
    pending_start_index: Option<TsRecordEventData>,
    // 既録画の保留ヘッダーを未録画の次PUSIで確定したSC索引。
    // 次のcommitまで新たなヘッダーを解析しないため、1境界分だけ保持する。
    ready_sc_indexes: Vec<(u64, Option<i64>, RecordStartCodeInfo)>,
    // PESの明示時刻は先頭の画像にだけ対応させる。
    sc_pts_anchor: Option<AccessUnitPts>,
    // 旧AUがPESを跨ぐ間だけ、新しいPESの時刻候補を別に持つ。
    next_sc_pts_anchor: Option<AccessUnitPts>,
}

impl RecordEventState {
    pub(crate) fn clear_parser_preserving_receipt(&mut self) {
        // 録画出力側の境界は組立・未配送通知を破棄するが、入力元の再送候補は失効しない。
        *self = Self {
            origin: self.origin,
            last_input_committed: self.last_input_committed,
            ..Self::default()
        };
    }

    pub(crate) fn reset_input_boundary(&mut self) {
        // 入力境界は旧originの受理・保留索引を失効するが、録画済みTSの比較値は別の事実である。
        *self = self.input_boundary_state();
    }

    pub(crate) fn input_boundary_state(&self) -> Self {
        Self {
            last_transport_scrambling_control: self.last_transport_scrambling_control,
            ..Self::default()
        }
    }

    fn prepare_input(&mut self, origin: crate::TsInputOrigin, duplicate: bool) {
        // 直前の未commit入力は同一originの有効な再送でしか回収できない。
        // それ以外の入力が来た時点で旧断片の欠落が確定する。
        if self.origin.is_some_and(|previous| previous != origin)
            || (!duplicate && !self.last_input_committed)
        {
            self.reset_payload_state();
        }
        self.origin = Some(origin);
    }

    pub(crate) fn note_committed_origin(&mut self, origin: crate::TsInputOrigin, duplicate: bool) {
        self.prepare_input(origin, duplicate);
        self.last_input_committed = true;
    }

    pub(crate) fn note_committed_retransmission(&mut self, scrambling_control: u8) {
        // 再送の索引は発行しないが、次回の比較対象は最後に録画できたTSとする。
        self.last_transport_scrambling_control = Some(scrambling_control);
    }

    pub(crate) fn duplicate_already_committed(&self, origin: crate::TsInputOrigin) -> bool {
        self.origin == Some(origin) && self.last_input_committed
    }

    pub(crate) fn note_uncommitted_input(
        &mut self,
        origin: crate::TsInputOrigin,
        confirmed_pusi_boundary: bool,
        recoverable_missed_payload: bool,
        sc_index_type: i32,
        configured_sc_mask: i32,
    ) -> Option<PesHeaderError> {
        self.prepare_input(origin, false);
        let mut malformed = None;
        if confirmed_pusi_boundary {
            // 次のPUSIは終端の証拠だけに使う。既録画本文から確定する索引も保持する。
            let index_start_codes = sc_index_type != RECORD_SC_TYPE_NONE && configured_sc_mask != 0;
            match self.complete_pending_header_at_boundary(index_start_codes) {
                Ok(Some(body)) => {
                    if let Some(pending) = self.pending_start_index.as_mut() {
                        pending.pts = body.pts.unwrap_or(RECORD_INDEX_PTS_ABSENT);
                    }
                    self.ready_sc_indexes =
                        self.scan_start_codes(body, sc_index_type, configured_sc_mask);
                }
                Ok(None) => {}
                Err(reason) => malformed = Some(reason),
            }
        }
        self.last_input_committed = false;
        if !recoverable_missed_payload {
            self.reset_payload_state();
        }
        malformed
    }

    pub(crate) fn take_ready_sc_indexes(
        &mut self,
        pid: PacketPid,
        sc_index_type: i32,
    ) -> Vec<TsRecordEventData> {
        std::mem::take(&mut self.ready_sc_indexes)
            .into_iter()
            .filter_map(|index| sc_record_event_data(pid, sc_index_type, index))
            .collect()
    }

    pub(crate) fn reset_if_origin(&mut self, origin: crate::TsInputOrigin) {
        if self.origin == Some(origin) {
            // 確定済み索引・scrambling比較値は入力元の組立状態ではない。
            self.reset_payload_state();
            self.last_input_committed = false;
            self.origin = None;
        }
    }

    pub(crate) fn reset_payload_state(&mut self) {
        self.reset_sc_state();
        self.payload_state = PayloadState::Raw;
    }

    fn reset_sc_state(&mut self) {
        self.sc_prefix_carry.clear();
        self.sc_pts_anchor = None;
        self.next_sc_pts_anchor = None;
    }

    pub(crate) fn reset_partial_state(&mut self) {
        self.last_transport_scrambling_control = None;
        self.reset_payload_state();
    }

    pub(crate) fn take_pending_start_index(&mut self) -> Option<TsRecordEventData> {
        self.pending_start_index.take()
    }

    fn observe_payload<'a>(
        &mut self,
        payload: &'a [u8],
        payload_unit_start: bool,
        payload_offset: u64,
        index_start_codes: bool,
    ) -> RecordPayload<'a> {
        if payload_unit_start {
            // 完結した同一映像streamのESだけを次の妥当なPESへ連結できる。
            let previous_video_stream_id = match self.payload_state {
                PayloadState::Pes {
                    stream_id,
                    remaining: None | Some(0),
                } if (0xe0..=0xef).contains(&stream_id) => Some(stream_id),
                _ => None,
            };
            if previous_video_stream_id.is_none() {
                self.reset_sc_state();
            }
            self.payload_state = PayloadState::Header {
                bytes: Vec::new(),
                first_offsets: [0; 3],
                last_offset: 0,
                previous_video_stream_id,
            };
        }
        let body = |start, end, pts| RecordPayload {
            bytes: if index_start_codes {
                &payload[start..end]
            } else {
                &[]
            },
            offset: payload_offset + start as u64,
            pts,
            held_body: None,
            malformed: None,
        };
        match &mut self.payload_state {
            PayloadState::Raw => body(0, payload.len(), None),
            PayloadState::Rejected => body(0, 0, None),
            PayloadState::Pes { remaining, .. } => {
                let length = payload.len().min(remaining.unwrap_or(payload.len()));
                if let Some(remaining) = remaining {
                    *remaining -= length;
                }
                body(0, length, None)
            }
            PayloadState::Header {
                bytes,
                first_offsets,
                last_offset,
                previous_video_stream_id,
            } => {
                let prior_len = bytes.len();
                // 通常の単一TSに収まるヘッダーは借用し、分割時だけ一時連結する。
                if prior_len > 0 {
                    bytes.extend_from_slice(payload);
                }
                let input = if prior_len == 0 {
                    payload
                } else {
                    bytes.as_slice()
                };
                let prefix = [0, 0, 1];
                let prefix_len = input.len().min(prefix.len());
                if input[..prefix_len] != prefix[..prefix_len]
                    || input.get(3).is_some_and(|id| !is_pes_stream_id(*id))
                {
                    // 新しいraw ES開始は前のPESと連結しない。
                    self.sc_prefix_carry.clear();
                    self.sc_pts_anchor = None;
                    self.next_sc_pts_anchor = None;
                    if index_start_codes {
                        // 以前の入力をPESと断定していない場合にだけraw prefixを引き継ぐ。
                        self.sc_prefix_carry.extend(
                            bytes[..prior_len]
                                .iter()
                                .zip(first_offsets)
                                .map(|(&value, &mut offset)| PositionedByte { value, offset }),
                        );
                    }
                    self.payload_state = PayloadState::Raw;
                    return body(0, payload.len(), None);
                }
                match parse_pes_header_at_boundary(input, false) {
                    PesHeaderParseStatus::Incomplete => {
                        for (index, position) in first_offsets
                            .iter_mut()
                            .enumerate()
                            .skip(prior_len)
                            .take(payload.len())
                        {
                            *position = payload_offset + (index - prior_len) as u64;
                        }
                        if prior_len == 0 {
                            bytes.extend_from_slice(payload);
                        }
                        if !payload.is_empty() {
                            *last_offset = payload_offset + (payload.len() - 1) as u64;
                        }
                        body(0, 0, None)
                    }
                    PesHeaderParseStatus::Malformed(reason) => {
                        self.reset_sc_state();
                        self.payload_state = PayloadState::Rejected;
                        RecordPayload {
                            malformed: Some(reason),
                            ..body(0, 0, None)
                        }
                    }
                    PesHeaderParseStatus::Complete(summary) => {
                        let end = summary.expected_len.unwrap_or(input.len()).min(input.len());
                        let continuous_video = *previous_video_stream_id == Some(summary.stream_id);
                        // 共有parserは最大2byteの隣接確認を要求するため、先に受信済みの
                        // 本文は最大1byte。TS境界を跨いでもその元位置を索引へ渡す。
                        let held_body =
                            (prior_len > summary.payload_offset).then(|| PositionedByte {
                                value: input[summary.payload_offset],
                                offset: *last_offset,
                            });
                        let body_start = summary.payload_offset.saturating_sub(prior_len);
                        let mut result = body(
                            body_start,
                            end.saturating_sub(prior_len),
                            summary.pts_90khz.map(|pts| pts as i64),
                        );
                        result.held_body = held_body.filter(|_| index_start_codes);
                        self.apply_pes_summary(
                            summary,
                            end,
                            continuous_video,
                            &result,
                            index_start_codes,
                        );
                        result
                    }
                }
            }
        }
    }

    fn apply_pes_summary(
        &mut self,
        summary: PesHeaderSummary,
        end: usize,
        continuous_video: bool,
        body: &RecordPayload<'_>,
        index_start_codes: bool,
    ) {
        self.payload_state = PayloadState::Pes {
            stream_id: summary.stream_id,
            remaining: summary.expected_len.map(|length| length - end),
        };
        let pts = body.pts;
        if !continuous_video {
            self.reset_sc_state();
        }
        if index_start_codes {
            let anchor = AccessUnitPts {
                pts,
                boundary_seen: false,
                body_offset: body.held_body.map_or(body.offset, |byte| byte.offset),
            };
            // 既にPESのPTSを消費していても、旧本文の未分類prefixに新PTSを流用しない。
            if self.sc_pts_anchor.is_none() {
                self.sc_pts_anchor = self.sc_prefix_carry.first().map(|first| AccessUnitPts {
                    pts: None,
                    boundary_seen: false,
                    body_offset: first.offset,
                });
            }
            // 未分類prefixが直前PESで始まった場合は、それ以前の未確認時刻を継承しない。
            if self.next_sc_pts_anchor.is_some_and(|next| {
                self.sc_prefix_carry
                    .first()
                    .is_some_and(|first| first.offset >= next.body_offset)
            }) && !self.sc_pts_anchor.is_some_and(|old| old.boundary_seen)
            {
                self.sc_pts_anchor = self.next_sc_pts_anchor.take();
            }
            // 旧AUの開始根拠または未分類のES先頭があるときだけ旧候補を保持する。
            let keep_previous = self
                .sc_pts_anchor
                .is_some_and(|previous| previous.boundary_seen || !self.sc_prefix_carry.is_empty());
            if keep_previous {
                self.next_sc_pts_anchor = Some(anchor);
            } else {
                self.sc_pts_anchor = Some(anchor);
                self.next_sc_pts_anchor = None;
            }
        }
    }

    fn complete_pending_header_at_boundary(
        &mut self,
        index_start_codes: bool,
    ) -> Result<Option<RecordPayload<'static>>, PesHeaderError> {
        let PayloadState::Header {
            bytes,
            last_offset,
            previous_video_stream_id,
            ..
        } = &self.payload_state
        else {
            return Ok(None);
        };
        let summary = match parse_pes_header_at_boundary(bytes, true) {
            PesHeaderParseStatus::Complete(summary) => summary,
            PesHeaderParseStatus::Incomplete => return Ok(None),
            PesHeaderParseStatus::Malformed(reason) => {
                self.reset_sc_state();
                self.payload_state = PayloadState::Rejected;
                return Err(reason);
            }
        };
        let continuous_video = *previous_video_stream_id == Some(summary.stream_id);
        let end = bytes.len();
        let body = RecordPayload {
            bytes: &[],
            offset: *last_offset,
            pts: summary.pts_90khz.map(|pts| pts as i64),
            held_body: bytes
                .get(summary.payload_offset)
                .filter(|_| index_start_codes)
                .map(|&value| PositionedByte {
                    value,
                    offset: *last_offset,
                }),
            malformed: None,
        };
        self.apply_pes_summary(summary, end, continuous_video, &body, index_start_codes);
        Ok(Some(body))
    }

    fn scan_start_codes(
        &mut self,
        payload: RecordPayload<'_>,
        sc_index_type: i32,
        configured_mask: i32,
    ) -> Vec<(u64, Option<i64>, RecordStartCodeInfo)> {
        if sc_index_type == RECORD_SC_TYPE_NONE
            || configured_mask == 0
            || (payload.bytes.is_empty() && payload.held_body.is_none())
        {
            return Vec::new();
        }
        self.sc_prefix_carry.extend(payload.held_body);
        let carry = std::mem::take(&mut self.sc_prefix_carry);
        let combined;
        let bytes = if carry.is_empty() {
            payload.bytes
        } else {
            combined = carry
                .iter()
                .map(|byte| byte.value)
                .chain(payload.bytes.iter().copied())
                .collect::<Vec<_>>();
            combined.as_slice()
        };
        let positioned = |index| {
            if index < carry.len() {
                carry[index]
            } else {
                PositionedByte {
                    value: bytes[index],
                    offset: payload.offset + (index - carry.len()) as u64,
                }
            }
        };
        let mut result = Vec::new();
        let mut offset = 0;
        // prefixに続く分類用フィールドが揃わない最後の候補だけを再評価する。
        // AVCのue(v) 2個はBitReaderのu32上限まで。2個のzeroごとに最大1個の防止byteを考慮する。
        let ue_bits = 2 * (u32::BITS as usize - 1) + 1;
        let rbsp_bytes = (2 * ue_bits).div_ceil(8);
        let max_nal_header = match sc_index_type {
            RECORD_SC_TYPE_SC_AVC => 1 + rbsp_bytes + rbsp_bytes / 2,
            // VCLでは時刻を付ける場合だけslice開始flagまで必要となる。
            RECORD_SC_TYPE_SC_HEVC | RECORD_SC_TYPE_SC_VVC => 3,
            _ => 3,
        };
        let annex_b = sc_index_type != RECORD_SC_TYPE_SC;
        while let Some((relative, prefix_len)) = find_sc_prefix(&bytes[offset..], annex_b) {
            let start = offset + relative;
            let nal_start = start + prefix_len;
            let next = find_sc_prefix(&bytes[nal_start..], annex_b)
                .map(|(relative, _)| nal_start + relative);
            let nal_end = next.unwrap_or(bytes.len());
            let nal = &bytes[nal_start..nal_end.min(nal_start + max_nal_header)];
            let info = match sc_index_type {
                RECORD_SC_TYPE_SC => parse_generic_sc_index(nal),
                RECORD_SC_TYPE_SC_AVC => parse_avc_sc_index(nal),
                RECORD_SC_TYPE_SC_HEVC => parse_hevc_sc_index(nal),
                RECORD_SC_TYPE_SC_VVC => parse_vvc_sc_index(nal),
                _ => None,
            };
            let picture = is_picture_code(sc_index_type, nal);
            let needs_slice_flag = self.sc_pts_anchor.is_some()
                && picture
                && matches!(
                    sc_index_type,
                    RECORD_SC_TYPE_SC_HEVC | RECORD_SC_TYPE_SC_VVC
                )
                && nal.len() < 3;
            if next.is_none() && nal.len() < max_nal_header && (info.is_none() || needs_slice_flag)
            {
                self.sc_prefix_carry
                    .extend((start..bytes.len()).map(positioned));
                return result;
            }
            let start_offset = positioned(start).offset;
            if self
                .next_sc_pts_anchor
                .is_some_and(|next| start_offset >= next.body_offset)
                && !self.sc_pts_anchor.is_some_and(|old| old.boundary_seen)
            {
                self.sc_pts_anchor = self.next_sc_pts_anchor.take();
            }
            // PTSを既に消費したPESでも、別AUの開始根拠は次PESで最初のsliceを区別するために必要。
            if self.sc_pts_anchor.is_none() && is_access_unit_marker(sc_index_type, nal) {
                self.sc_pts_anchor = Some(AccessUnitPts {
                    pts: None,
                    boundary_seen: true,
                    body_offset: start_offset,
                });
            }
            let mut proven_start = false;
            let pts = self.sc_pts_anchor.as_mut().and_then(|anchor| {
                // PESを跨いだprefixの開始位置が新しい時刻候補より前なら対応しない。
                if start_offset < anchor.body_offset {
                    return None;
                }
                if !picture {
                    // H.222.0 2.4.3.7: H.262の時刻対応はpicture startで決まる。
                    // sequence索引は同じPESの明示PTSを参照できるが、旧AU開始とはみなさない。
                    if sc_index_type == RECORD_SC_TYPE_SC {
                        return (nal.first() == Some(&0xb3)).then_some(anchor.pts).flatten();
                    }
                    anchor.boundary_seen |= is_access_unit_marker(sc_index_type, nal);
                    return anchor.boundary_seen.then_some(anchor.pts).flatten();
                }
                // 前画像の継続sliceに新しいPES時刻を付けない。開始を根拠付きで認識する。
                proven_start = is_access_unit_start(sc_index_type, nal, info, anchor.boundary_seen);
                proven_start.then_some(anchor.pts).flatten()
            });
            if picture
                && self.sc_pts_anchor.is_some_and(|anchor| {
                    // AVCのfirst_mb=0はAU開始の候補であり、開始を証明できなくても
                    // 後続AUへ時刻を転用しない。分類不能のsliceも継続と断定しない。
                    // 要求mask外でも同じ判定を行う。
                    let unproven_avc_start = sc_index_type == RECORD_SC_TYPE_SC_AVC
                        && !info.is_some_and(|info| info.first_mb_in_slice > 0);
                    start_offset >= anchor.body_offset
                        && (proven_start
                            || anchor.boundary_seen
                            || sc_index_type == RECORD_SC_TYPE_SC
                            || unproven_avc_start)
                })
            {
                self.sc_pts_anchor = self.next_sc_pts_anchor.take();
            }
            if let Some(mut info) = info {
                info.mask &= configured_mask;
                if info.mask != 0 {
                    result.push((positioned(start).offset, pts, info));
                }
            }
            offset = nal_end;
            if offset == bytes.len() {
                break;
            }
        }
        let trailing_zeros = bytes
            .iter()
            .rev()
            .take(if annex_b { 3 } else { 2 })
            .take_while(|&&byte| byte == 0)
            .count();
        self.sc_prefix_carry
            .extend((bytes.len() - trailing_zeros..bytes.len()).map(positioned));
        result
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TsRecordEventData {
    pub pid: PacketPid,
    pub ts_index_mask: i32,
    pub sc_index_type: i32,
    pub sc_index_mask_bits: i32,
    pub byte_number: i64,
    pub pts: i64,
    pub first_mb_in_slice: i32,
}

pub fn supported_record_ts_index_mask() -> i32 {
    DEMUX_TS_INDEX_FIRST_PACKET
        | DEMUX_TS_INDEX_PAYLOAD_UNIT_START
        | DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED
        | DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED
        | DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED
        | DEMUX_TS_INDEX_DISCONTINUITY
        | DEMUX_TS_INDEX_RANDOM_ACCESS
        | DEMUX_TS_INDEX_PRIORITY
        | DEMUX_TS_INDEX_PCR
        | DEMUX_TS_INDEX_OPCR
        | DEMUX_TS_INDEX_SPLICING_POINT
        | DEMUX_TS_INDEX_PRIVATE_DATA
        | DEMUX_TS_INDEX_ADAPTATION_EXTENSION
}

pub fn supported_record_sc_index_mask(sc_index_type: i32) -> i32 {
    match sc_index_type {
        RECORD_SC_TYPE_NONE => 0,
        RECORD_SC_TYPE_SC => (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3),
        RECORD_SC_TYPE_SC_AVC => {
            AVC_SC_I_SLICE | AVC_SC_P_SLICE | AVC_SC_B_SLICE | AVC_SC_SI_SLICE | AVC_SC_SP_SLICE
        }
        RECORD_SC_TYPE_SC_HEVC => {
            HEVC_SC_SPS
                | HEVC_SC_AUD
                | HEVC_SC_BLA_W_LP
                | HEVC_SC_BLA_W_RADL
                | HEVC_SC_BLA_N_LP
                | HEVC_SC_IDR_W_RADL
                | HEVC_SC_IDR_N_LP
                | HEVC_SC_TRAIL_CRA
        }
        RECORD_SC_TYPE_SC_VVC => {
            VVC_SC_IDR_W_RADL
                | VVC_SC_IDR_N_LP
                | VVC_SC_CRA
                | VVC_SC_GDR
                | VVC_SC_VPS
                | VVC_SC_SPS
                | VVC_SC_AUD
        }
        _ => 0,
    }
}

#[cfg(test)]
fn build_ts_record_event_data(
    packet: &[u8],
    cumulative_bytes: u64,
    configured_ts_index_mask: i32,
    sc_index_type: i32,
    configured_sc_index_mask_bits: i32,
    record_state: &mut RecordEventState,
) -> Option<TsRecordEventData> {
    let validated_packet = ValidatedTsPacket::validate(packet).ok()?;
    build_ts_record_event_data_from_validated(
        &validated_packet,
        cumulative_bytes,
        configured_ts_index_mask,
        sc_index_type,
        configured_sc_index_mask_bits,
        record_state,
    )
    .0
    .into_iter()
    .next()
}

pub(crate) fn build_ts_record_event_data_from_validated(
    validated_packet: &ValidatedTsPacket<'_>,
    cumulative_bytes: u64,
    configured_ts_index_mask: i32,
    sc_index_type: i32,
    configured_sc_index_mask_bits: i32,
    record_state: &mut RecordEventState,
) -> (Vec<TsRecordEventData>, Vec<PesHeaderError>) {
    let packet_view = validated_packet.view();
    // 出力末尾まで表現可能な場合だけpacket内の位置を導出する。
    if packet_view.transport_error_indicator()
        || cumulative_bytes
            .checked_add(TS_PACKET_SIZE as u64)
            .is_none()
    {
        return (Vec::new(), Vec::new());
    }
    let packet_payload = packet_view.payload().unwrap_or(&[]);
    // PUSIはTSヘッダーの観測値だが、実payloadがない場合はPESの開始・終端を確定しない。
    let payload_unit_start = packet_view.payload_unit_start() && !packet_payload.is_empty();
    let mut events = Vec::new();
    let mut malformed = Vec::new();
    let index_start_codes =
        sc_index_type != RECORD_SC_TYPE_NONE && configured_sc_index_mask_bits != 0;
    let mut previous_sc_indexes = Vec::new();
    if payload_unit_start && !packet_view.discontinuity_indicator() {
        // 次PUSIの暗号化状態によらず、前の平文PESの終端を確定する。
        match record_state.complete_pending_header_at_boundary(index_start_codes) {
            Ok(Some(body)) => {
                if let Some(mut pending) = record_state.take_pending_start_index() {
                    pending.pts = body.pts.unwrap_or(RECORD_INDEX_PTS_ABSENT);
                    events.push(pending);
                }
                previous_sc_indexes = record_state.scan_start_codes(
                    body,
                    sc_index_type,
                    configured_sc_index_mask_bits,
                );
            }
            Ok(None) => {}
            Err(reason) => malformed.push(reason),
        }
    }
    if payload_unit_start
        || packet_view.discontinuity_indicator()
        || (!packet_payload.is_empty() && packet_view.scrambling_control() != 0)
        || !matches!(record_state.payload_state, PayloadState::Header { .. })
    {
        events.extend(record_state.take_pending_start_index());
    }
    let mut observed_ts_index = 0i32;
    if cumulative_bytes == 0 {
        observed_ts_index |= DEMUX_TS_INDEX_FIRST_PACKET;
    }
    if packet_view.payload_unit_start() {
        observed_ts_index |= DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
    }
    if packet_view.priority() {
        observed_ts_index |= DEMUX_TS_INDEX_PRIORITY;
    }
    if packet_view.discontinuity_indicator() {
        observed_ts_index |= DEMUX_TS_INDEX_DISCONTINUITY;
        record_state.reset_payload_state();
    }
    if packet_view.random_access_indicator() {
        observed_ts_index |= DEMUX_TS_INDEX_RANDOM_ACCESS;
    }
    if packet_view.pcr_flag() {
        observed_ts_index |= DEMUX_TS_INDEX_PCR;
    }
    if packet_view.opcr_flag() {
        observed_ts_index |= DEMUX_TS_INDEX_OPCR;
    }
    if packet_view.splicing_point_flag() {
        observed_ts_index |= DEMUX_TS_INDEX_SPLICING_POINT;
    }
    if packet_view.private_data_flag() {
        observed_ts_index |= DEMUX_TS_INDEX_PRIVATE_DATA;
    }
    if packet_view.adaptation_extension_flag() {
        observed_ts_index |= DEMUX_TS_INDEX_ADAPTATION_EXTENSION;
    }
    match record_state
        .last_transport_scrambling_control
        .replace(packet_view.scrambling_control())
    {
        Some(previous) if previous != packet_view.scrambling_control() => {
            observed_ts_index |= match packet_view.scrambling_control() {
                0 => DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED,
                2 => DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED,
                3 => DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED,
                _ => 0,
            };
        }
        None if packet_view.scrambling_control() != 0 => {
            observed_ts_index |= match packet_view.scrambling_control() {
                2 => DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED,
                3 => DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED,
                _ => 0,
            };
        }
        _ => {}
    }
    let (pts, sc_indexes) = if packet_payload.is_empty() {
        (RECORD_INDEX_PTS_ABSENT, Vec::new())
    } else if packet_view.scrambling_control() == 0 {
        let payload_offset = cumulative_bytes + (TS_PACKET_SIZE - packet_payload.len()) as u64;
        let es_payload = record_state.observe_payload(
            packet_payload,
            payload_unit_start,
            payload_offset,
            index_start_codes,
        );
        malformed.extend(es_payload.malformed);
        (
            es_payload.pts.unwrap_or(RECORD_INDEX_PTS_ABSENT),
            record_state.scan_start_codes(es_payload, sc_index_type, configured_sc_index_mask_bits),
        )
    } else {
        record_state.reset_payload_state();
        (RECORD_INDEX_PTS_ABSENT, Vec::new())
    };
    // ヘッダーの確定PTSは開始TSの索引に戻し、現在の継続TSには付けない。
    let header_pending = matches!(record_state.payload_state, PayloadState::Header { .. });
    if !header_pending {
        if let Some(mut pending) = record_state.take_pending_start_index() {
            pending.pts = pts;
            events.push(pending);
        }
    }
    events.extend(
        previous_sc_indexes
            .into_iter()
            .chain(sc_indexes)
            .filter_map(|index| {
                sc_record_event_data(packet_view.packet_pid(), sc_index_type, index)
            }),
    );
    let ts_index_mask = observed_ts_index & configured_ts_index_mask;
    if ts_index_mask != 0 {
        let ts_pts = if payload_unit_start {
            pts
        } else {
            RECORD_INDEX_PTS_ABSENT
        };
        let event = i64::try_from(cumulative_bytes)
            .ok()
            .map(|byte_number| TsRecordEventData {
                pid: packet_view.packet_pid(),
                ts_index_mask,
                sc_index_type,
                sc_index_mask_bits: SC_INDEX_MASK_ABSENT,
                byte_number,
                pts: ts_pts,
                first_mb_in_slice: INVALID_FIRST_MB_IN_SLICE,
            });
        if payload_unit_start && header_pending {
            record_state.pending_start_index = event;
        } else {
            events.extend(event);
        }
    }
    events.sort_unstable_by_key(|event| event.byte_number);
    (events, malformed)
}

fn sc_record_event_data(
    pid: PacketPid,
    sc_index_type: i32,
    (position, pts, info): (u64, Option<i64>, RecordStartCodeInfo),
) -> Option<TsRecordEventData> {
    Some(TsRecordEventData {
        pid,
        ts_index_mask: 0,
        sc_index_type,
        sc_index_mask_bits: info.mask,
        byte_number: i64::try_from(position).ok()?,
        pts: pts.unwrap_or(RECORD_INDEX_PTS_ABSENT),
        first_mb_in_slice: info.first_mb_in_slice,
    })
}

fn find_sc_prefix(bytes: &[u8], annex_b: bool) -> Option<(usize, usize)> {
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        if bytes[i] == 0x00 && bytes[i + 1] == 0x00 {
            if bytes[i + 2] == 0x01 {
                return Some((i, 3));
            }
            if annex_b && i + 3 < bytes.len() && bytes[i + 2] == 0x00 && bytes[i + 3] == 0x01 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

fn is_picture_code(sc_index_type: i32, nal: &[u8]) -> bool {
    match sc_index_type {
        RECORD_SC_TYPE_SC => nal.first() == Some(&0x00),
        RECORD_SC_TYPE_SC_AVC => nal
            .first()
            .is_some_and(|header| matches!(header & 0x1f, 1 | 2 | 5)),
        RECORD_SC_TYPE_SC_HEVC => nal.len() >= 2 && (nal[0] >> 1) & 0x3f <= 31,
        RECORD_SC_TYPE_SC_VVC => nal.get(1).is_some_and(|header| (header >> 3) & 0x1f <= 11),
        _ => false,
    }
}

fn is_access_unit_marker(sc_index_type: i32, nal: &[u8]) -> bool {
    match sc_index_type {
        // AUD/SPS/PPSが先行する製品AVCのVCL境界。first_mb単独は境界と認定しない。
        RECORD_SC_TYPE_SC_AVC => nal
            .first()
            .is_some_and(|header| matches!(header & 0x1f, 7..=9)),
        RECORD_SC_TYPE_SC_HEVC => nal.len() >= 2 && matches!((nal[0] >> 1) & 0x3f, 32..=35),
        // 独立picture header、AUDは後続pictureの開始を示す。
        RECORD_SC_TYPE_SC_VVC => nal
            .get(1)
            .is_some_and(|header| matches!((header >> 3) & 0x1f, 19 | 20)),
        _ => false,
    }
}

fn is_access_unit_start(
    sc_index_type: i32,
    nal: &[u8],
    info: Option<RecordStartCodeInfo>,
    boundary_seen: bool,
) -> bool {
    match sc_index_type {
        RECORD_SC_TYPE_SC => info.is_some(),
        RECORD_SC_TYPE_SC_AVC => {
            boundary_seen && info.is_some_and(|info| info.first_mb_in_slice == 0)
        }
        // H.265 first_slice_segment_in_pic_flag。
        RECORD_SC_TYPE_SC_HEVC => nal.get(2).is_some_and(|flags| flags & 0x80 != 0),
        // VVCのslice内PH flagだけでは単slice画像の証拠にならない。独立PH/AUDを使う。
        RECORD_SC_TYPE_SC_VVC => boundary_seen && nal.len() >= 3,
        _ => false,
    }
}

fn parse_generic_sc_index(nal: &[u8]) -> Option<RecordStartCodeInfo> {
    let code = *nal.first()?;
    let mask = match code {
        0x00 if nal.len() >= 3 => {
            let picture_header = u16::from_be_bytes([nal[1], nal[2]]);
            match (picture_header >> 3) & 0x07 {
                1 => 1 << 0,
                2 => 1 << 1,
                3 => 1 << 2,
                _ => 0,
            }
        }
        0xb3 => 1 << 3,
        _ => 0,
    };
    (mask != 0).then_some(RecordStartCodeInfo {
        mask,
        first_mb_in_slice: INVALID_FIRST_MB_IN_SLICE,
    })
}

fn parse_avc_sc_index(nal: &[u8]) -> Option<RecordStartCodeInfo> {
    let header = *nal.first()?;
    let nal_type = header & 0x1f;
    if !matches!(nal_type, 1 | 2 | 5) {
        return None;
    }
    let rbsp = nal_to_rbsp(&nal[1..]).ok()?;
    let mut reader = BitReader::new(&rbsp);
    let first_mb = i32::try_from(reader.read_ue()?).ok()?;
    let slice_type = reader.read_ue()?;
    if slice_type > 9 {
        return None;
    }
    let slice_type = slice_type % 5;
    let mask = match slice_type {
        0 => AVC_SC_P_SLICE,
        1 => AVC_SC_B_SLICE,
        2 => AVC_SC_I_SLICE,
        3 => AVC_SC_SP_SLICE,
        4 => AVC_SC_SI_SLICE,
        _ => 0,
    };
    (mask != 0).then_some(RecordStartCodeInfo {
        mask,
        first_mb_in_slice: first_mb,
    })
}

fn parse_hevc_sc_index(nal: &[u8]) -> Option<RecordStartCodeInfo> {
    if nal.len() < 2 {
        return None;
    }
    let nal_type = (nal[0] >> 1) & 0x3f;
    let mask = match nal_type {
        33 => HEVC_SC_SPS,
        35 => HEVC_SC_AUD,
        16 => HEVC_SC_BLA_W_LP,
        17 => HEVC_SC_BLA_W_RADL,
        18 => HEVC_SC_BLA_N_LP,
        19 => HEVC_SC_IDR_W_RADL,
        20 => HEVC_SC_IDR_N_LP,
        0..=9 | 21 => HEVC_SC_TRAIL_CRA,
        _ => 0,
    };
    (mask != 0).then_some(RecordStartCodeInfo {
        mask,
        first_mb_in_slice: INVALID_FIRST_MB_IN_SLICE,
    })
}

fn parse_vvc_sc_index(nal: &[u8]) -> Option<RecordStartCodeInfo> {
    if nal.len() < 2 {
        return None;
    }
    let nal_type = (nal[1] >> 3) & 0x1f;
    let mask = match nal_type {
        14 => VVC_SC_VPS,
        15 => VVC_SC_SPS,
        20 => VVC_SC_AUD,
        7 => VVC_SC_IDR_W_RADL,
        8 => VVC_SC_IDR_N_LP,
        9 => VVC_SC_CRA,
        10 => VVC_SC_GDR,
        _ => 0,
    };
    (mask != 0).then_some(RecordStartCodeInfo {
        mask,
        first_mb_in_slice: INVALID_FIRST_MB_IN_SLICE,
    })
}

#[cfg(test)]
mod adaptation_field_contract_tests {
    use super::{
        build_ts_record_event_data, RecordEventState, DEMUX_TS_INDEX_ADAPTATION_EXTENSION,
        DEMUX_TS_INDEX_OPCR, DEMUX_TS_INDEX_PCR, DEMUX_TS_INDEX_PRIVATE_DATA,
        DEMUX_TS_INDEX_SPLICING_POINT, RECORD_SC_TYPE_NONE,
    };
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    fn packet_with_adaptation(flags: u8, body: &[u8]) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x01;
        packet[2] = 0x00;
        packet[3] = 0x30;
        packet[4] = (1 + body.len()) as u8;
        packet[5] = flags;
        packet[6..6 + body.len()].copy_from_slice(body);
        packet
    }

    fn event_mask(packet: &[u8; TS_PACKET_SIZE], mask: i32) -> i32 {
        let mut state = RecordEventState::default();
        build_ts_record_event_data(
            packet,
            TS_PACKET_SIZE as u64,
            mask,
            RECORD_SC_TYPE_NONE,
            0,
            &mut state,
        )
        .map(|event| event.ts_index_mask)
        .unwrap_or(0)
    }

    #[test]
    fn c03_pcr_flag_requires_complete_six_bytes() {
        let ok = packet_with_adaptation(0x10, &[0, 0, 0, 0, 0, 0]);
        let short = packet_with_adaptation(0x10, &[0, 0, 0, 0, 0]);
        assert_eq!(event_mask(&ok, DEMUX_TS_INDEX_PCR), DEMUX_TS_INDEX_PCR);
        assert_eq!(event_mask(&short, DEMUX_TS_INDEX_PCR), 0);
    }

    #[test]
    fn c03_opcr_flag_requires_complete_six_bytes_after_pcr() {
        let mut ok_body = vec![0; 6];
        ok_body.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        let mut short_body = vec![0; 6];
        short_body.extend_from_slice(&[0, 0, 0, 0, 0]);
        let ok = packet_with_adaptation(0x18, &ok_body);
        let short = packet_with_adaptation(0x18, &short_body);
        assert_eq!(event_mask(&ok, DEMUX_TS_INDEX_OPCR), DEMUX_TS_INDEX_OPCR);
        assert_eq!(event_mask(&short, DEMUX_TS_INDEX_OPCR), 0);
    }

    #[test]
    fn c03_splicing_private_and_extension_require_declared_lengths() {
        let splice_short = packet_with_adaptation(0x04, &[]);
        assert_eq!(event_mask(&splice_short, DEMUX_TS_INDEX_SPLICING_POINT), 0);

        let private_short = packet_with_adaptation(0x02, &[3, 0xaa]);
        assert_eq!(event_mask(&private_short, DEMUX_TS_INDEX_PRIVATE_DATA), 0);
        let private_ok = packet_with_adaptation(0x02, &[1, 0xaa]);
        assert_eq!(
            event_mask(&private_ok, DEMUX_TS_INDEX_PRIVATE_DATA),
            DEMUX_TS_INDEX_PRIVATE_DATA
        );

        let extension_short = packet_with_adaptation(0x01, &[2, 0xaa]);
        assert_eq!(
            event_mask(&extension_short, DEMUX_TS_INDEX_ADAPTATION_EXTENSION),
            0
        );
        let extension_ok = packet_with_adaptation(0x01, &[1, 0xaa]);
        assert_eq!(
            event_mask(&extension_ok, DEMUX_TS_INDEX_ADAPTATION_EXTENSION),
            DEMUX_TS_INDEX_ADAPTATION_EXTENSION
        );
    }
}

#[cfg(test)]
mod record_start_code_boundary_tests {
    use super::*;
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    fn payload_packet(pid: u16, cc: u8, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        let adaptation_len = 183usize.saturating_sub(payload.len());
        let payload_offset = 4 + 1 + adaptation_len;
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        packet[2] = pid as u8;
        packet[3] = 0x30 | (cc & 0x0f);
        packet[4] = adaptation_len as u8;
        if adaptation_len > 0 {
            packet[5] = 0x00;
        }
        packet[payload_offset..payload_offset + payload.len()].copy_from_slice(payload);
        packet
    }

    #[test]
    fn start_code_prefix_carry_crosses_ts_payload_boundary() {
        let mut state = RecordEventState::default();
        let first = payload_packet(0x0100, 0, &[0x00, 0x00]);
        assert!(
            build_ts_record_event_data(&first, 0, 0, RECORD_SC_TYPE_SC, 1 << 3, &mut state)
                .is_none()
        );

        let second = payload_packet(0x0100, 1, &[0x01, 0xb3]);
        let event = build_ts_record_event_data(
            &second,
            TS_PACKET_SIZE as u64,
            0,
            RECORD_SC_TYPE_SC,
            1 << 3,
            &mut state,
        );
        assert!(
            matches!(event, Some(TsRecordEventData { sc_index_mask_bits, .. }) if sc_index_mask_bits == (1 << 3))
        );
    }

    #[test]
    fn start_code_prefix_carry_survives_three_payload_fragments() {
        let mut state = RecordEventState::default();
        for (offset, payload) in [(187, &[0][..]), (375, &[0][..])] {
            let payload = state.observe_payload(payload, false, offset, true);
            assert!(state
                .scan_start_codes(payload, RECORD_SC_TYPE_SC, 1 << 3)
                .is_empty());
        }
        let payload = state.observe_payload(&[1, 0xb3], false, 562, true);
        let indexes = state.scan_start_codes(payload, RECORD_SC_TYPE_SC, 1 << 3);
        assert!(matches!(
            indexes.as_slice(),
            [(187, None, RecordStartCodeInfo { mask, .. })] if *mask == (1 << 3)
        ));
    }
}

#[cfg(test)]
mod record_pts_boundary_tests {
    use super::*;

    #[test]
    fn pts_header_carry_crosses_ts_payload_boundary() {
        let mut state = RecordEventState::default();
        let first = [0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x80];
        let second = [0x05, 0x21, 0x00, 0x01, 0x00, 0x01];

        assert_eq!(state.observe_payload(&first, true, 0, true).pts, None);
        assert_eq!(
            state.observe_payload(&second, false, 188, true).pts,
            Some(0)
        );
    }

    #[test]
    fn pts_start_prefix_fragment_carry_crosses_ts_payload_boundary() {
        let mut state = RecordEventState::default();
        let first = [0x00, 0x00];
        let second = [
            0x01, 0xe0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01,
        ];

        assert_eq!(state.observe_payload(&first, true, 0, true).pts, None);
        assert_eq!(
            state.observe_payload(&second, false, 188, true).pts,
            Some(0)
        );
    }

    #[test]
    fn malformed_prefix_fragment_is_cleared_without_pts() {
        let mut state = RecordEventState::default();
        assert_eq!(
            state.observe_payload(&[0x00, 0x00], true, 0, true).pts,
            None
        );
        assert_eq!(
            state
                .observe_payload(&[0x02, 0xe0, 0x00, 0x00], false, 188, true)
                .pts,
            None
        );
        assert_eq!(
            state
                .observe_payload(
                    &[0x01, 0xe0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01],
                    false,
                    376,
                    true,
                )
                .pts,
            None
        );
    }
}

#[cfg(test)]
mod record_pes_payload_tests {
    use super::*;

    #[test]
    fn pes_payload_offset_uses_validated_header_layout() {
        let mut state = RecordEventState::default();
        let optional_header_missing = [0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x80];
        assert!(state
            .observe_payload(&optional_header_missing, true, 0, true)
            .bytes
            .is_empty());
        assert!(matches!(state.payload_state, PayloadState::Header { .. }));

        let malformed_flags = [0x00, 0x00, 0x01, 0xe0, 0x00, 0x03, 0x00, 0x80, 0x00];
        assert!(state
            .observe_payload(&malformed_flags, true, 188, true)
            .bytes
            .is_empty());
        assert!(matches!(state.payload_state, PayloadState::Rejected));

        let optional_header_too_large = [0x00, 0x00, 0x01, 0xe0, 0x00, 0x03, 0x80, 0x80, 0x10];
        assert!(state
            .observe_payload(&optional_header_too_large, true, 376, true)
            .bytes
            .is_empty());
        assert!(matches!(state.payload_state, PayloadState::Rejected));

        let private_stream_2 = [0x00, 0x00, 0x01, 0xbf, 0x00, 0x02, 0xaa, 0xbb];
        let body = state.observe_payload(&private_stream_2, true, 564, true);
        assert_eq!(body.bytes, &private_stream_2[6..]);
    }

    #[test]
    fn malformed_pes_does_not_fall_back_to_scanning_header_bytes() {
        let malformed_pes_with_embedded_avc_slice = [
            0x00, 0x00, 0x01, 0xe0, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x00, 0x01, 0x65, 0x33,
        ];
        let mut state = RecordEventState::default();
        let body = state.observe_payload(&malformed_pes_with_embedded_avc_slice, true, 0, true);
        assert!(matches!(state.payload_state, PayloadState::Rejected));
        assert!(state
            .scan_start_codes(body, RECORD_SC_TYPE_SC_AVC, AVC_SC_I_SLICE)
            .is_empty());
    }

    #[test]
    fn raw_elementary_stream_start_code_is_still_scanned() {
        let raw_avc_slice = [0x00, 0x00, 0x01, 0x65, 0x33];
        let mut state = RecordEventState::default();
        let body = state.observe_payload(&raw_avc_slice, true, 0, true);
        assert!(matches!(state.payload_state, PayloadState::Raw));
        let info = state.scan_start_codes(body, RECORD_SC_TYPE_SC_AVC, AVC_SC_I_SLICE);
        assert!(matches!(
            info.as_slice(),
            [(
                0,
                None,
                RecordStartCodeInfo {
                    mask: AVC_SC_I_SLICE,
                    ..
                }
            )]
        ));
    }
}

#[cfg(test)]
mod record_start_code_mask_tests {
    use super::*;

    #[test]
    fn first_mb_comes_from_slice_matching_configured_mask() {
        let unmatched_p_slice = [0x00, 0x00, 0x01, 0x41, 0x25];
        let matched_i_slice = [0x00, 0x00, 0x01, 0x41, 0x33];
        let mut payload = Vec::new();
        payload.extend_from_slice(&unmatched_p_slice);
        payload.extend_from_slice(&matched_i_slice);

        let mut state = RecordEventState::default();
        let body = state.observe_payload(&payload, true, 0, true);
        let info = state.scan_start_codes(body, RECORD_SC_TYPE_SC_AVC, AVC_SC_I_SLICE);
        assert!(matches!(
            info.as_slice(),
            [(
                5,
                None,
                RecordStartCodeInfo {
                    first_mb_in_slice: 5,
                    mask: AVC_SC_I_SLICE
                }
            )]
        ));
    }
    #[test]
    fn record_byte_number_never_negative() {
        let mut state = RecordEventState::default();
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = 0x41;
        packet[2] = 0x20;
        packet[3] = 0x10;
        packet[4..13].copy_from_slice(&[0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x00, 0x00]);
        let event = build_ts_record_event_data(
            &packet,
            i64::MAX as u64,
            DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            RECORD_SC_TYPE_NONE,
            0,
            &mut state,
        )
        .unwrap();
        assert!(event.byte_number >= 0);
    }

    #[test]
    fn record_byte_number_overflow_stops_dvr() {
        let mut state = RecordEventState::default();
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = 0x41;
        packet[2] = 0x20;
        packet[3] = 0x10;
        packet[4..13].copy_from_slice(&[0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x00, 0x00]);
        assert!(build_ts_record_event_data(
            &packet,
            (i64::MAX as u64).saturating_add(1),
            DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            RECORD_SC_TYPE_NONE,
            0,
            &mut state,
        )
        .is_none());
    }

    #[test]
    fn record_byte_number_overflow_does_not_emit_event() {
        let mut state = RecordEventState::default();
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = 0x41;
        packet[2] = 0x20;
        packet[3] = 0x10;
        packet[4..13].copy_from_slice(&[0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x00, 0x00]);
        for offset in [(i64::MAX as u64) + 1, u64::MAX - 187, u64::MAX] {
            assert!(build_ts_record_event_data(
                &packet,
                offset,
                DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                RECORD_SC_TYPE_NONE,
                0,
                &mut state,
            )
            .is_none());
        }
    }
}

#[cfg(test)]
mod scrambled_record_policy_tests {
    use super::*;

    fn payload_packet(pid: u16, scrambling_control: u8, pusi: bool, payload: &[u8]) -> [u8; 188] {
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        if pusi {
            packet[1] |= 0x40;
        }
        packet[2] = pid as u8;
        packet[3] = ((scrambling_control & 0x03) << 6) | 0x10;
        packet[4..4 + payload.len()].copy_from_slice(payload);
        packet
    }

    #[test]
    fn scrambled_record_packet_emits_only_ts_scrambling_metadata() {
        let mut state = RecordEventState::default();
        let packet = payload_packet(
            0x0100,
            2,
            true,
            &[
                0x00, 0x00, 0x01, 0xe0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01,
            ],
        );
        let mask = DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED | DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        let event = build_ts_record_event_data(
            &packet,
            0,
            mask,
            RECORD_SC_TYPE_SC_AVC,
            AVC_SC_I_SLICE,
            &mut state,
        );

        assert!(matches!(
            event,
            Some(TsRecordEventData {
                ts_index_mask,
                pts: RECORD_INDEX_PTS_ABSENT,
                sc_index_mask_bits: SC_INDEX_MASK_ABSENT,
                first_mb_in_slice: INVALID_FIRST_MB_IN_SLICE,
                ..
            }) if ts_index_mask == mask
        ));
    }

    #[test]
    fn scrambled_record_packet_clears_cross_packet_pes_and_sc_carry() {
        let mut state = RecordEventState::default();
        let first = payload_packet(0x0100, 0, true, &[0x00, 0x00]);
        let scrambled = payload_packet(0x0100, 2, false, &[0xaa, 0xbb]);
        let second = payload_packet(
            0x0100,
            0,
            false,
            &[
                0x01, 0xe0, 0x00, 0x00, 0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01,
            ],
        );

        assert!(build_ts_record_event_data(
            &first,
            0,
            0,
            RECORD_SC_TYPE_SC_AVC,
            AVC_SC_I_SLICE,
            &mut state
        )
        .is_none());
        assert!(build_ts_record_event_data(
            &scrambled,
            188,
            DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED,
            RECORD_SC_TYPE_SC_AVC,
            AVC_SC_I_SLICE,
            &mut state,
        )
        .is_some());
        let recovered = build_ts_record_event_data(
            &second,
            376,
            DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            RECORD_SC_TYPE_SC_AVC,
            AVC_SC_I_SLICE,
            &mut state,
        );
        assert!(recovered.is_none());
    }
}

#[cfg(test)]
mod validated_packet_boundary_tests {
    use super::*;
    use crate::packet_pipeline::ValidatedTsPacket;

    #[test]
    fn record_index_accepts_prevalidated_packet_without_revalidating_at_callsite() {
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = 0x40;
        packet[2] = 0x20;
        packet[3] = 0x10;
        let validated = ValidatedTsPacket::validate(&packet).expect("packet validates once");
        let mut state = RecordEventState::default();

        let event = build_ts_record_event_data_from_validated(
            &validated,
            0,
            DEMUX_TS_INDEX_FIRST_PACKET | DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            RECORD_SC_TYPE_NONE,
            0,
            &mut state,
        );

        assert_eq!(event.0.len(), 1);
        assert!(event.1.is_empty());
    }

    #[test]
    fn record_index_uses_validated_ts_packet_ingress() {
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = 0x40;
        packet[2] = 0x20;
        packet[3] = 0x10;
        let mut state = RecordEventState::default();
        let event = build_ts_record_event_data(
            &packet,
            0,
            DEMUX_TS_INDEX_FIRST_PACKET | DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            0,
            0,
            &mut state,
        );
        assert!(event.is_some());

        packet[0] = 0x00;
        let event = build_ts_record_event_data(
            &packet,
            188,
            DEMUX_TS_INDEX_FIRST_PACKET | DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            0,
            0,
            &mut state,
        );
        assert!(event.is_none());
    }
}
