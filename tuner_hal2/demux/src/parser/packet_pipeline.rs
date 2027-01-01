//! TS packet 検証と配送前の正規化を集約する入口。
//!
//! TEI / adaptation field / discontinuity / payload有無を1か所で決定する。

use crate::av::AvSharedBackingError;
#[cfg(test)]
use crate::config::ConfigInputPid;
use crate::config::RecordIndexSettings;
use crate::parser::record_index::{
    build_ts_record_event_data_from_validated, RecordEventState, TsRecordEventData,
};
use crate::runtime::DemuxRuntimeError;
use crate::ts_core::{PesDropReason, PesHeaderError};
use maleicacid_tuner_hal2_common::{
    HalError, TransportStreamPid, TsPacketCompletionBuffer, TS_PACKET_SIZE,
};
use maleicacid_tuner_hal2_descrambler::DescramblerPid;
use std::collections::BTreeMap;
use std::io::Write;

const PIPELINE_GENERATION_INITIAL: u64 = 0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TsPacketValidationError {
    WrongLength,
    MissingSyncByte,
    InvalidAdaptationControl,
    InvalidAdaptationLength,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TsPacketView<'a> {
    pid: PacketPid,
    transport_error_indicator: bool,
    payload_unit_start: bool,
    priority: bool,
    scrambling_control: u8,
    continuity_counter: u8,
    discontinuity_indicator: bool,
    random_access_indicator: bool,
    pcr_flag: bool,
    pcr_base_90khz: Option<u64>,
    opcr_flag: bool,
    splicing_point_flag: bool,
    private_data_flag: bool,
    adaptation_extension_flag: bool,
    payload: Option<&'a [u8]>,
}

impl<'a> TsPacketView<'a> {
    pub const fn transport_error_indicator(&self) -> bool {
        self.transport_error_indicator
    }
    pub const fn payload_unit_start(&self) -> bool {
        self.payload_unit_start
    }
    pub const fn priority(&self) -> bool {
        self.priority
    }
    pub const fn scrambling_control(&self) -> u8 {
        self.scrambling_control
    }
    pub const fn discontinuity_indicator(&self) -> bool {
        self.discontinuity_indicator
    }
    pub const fn random_access_indicator(&self) -> bool {
        self.random_access_indicator
    }
    pub const fn pcr_flag(&self) -> bool {
        self.pcr_flag
    }
    pub const fn pcr_base_90khz(&self) -> Option<u64> {
        self.pcr_base_90khz
    }
    pub const fn opcr_flag(&self) -> bool {
        self.opcr_flag
    }
    pub const fn splicing_point_flag(&self) -> bool {
        self.splicing_point_flag
    }
    pub const fn private_data_flag(&self) -> bool {
        self.private_data_flag
    }
    pub const fn adaptation_extension_flag(&self) -> bool {
        self.adaptation_extension_flag
    }
    pub const fn payload(&self) -> Option<&'a [u8]> {
        self.payload
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct PacketPid(TransportStreamPid);

impl PacketPid {
    #[cfg(test)]
    fn from_test_pid(pid: i32) -> Self {
        Self(TransportStreamPid::validate_i32(pid).expect("valid test TS PID"))
    }

    pub const fn to_i32_for_aidl_boundary(self) -> i32 {
        self.0.to_i32_for_aidl_boundary()
    }

    pub const fn from_descrambler_pid_for_service_runtime_boundary(pid: DescramblerPid) -> Self {
        Self(pid.to_transport_stream_pid_for_packet_pid_bridge())
    }

    #[cfg(test)]
    pub(crate) const fn from_config_pid(pid: ConfigInputPid) -> Self {
        Self(pid.transport_stream_pid())
    }

    pub(crate) const fn matches_config_tpid(self, tpid: Option<i32>) -> bool {
        self.0.matches_i32_config(tpid)
    }

    pub const fn matches_config_tpid_for_service_runtime_boundary(self, tpid: Option<i32>) -> bool {
        self.0.matches_i32_config(tpid)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ValidatedTsPacket<'a> {
    packet: &'a [u8; TS_PACKET_SIZE],
    view: TsPacketView<'a>,
}

impl<'a> ValidatedTsPacket<'a> {
    pub fn validate(packet: &'a [u8]) -> Result<Self, TsPacketValidationError> {
        let packet_ref: &'a [u8; TS_PACKET_SIZE] = packet
            .try_into()
            .map_err(|_| TsPacketValidationError::WrongLength)?;
        Ok(Self {
            packet: packet_ref,
            view: TsPacketView::validate(packet_ref)?,
        })
    }
    pub(crate) const fn view(&self) -> TsPacketView<'a> {
        self.view
    }

    pub const fn packet_bytes(&self) -> &'a [u8; TS_PACKET_SIZE] {
        self.packet
    }

    pub const fn pid(&self) -> PacketPid {
        self.view.pid
    }

    pub const fn scrambling_control(&self) -> u8 {
        self.view.scrambling_control
    }

    pub const fn continuity_counter(&self) -> u8 {
        self.view.continuity_counter
    }

    pub const fn transport_error_indicator(&self) -> bool {
        self.view.transport_error_indicator
    }

    pub const fn payload_unit_start(&self) -> bool {
        self.view.payload_unit_start
    }

    pub const fn discontinuity_indicator(&self) -> bool {
        self.view.discontinuity_indicator
    }
}

/// 診断専用の検証済みTSヘッダー。ペイロード自体は保持しない。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PacketHeaderObservation {
    pub pid: PacketPid,
    pub cc: u8,
    pub tei: bool,
    pub pusi: bool,
    pub discontinuity: bool,
    pub tsc: u8,
    pub payload_offset: Option<usize>,
    pub clear_start_prefix: PesPrefixObservation,
}

impl PacketHeaderObservation {
    pub fn from_validated(packet: &ValidatedTsPacket<'_>) -> Self {
        Self {
            pid: packet.pid(),
            cc: packet.continuity_counter(),
            tei: packet.transport_error_indicator(),
            pusi: packet.payload_unit_start(),
            discontinuity: packet.discontinuity_indicator(),
            tsc: packet.scrambling_control(),
            payload_offset: packet
                .view()
                .payload()
                .map(|bytes| TS_PACKET_SIZE - bytes.len()),
            clear_start_prefix: PesPrefixObservation::from_start(
                packet.payload_unit_start()
                    && packet.scrambling_control() == 0
                    && !packet.transport_error_indicator(),
                packet.view().payload(),
            ),
        }
    }
}

/// PESの開始位置のみを、値を保持せず分類する。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PesPrefixObservation {
    NotExamined,
    Incomplete,
    Valid,
    Invalid,
}

impl PesPrefixObservation {
    fn from_start(eligible: bool, payload: Option<&[u8]>) -> Self {
        if !eligible {
            return Self::NotExamined;
        }
        match payload.and_then(|bytes| bytes.get(..3)) {
            None => Self::Incomplete,
            Some(prefix) if prefix == crate::ts_core::PES_START_CODE_PREFIX => Self::Valid,
            Some(_) => Self::Invalid,
        }
    }
}

/// 元の入力と組立へ渡す処理後の同一検証済みTSを区別する。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PesPacketObservation {
    pub input: PacketHeaderObservation,
    pub processed: PacketHeaderObservation,
}

/// 旧PES、検証中の次PES、検出契機を独立に示す。開始情報は組立状態と同じ寿命。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PesDropBoundary {
    pub start: Option<PesPacketObservation>,
    pub next_start: Option<PesPacketObservation>,
    pub detected: PesPacketObservation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PacketDescramblePolicyFailure {
    NoKey,
    ScrambledPidNotRegistered,
    TransportErrorRecord,
    InvalidTsc,
    ScrambledNullPid,
    ScrambledWithoutPayload,
    BadToken,
    Multi2Fail,
    InvalidPacket,
}

impl<'a> TsPacketView<'a> {
    pub(crate) const fn packet_pid(&self) -> PacketPid {
        self.pid
    }
}

impl<'a> TsPacketView<'a> {
    pub(crate) fn validate(packet: &'a [u8]) -> Result<Self, TsPacketValidationError> {
        if packet.len() != TS_PACKET_SIZE {
            return Err(TsPacketValidationError::WrongLength);
        }
        if packet[0] != 0x47 {
            return Err(TsPacketValidationError::MissingSyncByte);
        }
        let transport_error_indicator = (packet[1] & 0x80) != 0;
        let payload_unit_start = (packet[1] & 0x40) != 0;
        let priority = (packet[1] & 0x20) != 0;
        let pid = PacketPid(TransportStreamPid::from_mpeg_ts_header_bytes(
            packet[1], packet[2],
        ));
        let scrambling_control = (packet[3] >> 6) & 0x03;
        let adaptation_control = (packet[3] >> 4) & 0x03;
        let continuity_counter = packet[3] & 0x0f;
        if adaptation_control == 0 {
            return Err(TsPacketValidationError::InvalidAdaptationControl);
        }
        let mut offset = 4usize;
        let mut discontinuity_indicator = false;
        let mut random_access_indicator = false;
        let mut pcr_flag = false;
        let mut pcr_base_90khz = None;
        let mut opcr_flag = false;
        let mut splicing_point_flag = false;
        let mut private_data_flag = false;
        let mut adaptation_extension_flag = false;
        if adaptation_control == 2 || adaptation_control == 3 {
            if offset >= packet.len() {
                return Err(TsPacketValidationError::InvalidAdaptationLength);
            }
            let adaptation_len = packet[offset] as usize;
            let adaptation_end = offset + 1 + adaptation_len;
            if (adaptation_control == 2 && adaptation_end != packet.len())
                || (adaptation_control == 3 && adaptation_end >= packet.len())
            {
                return Err(TsPacketValidationError::InvalidAdaptationLength);
            }
            if adaptation_len > 0 {
                let flags = packet[offset + 1];
                discontinuity_indicator = (flags & 0x80) != 0;
                random_access_indicator = (flags & 0x40) != 0;
                let mut cursor = offset + 2;
                // adaptation field の flag は MPEG-TS の構造境界である。
                // flag が立っているのに対応する byte 数が不足する packet は malformed として拒否する。
                // 不足時に flag を単に無視すると、PCR/OPCR/record index の観測前提が崩れる。
                if (flags & 0x10) != 0 {
                    if cursor + 6 > adaptation_end {
                        return Err(TsPacketValidationError::InvalidAdaptationLength);
                    }
                    pcr_flag = true;
                    pcr_base_90khz = Some(
                        (u64::from(packet[cursor]) << 25)
                            | (u64::from(packet[cursor + 1]) << 17)
                            | (u64::from(packet[cursor + 2]) << 9)
                            | (u64::from(packet[cursor + 3]) << 1)
                            | (u64::from(packet[cursor + 4]) >> 7),
                    );
                    cursor += 6;
                }
                if (flags & 0x08) != 0 {
                    if cursor + 6 > adaptation_end {
                        return Err(TsPacketValidationError::InvalidAdaptationLength);
                    }
                    opcr_flag = true;
                    cursor += 6;
                }
                if (flags & 0x04) != 0 {
                    if cursor >= adaptation_end {
                        return Err(TsPacketValidationError::InvalidAdaptationLength);
                    }
                    splicing_point_flag = true;
                    cursor += 1;
                }
                if (flags & 0x02) != 0 {
                    if cursor >= adaptation_end {
                        return Err(TsPacketValidationError::InvalidAdaptationLength);
                    }
                    let private_len = packet[cursor] as usize;
                    cursor += 1;
                    if cursor + private_len > adaptation_end {
                        return Err(TsPacketValidationError::InvalidAdaptationLength);
                    }
                    private_data_flag = true;
                    cursor += private_len;
                }
                if (flags & 0x01) != 0 {
                    if cursor >= adaptation_end {
                        return Err(TsPacketValidationError::InvalidAdaptationLength);
                    }
                    let extension_len = packet[cursor] as usize;
                    cursor += 1;
                    if cursor + extension_len > adaptation_end {
                        return Err(TsPacketValidationError::InvalidAdaptationLength);
                    }
                    adaptation_extension_flag = true;
                }
            }
            offset += 1 + adaptation_len;
            if adaptation_control == 2 {
                return Ok(Self {
                    pid,
                    transport_error_indicator,
                    payload_unit_start,
                    priority,
                    scrambling_control,
                    continuity_counter,
                    discontinuity_indicator,
                    random_access_indicator,
                    pcr_flag,
                    pcr_base_90khz,
                    opcr_flag,
                    splicing_point_flag,
                    private_data_flag,
                    adaptation_extension_flag,
                    payload: None,
                });
            }
        }
        Ok(Self {
            pid,
            transport_error_indicator,
            payload_unit_start,
            priority,
            scrambling_control,
            continuity_counter,
            discontinuity_indicator,
            random_access_indicator,
            pcr_flag,
            pcr_base_90khz,
            opcr_flag,
            splicing_point_flag,
            private_data_flag,
            adaptation_extension_flag,
            payload: (offset < packet.len()).then(|| &packet[offset..]),
        })
    }
}

// assembler / tracker 所有権は packet_pipeline に閉じ込める。
// 呼び出し元は Pipeline* の操作だけを使い、sections.rs / ts_core.rs の状態型を直接保持しない。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PipelineSectionState {
    inner: crate::sections::SectionAssembler,
    missed_candidate: bool,
}

impl PipelineSectionState {
    pub fn push_payload_with_outcome(
        &mut self,
        payload_unit_start: bool,
        payload: &[u8],
    ) -> crate::sections::SectionPushOutcome {
        self.inner
            .push_payload_with_outcome(payload_unit_start, payload)
    }

    fn push_payload_with_outcome_policy(
        &mut self,
        payload_unit_start: bool,
        payload: &[u8],
        require_reserved_bits: bool,
    ) -> crate::sections::SectionPushOutcome {
        if require_reserved_bits {
            self.push_payload_with_outcome(payload_unit_start, payload)
        } else {
            self.inner
                .push_payload_with_outcome_policy(payload_unit_start, payload, false)
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PipelinePesState {
    inner: crate::ts_core::PesAssembler,
    missed_candidate: bool,
}

impl PipelinePesState {
    fn push_observed(
        &mut self,
        pid: PacketPid,
        payload_unit_start: bool,
        payload: &[u8],
        av: bool,
        observation: Option<PesPacketObservation>,
    ) -> Vec<crate::ts_core::PesPacket> {
        self.inner
            .push_observed(pid, payload_unit_start, payload, av, observation)
    }

    fn take_drop_diagnostic(&mut self) -> Option<crate::ts_core::PesAssemblyDrop> {
        self.inner.take_drop_diagnostic_with_boundary()
    }

    fn take_drop_generation_saturation(&mut self) -> bool {
        self.inner.take_drop_generation_saturation()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PipelineContinuityState {
    inner: crate::ts_core::ContinuityTracker,
    // SourceFilterの出力originが共有されるため、観測した直前の上流originを同じ寿命で保持する。
    upstream_origin: Option<crate::TsInputOrigin>,
}

impl PipelineContinuityState {
    pub fn observe(
        &mut self,
        pid: PacketPid,
        continuity_counter: u8,
        has_payload: bool,
        packet: &[u8; TS_PACKET_SIZE],
    ) -> crate::ts_core::ContinuityOutcome {
        self.inner
            .observe(pid, continuity_counter, has_payload, packet)
    }

    pub fn reset_pid(&mut self, pid: PacketPid) {
        self.inner.reset_pid(pid);
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PipelineResyncState {
    inner: TsPacketCompletionBuffer,
}

impl PipelineResyncState {
    pub fn drain_for_boundary(&mut self) -> maleicacid_tuner_hal2_common::TsPacketBufferDrain {
        self.inner.drain_for_boundary()
    }
}

/// TS入力からcontinuity、section/PES組立、resync状態までを所有する単一入口。
///
/// `DemuxHandle` はこの構造体を1つだけ保持し、assembler/tracker/resyncを
/// 個別フィールドとして持たない。これにより stream境界、source filter経路、
/// DVR/record配送が同じpacket pipeline状態を共有する。
#[derive(Clone, Debug, Default)]
pub struct PacketPipeline {
    pub(crate) section_assemblers:
        BTreeMap<(crate::TsInputOrigin, PacketPid, i32), PipelineSectionState>,
    pub(crate) pes_assemblers: BTreeMap<(crate::TsInputOrigin, PacketPid, i32), PipelinePesState>,
    pub(crate) section_assembler_generations: BTreeMap<(crate::TsInputOrigin, PacketPid), u64>,
    pub(crate) pes_assembler_generations: BTreeMap<(crate::TsInputOrigin, PacketPid), u64>,
    pub(crate) continuity_trackers: BTreeMap<crate::TsInputOrigin, PipelineContinuityState>,
    pub(crate) record_event_states: BTreeMap<i32, RecordEventState>,
    pub(crate) record_index_settings: BTreeMap<i32, RecordIndexSettings>,
    pub(crate) resync: PipelineResyncState,
    diagnostic_counters: PipelineDiagnosticCounters,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PipelineInputKind {
    Frontend {
        frontend_generation: u64,
    },
    PlaybackDvr {
        dvr_id: i32,
        queue_identity: u64,
        queue_epoch: u64,
    },
    SourceFilter {
        source_filter_id: i32,
        source_filter_generation: u64,
    },
}

/// 通知の順序票を含む場合があるため、正常結果も配送・回収経路へ渡す。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, ValidatedPacketIngressRequest};
/// fn discard(runtime: &mut DemuxRuntime, req: ValidatedPacketIngressRequest<'_>) {
///     runtime.push_validated_ts_packet_from_typed_request(req);
/// }
/// ```
#[derive(Debug, Default, Eq, PartialEq)]
#[must_use = "取得済み通知を含む報告は配送または回収する必要があります"]
pub struct PipelineReport {
    pub(crate) accepted_packets: usize,
    pub(crate) dropped_packets: usize,
    pub(crate) malformed_packets: usize,
    pub(crate) drop_reasons: Vec<PipelineDropReason>,
    pub(crate) assembly_suppression_reasons: Vec<PipelineAssemblySuppressionReason>,
    pub(crate) delivery_actions: Vec<PipelineDeliveryAction>,
    pub(crate) generated_events: Vec<PipelineGeneratedEvent>,
    pub(crate) callback_orders: Vec<crate::FilterCallbackOrder>,
    pub(crate) diagnostics: Vec<PipelineDiagnostic>,
}

/// 配送票の所有権を伴わない入力処理の観測値。
pub struct PipelineReportObservations<'a> {
    pub accepted_packets: &'a usize,
    pub dropped_packets: &'a usize,
    pub malformed_packets: &'a usize,
    pub drop_reasons: &'a [PipelineDropReason],
    pub assembly_suppression_reasons: &'a [PipelineAssemblySuppressionReason],
    pub delivery_actions: &'a [PipelineDeliveryAction],
    pub generated_events: &'a [PipelineGeneratedEvent],
    pub diagnostics: &'a [PipelineDiagnostic],
}

impl PipelineReport {
    /// ```compile_fail,E0616
    /// use maleicacid_tuner_hal2_demux::PipelineReport;
    /// fn discard(report: PipelineReport) {
    ///     let _events = report.generated_events;
    /// }
    /// ```
    /// ```compile_fail,E0515
    /// use maleicacid_tuner_hal2_demux::PipelineReport;
    /// fn discard(report: PipelineReport) {
    ///     let _events = Some(report).map(|r| r.observations().generated_events);
    /// }
    /// ```
    pub fn observations(&self) -> PipelineReportObservations<'_> {
        PipelineReportObservations {
            accepted_packets: &self.accepted_packets,
            dropped_packets: &self.dropped_packets,
            malformed_packets: &self.malformed_packets,
            drop_reasons: &self.drop_reasons,
            assembly_suppression_reasons: &self.assembly_suppression_reasons,
            delivery_actions: &self.delivery_actions,
            generated_events: &self.generated_events,
            diagnostics: &self.diagnostics,
        }
    }

    pub fn extend_diagnostics(
        &mut self,
        diagnostics: impl IntoIterator<Item = PipelineDiagnostic>,
    ) {
        self.diagnostics.extend(diagnostics);
    }

    /// ```compile_fail
    /// #![deny(unused_must_use)]
    /// use maleicacid_tuner_hal2_demux::PipelineReport;
    /// fn discard(report: &mut PipelineReport) { report.take_callback_orders(); }
    /// ```
    #[must_use = "取得した順序票は配送または回収する必要があります"]
    pub fn take_callback_orders(&mut self) -> Vec<crate::FilterCallbackOrder> {
        std::mem::take(&mut self.callback_orders)
    }
}

#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
pub struct PipelineDiagnosticCounters {
    pub malformed_ts_packets: u64,
    pub tei_packets_observed: u64,
    pub duplicate_packets_observed: u64,
    pub continuity_discontinuities_observed: u64,
    pub counter_saturated: bool,
}

impl PipelineDiagnosticCounters {
    fn increment(value: &mut u64, saturated: &mut bool) {
        match value.checked_add(1) {
            Some(next) => {
                *value = next;
                if next == u64::MAX {
                    *saturated = true;
                }
            }
            None => {
                *value = u64::MAX;
                *saturated = true;
            }
        }
    }

    fn note_malformed_ts(&mut self) {
        Self::increment(&mut self.malformed_ts_packets, &mut self.counter_saturated);
    }

    fn note_tei(&mut self) {
        Self::increment(&mut self.tei_packets_observed, &mut self.counter_saturated);
    }

    fn note_duplicate(&mut self) {
        Self::increment(
            &mut self.duplicate_packets_observed,
            &mut self.counter_saturated,
        );
    }

    fn note_continuity_discontinuity(&mut self) {
        Self::increment(
            &mut self.continuity_discontinuities_observed,
            &mut self.counter_saturated,
        );
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PipelineDropReason {
    MalformedPacket,
    AssemblyDrop,
    ResidualBytes,
    PesAssemblerOverflow,
    SectionGenerationOverflow,
    PesGenerationOverflow,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PipelineAssemblySuppressionReason {
    TransportErrorIndicator,
    DuplicatePacket,
    DuplicatePacketPcrUpdated,
    ContinuityCounterCollision,
    NoPayload,
    KeylessScrambledWithoutDescrambler,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum PipelineDeliveryAction {
    RawPacket { filter_id: i32 },
    RecordPacket { filter_id: i32 },
    DvrMirror { dvr_id: i32 },
    SectionPayload { filter_id: i32 },
    PesPayload { filter_id: i32 },
    AvPayload { filter_id: i32 },
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum PipelineGeneratedEvent {
    FilterStatus {
        filter_id: i32,
        status: crate::runtime::FilterStatusEvent,
    },
    AvMedia {
        filter_id: i32,
        descriptor: crate::av::AvMediaEventDescriptor,
    },
    DataReady {
        filter_id: i32,
    },
    Section {
        filter_id: i32,
        raw: bool,
    },
    Pes {
        filter_id: i32,
        raw: bool,
    },
    Record {
        filter_id: i32,
    },
    RecordIndex {
        filter_id: i32,
        data: TsRecordEventData,
    },
    SectionPayloadReady {
        filter_id: i32,
        pid: PacketPid,
        generation: u64,
        raw: bool,
        bytes: Vec<u8>,
    },
    // 組立済みPESと同じ順序で内部AV処理にだけ渡す。Demuxで消費し公開配送しない。
    PesAssemblyGap {
        filter_id: i32,
    },
    PesPacketReady {
        filter_id: i32,
        pid: PacketPid,
        generation: u64,
        raw: bool,
        packet: crate::ts_core::PesPacket,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PipelineDiagnostic {
    MalformedTsPacket {
        reason: TsPacketValidationError,
    },
    TeiAssemblySuppressed {
        pid: PacketPid,
    },
    DuplicatePacketAssemblySuppressed {
        pid: PacketPid,
    },
    ContinuityCounterCollisionAssemblySuppressed {
        pid: PacketPid,
        origin: crate::TsInputOrigin,
    },
    ContinuityDiscontinuityAssemblyReset {
        pid: PacketPid,
        origin: crate::TsInputOrigin,
    },
    NoPayloadAssemblySuppressed {
        pid: PacketPid,
    },
    KeylessScrambledAssemblySuppressed {
        pid: PacketPid,
    },
    SectionAssemblyDrop {
        pid: PacketPid,
    },
    SectionGenerationOverflow {
        pid: PacketPid,
        filter_ids: Vec<i32>,
    },
    PesGenerationOverflow {
        pid: PacketPid,
        filter_ids: Vec<i32>,
    },
    PesAssemblerDrop {
        pid: PacketPid,
        filter_id: i32,
        reason: PesDropReason,
        drop_generation: u64,
        boundary: Option<PesDropBoundary>,
    },
    RecordIndexPesHeaderRejected {
        pid: PacketPid,
        filter_id: i32,
        reason: PesHeaderError,
    },
    ResidualBytesDrop,
    SourceFilterValidationFailure {
        pid: PacketPid,
        source_filter_id: i32,
        error: HalError,
    },
    SourceFilterDescramblePolicyFailure {
        pid: PacketPid,
        source_filter_id: i32,
        failure: PacketDescramblePolicyFailure,
    },
    RecordDvrMirrorFailure {
        pid: PacketPid,
        source_filter_id: i32,
        dvr_id: i32,
        error: DemuxRuntimeError,
    },
    RecordDvrMirrorOverflow {
        pid: PacketPid,
        source_filter_id: i32,
        dvr_id: i32,
    },
    FilterQueuePayloadDeliveryFailure {
        pid: PacketPid,
        filter_id: i32,
        error: DemuxRuntimeError,
    },
    FilterQuarantineFailure {
        pid: PacketPid,
        filter_id: i32,
        error: DemuxRuntimeError,
    },
    /// 書込み済みFilter FMQデータのEventFlag通知が失敗し、再試行待ちになった。
    FilterQueueWakeDeferred {
        pid: PacketPid,
        filter_id: i32,
    },
    AvSharedBackingFailure {
        pid: PacketPid,
        filter_id: i32,
        error: AvSharedBackingError,
    },
    AvSharedBackingMissing {
        pid: PacketPid,
        filter_id: i32,
    },
    AvAuthoritativeTimestampUnavailable {
        pid: PacketPid,
        filter_id: i32,
        video_failure: Option<crate::VideoTimestampError>,
        pes_pts_90khz: Option<u64>,
    },
    AvPayloadEmpty {
        pid: PacketPid,
        filter_id: i32,
    },
    AvAssemblyAllocationFailed {
        pid: PacketPid,
        filter_id: i32,
    },
    AvDataIdExhausted {
        pid: PacketPid,
        filter_id: i32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PipelineDiagnosticPidContext {
    Present(PacketPid),
    NotApplicable,
}

impl PipelineDiagnosticPidContext {
    pub const fn to_i32_for_aidl_boundary(self) -> Option<i32> {
        match self {
            Self::Present(pid) => Some(pid.to_i32_for_aidl_boundary()),
            Self::NotApplicable => None,
        }
    }
}

impl PipelineDiagnostic {
    pub const fn pid_context(&self) -> PipelineDiagnosticPidContext {
        match self {
            Self::RecordDvrMirrorFailure { pid, .. }
            | Self::RecordDvrMirrorOverflow { pid, .. }
            | Self::FilterQueuePayloadDeliveryFailure { pid, .. }
            | Self::FilterQuarantineFailure { pid, .. }
            | Self::FilterQueueWakeDeferred { pid, .. }
            | Self::AvSharedBackingFailure { pid, .. }
            | Self::AvSharedBackingMissing { pid, .. }
            | Self::AvAuthoritativeTimestampUnavailable { pid, .. }
            | Self::AvPayloadEmpty { pid, .. }
            | Self::AvAssemblyAllocationFailed { pid, .. }
            | Self::AvDataIdExhausted { pid, .. }
            | Self::TeiAssemblySuppressed { pid }
            | Self::DuplicatePacketAssemblySuppressed { pid }
            | Self::ContinuityCounterCollisionAssemblySuppressed { pid, .. }
            | Self::ContinuityDiscontinuityAssemblyReset { pid, .. }
            | Self::NoPayloadAssemblySuppressed { pid }
            | Self::KeylessScrambledAssemblySuppressed { pid }
            | Self::SectionAssemblyDrop { pid }
            | Self::SectionGenerationOverflow { pid, .. }
            | Self::PesGenerationOverflow { pid, .. }
            | Self::PesAssemblerDrop { pid, .. }
            | Self::RecordIndexPesHeaderRejected { pid, .. }
            | Self::SourceFilterValidationFailure { pid, .. }
            | Self::SourceFilterDescramblePolicyFailure { pid, .. } => {
                PipelineDiagnosticPidContext::Present(*pid)
            }
            Self::MalformedTsPacket { .. } | Self::ResidualBytesDrop => {
                PipelineDiagnosticPidContext::NotApplicable
            }
        }
    }

    pub fn source_filter_validation_failure(
        pid: PacketPid,
        source_filter_id: i32,
        error: HalError,
    ) -> Self {
        Self::SourceFilterValidationFailure {
            pid,
            source_filter_id,
            error,
        }
    }

    pub fn source_filter_descramble_policy_failure(
        pid: PacketPid,
        source_filter_id: i32,
        failure: PacketDescramblePolicyFailure,
    ) -> Self {
        Self::SourceFilterDescramblePolicyFailure {
            pid,
            source_filter_id,
            failure,
        }
    }

    pub fn record_dvr_mirror_failure(
        pid: PacketPid,
        source_filter_id: i32,
        dvr_id: i32,
        error: DemuxRuntimeError,
    ) -> Self {
        Self::RecordDvrMirrorFailure {
            pid,
            source_filter_id,
            dvr_id,
            error,
        }
    }

    pub fn record_dvr_mirror_overflow(pid: PacketPid, source_filter_id: i32, dvr_id: i32) -> Self {
        Self::RecordDvrMirrorOverflow {
            pid,
            source_filter_id,
            dvr_id,
        }
    }

    pub fn filter_queue_payload_delivery_failure(
        pid: PacketPid,
        filter_id: i32,
        error: DemuxRuntimeError,
    ) -> Self {
        Self::FilterQueuePayloadDeliveryFailure {
            pid,
            filter_id,
            error,
        }
    }

    pub fn av_shared_backing_failure(
        pid: PacketPid,
        filter_id: i32,
        error: AvSharedBackingError,
    ) -> Self {
        Self::AvSharedBackingFailure {
            pid,
            filter_id,
            error,
        }
    }

    pub fn av_shared_backing_missing(pid: PacketPid, filter_id: i32) -> Self {
        Self::AvSharedBackingMissing { pid, filter_id }
    }

    pub fn av_authoritative_timestamp_unavailable(
        pid: PacketPid,
        filter_id: i32,
        video_failure: Option<crate::VideoTimestampError>,
        pes_pts_90khz: Option<u64>,
    ) -> Self {
        Self::AvAuthoritativeTimestampUnavailable {
            pid,
            filter_id,
            video_failure,
            pes_pts_90khz,
        }
    }

    pub fn av_payload_empty(pid: PacketPid, filter_id: i32) -> Self {
        Self::AvPayloadEmpty { pid, filter_id }
    }

    pub fn av_assembly_allocation_failed(pid: PacketPid, filter_id: i32) -> Self {
        Self::AvAssemblyAllocationFailed { pid, filter_id }
    }

    pub fn av_data_id_exhausted(pid: PacketPid, filter_id: i32) -> Self {
        Self::AvDataIdExhausted { pid, filter_id }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PipelineOpenKind {
    Raw,
    Pcr,
    Record,
    Section,
    Pes,
    Av,
    Other,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PipelineFilterView {
    pub filter_id: i32,
    pub tpid: Option<i32>,
    pub started: bool,
    pub source_filter: Option<(i32, u64)>,
    pub open_kind: PipelineOpenKind,
    pub section_raw: bool,
    pub pes_raw: bool,
    pub wants_record_index: bool,
}

#[cfg(test)]
thread_local! {
    static PACKET_MATCH_CALLS_FOR_TEST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl PipelineFilterView {
    #[cfg(test)]
    pub(crate) fn take_packet_match_calls_for_test() -> usize {
        PACKET_MATCH_CALLS_FOR_TEST.with(|count| count.replace(0))
    }

    pub(crate) fn accepts_packet_pid_from_origin(
        self,
        pid: PacketPid,
        origin: crate::TsInputOrigin,
    ) -> bool {
        self.started && self.matches_packet_pid_from_origin(pid, origin)
    }

    pub(crate) fn matches_packet_pid_from_origin(
        self,
        pid: PacketPid,
        origin: crate::TsInputOrigin,
    ) -> bool {
        #[cfg(test)]
        PACKET_MATCH_CALLS_FOR_TEST.with(|count| count.set(count.get() + 1));
        if !pid.matches_config_tpid(self.tpid) {
            return false;
        }
        match origin {
            crate::TsInputOrigin::Frontend { .. } | crate::TsInputOrigin::PlaybackDvr { .. } => {
                self.source_filter.is_none()
            }
            crate::TsInputOrigin::SourceFilter {
                source_filter_id,
                source_filter_generation,
            } => self.source_filter == Some((source_filter_id, source_filter_generation)),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RecordIndexCommitMode {
    Parse,
    ParseAtConfirmedPusi,
    ResetThenParse,
    Duplicate { reset_before_first_record: bool },
    ResetAndAdvance,
}

#[derive(Debug, Clone, Eq, PartialEq, Default)]
pub struct FilterPipelineConfig {
    pub tpid: Option<i32>,
    pub raw: bool,
    pub record_index: Option<RecordIndexSettings>,
}
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PipelineError {}
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PipelineBoundaryReason {
    TuneStart,
    ScanStart,
    FrontendClose,
    FrontendUnbind,
    SourceFilterChange,
    DvrPlaybackDiscontinuity,
}

impl PacketPipeline {
    pub(crate) fn malformed_ts_packet_report(reason: TsPacketValidationError) -> PipelineReport {
        let mut report = PipelineReport::default();
        report.dropped_packets += 1;
        report.malformed_packets += 1;
        report
            .drop_reasons
            .push(PipelineDropReason::MalformedPacket);
        report
            .diagnostics
            .push(PipelineDiagnostic::MalformedTsPacket { reason });
        report
    }

    pub(crate) fn note_malformed_ts_packet(&mut self) {
        self.diagnostic_counters.note_malformed_ts();
    }

    pub const fn diagnostic_counters(&self) -> PipelineDiagnosticCounters {
        self.diagnostic_counters
    }

    #[cfg(test)]
    fn validate_packet(bytes: &[u8]) -> Result<ValidatedTsPacket<'_>, TsPacketValidationError> {
        ValidatedTsPacket::validate(bytes)
    }

    #[cfg(test)]
    fn push_ts_packet(&mut self, packet: &[u8], kind: PipelineInputKind) -> PipelineReport {
        let validated = match Self::validate_packet(packet) {
            Ok(packet) => packet,
            Err(reason) => {
                self.note_malformed_ts_packet();
                return Self::malformed_ts_packet_report(reason);
            }
        };
        self.accept_validated_ts_packet(&validated, kind, true).0
    }

    pub(crate) fn accept_validated_ts_packet(
        &mut self,
        validated: &ValidatedTsPacket<'_>,
        kind: PipelineInputKind,
        publish_diagnostics: bool,
    ) -> (PipelineReport, RecordIndexCommitMode, bool) {
        let mut report = PipelineReport::default();
        let origin = match kind {
            PipelineInputKind::Frontend {
                frontend_generation,
            } => crate::TsInputOrigin::Frontend {
                frontend_generation,
            },
            PipelineInputKind::PlaybackDvr {
                dvr_id,
                queue_identity,
                queue_epoch,
            } => crate::TsInputOrigin::PlaybackDvr {
                dvr_id,
                queue_identity,
                queue_epoch,
            },
            PipelineInputKind::SourceFilter {
                source_filter_id,
                source_filter_generation,
            } => crate::TsInputOrigin::SourceFilter {
                source_filter_id,
                source_filter_generation,
            },
        };
        let view = validated.view();
        let pid = validated.pid();
        // Nullパケットは詰め物であり、サービスの連続性系列には属さない。Raw/Recordへの配送は維持する。
        let null_packet = pid.to_i32_for_aidl_boundary() == 0x1fff;
        if view.transport_error_indicator {
            if publish_diagnostics {
                self.diagnostic_counters.note_tei();
                report
                    .diagnostics
                    .push(PipelineDiagnostic::TeiAssemblySuppressed { pid });
            }
            report
                .assembly_suppression_reasons
                .push(PipelineAssemblySuppressionReason::TransportErrorIndicator);
        }
        let repeated_boundary = view.discontinuity_indicator
            && view.payload.is_some()
            && self
                .continuity_trackers
                .get(&origin)
                .is_some_and(|state| state.inner.is_duplicate(pid, validated.packet_bytes()));
        let explicit_boundary = view.discontinuity_indicator && !null_packet && !repeated_boundary;
        if explicit_boundary {
            if publish_diagnostics {
                self.diagnostic_counters.note_continuity_discontinuity();
                report
                    .diagnostics
                    .push(PipelineDiagnostic::ContinuityDiscontinuityAssemblyReset { pid, origin });
            }
            self.reset_continuity_pid(origin, pid);
            self.reset_assembly_for_origin_pid(origin, pid);
        }
        let continuity = if null_packet {
            crate::ts_core::ContinuityOutcome::InOrder
        } else {
            self.check_continuity(
                origin,
                pid,
                view.continuity_counter,
                view.payload.is_some(),
                validated.packet_bytes(),
            )
        };
        if matches!(
            continuity,
            crate::ts_core::ContinuityOutcome::Duplicate { .. }
                | crate::ts_core::ContinuityOutcome::DuplicatePcrUpdated { .. }
        ) {
            if publish_diagnostics {
                self.diagnostic_counters.note_duplicate();
                report
                    .diagnostics
                    .push(PipelineDiagnostic::DuplicatePacketAssemblySuppressed { pid });
            }
            report.assembly_suppression_reasons.push(
                if matches!(
                    continuity,
                    crate::ts_core::ContinuityOutcome::Duplicate { .. }
                ) {
                    PipelineAssemblySuppressionReason::DuplicatePacket
                } else {
                    PipelineAssemblySuppressionReason::DuplicatePacketPcrUpdated
                },
            );
        }
        if matches!(
            continuity,
            crate::ts_core::ContinuityOutcome::CounterCollision
        ) {
            if publish_diagnostics {
                self.diagnostic_counters.note_continuity_discontinuity();
                report.diagnostics.push(
                    PipelineDiagnostic::ContinuityCounterCollisionAssemblySuppressed {
                        pid,
                        origin,
                    },
                );
            }
            report
                .assembly_suppression_reasons
                .push(PipelineAssemblySuppressionReason::ContinuityCounterCollision);
        }
        if matches!(continuity, crate::ts_core::ContinuityOutcome::Discontinuity)
            && publish_diagnostics
        {
            self.diagnostic_counters.note_continuity_discontinuity();
            report
                .diagnostics
                .push(PipelineDiagnostic::ContinuityDiscontinuityAssemblyReset { pid, origin });
        }
        if matches!(
            continuity,
            crate::ts_core::ContinuityOutcome::CounterCollision
                | crate::ts_core::ContinuityOutcome::Discontinuity
        ) {
            self.reset_assembly_for_origin_pid(origin, pid);
        }
        if view.payload.is_none() {
            report
                .assembly_suppression_reasons
                .push(PipelineAssemblySuppressionReason::NoPayload);
            if publish_diagnostics {
                report
                    .diagnostics
                    .push(PipelineDiagnostic::NoPayloadAssemblySuppressed { pid });
            }
        }
        report.accepted_packets += 1;
        // 未配送の入力も診断を公開せず、連続したPUSIであることだけは記録済みヘッダーの確定に利用する。
        let recoverable_missed_payload = matches!(
            continuity,
            crate::ts_core::ContinuityOutcome::FirstPacket
                | crate::ts_core::ContinuityOutcome::InOrder
        ) && view.payload.is_some()
            && !view.transport_error_indicator
            && !view.discontinuity_indicator;
        let confirmed_pusi_boundary = recoverable_missed_payload
            && continuity == crate::ts_core::ContinuityOutcome::InOrder
            && view.payload_unit_start;
        // 録画索引の判定は公開診断ではなく正規の連続性結果から導出する。
        // 停止中のRaw経路でも、再送候補が元々不連続だった事実を失わない。
        use crate::ts_core::ContinuityOutcome;
        let record_mode = match continuity {
            _ if view.transport_error_indicator => RecordIndexCommitMode::ResetAndAdvance,
            ContinuityOutcome::CounterCollision => RecordIndexCommitMode::ResetAndAdvance,
            ContinuityOutcome::Duplicate {
                original_counter_gap,
            }
            | ContinuityOutcome::DuplicatePcrUpdated {
                original_counter_gap,
            } => RecordIndexCommitMode::Duplicate {
                reset_before_first_record: original_counter_gap || repeated_boundary,
            },
            ContinuityOutcome::Discontinuity => RecordIndexCommitMode::ResetThenParse,
            _ if explicit_boundary => RecordIndexCommitMode::ResetThenParse,
            _ if confirmed_pusi_boundary => RecordIndexCommitMode::ParseAtConfirmedPusi,
            _ => RecordIndexCommitMode::Parse,
        };
        (report, record_mode, recoverable_missed_payload)
    }

    #[cfg(test)]
    fn inspect_ts_packet<'a>(&self, packet: &'a [u8]) -> Option<ValidatedTsPacket<'a>> {
        Self::validate_packet(packet).ok()
    }

    fn plan_packet_delivery(&self, filters: &[PipelineFilterView]) -> Vec<PipelineDeliveryAction> {
        let mut actions = Vec::new();
        for filter in filters {
            match filter.open_kind {
                PipelineOpenKind::Raw => actions.push(PipelineDeliveryAction::RawPacket {
                    filter_id: filter.filter_id,
                }),
                PipelineOpenKind::Record => {
                    actions.push(PipelineDeliveryAction::DvrMirror {
                        dvr_id: filter.filter_id,
                    });
                    if filter.wants_record_index {
                        actions.push(PipelineDeliveryAction::RecordPacket {
                            filter_id: filter.filter_id,
                        });
                    }
                }
                _ => {}
            }
        }
        actions
    }

    // 入力元・PID・開始状態を照合済みのFilterだけを配送種別ごとに振り分ける。
    // 組立対象は選別済みviewを保持し、IDからraw設定を再検索しない。
    fn plan_selected_ts_packet_report<'a>(
        &self,
        packet: &ValidatedTsPacket<'_>,
        filters: &'a [PipelineFilterView],
        mut allow_assembly: impl FnMut(&PipelineFilterView) -> bool,
    ) -> (
        PipelineReport,
        Vec<&'a PipelineFilterView>,
        Vec<&'a PipelineFilterView>,
    ) {
        let view = packet.view();
        let pid = packet.pid();
        let mut report = PipelineReport {
            accepted_packets: 1,
            ..PipelineReport::default()
        };
        report
            .delivery_actions
            .extend(self.plan_packet_delivery(filters));
        for action in &report.delivery_actions {
            match *action {
                PipelineDeliveryAction::RawPacket { filter_id } => {
                    report
                        .generated_events
                        .push(PipelineGeneratedEvent::DataReady { filter_id });
                }
                PipelineDeliveryAction::RecordPacket { filter_id } => {
                    report
                        .generated_events
                        .push(PipelineGeneratedEvent::Record { filter_id });
                }
                _ => {}
            }
        }
        let mut sections = Vec::new();
        let mut pes = Vec::new();
        // TEI付きpacketはrecord/raw TSへは届かせるが、破損payloadは組立へ渡さない。
        if view.payload.is_some() && !view.transport_error_indicator {
            if view.scrambling_control != 0 {
                if filters.iter().any(|filter| {
                    matches!(
                        filter.open_kind,
                        PipelineOpenKind::Section | PipelineOpenKind::Pes | PipelineOpenKind::Av
                    )
                }) {
                    report.assembly_suppression_reasons.push(
                        PipelineAssemblySuppressionReason::KeylessScrambledWithoutDescrambler,
                    );
                    report
                        .diagnostics
                        .push(PipelineDiagnostic::KeylessScrambledAssemblySuppressed { pid });
                }
            } else {
                for filter in filters {
                    match filter.open_kind {
                        PipelineOpenKind::Section if allow_assembly(filter) => {
                            sections.push(filter)
                        }
                        PipelineOpenKind::Pes | PipelineOpenKind::Av if allow_assembly(filter) => {
                            pes.push(filter);
                        }
                        _ => {}
                    }
                }
                for filter in &sections {
                    report
                        .delivery_actions
                        .push(PipelineDeliveryAction::SectionPayload {
                            filter_id: filter.filter_id,
                        });
                    report
                        .generated_events
                        .push(PipelineGeneratedEvent::Section {
                            filter_id: filter.filter_id,
                            raw: filter.section_raw,
                        });
                }
                for filter in &pes {
                    let filter_id = filter.filter_id;
                    report.delivery_actions.push(match filter.open_kind {
                        PipelineOpenKind::Av => PipelineDeliveryAction::AvPayload { filter_id },
                        _ => PipelineDeliveryAction::PesPayload { filter_id },
                    });
                    report.generated_events.push(PipelineGeneratedEvent::Pes {
                        filter_id,
                        raw: filter.pes_raw,
                    });
                }
            }
        }
        (report, sections, pes)
    }
    pub(crate) fn plan_and_assemble_selected_ts_packet_report_after_preflight(
        &mut self,
        packet: &ValidatedTsPacket<'_>,
        origin: crate::TsInputOrigin,
        filters: &[PipelineFilterView],
        preflight_suppression_reasons: &[PipelineAssemblySuppressionReason],
        input_observation: Option<PacketHeaderObservation>,
    ) -> PipelineReport {
        let view = packet.view();
        let pid = packet.pid();
        let preflight_tei = preflight_suppression_reasons.iter().any(|reason| {
            matches!(
                reason,
                PipelineAssemblySuppressionReason::TransportErrorIndicator
            )
        });
        let preflight_duplicate = preflight_suppression_reasons.iter().any(|reason| {
            matches!(
                reason,
                PipelineAssemblySuppressionReason::DuplicatePacket
                    | PipelineAssemblySuppressionReason::DuplicatePacketPcrUpdated
            )
        });
        let preflight_counter_collision = preflight_suppression_reasons.iter().any(|reason| {
            matches!(
                reason,
                PipelineAssemblySuppressionReason::ContinuityCounterCollision
            )
        });
        // 再送時も組立候補の採否を一度だけ判定し、両出力をその同じviewから生成する。
        let (mut report, section_filters, pes_filters) =
            self.plan_selected_ts_packet_report(packet, filters, |filter| {
                if preflight_tei || (!preflight_duplicate && !preflight_counter_collision) {
                    return true;
                }
                if preflight_counter_collision {
                    return false;
                }
                // 停止中にその入力を失ったassemblerだけが再送を受理する。
                let key = (origin, pid, filter.filter_id);
                match filter.open_kind {
                    PipelineOpenKind::Section => !self
                        .section_assemblers
                        .get(&key)
                        .is_some_and(|state| !state.missed_candidate),
                    PipelineOpenKind::Pes | PipelineOpenKind::Av => !self
                        .pes_assemblers
                        .get(&key)
                        .is_some_and(|state| !state.missed_candidate),
                    _ => false,
                }
            });
        if view.transport_error_indicator || preflight_tei {
            self.reset_assembly_for_origin_pid(origin, pid);
            return report;
        }
        if (preflight_duplicate || preflight_counter_collision)
            && section_filters.is_empty()
            && pes_filters.is_empty()
        {
            return report;
        }
        let Some(payload) = view.payload else {
            return report;
        };
        if view.scrambling_control != 0 {
            if report
                .assembly_suppression_reasons
                .contains(&PipelineAssemblySuppressionReason::KeylessScrambledWithoutDescrambler)
            {
                self.reset_assembly_for_origin_pid(origin, pid);
            }
            return report;
        }

        if !section_filters.is_empty() {
            let section_already_assembled = preflight_duplicate
                && self
                    .section_assemblers
                    .range((origin, pid, i32::MIN)..=(origin, pid, i32::MAX))
                    .any(|(_, state)| !state.missed_candidate);
            let section_generation = if view.payload_unit_start && !section_already_assembled {
                self.bump_section_generation(origin, pid)
            } else {
                Some(self.current_section_generation(origin, pid))
            };
            if let Some(section_generation) = section_generation {
                for filter in section_filters {
                    let filter_id = filter.filter_id;
                    let raw = filter.section_raw;
                    let outcome = self.assemble_section_for_filter(
                        origin,
                        pid,
                        filter_id,
                        raw,
                        view.payload_unit_start,
                        payload,
                    );
                    if outcome.has_drop_or_discard() {
                        report.dropped_packets += 1;
                        report.drop_reasons.push(PipelineDropReason::AssemblyDrop);
                        report
                            .diagnostics
                            .push(PipelineDiagnostic::SectionAssemblyDrop { pid });
                    }
                    for section in outcome.sections {
                        report
                            .generated_events
                            .push(PipelineGeneratedEvent::SectionPayloadReady {
                                filter_id,
                                pid,
                                generation: section_generation,
                                raw,
                                bytes: section,
                            });
                    }
                }
            } else {
                report.dropped_packets += 1;
                report
                    .drop_reasons
                    .push(PipelineDropReason::SectionGenerationOverflow);
                report
                    .diagnostics
                    .push(PipelineDiagnostic::SectionGenerationOverflow {
                        pid,
                        filter_ids: section_filters
                            .iter()
                            .map(|filter| filter.filter_id)
                            .collect(),
                    });
                report.delivery_actions.retain(|action| {
                    !matches!(action, PipelineDeliveryAction::SectionPayload { .. })
                });
                self.reset_assembly_for_origin_pid(origin, pid);
            }
        } else if !preflight_duplicate
            && !self
                .section_assemblers
                .range((origin, pid, i32::MIN)..=(origin, pid, i32::MAX))
                .any(|(_, state)| state.missed_candidate)
        {
            self.drop_generations_for_pid_origin(origin, pid, true, false);
        }

        if !pes_filters.is_empty() {
            let pes_already_assembled = preflight_duplicate
                && self
                    .pes_assemblers
                    .range((origin, pid, i32::MIN)..=(origin, pid, i32::MAX))
                    .any(|(_, state)| !state.missed_candidate);
            let pes_generation = if view.payload_unit_start && !pes_already_assembled {
                self.bump_pes_generation(origin, pid)
            } else {
                Some(self.current_pes_generation(origin, pid))
            };
            let Some(pes_generation) = pes_generation else {
                report.dropped_packets += 1;
                report
                    .drop_reasons
                    .push(PipelineDropReason::PesGenerationOverflow);
                report
                    .diagnostics
                    .push(PipelineDiagnostic::PesGenerationOverflow {
                        pid,
                        filter_ids: pes_filters.iter().map(|filter| filter.filter_id).collect(),
                    });
                report.delivery_actions.retain(|action| {
                    !matches!(
                        action,
                        PipelineDeliveryAction::PesPayload { .. }
                            | PipelineDeliveryAction::AvPayload { .. }
                    )
                });
                self.reset_assembly_for_origin_pid(origin, pid);
                return report;
            };
            let observation = input_observation.map(|input| PesPacketObservation {
                input,
                // 組立へ渡すsliceは検証済み処理後TSのpayloadそのもの。組立内部の判定は既存の破棄理由が正本。
                processed: PacketHeaderObservation::from_validated(packet),
            });
            for filter in pes_filters {
                let filter_id = filter.filter_id;
                let av = filter.open_kind == PipelineOpenKind::Av;
                let mut packets = self
                    .assemble_pes_for_filter(origin, filter_id, view, payload, observation, av)
                    .into_iter();
                let raw = !av && filter.pes_raw;
                let packet_event = |packet| PipelineGeneratedEvent::PesPacketReady {
                    filter_id,
                    pid,
                    generation: pes_generation,
                    raw,
                    packet,
                };
                if let Some(state) = self.pes_assemblers.get_mut(&(origin, pid, filter_id)) {
                    let mut counted_drop = false;
                    let mut overflow = false;
                    let mut allocation_failed = false;
                    let mut emitted = 0;
                    while let Some(drop) = state.take_drop_diagnostic() {
                        let reason = drop.reason;
                        let before = drop.completed_before.saturating_sub(emitted);
                        report
                            .generated_events
                            .extend(packets.by_ref().take(before).map(packet_event));
                        emitted = drop.completed_before;
                        if av && reason.invalidates_timestamp() {
                            report
                                .generated_events
                                .push(PipelineGeneratedEvent::PesAssemblyGap { filter_id });
                        }
                        counted_drop |= reason.counts_against_delivery();
                        overflow |= matches!(
                            reason,
                            PesDropReason::OversizedPes | PesDropReason::AllocationFailed
                        );
                        allocation_failed |= reason == PesDropReason::AllocationFailed;
                        report
                            .diagnostics
                            .push(PipelineDiagnostic::PesAssemblerDrop {
                                pid,
                                filter_id,
                                reason,
                                drop_generation: drop.generation,
                                boundary: drop.boundary,
                            });
                    }
                    if state.take_drop_generation_saturation() {
                        // 診断先の書き込み失敗でPES配送を止めない。
                        let _ = writeln!(
                            std::io::stderr(),
                            "diagnostic_counter_saturated counter=pes_drop_generation owner=PesAssembler pid={pid:?} filter_id={filter_id} origin={origin:?}"
                        );
                    }
                    if counted_drop {
                        report.dropped_packets += 1;
                        report.drop_reasons.push(if overflow {
                            PipelineDropReason::PesAssemblerOverflow
                        } else {
                            PipelineDropReason::AssemblyDrop
                        });
                        if allocation_failed {
                            report
                                .generated_events
                                .push(PipelineGeneratedEvent::FilterStatus {
                                    filter_id,
                                    status: crate::runtime::FilterStatusEvent::Overflow,
                                });
                        }
                    }
                }
                report.generated_events.extend(packets.map(packet_event));
            }
        } else if !preflight_duplicate
            && !self
                .pes_assemblers
                .range((origin, pid, i32::MIN)..=(origin, pid, i32::MAX))
                .any(|(_, state)| state.missed_candidate)
        {
            self.drop_generations_for_pid_origin(origin, pid, false, true);
        }

        report
    }

    pub fn configure_filter(
        &mut self,
        filter_id: i32,
        config: FilterPipelineConfig,
    ) -> Result<(), PipelineError> {
        self.clear_filter_state(filter_id);
        if let Some(settings) = config.record_index {
            self.record_index_settings.insert(filter_id, settings);
            self.record_event_states
                .insert(filter_id, RecordEventState::default());
        } else {
            self.record_index_settings.remove(&filter_id);
            self.record_event_states.remove(&filter_id);
        }
        Ok(())
    }
    pub fn start_filter(&mut self, _filter_id: i32) -> Result<(), PipelineError> {
        Ok(())
    }
    pub fn stop_filter(&mut self, _filter_id: i32) -> Result<(), PipelineError> {
        Ok(())
    }
    pub fn remove_filter(&mut self, filter_id: i32) -> Result<(), PipelineError> {
        self.clear_filter_state(filter_id);
        self.record_event_states.remove(&filter_id);
        self.record_index_settings.remove(&filter_id);
        Ok(())
    }
    pub fn clear_filter_state(&mut self, filter_id: i32) {
        self.section_assemblers
            .retain(|(_, _, stored_filter_id), _| *stored_filter_id != filter_id);
        self.pes_assemblers
            .retain(|(_, _, stored_filter_id), _| *stored_filter_id != filter_id);
    }

    pub(crate) fn record_index_events_after_record_commit(
        &mut self,
        filter_id: i32,
        packet: &ValidatedTsPacket<'_>,
        byte_number: u64,
        origin: crate::TsInputOrigin,
        mode: RecordIndexCommitMode,
    ) -> (Vec<PipelineGeneratedEvent>, Vec<PipelineDiagnostic>) {
        let Some(settings) = self.record_index_settings.get(&filter_id) else {
            return (Vec::new(), Vec::new());
        };
        let state = self.record_event_states.entry(filter_id).or_default();
        let duplicate = matches!(mode, RecordIndexCommitMode::Duplicate { .. });
        let duplicate_already_committed = duplicate && state.duplicate_already_committed(origin);
        state.note_committed_origin(origin, duplicate);
        let (mut data, malformed) = match mode {
            RecordIndexCommitMode::Duplicate { .. } if duplicate_already_committed => {
                state.note_committed_retransmission(packet.view().scrambling_control());
                (Vec::new(), Vec::new())
            }
            RecordIndexCommitMode::ResetAndAdvance => {
                state.reset_partial_state();
                (
                    state.take_pending_start_index().into_iter().collect(),
                    Vec::new(),
                )
            }
            _ => {
                if matches!(
                    mode,
                    RecordIndexCommitMode::ResetThenParse
                        | RecordIndexCommitMode::Duplicate {
                            reset_before_first_record: true
                        }
                ) {
                    state.reset_partial_state();
                }
                build_ts_record_event_data_from_validated(
                    packet,
                    byte_number,
                    settings.ts_index_mask,
                    settings.sc_index_type,
                    settings.sc_index_mask,
                    state,
                )
            }
        };
        let ready_sc = state.take_ready_sc_indexes(packet.pid(), settings.sc_index_type);
        if !ready_sc.is_empty() {
            data.extend(ready_sc);
            data.sort_unstable_by_key(|event| event.byte_number);
        }
        let diagnostics = malformed
            .into_iter()
            .map(|reason| PipelineDiagnostic::RecordIndexPesHeaderRejected {
                pid: packet.pid(),
                filter_id,
                reason,
            })
            .collect();
        (
            data.into_iter()
                .map(|data| PipelineGeneratedEvent::RecordIndex { filter_id, data })
                .collect(),
            diagnostics,
        )
    }

    pub(crate) fn note_uncommitted_record_input(
        &mut self,
        filter_id: i32,
        pid: PacketPid,
        origin: crate::TsInputOrigin,
        confirmed_pusi_boundary: bool,
        recoverable_missed_payload: bool,
    ) -> Option<PipelineDiagnostic> {
        if let (Some(state), Some(settings)) = (
            self.record_event_states.get_mut(&filter_id),
            self.record_index_settings.get(&filter_id),
        ) {
            return state
                .note_uncommitted_input(
                    origin,
                    confirmed_pusi_boundary,
                    recoverable_missed_payload,
                    settings.sc_index_type,
                    settings.sc_index_mask,
                )
                .map(|reason| PipelineDiagnostic::RecordIndexPesHeaderRejected {
                    pid,
                    filter_id,
                    reason,
                });
        }
        None
    }

    pub(crate) fn reset_record_input_boundary(&mut self, filter_id: i32) {
        if let Some(state) = self.record_event_states.get_mut(&filter_id) {
            state.reset_input_boundary();
        }
    }

    pub(crate) fn clear_record_index_parser(&mut self, filter_id: i32) {
        if let Some(state) = self.record_event_states.get_mut(&filter_id) {
            state.clear_parser_preserving_receipt();
        }
    }

    // 復元で失ってはならない入力・組立・録画解析の実状態。設定値は復元対象なので含めない。
    pub(crate) fn same_input_history_for_rollback(&self, saved: &Self) -> bool {
        self.section_assemblers == saved.section_assemblers
            && self.pes_assemblers == saved.pes_assemblers
            && self.section_assembler_generations == saved.section_assembler_generations
            && self.pes_assembler_generations == saved.pes_assembler_generations
            && self.continuity_trackers == saved.continuity_trackers
            && self.record_event_states == saved.record_event_states
            && self.resync == saved.resync
    }

    pub(crate) fn restore_for_rollback(&mut self, mut saved: Self) {
        // 診断累計は入力履歴や設定の復元と独立して現行値を保持する。
        saved.diagnostic_counters = self.diagnostic_counters;
        *self = saved;
    }

    pub(crate) fn raw_output_upstream_origin(
        &self,
        output: crate::TsInputOrigin,
    ) -> Option<crate::TsInputOrigin> {
        self.continuity_trackers
            .get(&output)
            .and_then(|state| state.upstream_origin)
    }

    pub(crate) fn note_raw_output_upstream_origin(
        &mut self,
        output: crate::TsInputOrigin,
        upstream: crate::TsInputOrigin,
    ) {
        self.continuity_trackers
            .entry(output)
            .or_default()
            .upstream_origin = Some(upstream);
    }

    pub(crate) fn reset_origin(&mut self, origin: crate::TsInputOrigin) {
        self.section_assemblers
            .retain(|(stored_origin, _, _), _| *stored_origin != origin);
        self.pes_assemblers
            .retain(|(stored_origin, _, _), _| *stored_origin != origin);
        self.section_assembler_generations
            .retain(|(stored_origin, _), _| *stored_origin != origin);
        self.pes_assembler_generations
            .retain(|(stored_origin, _), _| *stored_origin != origin);
        self.continuity_trackers.remove(&origin);
        for state in self.record_event_states.values_mut() {
            state.reset_if_origin(origin);
        }
    }

    pub(crate) fn defer_missed_assembly_for_filter(
        &mut self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
        filter_id: i32,
    ) -> bool {
        let key = (origin, pid, filter_id);
        if let Some(state) = self.section_assemblers.get_mut(&key) {
            state.missed_candidate = true;
            true
        } else if let Some(state) = self.pes_assemblers.get_mut(&key) {
            state.missed_candidate = true;
            true
        } else {
            false
        }
    }

    pub(crate) fn expire_missed_assembly_for_filter(
        &mut self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
        filter_id: i32,
    ) -> bool {
        let key = (origin, pid, filter_id);
        let missed = self
            .section_assemblers
            .get(&key)
            .is_some_and(|state| state.missed_candidate)
            || self
                .pes_assemblers
                .get(&key)
                .is_some_and(|state| state.missed_candidate);
        if missed {
            self.discard_assembly_for_filter(origin, pid, filter_id);
        }
        missed
    }

    pub(crate) fn discard_assembly_for_filter(
        &mut self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
        filter_id: i32,
    ) {
        self.section_assemblers.remove(&(origin, pid, filter_id));
        self.pes_assemblers.remove(&(origin, pid, filter_id));
    }

    pub(crate) fn reset_assembly_for_origin_pid(
        &mut self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
    ) {
        // discontinuity は対象 PID の section/PES assembler だけを破棄する。
        // 無関係な PID の途中 section/PES を同一 origin というだけで破棄してはならない。
        self.section_assemblers
            .retain(|(stored_origin, stored_pid, _), _| {
                *stored_origin != origin || *stored_pid != pid
            });
        self.pes_assemblers
            .retain(|(stored_origin, stored_pid, _), _| {
                *stored_origin != origin || *stored_pid != pid
            });
        self.section_assembler_generations
            .retain(|(stored_origin, stored_pid), _| {
                *stored_origin != origin || *stored_pid != pid
            });
        self.pes_assembler_generations
            .retain(|(stored_origin, stored_pid), _| {
                *stored_origin != origin || *stored_pid != pid
            });
    }

    pub(crate) fn reset_continuity_pid(&mut self, origin: crate::TsInputOrigin, pid: PacketPid) {
        self.continuity_trackers
            .entry(origin)
            .or_default()
            .reset_pid(pid);
    }

    fn check_continuity(
        &mut self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
        continuity_counter: u8,
        has_payload: bool,
        packet: &[u8; TS_PACKET_SIZE],
    ) -> crate::ts_core::ContinuityOutcome {
        self.continuity_trackers.entry(origin).or_default().observe(
            pid,
            continuity_counter,
            has_payload,
            packet,
        )
    }

    pub(crate) fn assemble_section_for_filter(
        &mut self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
        filter_id: i32,
        raw: bool,
        payload_unit_start: bool,
        payload: &[u8],
    ) -> crate::sections::SectionPushOutcome {
        let state = self
            .section_assemblers
            .entry((origin, pid, filter_id))
            .or_default();
        state.missed_candidate = false;
        state.push_payload_with_outcome_policy(payload_unit_start, payload, !raw)
    }

    pub(crate) fn assemble_pes_for_filter(
        &mut self,
        origin: crate::TsInputOrigin,
        filter_id: i32,
        view: TsPacketView<'_>,
        payload: &[u8],
        observation: Option<PesPacketObservation>,
        av: bool,
    ) -> Vec<crate::ts_core::PesPacket> {
        let state = self
            .pes_assemblers
            .entry((origin, view.pid, filter_id))
            .or_default();
        state.missed_candidate = false;
        state.push_observed(view.pid, view.payload_unit_start, payload, av, observation)
    }

    pub(crate) fn drop_generations_for_pid_origin(
        &mut self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
        section: bool,
        pes: bool,
    ) {
        if section {
            self.section_assembler_generations
                .retain(|(stored_origin, stored_pid), _| {
                    !(*stored_origin == origin && *stored_pid == pid)
                });
        }
        if pes {
            self.pes_assembler_generations
                .retain(|(stored_origin, stored_pid), _| {
                    !(*stored_origin == origin && *stored_pid == pid)
                });
        }
    }

    pub(crate) fn current_section_generation(
        &self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
    ) -> u64 {
        self.section_assembler_generations
            .get(&(origin, pid))
            .copied()
            .unwrap_or(PIPELINE_GENERATION_INITIAL)
    }

    pub(crate) fn current_pes_generation(
        &self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
    ) -> u64 {
        self.pes_assembler_generations
            .get(&(origin, pid))
            .copied()
            .unwrap_or(PIPELINE_GENERATION_INITIAL)
    }

    pub(crate) fn bump_section_generation(
        &mut self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
    ) -> Option<u64> {
        let generation = self
            .section_assembler_generations
            .entry((origin, pid))
            .or_insert(0);
        let next = generation.checked_add(1)?;
        *generation = next;
        Some(next)
    }

    pub(crate) fn bump_pes_generation(
        &mut self,
        origin: crate::TsInputOrigin,
        pid: PacketPid,
    ) -> Option<u64> {
        let generation = self
            .pes_assembler_generations
            .entry((origin, pid))
            .or_insert(0);
        let next = generation.checked_add(1)?;
        *generation = next;
        Some(next)
    }

    pub(crate) fn clear_filter_state_after_flush(&mut self, filter_id: i32) {
        // Filter単独flushは入力元の再送候補を失効しない。
        // 既存assemblerの解析断片だけを消し、候補の受理有無を維持する。
        for ((_, _, id), state) in &mut self.section_assemblers {
            if *id == filter_id {
                state.inner = Default::default();
            }
        }
        for ((_, _, id), state) in &mut self.pes_assemblers {
            if *id == filter_id {
                state.inner = Default::default();
            }
        }
        self.clear_record_index_parser(filter_id);
    }

    pub(crate) fn clear_filter_state_for_source_boundary(&mut self, filter_id: i32) {
        self.clear_filter_state(filter_id);
        self.reset_record_input_boundary(filter_id);
    }

    pub(crate) fn prepare_boundary(&self) -> (Self, PipelineResetReport) {
        let residual = self.resync.clone().drain_for_boundary();
        let prepared = Self {
            record_event_states: self
                .record_event_states
                .iter()
                .map(|(id, state)| (*id, state.input_boundary_state()))
                .collect(),
            record_index_settings: self.record_index_settings.clone(),
            diagnostic_counters: self.diagnostic_counters,
            ..Self::default()
        };
        (
            prepared,
            PipelineResetReport {
                cleared: true,
                residual_packets: residual.packets.len(),
                residual_malformed_bytes: residual.malformed_bytes,
            },
        )
    }
}

#[derive(Debug, Default, Clone, Eq, PartialEq)]
pub struct PipelineResetReport {
    pub cleared: bool,
    pub residual_packets: usize,
    pub residual_malformed_bytes: usize,
}

#[cfg(test)]
mod test_support {
    use super::*;

    fn selected_filters(
        packet: &ValidatedTsPacket<'_>,
        origin: crate::TsInputOrigin,
        filters: &[PipelineFilterView],
    ) -> Vec<PipelineFilterView> {
        filters
            .iter()
            .copied()
            .filter(|filter| filter.accepts_packet_pid_from_origin(packet.pid(), origin))
            .collect()
    }

    impl PacketPipeline {
        // 単体試験は候補一覧の選別も含めて従来の入力条件を検証する。
        pub(super) fn plan_ts_packet_report(
            &self,
            packet: &ValidatedTsPacket<'_>,
            origin: crate::TsInputOrigin,
            filters: &[PipelineFilterView],
        ) -> PipelineReport {
            self.plan_selected_ts_packet_report(
                packet,
                &selected_filters(packet, origin, filters),
                |_| true,
            )
            .0
        }

        pub(super) fn plan_and_assemble_ts_packet_report_after_preflight(
            &mut self,
            packet: &ValidatedTsPacket<'_>,
            origin: crate::TsInputOrigin,
            filters: &[PipelineFilterView],
            preflight_suppression_reasons: &[PipelineAssemblySuppressionReason],
            input_observation: Option<PacketHeaderObservation>,
        ) -> PipelineReport {
            self.plan_and_assemble_selected_ts_packet_report_after_preflight(
                packet,
                origin,
                &selected_filters(packet, origin, filters),
                preflight_suppression_reasons,
                input_observation,
            )
        }

        pub(crate) fn remove_section_for_filter_ids_origin_pid(
            &mut self,
            origin: crate::TsInputOrigin,
            pid: PacketPid,
            filter_ids: &[i32],
        ) {
            self.section_assemblers
                .retain(|(stored_origin, stored_pid, filter_id), _| {
                    !(*stored_origin == origin
                        && *stored_pid == pid
                        && filter_ids.iter().any(|id| id == filter_id))
                });

            self.section_assembler_generations
                .retain(|(stored_origin, stored_pid), _| {
                    !(*stored_origin == origin && *stored_pid == pid)
                });
        }

        pub(crate) fn remove_pes_for_filter_ids_origin_pid(
            &mut self,
            origin: crate::TsInputOrigin,
            pid: PacketPid,
            filter_ids: &[i32],
        ) {
            self.pes_assemblers
                .retain(|(stored_origin, stored_pid, filter_id), _| {
                    !(*stored_origin == origin
                        && *stored_pid == pid
                        && filter_ids.iter().any(|id| id == filter_id))
                });

            self.pes_assembler_generations
                .retain(|(stored_origin, stored_pid), _| {
                    !(*stored_origin == origin && *stored_pid == pid)
                });
        }

        pub(crate) fn test_seed_section_for_pid(
            &mut self,
            origin: crate::TsInputOrigin,
            pid: PacketPid,
            filter_id: i32,
        ) {
            self.section_assemblers
                .entry((origin, pid, filter_id))
                .or_default();
        }

        pub(crate) fn test_seed_pes_for_pid(
            &mut self,
            origin: crate::TsInputOrigin,
            pid: PacketPid,
            filter_id: i32,
        ) {
            self.pes_assemblers
                .entry((origin, pid, filter_id))
                .or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validator_rejects_missing_sync_byte() {
        let mut packet = [0u8; TS_PACKET_SIZE];
        packet[0] = 0x00;
        assert_eq!(
            TsPacketView::validate(&packet).unwrap_err(),
            TsPacketValidationError::MissingSyncByte
        );
    }

    #[test]
    fn validator_rejects_wrong_ts_packet_lengths() {
        let packet_187 = [0x47u8; TS_PACKET_SIZE - 1];
        let packet_189 = [0x47u8; TS_PACKET_SIZE + 1];
        assert_eq!(
            TsPacketView::validate(&packet_187).unwrap_err(),
            TsPacketValidationError::WrongLength
        );
        assert_eq!(
            TsPacketView::validate(&packet_189).unwrap_err(),
            TsPacketValidationError::WrongLength
        );
    }

    #[test]
    fn validator_rejects_reserved_adaptation_control() {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x00;
        packet[2] = 0x20;
        packet[3] = 0x00;
        assert_eq!(
            TsPacketView::validate(&packet).unwrap_err(),
            TsPacketValidationError::InvalidAdaptationControl
        );
    }

    #[test]
    fn validator_rejects_adaptation_length_past_packet_end() {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x00;
        packet[2] = 0x20;
        packet[3] = 0x30;
        packet[4] = 184;
        assert_eq!(
            TsPacketView::validate(&packet).unwrap_err(),
            TsPacketValidationError::InvalidAdaptationLength
        );
    }

    #[test]
    fn adaptation_only_packet_has_no_payload() {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x00;
        packet[2] = 0x20;
        packet[3] = 0x20;
        packet[4] = 183;
        packet[5] = 0x00;
        let packet = PacketPipeline::validate_packet(&packet).unwrap();
        assert!(packet.view().payload().is_none());
    }

    #[test]
    fn discontinuity_indicator_is_exposed() {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x00;
        packet[2] = 0x20;
        packet[3] = 0x30;
        packet[4] = 1;
        packet[5] = 0x80;
        let packet = PacketPipeline::validate_packet(&packet).unwrap();
        assert!(packet.view().discontinuity_indicator());
    }

    fn adaptation_packet_with_flags(flags: u8, body: &[u8]) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x00;
        packet[2] = 0x20;
        packet[3] = 0x30;
        packet[4] = (1 + body.len()) as u8;
        packet[5] = flags;
        packet[6..6 + body.len()].copy_from_slice(body);
        packet
    }

    #[test]
    fn validator_rejects_short_pcr_field() {
        let packet = adaptation_packet_with_flags(0x10, &[0; 5]);
        assert_eq!(
            TsPacketView::validate(&packet).unwrap_err(),
            TsPacketValidationError::InvalidAdaptationLength
        );
    }

    #[test]
    fn validator_rejects_short_opcr_field() {
        let packet = adaptation_packet_with_flags(0x08, &[0; 5]);
        assert_eq!(
            TsPacketView::validate(&packet).unwrap_err(),
            TsPacketValidationError::InvalidAdaptationLength
        );
    }

    #[test]
    fn validator_rejects_missing_splice_countdown() {
        let packet = adaptation_packet_with_flags(0x04, &[]);
        assert_eq!(
            TsPacketView::validate(&packet).unwrap_err(),
            TsPacketValidationError::InvalidAdaptationLength
        );
    }

    #[test]
    fn validator_rejects_private_data_length_past_end() {
        let packet = adaptation_packet_with_flags(0x02, &[3, 0xaa]);
        assert_eq!(
            TsPacketView::validate(&packet).unwrap_err(),
            TsPacketValidationError::InvalidAdaptationLength
        );
    }

    #[test]
    fn validator_rejects_extension_length_past_end() {
        let packet = adaptation_packet_with_flags(0x01, &[2, 0xaa]);
        assert_eq!(
            TsPacketView::validate(&packet).unwrap_err(),
            TsPacketValidationError::InvalidAdaptationLength
        );
    }

    #[test]
    fn validator_accepts_valid_pcr_opcr_private_and_extension_fields() {
        let mut body = Vec::new();
        body.extend_from_slice(&[0, 0, 0, 0, 0x80, 0]); // PCR
        body.extend_from_slice(&[0, 0, 0, 0, 0x80, 0]); // OPCR
        body.push(0x7f); // splice_countdown
        body.extend_from_slice(&[2, 0xaa, 0xbb]); // private data
        body.extend_from_slice(&[1, 0xcc]); // extension
        let packet = adaptation_packet_with_flags(0x1f, &body);
        let packet = PacketPipeline::validate_packet(&packet).unwrap();
        let view = packet.view();
        assert!(view.pcr_flag());
        assert!(view.opcr_flag());
        assert!(view.splicing_point_flag());
        assert!(view.private_data_flag());
        assert!(view.adaptation_extension_flag());
    }

    #[test]
    fn plan_report_keeps_av_payload_action_distinct_from_pes() {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x41;
        packet[2] = 0x00;
        packet[3] = 0x10;
        let view = PacketPipeline::validate_packet(&packet).unwrap();
        let filters = [
            PipelineFilterView {
                filter_id: 1,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind: PipelineOpenKind::Pes,
                section_raw: false,
                pes_raw: false,
                wants_record_index: false,
            },
            PipelineFilterView {
                filter_id: 2,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind: PipelineOpenKind::Av,
                section_raw: false,
                pes_raw: false,
                wants_record_index: false,
            },
        ];
        let report = PacketPipeline::default().plan_ts_packet_report(
            &view,
            crate::TsInputOrigin::frontend(1),
            &filters,
        );
        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::PesPayload { filter_id: 1 }));
        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::AvPayload { filter_id: 2 }));
    }

    #[test]
    fn source_filter_origin_delivers_to_matching_record_sink() {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x41;
        packet[2] = 0x00;
        packet[3] = 0x10;
        let view = PacketPipeline::validate_packet(&packet).unwrap();
        let filters = [
            PipelineFilterView {
                filter_id: 20,
                tpid: Some(0x0100),
                started: true,
                source_filter: Some((10, 1)),
                open_kind: PipelineOpenKind::Record,
                section_raw: false,
                pes_raw: false,
                wants_record_index: true,
            },
            PipelineFilterView {
                filter_id: 21,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind: PipelineOpenKind::Record,
                section_raw: false,
                pes_raw: false,
                wants_record_index: true,
            },
        ];
        let origin = crate::TsInputOrigin::SourceFilter {
            source_filter_id: 10,
            source_filter_generation: 1,
        };

        let report = PacketPipeline::default().plan_ts_packet_report(&view, origin, &filters);

        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::RecordPacket { filter_id: 20 }));
        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::DvrMirror { dvr_id: 20 }));
        assert!(!report
            .delivery_actions
            .contains(&PipelineDeliveryAction::RecordPacket { filter_id: 21 }));
    }

    #[test]
    fn plan_report_generates_callback_event_kinds_for_delivery_actions() {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x41;
        packet[2] = 0x00;
        packet[3] = 0x10;
        let view = PacketPipeline::validate_packet(&packet).unwrap();
        let filters = [
            PipelineFilterView {
                filter_id: 10,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind: PipelineOpenKind::Raw,
                section_raw: false,
                pes_raw: false,
                wants_record_index: false,
            },
            PipelineFilterView {
                filter_id: 11,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind: PipelineOpenKind::Section,
                section_raw: false,
                pes_raw: false,
                wants_record_index: false,
            },
            PipelineFilterView {
                filter_id: 12,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind: PipelineOpenKind::Pes,
                section_raw: false,
                pes_raw: false,
                wants_record_index: false,
            },
        ];
        let report = PacketPipeline::default().plan_ts_packet_report(
            &view,
            crate::TsInputOrigin::frontend(1),
            &filters,
        );
        assert!(report
            .generated_events
            .contains(&PipelineGeneratedEvent::DataReady { filter_id: 10 }));
        assert!(report
            .generated_events
            .contains(&PipelineGeneratedEvent::Section {
                filter_id: 11,
                raw: false
            }));
        assert!(report
            .generated_events
            .contains(&PipelineGeneratedEvent::Pes {
                filter_id: 12,
                raw: false
            }));
    }
}

#[cfg(test)]
mod adaptation_payload_boundary_tests {
    use super::*;
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    fn packet_with_discontinuity(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        packet[2] = pid as u8;
        packet[3] = 0x30 | (cc & 0x0f);
        packet[4] = 1;
        packet[5] = 0x80;
        packet
    }

    #[test]
    fn discontinuity_resets_only_target_pid_section() {
        let origin = crate::TsInputOrigin::frontend(1);
        let pid = 0x0100u16;
        let other_pid = 0x0101i32;
        let pid_key = PacketPid::from_test_pid(pid as i32);
        let other_pid_key = PacketPid::from_test_pid(other_pid);
        let mut pipeline = PacketPipeline::default();
        pipeline.test_seed_section_for_pid(origin, pid_key, 10);
        pipeline.test_seed_section_for_pid(origin, other_pid_key, 12);

        let packet = packet_with_discontinuity(pid, 0);
        let report = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );

        assert_eq!(report.accepted_packets, 1);
        assert!(!pipeline
            .section_assemblers
            .contains_key(&(origin, pid_key, 10)));
        assert!(pipeline
            .section_assemblers
            .contains_key(&(origin, other_pid_key, 12)));
    }

    #[test]
    fn discontinuity_resets_only_target_pid_pes() {
        let origin = crate::TsInputOrigin::frontend(1);
        let pid = 0x0100u16;
        let other_pid = 0x0101i32;
        let pid_key = PacketPid::from_test_pid(pid as i32);
        let other_pid_key = PacketPid::from_test_pid(other_pid);
        let mut pipeline = PacketPipeline::default();
        pipeline.test_seed_pes_for_pid(origin, pid_key, 11);
        pipeline.test_seed_pes_for_pid(origin, other_pid_key, 13);

        let packet = packet_with_discontinuity(pid, 0);
        let report = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );

        assert_eq!(report.accepted_packets, 1);
        assert!(!pipeline.pes_assemblers.contains_key(&(origin, pid_key, 11)));
        assert!(pipeline
            .pes_assemblers
            .contains_key(&(origin, other_pid_key, 13)));
    }

    #[test]
    fn discontinuity_resets_only_target_pid_assemblers() {
        let origin = crate::TsInputOrigin::frontend(1);
        let pid = 0x0100u16;
        let other_pid = 0x0101i32;
        let pid_key = PacketPid::from_test_pid(pid as i32);
        let other_pid_key = PacketPid::from_test_pid(other_pid);
        let mut pipeline = PacketPipeline::default();
        pipeline.test_seed_section_for_pid(origin, pid_key, 10);
        pipeline.test_seed_pes_for_pid(origin, pid_key, 11);
        pipeline.test_seed_section_for_pid(origin, other_pid_key, 12);
        pipeline.test_seed_pes_for_pid(origin, other_pid_key, 13);

        let packet = packet_with_discontinuity(pid, 0);
        let report = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );

        assert_eq!(report.accepted_packets, 1);
        assert!(!pipeline
            .section_assemblers
            .contains_key(&(origin, pid_key, 10)));
        assert!(!pipeline.pes_assemblers.contains_key(&(origin, pid_key, 11)));
        assert!(pipeline
            .section_assemblers
            .contains_key(&(origin, other_pid_key, 12)));
        assert!(pipeline
            .pes_assemblers
            .contains_key(&(origin, other_pid_key, 13)));
    }
}

#[cfg(test)]
mod continuity_duplicate_tests {
    use super::*;
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    fn payload_packet(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        packet[2] = pid as u8;
        packet[3] = 0x10 | (cc & 0x0f);
        packet[4] = 0xaa;
        packet
    }

    fn adaptation_only_packet(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        packet[2] = pid as u8;
        packet[3] = 0x20 | (cc & 0x0f);
        packet[4] = 183;
        packet[5] = 0x00;
        packet
    }

    #[test]
    fn rollback_preserves_all_saturated_pipeline_diagnostics() {
        let mut pipeline = PacketPipeline {
            diagnostic_counters: PipelineDiagnosticCounters {
                malformed_ts_packets: u64::MAX - 1,
                tei_packets_observed: u64::MAX - 1,
                duplicate_packets_observed: u64::MAX - 1,
                continuity_discontinuities_observed: u64::MAX - 1,
                counter_saturated: false,
            },
            ..PacketPipeline::default()
        };
        let saved = pipeline.clone();
        for _ in 0..2 {
            pipeline.note_malformed_ts_packet();
            pipeline.diagnostic_counters.note_tei();
            pipeline.diagnostic_counters.note_duplicate();
            pipeline.diagnostic_counters.note_continuity_discontinuity();
            assert!(pipeline.same_input_history_for_rollback(&saved));
            pipeline.restore_for_rollback(saved.clone());
            assert_eq!(
                pipeline.diagnostic_counters(),
                PipelineDiagnosticCounters {
                    malformed_ts_packets: u64::MAX,
                    tei_packets_observed: u64::MAX,
                    duplicate_packets_observed: u64::MAX,
                    continuity_discontinuities_observed: u64::MAX,
                    counter_saturated: true,
                }
            );
        }
    }

    #[test]
    fn source_filter_packets_use_pipeline_drop_and_continuity_rules() {
        let mut tei = payload_packet(0x0100, 0);
        tei[1] |= 0x80;
        let mut tei_pipeline = PacketPipeline::default();
        let tei_report = tei_pipeline.push_ts_packet(
            &tei,
            PipelineInputKind::SourceFilter {
                source_filter_id: -1,
                source_filter_generation: 0,
            },
        );
        assert_eq!(tei_report.accepted_packets, 1);
        assert_eq!(tei_report.dropped_packets, 0);
        assert!(tei_report
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::TransportErrorIndicator));
        assert_eq!(tei_pipeline.diagnostic_counters().tei_packets_observed, 1);

        let mut pipeline = PacketPipeline::default();
        let first = payload_packet(0x0100, 1);
        assert_eq!(
            pipeline
                .push_ts_packet(
                    &first,
                    PipelineInputKind::SourceFilter {
                        source_filter_id: -1,
                        source_filter_generation: 0
                    }
                )
                .accepted_packets,
            1
        );
        let duplicate = pipeline.push_ts_packet(
            &first,
            PipelineInputKind::SourceFilter {
                source_filter_id: -1,
                source_filter_generation: 0,
            },
        );
        assert!(duplicate
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::DuplicatePacket));

        let no_payload = adaptation_only_packet(0x0100, 2);
        let no_payload_report = PacketPipeline::default().push_ts_packet(
            &no_payload,
            PipelineInputKind::SourceFilter {
                source_filter_id: -1,
                source_filter_generation: 0,
            },
        );
        assert!(no_payload_report
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::NoPayload));
    }

    #[test]
    fn counter_collision_keeps_raw_and_record_but_suppresses_semantic_delivery() {
        let origin = crate::TsInputOrigin::frontend(7);
        let first = payload_packet(0x0100, 4);
        let mut changed = first;
        changed[20] ^= 0x01;
        let mut pipeline = PacketPipeline::default();
        let _ = pipeline.push_ts_packet(
            &first,
            PipelineInputKind::Frontend {
                frontend_generation: 7,
            },
        );
        let preflight = pipeline.push_ts_packet(
            &changed,
            PipelineInputKind::Frontend {
                frontend_generation: 7,
            },
        );

        assert!(preflight
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::ContinuityCounterCollision));
        assert!(preflight.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            PipelineDiagnostic::ContinuityCounterCollisionAssemblySuppressed {
                pid,
                origin: diagnostic_origin,
            } if pid.to_i32_for_aidl_boundary() == 0x0100 && *diagnostic_origin == origin
        )));
        let validated = ValidatedTsPacket::validate(&changed).unwrap();
        let filters = [
            PipelineFilterView {
                filter_id: 1,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind: PipelineOpenKind::Raw,
                section_raw: false,
                pes_raw: false,
                wants_record_index: false,
            },
            PipelineFilterView {
                filter_id: 2,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind: PipelineOpenKind::Record,
                section_raw: false,
                pes_raw: false,
                wants_record_index: false,
            },
            PipelineFilterView {
                filter_id: 3,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind: PipelineOpenKind::Section,
                section_raw: false,
                pes_raw: false,
                wants_record_index: false,
            },
        ];
        let report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &validated,
            origin,
            &filters,
            &preflight.assembly_suppression_reasons,
            None,
        );

        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::RawPacket { filter_id: 1 }));
        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::DvrMirror { dvr_id: 2 }));
        assert!(!report.delivery_actions.iter().any(|action| matches!(
            action,
            PipelineDeliveryAction::SectionPayload { .. }
                | PipelineDeliveryAction::PesPayload { .. }
                | PipelineDeliveryAction::AvPayload { .. }
        )));
        assert_eq!(
            pipeline
                .diagnostic_counters()
                .continuity_discontinuities_observed,
            1
        );
    }

    #[test]
    fn continuity_gap_diagnostic_carries_origin_generation() {
        let origin = crate::TsInputOrigin::playback_dvr(9, 11, 0);
        let mut pipeline = PacketPipeline::default();
        let _ = pipeline.push_ts_packet(
            &payload_packet(0x0101, 0),
            PipelineInputKind::PlaybackDvr {
                dvr_id: 9,
                queue_identity: 11,
                queue_epoch: 0,
            },
        );

        let report = pipeline.push_ts_packet(
            &payload_packet(0x0101, 2),
            PipelineInputKind::PlaybackDvr {
                dvr_id: 9,
                queue_identity: 11,
                queue_epoch: 0,
            },
        );

        assert!(report.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            PipelineDiagnostic::ContinuityDiscontinuityAssemblyReset {
                pid,
                origin: diagnostic_origin,
            } if pid.to_i32_for_aidl_boundary() == 0x0101 && *diagnostic_origin == origin
        )));
    }
}

#[cfg(test)]
mod malformed_adaptation_tests {
    use super::*;
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    #[test]
    fn pipeline_report_carries_drop_reasons_and_diagnostics() {
        let wrong_len = [0u8; 3];
        let malformed = PacketPipeline::default().push_ts_packet(
            &wrong_len,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );
        assert_eq!(malformed.accepted_packets, 0);
        assert_eq!(malformed.dropped_packets, 1);
        assert_eq!(malformed.malformed_packets, 1);
        assert!(malformed
            .drop_reasons
            .contains(&PipelineDropReason::MalformedPacket));
        assert!(malformed.diagnostics.iter().any(|diag| matches!(
            diag,
            PipelineDiagnostic::MalformedTsPacket {
                reason: TsPacketValidationError::WrongLength,
            }
        )));

        let mut tei = [0xffu8; TS_PACKET_SIZE];
        tei[0] = 0x47;
        tei[1] = 0x80;
        tei[2] = 0x10;
        tei[3] = 0x10;
        let report = PacketPipeline::default().push_ts_packet(
            &tei,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );
        assert!(report
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::TransportErrorIndicator));
        assert!(report.diagnostics.iter().any(|diag| matches!(
            diag,
            PipelineDiagnostic::TeiAssemblySuppressed { pid } if pid.to_i32_for_aidl_boundary() == 0x10
        )));
    }
}

#[cfg(test)]
mod discontinuity_generation_tests {
    use super::*;
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    fn packet_with_payload(pid: u16, cc: u8, pusi: bool, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        if pusi {
            packet[1] |= 0x40;
        }
        packet[2] = pid as u8;
        let adaptation_len = TS_PACKET_SIZE - 5 - payload.len();
        packet[3] = 0x30 | (cc & 0x0f);
        packet[4] = adaptation_len as u8;
        if adaptation_len > 0 {
            packet[5] = 0;
        }
        let start = 5 + adaptation_len;
        packet[start..start + payload.len()].copy_from_slice(payload);
        packet
    }

    #[test]
    fn prepared_boundary_preserves_original_incomplete_av_and_retains_only_boundary_state() {
        for size in [4_110, 65_550, 2_097_166] {
            let pid = PacketPid::from_test_pid(0x140);
            let origin = crate::TsInputOrigin::frontend(1);
            let mut pipeline = PacketPipeline::default();
            pipeline.note_malformed_ts_packet();
            pipeline
                .configure_filter(
                    20,
                    FilterPipelineConfig {
                        tpid: Some(0x140),
                        raw: false,
                        record_index: Some(RecordIndexSettings {
                            ts_index_mask: 1,
                            sc_index_type: 0,
                            sc_index_mask: 0,
                        }),
                    },
                )
                .unwrap();
            let state = pipeline
                .pes_assemblers
                .entry((origin, pid, 19))
                .or_default();
            let header = [0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0];
            let mut payload = vec![0x5a; size - header.len()];
            let mut first = header.to_vec();
            first.extend(payload.drain(..174));
            assert!(state
                .push_observed(pid, true, &first, true, None)
                .is_empty());
            for chunk in payload.chunks(184) {
                assert!(state
                    .push_observed(pid, false, chunk, true, None)
                    .is_empty());
            }
            let (prepared, report) = pipeline.prepare_boundary();
            assert!(report.cleared);
            assert!(prepared.pes_assemblers.is_empty());
            assert_eq!(
                prepared.record_index_settings,
                pipeline.record_index_settings
            );
            assert_eq!(
                prepared.diagnostic_counters(),
                pipeline.diagnostic_counters()
            );
            assert_eq!(prepared.record_event_states.len(), 1);
            // 取消し後、境界前の未完成PESを最後まで受理する。
            drop(prepared);
            let state = pipeline.pes_assemblers.get_mut(&(origin, pid, 19)).unwrap();
            let emitted =
                state.push_observed(pid, true, &[0, 0, 1, 0xe1, 0, 0, 0x80, 0, 0], true, None);
            assert_eq!(emitted.len(), 1);
            assert_eq!(emitted[0].payload.len(), size - header.len());
            assert!(emitted[0].payload.iter().all(|byte| *byte == 0x5a));
            let (prepared, _) = pipeline.prepare_boundary();
            pipeline = prepared;
            assert!(pipeline.pes_assemblers.is_empty());
        }
    }

    #[test]
    fn raw_section_split_across_ts_packets_emits_one_complete_section_event() {
        let pid = 0x0123u16;
        let filter = PipelineFilterView {
            filter_id: 17,
            tpid: Some(pid as i32),
            started: true,
            source_filter: None,
            open_kind: PipelineOpenKind::Section,
            section_raw: true,
            pes_raw: false,
            wants_record_index: false,
        };
        let section = vec![0x7f, 0x00, 0x05, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
        let mut first_payload = vec![0x00];
        first_payload.extend_from_slice(&section[..4]);
        let first = packet_with_payload(pid, 0, true, &first_payload);
        let second = packet_with_payload(pid, 1, false, &section[4..]);

        let mut pipeline = PacketPipeline::default();
        let first_view = PacketPipeline::validate_packet(&first).unwrap();
        let first_report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &first_view,
            crate::TsInputOrigin::frontend(1),
            &[filter],
            &[],
            None,
        );
        assert!(!first_report
            .generated_events
            .iter()
            .any(|event| matches!(event, PipelineGeneratedEvent::SectionPayloadReady { .. })));

        let second_view = PacketPipeline::validate_packet(&second).unwrap();
        let second_report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &second_view,
            crate::TsInputOrigin::frontend(1),
            &[filter],
            &[],
            None,
        );
        let ready = second_report
            .generated_events
            .iter()
            .filter_map(|event| match event {
                PipelineGeneratedEvent::SectionPayloadReady {
                    filter_id,
                    pid,
                    raw,
                    bytes,
                    ..
                } => Some((
                    *filter_id,
                    pid.to_i32_for_aidl_boundary(),
                    *raw,
                    bytes.clone(),
                )),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(ready, vec![(17, pid as i32, true, section)]);
    }
}

#[cfg(test)]
mod resync_boundary_tests {
    use super::*;

    #[test]
    fn frontend_and_playback_generations_have_independent_continuity_namespaces() {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x41;
        packet[2] = 0x00;
        packet[3] = 0x10;
        let mut pipeline = PacketPipeline::default();

        let first_frontend = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );
        let next_frontend_generation = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 2,
            },
        );
        let duplicate_frontend = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 2,
            },
        );
        let first_playback = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::PlaybackDvr {
                dvr_id: 10,
                queue_identity: 1,
                queue_epoch: 0,
            },
        );
        let other_playback_dvr = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::PlaybackDvr {
                dvr_id: 11,
                queue_identity: 1,
                queue_epoch: 0,
            },
        );

        assert!(first_frontend.assembly_suppression_reasons.is_empty());
        assert!(next_frontend_generation
            .assembly_suppression_reasons
            .is_empty());
        assert!(duplicate_frontend
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::DuplicatePacket));
        assert!(first_playback.assembly_suppression_reasons.is_empty());
        assert!(other_playback_dvr.assembly_suppression_reasons.is_empty());
    }

    #[test]
    fn origin_aware_filter_prune_does_not_remove_other_origin_assemblers() {
        let mut pipeline = PacketPipeline::default();
        let frontend = crate::TsInputOrigin::frontend(1);
        let source = crate::TsInputOrigin::SourceFilter {
            source_filter_id: 42,
            source_filter_generation: 3,
        };
        pipeline.test_seed_section_for_pid(frontend, PacketPid::from_test_pid(0x0100), 7);
        pipeline.test_seed_section_for_pid(source, PacketPid::from_test_pid(0x0100), 7);
        pipeline.test_seed_pes_for_pid(frontend, PacketPid::from_test_pid(0x0100), 8);
        pipeline.test_seed_pes_for_pid(source, PacketPid::from_test_pid(0x0100), 8);

        pipeline.remove_section_for_filter_ids_origin_pid(
            source,
            PacketPid::from_test_pid(0x0100),
            &[7],
        );
        pipeline.remove_pes_for_filter_ids_origin_pid(
            source,
            PacketPid::from_test_pid(0x0100),
            &[8],
        );

        assert!(pipeline.section_assemblers.contains_key(&(
            frontend,
            PacketPid::from_test_pid(0x0100),
            7
        )));
        assert!(!pipeline.section_assemblers.contains_key(&(
            source,
            PacketPid::from_test_pid(0x0100),
            7
        )));
        assert!(pipeline.pes_assemblers.contains_key(&(
            frontend,
            PacketPid::from_test_pid(0x0100),
            8
        )));
        assert!(!pipeline.pes_assemblers.contains_key(&(
            source,
            PacketPid::from_test_pid(0x0100),
            8
        )));
    }

    #[test]
    fn source_filter_origin_keeps_generation_and_assembler_state_separate_from_frontend() {
        let mut pipeline = PacketPipeline::default();
        let frontend = crate::TsInputOrigin::frontend(1);
        let source = crate::TsInputOrigin::SourceFilter {
            source_filter_id: 42,
            source_filter_generation: 0,
        };
        pipeline.test_seed_section_for_pid(frontend, PacketPid::from_test_pid(0x0100), 7);
        pipeline.test_seed_section_for_pid(source, PacketPid::from_test_pid(0x0100), 7);
        pipeline.test_seed_pes_for_pid(frontend, PacketPid::from_test_pid(0x0100), 8);
        pipeline.test_seed_pes_for_pid(source, PacketPid::from_test_pid(0x0100), 8);
        assert_eq!(
            pipeline.bump_section_generation(frontend, PacketPid::from_test_pid(0x0100)),
            Some(1)
        );
        assert_eq!(
            pipeline.bump_section_generation(source, PacketPid::from_test_pid(0x0100)),
            Some(1)
        );

        pipeline.reset_assembly_for_origin_pid(source, PacketPid::from_test_pid(0x0100));

        assert!(pipeline.section_assemblers.contains_key(&(
            frontend,
            PacketPid::from_test_pid(0x0100),
            7
        )));
        assert!(!pipeline.section_assemblers.contains_key(&(
            source,
            PacketPid::from_test_pid(0x0100),
            7
        )));
        assert!(pipeline.pes_assemblers.contains_key(&(
            frontend,
            PacketPid::from_test_pid(0x0100),
            8
        )));
        assert!(!pipeline.pes_assemblers.contains_key(&(
            source,
            PacketPid::from_test_pid(0x0100),
            8
        )));
        assert_eq!(
            pipeline.current_section_generation(frontend, PacketPid::from_test_pid(0x0100)),
            1
        );
        assert_eq!(
            pipeline.current_section_generation(source, PacketPid::from_test_pid(0x0100)),
            0
        );
    }
}

#[cfg(test)]
mod record_raw_passthrough_policy_tests {
    use super::*;
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    fn payload_packet(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x40 | (((pid >> 8) as u8) & 0x1f);
        packet[2] = pid as u8;
        packet[3] = 0x10 | (cc & 0x0f);
        packet[4] = 0x00;
        packet
    }

    fn record_filter(filter_id: i32) -> PipelineFilterView {
        PipelineFilterView {
            filter_id,
            tpid: Some(0x0100),
            started: true,
            source_filter: None,
            open_kind: PipelineOpenKind::Record,
            section_raw: false,
            pes_raw: false,
            wants_record_index: true,
        }
    }

    fn section_filter(filter_id: i32) -> PipelineFilterView {
        PipelineFilterView {
            filter_id,
            tpid: Some(0x0100),
            started: true,
            source_filter: None,
            open_kind: PipelineOpenKind::Section,
            section_raw: false,
            pes_raw: false,
            wants_record_index: false,
        }
    }

    fn raw_filter(filter_id: i32) -> PipelineFilterView {
        PipelineFilterView {
            filter_id,
            tpid: Some(0x0100),
            started: true,
            source_filter: None,
            open_kind: PipelineOpenKind::Raw,
            section_raw: false,
            pes_raw: false,
            wants_record_index: false,
        }
    }

    fn adaptation_only_packet(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        packet[2] = pid as u8;
        packet[3] = 0x20 | (cc & 0x0f);
        packet[4] = (TS_PACKET_SIZE - 5) as u8;
        packet[5] = 0x00;
        packet
    }

    #[test]
    fn adaptation_only_packet_passes_raw_record_but_not_assembly_path() {
        let packet = adaptation_only_packet(0x0100, 0);
        let mut pipeline = PacketPipeline::default();
        let preflight = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );
        assert_eq!(preflight.accepted_packets, 1);
        assert!(preflight
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::NoPayload));
        let validated = match pipeline.inspect_ts_packet(&packet) {
            Some(packet) => packet,
            None => return,
        };
        assert!(validated.view().payload().is_none());
        let report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &validated,
            crate::TsInputOrigin::frontend(1),
            &[raw_filter(3), record_filter(1), section_filter(2)],
            &preflight.assembly_suppression_reasons,
            None,
        );

        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::RawPacket { filter_id: 3 }));
        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::RecordPacket { filter_id: 1 }));
        assert!(!report
            .delivery_actions
            .contains(&PipelineDeliveryAction::SectionPayload { filter_id: 2 }));
        assert!(!report.generated_events.iter().any(|event| {
            matches!(
                event,
                PipelineGeneratedEvent::SectionPayloadReady { .. }
                    | PipelineGeneratedEvent::PesPacketReady { .. }
            )
        }));
    }

    #[test]
    fn tei_packet_passes_record_but_not_assembly_path() {
        let mut packet = payload_packet(0x0100, 0);
        packet[1] |= 0x80;
        let mut pipeline = PacketPipeline::default();
        let preflight = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );
        assert_eq!(preflight.accepted_packets, 1);
        assert!(preflight
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::TransportErrorIndicator));
        let validated = match pipeline.inspect_ts_packet(&packet) {
            Some(packet) => packet,
            None => return,
        };
        let report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &validated,
            crate::TsInputOrigin::frontend(1),
            &[record_filter(1), section_filter(2)],
            &preflight.assembly_suppression_reasons,
            None,
        );

        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::RecordPacket { filter_id: 1 }));
        assert!(!report
            .delivery_actions
            .contains(&PipelineDeliveryAction::SectionPayload { filter_id: 2 }));
    }

    #[test]
    fn duplicate_packet_passes_record_and_only_unreceived_assembly_path() {
        let packet = payload_packet(0x0100, 0);
        for originally_delivered in [false, true] {
            let mut pipeline = PacketPipeline::default();
            let original = pipeline.push_ts_packet(
                &packet,
                PipelineInputKind::Frontend {
                    frontend_generation: 1,
                },
            );
            assert_eq!(original.accepted_packets, 1);
            let validated = pipeline.inspect_ts_packet(&packet).unwrap();
            if originally_delivered {
                let report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
                    &validated,
                    crate::TsInputOrigin::frontend(1),
                    &[record_filter(1), section_filter(2)],
                    &original.assembly_suppression_reasons,
                    None,
                );
                assert!(report
                    .delivery_actions
                    .contains(&PipelineDeliveryAction::SectionPayload { filter_id: 2 }));
            }
            let preflight = pipeline.push_ts_packet(
                &packet,
                PipelineInputKind::Frontend {
                    frontend_generation: 1,
                },
            );
            assert_eq!(preflight.accepted_packets, 1);
            assert!(preflight
                .assembly_suppression_reasons
                .contains(&PipelineAssemblySuppressionReason::DuplicatePacket));
            let report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
                &validated,
                crate::TsInputOrigin::frontend(1),
                &[record_filter(1), section_filter(2)],
                &preflight.assembly_suppression_reasons,
                None,
            );
            assert!(report
                .delivery_actions
                .contains(&PipelineDeliveryAction::RecordPacket { filter_id: 1 }));
            assert_eq!(
                report
                    .delivery_actions
                    .contains(&PipelineDeliveryAction::SectionPayload { filter_id: 2 }),
                !originally_delivered
            );
        }
    }

    #[test]
    fn same_counter_changed_packet_is_not_duplicate_and_skips_assembly() {
        let first = payload_packet(0x0100, 0);
        let mut changed = first;
        changed[20] ^= 0x01;
        let mut pipeline = PacketPipeline::default();
        let _ = pipeline.push_ts_packet(
            &first,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );

        let preflight = pipeline.push_ts_packet(
            &changed,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );
        assert!(preflight
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::ContinuityCounterCollision));
        assert!(!preflight
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::DuplicatePacket));
        let validated = pipeline.inspect_ts_packet(&changed).unwrap();
        let report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &validated,
            crate::TsInputOrigin::frontend(1),
            &[raw_filter(3), record_filter(1), section_filter(2)],
            &preflight.assembly_suppression_reasons,
            None,
        );

        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::RawPacket { filter_id: 3 }));
        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::RecordPacket { filter_id: 1 }));
        assert!(!report
            .delivery_actions
            .contains(&PipelineDeliveryAction::SectionPayload { filter_id: 2 }));
    }
}

#[cfg(test)]
mod keyless_scrambled_policy_tests {
    use super::*;
    use crate::parser::record_index::{
        DEMUX_TS_INDEX_FIRST_PACKET, DEMUX_TS_INDEX_PAYLOAD_UNIT_START, RECORD_SC_TYPE_NONE,
    };
    use crate::RecordIndexSettings;
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    fn payload_packet(pid: u16, scrambling_control: u8) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x40 | (((pid >> 8) as u8) & 0x1f);
        packet[2] = pid as u8;
        packet[3] = ((scrambling_control & 0x03) << 6) | 0x10;
        packet[4] = 0x00;
        packet
    }

    fn filter(filter_id: i32, open_kind: PipelineOpenKind) -> PipelineFilterView {
        PipelineFilterView {
            filter_id,
            tpid: Some(0x0100),
            started: true,
            source_filter: None,
            open_kind,
            section_raw: false,
            pes_raw: false,
            wants_record_index: matches!(open_kind, PipelineOpenKind::Record),
        }
    }

    #[test]
    fn keyless_scrambled_packet_passes_record_but_not_assembly_paths() {
        let packet = payload_packet(0x0100, 2);
        let parsed = PacketPipeline::validate_packet(&packet);
        assert!(parsed.is_ok());
        let validated = match parsed {
            Ok(packet) => packet,
            Err(_) => return,
        };
        let filters = [
            filter(1, PipelineOpenKind::Record),
            filter(2, PipelineOpenKind::Section),
            filter(3, PipelineOpenKind::Pes),
            filter(4, PipelineOpenKind::Av),
        ];

        let mut pipeline = PacketPipeline::default();
        let report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &validated,
            crate::TsInputOrigin::frontend(1),
            &filters,
            &[],
            None,
        );

        assert!(report
            .delivery_actions
            .contains(&PipelineDeliveryAction::RecordPacket { filter_id: 1 }));
        assert!(!report
            .delivery_actions
            .contains(&PipelineDeliveryAction::SectionPayload { filter_id: 2 }));
        assert!(!report
            .delivery_actions
            .contains(&PipelineDeliveryAction::PesPayload { filter_id: 3 }));
        assert!(!report
            .delivery_actions
            .contains(&PipelineDeliveryAction::AvPayload { filter_id: 4 }));
        assert!(report
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::KeylessScrambledWithoutDescrambler));
        assert!(report.generated_events.iter().all(|event| !matches!(
            event,
            PipelineGeneratedEvent::SectionPayloadReady { .. }
                | PipelineGeneratedEvent::PesPacketReady { .. }
        )));
    }

    #[test]
    fn record_filter_generates_index_only_after_record_commit() {
        let packet = payload_packet(0x0100, 0);
        let validated = PacketPipeline::validate_packet(&packet).unwrap();
        let mut pipeline = PacketPipeline::default();
        pipeline
            .configure_filter(
                1,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: Some(RecordIndexSettings {
                        ts_index_mask: DEMUX_TS_INDEX_FIRST_PACKET
                            | DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        sc_index_type: RECORD_SC_TYPE_NONE,
                        sc_index_mask: 0,
                    }),
                },
            )
            .unwrap();

        let report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &validated,
            crate::TsInputOrigin::frontend(1),
            &[filter(1, PipelineOpenKind::Record)],
            &[],
            None,
        );

        assert!(report
            .generated_events
            .iter()
            .all(|event| !matches!(event, PipelineGeneratedEvent::RecordIndex { .. })));
        let event = pipeline
            .record_index_events_after_record_commit(
                1,
                &validated,
                0,
                crate::TsInputOrigin::frontend(1),
                RecordIndexCommitMode::Parse,
            )
            .0
            .into_iter()
            .next();
        assert!(matches!(
            event,
            Some(PipelineGeneratedEvent::RecordIndex { filter_id: 1, data })
                if data.ts_index_mask
                    == (DEMUX_TS_INDEX_FIRST_PACKET | DEMUX_TS_INDEX_PAYLOAD_UNIT_START)
                    && data.pid.to_i32_for_aidl_boundary() == 0x0100
        ));
    }

    #[test]
    fn keyless_scrambled_packet_resets_partial_assembly_for_pid() {
        let packet = payload_packet(0x0100, 3);
        let parsed = PacketPipeline::validate_packet(&packet);
        assert!(parsed.is_ok());
        let validated = match parsed {
            Ok(packet) => packet,
            Err(_) => return,
        };
        let filters = [
            filter(2, PipelineOpenKind::Section),
            filter(3, PipelineOpenKind::Pes),
        ];
        let origin = crate::TsInputOrigin::frontend(1);
        let mut pipeline = PacketPipeline::default();
        pipeline.test_seed_section_for_pid(origin, PacketPid::from_test_pid(0x0100), 2);
        pipeline.test_seed_pes_for_pid(origin, PacketPid::from_test_pid(0x0100), 3);

        let report = pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &validated,
            origin,
            &filters,
            &[],
            None,
        );

        assert!(report
            .assembly_suppression_reasons
            .contains(&PipelineAssemblySuppressionReason::KeylessScrambledWithoutDescrambler));
        assert!(!pipeline.section_assemblers.contains_key(&(
            origin,
            PacketPid::from_test_pid(0x0100),
            2
        )));
        assert!(!pipeline.pes_assemblers.contains_key(&(
            origin,
            PacketPid::from_test_pid(0x0100),
            3
        )));
    }
}

#[cfg(test)]
mod validated_packet_boundary_additional_tests {
    use super::*;
    use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;

    fn payload_packet(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xffu8; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = 0x40 | (((pid >> 8) as u8) & 0x1f);
        packet[2] = pid as u8;
        packet[3] = 0x10 | (cc & 0x0f);
        packet[4] = 0xaa;
        packet
    }

    #[test]
    fn validated_packet_exposes_packet_pid_only_after_validation() {
        let packet = payload_packet(0x0123, 0);
        let validated = ValidatedTsPacket::validate(&packet).unwrap();

        assert_eq!(validated.pid().to_i32_for_aidl_boundary(), 0x0123);
        assert_eq!(
            validated.view().packet_pid().to_i32_for_aidl_boundary(),
            0x0123
        );
    }

    #[test]
    fn malformed_packet_does_not_produce_validated_packet_pid() {
        let mut packet = payload_packet(0x0123, 0);
        packet[0] = 0x00;

        let result = ValidatedTsPacket::validate(&packet);

        assert!(matches!(
            result,
            Err(TsPacketValidationError::MissingSyncByte)
        ));
    }

    #[test]
    fn null_packets_skip_continuity_diagnostics_without_dropping_raw_ts() {
        let packet = payload_packet(0x1fff, 2);
        let mut pipeline = PacketPipeline::default();
        for _ in 0..128 {
            let report = pipeline.push_ts_packet(
                &packet,
                PipelineInputKind::Frontend {
                    frontend_generation: 1,
                },
            );
            assert_eq!(report.accepted_packets, 1);
            assert!(!report.diagnostics.iter().any(|diagnostic| {
                matches!(
                    diagnostic,
                    PipelineDiagnostic::DuplicatePacketAssemblySuppressed { .. }
                        | PipelineDiagnostic::ContinuityCounterCollisionAssemblySuppressed { .. }
                        | PipelineDiagnostic::ContinuityDiscontinuityAssemblyReset { .. }
                )
            }));
        }
        assert_eq!(pipeline.diagnostic_counters().duplicate_packets_observed, 0);
    }

    #[test]
    fn duplicate_packet_diagnostic_carries_validated_packet_pid() {
        let packet = payload_packet(0x0124, 2);
        let mut pipeline = PacketPipeline::default();
        let _ = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );

        let report = pipeline.push_ts_packet(
            &packet,
            PipelineInputKind::Frontend {
                frontend_generation: 1,
            },
        );

        assert!(report.diagnostics.iter().any(|diag| matches!(
            diag,
            PipelineDiagnostic::DuplicatePacketAssemblySuppressed { pid } if pid.to_i32_for_aidl_boundary() == 0x0124
        )));
    }
}

#[cfg(test)]
mod pes_observation_tests {
    use super::*;

    fn packet(pid: u16, cc: u8, start: bool, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [0xff; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) | if start { 0x40 } else { 0 };
        packet[2] = pid as u8;
        packet[3] = 0x30 | cc;
        packet[4] = (TS_PACKET_SIZE - 5 - payload.len()) as u8;
        packet[5] = 0;
        packet[TS_PACKET_SIZE - payload.len()..].copy_from_slice(payload);
        packet
    }

    fn feed(
        pipeline: &mut PacketPipeline,
        generation: u64,
        packet: &[u8; TS_PACKET_SIZE],
        enabled: bool,
    ) -> PipelineReport {
        feed_filter(pipeline, generation, packet, enabled, PipelineOpenKind::Pes)
    }

    fn feed_filter(
        pipeline: &mut PacketPipeline,
        generation: u64,
        packet: &[u8; TS_PACKET_SIZE],
        enabled: bool,
        open_kind: PipelineOpenKind,
    ) -> PipelineReport {
        let validated = ValidatedTsPacket::validate(packet).unwrap();
        let (preflight, _, _) = pipeline.accept_validated_ts_packet(
            &validated,
            PipelineInputKind::Frontend {
                frontend_generation: generation,
            },
            true,
        );
        pipeline.plan_and_assemble_ts_packet_report_after_preflight(
            &validated,
            crate::TsInputOrigin::frontend(generation),
            &[PipelineFilterView {
                filter_id: 1,
                tpid: Some(0x0100),
                started: true,
                source_filter: None,
                open_kind,
                section_raw: false,
                pes_raw: false,
                wants_record_index: false,
            }],
            &preflight.assembly_suppression_reasons,
            enabled.then(|| PacketHeaderObservation::from_validated(&validated)),
        )
    }

    fn shared_pid_filters(count: i32) -> Vec<PipelineFilterView> {
        let mut filters = Vec::new();
        for index in 0..count {
            let raw = index % 2 != 0;
            for (offset, open_kind) in [
                (0, PipelineOpenKind::Pes),
                (1, PipelineOpenKind::Section),
                (2, PipelineOpenKind::Av),
                (3, PipelineOpenKind::Raw),
                (4, PipelineOpenKind::Record),
            ] {
                filters.push(PipelineFilterView {
                    filter_id: 10 * index + offset,
                    tpid: Some(0x100),
                    started: true,
                    source_filter: None,
                    open_kind,
                    section_raw: raw,
                    pes_raw: raw,
                    wants_record_index: true,
                });
            }
        }
        filters
    }

    #[test]
    fn selected_views_keep_raw_modes_and_delivery_order_for_shared_pid() {
        for count in [1, 8, 16] {
            let filters = shared_pid_filters(count);
            let input = packet(0x100, 0, true, &[0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x64]);
            let validated = ValidatedTsPacket::validate(&input).unwrap();
            let mut pipeline = PacketPipeline::default();
            let report = pipeline.plan_and_assemble_selected_ts_packet_report_after_preflight(
                &validated,
                crate::TsInputOrigin::frontend(1),
                &filters,
                &[],
                None,
            );
            let mut expected = Vec::new();
            for index in 0..count {
                expected.extend([
                    PipelineGeneratedEvent::DataReady {
                        filter_id: 10 * index + 3,
                    },
                    PipelineGeneratedEvent::Record {
                        filter_id: 10 * index + 4,
                    },
                ]);
            }
            for index in 0..count {
                expected.push(PipelineGeneratedEvent::Section {
                    filter_id: 10 * index + 1,
                    raw: index % 2 != 0,
                });
            }
            for index in 0..count {
                for offset in [0, 2] {
                    expected.push(PipelineGeneratedEvent::Pes {
                        filter_id: 10 * index + offset,
                        raw: index % 2 != 0,
                    });
                }
            }
            assert_eq!(
                &report.generated_events[..expected.len()],
                expected.as_slice()
            );
            let ready: Vec<_> = report
                .generated_events
                .iter()
                .filter_map(|event| match event {
                    PipelineGeneratedEvent::PesPacketReady { filter_id, raw, .. } => {
                        Some((*filter_id, *raw))
                    }
                    _ => None,
                })
                .collect();
            let expected_ready: Vec<_> = (0..count)
                .flat_map(|index| [(10 * index, index % 2 != 0), (10 * index + 2, false)])
                .collect();
            assert_eq!(ready, expected_ready);
        }
    }

    #[test]
    fn selected_assembly_admission_is_once_per_view_for_both_outputs() {
        for count in [1, 8, 16] {
            let filters = shared_pid_filters(count);
            let input = packet(0x100, 0, true, &[0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x64]);
            let validated = ValidatedTsPacket::validate(&input).unwrap();
            for mode in [0, 1, 2] {
                let mut checked = Vec::new();
                let allow = |id: i32| mode == 0 || (mode == 1 && id / 10 == 0);
                let (report, sections, pes) = PacketPipeline::default()
                    .plan_selected_ts_packet_report(&validated, &filters, |filter| {
                        checked.push(filter.filter_id);
                        allow(filter.filter_id)
                    });
                let expected_checks: Vec<_> = (0..count)
                    .flat_map(|index| [10 * index, 10 * index + 1, 10 * index + 2])
                    .collect();
                assert_eq!(checked, expected_checks);
                let expected_sections: Vec<_> = (0..count)
                    .map(|index| 10 * index + 1)
                    .filter(|id| allow(*id))
                    .collect();
                let expected_pes: Vec<_> = (0..count)
                    .flat_map(|index| [10 * index, 10 * index + 2])
                    .filter(|id| allow(*id))
                    .collect();
                assert_eq!(
                    sections.iter().map(|f| f.filter_id).collect::<Vec<_>>(),
                    expected_sections
                );
                assert_eq!(
                    pes.iter().map(|f| f.filter_id).collect::<Vec<_>>(),
                    expected_pes
                );
                let actual_actions: Vec<_> = report
                    .delivery_actions
                    .iter()
                    .filter_map(|action| match action {
                        PipelineDeliveryAction::SectionPayload { filter_id }
                        | PipelineDeliveryAction::PesPayload { filter_id }
                        | PipelineDeliveryAction::AvPayload { filter_id } => Some(*filter_id),
                        _ => None,
                    })
                    .collect();
                let expected: Vec<_> = expected_sections.into_iter().chain(expected_pes).collect();
                assert_eq!(actual_actions, expected);
                let actual_events: Vec<_> = report
                    .generated_events
                    .iter()
                    .filter_map(|event| match event {
                        PipelineGeneratedEvent::Section { filter_id, raw }
                        | PipelineGeneratedEvent::Pes { filter_id, raw } => {
                            assert_eq!(*raw, *filter_id / 10 % 2 != 0);
                            Some(*filter_id)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(actual_events, expected);
                assert_eq!(
                    report.delivery_actions.len(),
                    3 * count as usize + expected.len()
                );
            }
            // 組立対象を持たない入力では、採否照合そのものを実行しない。
            let mut adaptation_only = [0xff; TS_PACKET_SIZE];
            adaptation_only[..6].copy_from_slice(&[0x47, 1, 0, 0x20, 183, 0]);
            let mut tei = input;
            tei[1] |= 0x80;
            let mut scrambled = input;
            scrambled[3] |= 0x80;
            for suppressed in [adaptation_only, tei, scrambled] {
                let validated = ValidatedTsPacket::validate(&suppressed).unwrap();
                let (report, sections, pes) = PacketPipeline::default()
                    .plan_selected_ts_packet_report(&validated, &filters, |_| {
                        panic!("組立のない入力で採否を再照合した");
                    });
                assert!(sections.is_empty() && pes.is_empty());
                assert_eq!(report.delivery_actions.len(), 3 * count as usize);
            }
        }
    }

    fn boundary(report: &PipelineReport) -> Option<PesDropBoundary> {
        report.diagnostics.iter().find_map(|entry| match entry {
            PipelineDiagnostic::PesAssemblerDrop { boundary, .. } => *boundary,
            _ => None,
        })
    }

    #[test]
    fn split_failure_preserves_original_start_and_detection_and_disabled_delivery() {
        for enabled in [false, true] {
            let mut pipeline = PacketPipeline::default();
            let first = packet(0x100, 3, true, &[0, 0]);
            let second = packet(0x100, 4, false, &[2, 0xe0, 0, 4, 0x80, 0, 0, 0x64]);
            assert!(feed(&mut pipeline, 1, &first, enabled)
                .diagnostics
                .is_empty());
            let report = feed(&mut pipeline, 1, &second, enabled);
            assert_eq!(report.dropped_packets, 1);
            assert!(report.diagnostics.iter().any(|entry| matches!(
                entry,
                PipelineDiagnostic::PesAssemblerDrop {
                    reason: PesDropReason::MalformedPes(crate::PesHeaderError::StartCodePrefix),
                    ..
                }
            )));
            if enabled {
                let boundary = boundary(&report).unwrap();
                let start = boundary.start.unwrap();
                assert_eq!(start.input.cc, 3);
                assert_eq!(start.processed.payload_offset, Some(186));
                assert_eq!(
                    start.processed.clear_start_prefix,
                    PesPrefixObservation::Incomplete
                );
                assert_eq!(boundary.detected.processed.cc, 4);
                assert_eq!(
                    boundary.detected.processed.clear_start_prefix,
                    PesPrefixObservation::NotExamined
                );
                assert!(boundary.next_start.is_none());
            } else {
                assert!(boundary(&report).is_none());
            }
            let valid = packet(0x100, 5, true, &[0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x64]);
            let report = feed(&mut pipeline, 1, &valid, enabled);
            assert_eq!(report.dropped_packets, 0);
            assert!(report.diagnostics.is_empty());
            assert!(report
                .generated_events
                .iter()
                .any(|event| matches!(event, PipelineGeneratedEvent::PesPacketReady { .. })));
        }
    }

    #[test]
    fn split_next_start_is_distinct_and_resets_with_origin_or_discontinuity() {
        let old = packet(0x100, 3, true, &[0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0x64]);
        let next = packet(0x100, 4, true, &[0, 0]);
        let bad = packet(0x100, 5, false, &[2, 0xe0, 0, 4, 0x80, 0, 0, 0x64]);
        let mut pipeline = PacketPipeline::default();
        let _ = feed(&mut pipeline, 1, &old, true);
        let _ = feed(&mut pipeline, 1, &next, true);
        let report = feed(&mut pipeline, 1, &bad, true);
        let observed = boundary(&report).unwrap();
        assert_eq!(observed.start.unwrap().input.cc, 3);
        assert_eq!(observed.next_start.unwrap().input.cc, 4);
        assert_eq!(observed.detected.input.cc, 5);
        for (generation, gap) in [(1, false), (1, true), (2, false)] {
            let mut pipeline = PacketPipeline::default();
            let _ = feed(&mut pipeline, 1, &old, true);
            let _ = feed(&mut pipeline, 1, &next, true);
            let mut reset = bad;
            if gap {
                reset[3] = 0x36;
            } else if generation == 1 {
                reset[5] = 0x80;
            }
            let report = feed(&mut pipeline, generation, &reset, true);
            assert!(boundary(&report).is_none());
            let new_bad = packet(
                0x100,
                if gap { 7 } else { 6 },
                true,
                &[0, 0, 2, 0xe0, 0, 4, 0x80, 0, 0, 0x64],
            );
            let report = feed(&mut pipeline, generation, &new_bad, true);
            let boundary = boundary(&report).unwrap();
            assert_eq!(boundary.start.unwrap().input.cc, if gap { 7 } else { 6 });
            assert!(boundary.next_start.is_none());
        }
    }

    #[test]
    fn next_pes_header_reservation_failure_reports_overflow_and_recovers() {
        use crate::ts_core::{with_failed_next_pes_reservation_for_test, PesReservationForTest};

        for kind in [PipelineOpenKind::Pes, PipelineOpenKind::Av] {
            for split in [false, true] {
                let old = packet(0x100, 3, true, &[0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0x55]);
                let valid = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x64];
                let mut pipeline = PacketPipeline::default();
                let mut feed = |packet: &[u8; TS_PACKET_SIZE]| {
                    feed_filter(&mut pipeline, 1, packet, true, kind)
                };
                assert!(feed(&old).diagnostics.is_empty());
                if split {
                    assert!(feed(&packet(0x100, 4, true, &valid[..2]))
                        .diagnostics
                        .is_empty());
                }
                let detected_cc = if split { 5 } else { 4 };
                let next = packet(
                    0x100,
                    detected_cc,
                    !split,
                    if split { &valid[2..] } else { &valid },
                );
                let report = with_failed_next_pes_reservation_for_test(
                    PesReservationForTest::NextHeader,
                    || feed(&next),
                );
                assert_eq!(report.dropped_packets, 1);
                assert_eq!(
                    report.drop_reasons,
                    vec![PipelineDropReason::PesAssemblerOverflow]
                );
                assert!(report.diagnostics.iter().any(|diagnostic| matches!(
                    diagnostic,
                    PipelineDiagnostic::PesAssemblerDrop {
                        filter_id: 1,
                        reason: PesDropReason::AllocationFailed,
                        ..
                    }
                )));
                let observed = boundary(&report).expect("確保失敗の破棄境界");
                assert_eq!(observed.start.unwrap().input.cc, 3);
                assert_eq!(observed.next_start.unwrap().input.cc, 4);
                assert_eq!(observed.detected.input.cc, detected_cc);
                assert_eq!(
                    report
                        .generated_events
                        .iter()
                        .filter(|event| matches!(
                            event,
                            PipelineGeneratedEvent::FilterStatus {
                                filter_id: 1,
                                status: crate::runtime::FilterStatusEvent::Overflow
                            }
                        ))
                        .count(),
                    1
                );
                assert!(!report
                    .generated_events
                    .iter()
                    .any(|event| matches!(event, PipelineGeneratedEvent::PesPacketReady { .. })));
                let recovered = feed(&packet(0x100, detected_cc + 1, true, &valid));
                assert!(recovered.diagnostics.is_empty());
                assert!(recovered.generated_events.iter().any(|event| matches!(event,
                    PipelineGeneratedEvent::PesPacketReady { packet, .. } if packet.raw_bytes == valid
                )));
            }
        }
    }

    #[test]
    fn combined_pes_drops_preserve_overflow_and_each_observation() {
        use crate::ts_core::{with_failed_next_pes_reservation_for_test, PesReservationForTest};

        for kind in [PipelineOpenKind::Pes, PipelineOpenKind::Av] {
            for unbounded in [false, true] {
                for allocation_failed in [false, true] {
                    let mut pipeline = PacketPipeline::default();
                    let old = [0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0x55];
                    let mut middle = vec![
                        0,
                        0,
                        1,
                        0xe0,
                        0,
                        if unbounded { 0 } else { 35 },
                        0x80,
                        1,
                        17,
                        0x8e,
                    ];
                    middle.extend_from_slice(&[0x55; 15]);
                    middle.extend_from_slice(&[0, 0]);
                    let malformed = [0, 0, 1, 0xe0, 0, 4, 0, 0, 0, 0x55];
                    for (cc, pes) in [(3, old.as_slice()), (4, middle.as_slice())] {
                        let report = feed_filter(
                            &mut pipeline,
                            1,
                            &packet(0x100, cc, true, pes),
                            true,
                            kind,
                        );
                        assert!(report.diagnostics.is_empty());
                    }
                    let last = packet(0x100, 5, true, &malformed);
                    let mut run = || feed_filter(&mut pipeline, 1, &last, true, kind);
                    let report = if allocation_failed {
                        with_failed_next_pes_reservation_for_test(
                            PesReservationForTest::Payload,
                            run,
                        )
                    } else {
                        run()
                    };
                    let drops: Vec<_> = report
                        .diagnostics
                        .iter()
                        .filter_map(|diagnostic| match diagnostic {
                            PipelineDiagnostic::PesAssemblerDrop {
                                reason,
                                drop_generation,
                                boundary: Some(boundary),
                                ..
                            } => {
                                Some((*reason, *drop_generation, boundary.start.unwrap().input.cc))
                            }
                            _ => None,
                        })
                        .collect();
                    let mut expected = Vec::new();
                    if allocation_failed {
                        expected.push((PesDropReason::AllocationFailed, 3));
                    }
                    if unbounded {
                        expected.push((
                            PesDropReason::MalformedNextPes {
                                cause: crate::PesHeaderError::FixedFlags,
                                discarded_pts_90khz: None,
                            },
                            4,
                        ));
                    } else {
                        expected.extend([
                            (
                                PesDropReason::InterruptedPes {
                                    discarded_pts_90khz: None,
                                    discarded_payload: true,
                                },
                                4,
                            ),
                            (
                                PesDropReason::MalformedPes(crate::PesHeaderError::FixedFlags),
                                5,
                            ),
                        ]);
                    }
                    assert_eq!(
                        drops,
                        expected
                            .into_iter()
                            .enumerate()
                            .map(|(i, (reason, cc))| (reason, (i + 1) as u64, cc))
                            .collect::<Vec<_>>()
                    );
                    assert_eq!(report.dropped_packets, 1);
                    assert_eq!(
                        report.drop_reasons,
                        vec![if allocation_failed {
                            PipelineDropReason::PesAssemblerOverflow
                        } else {
                            PipelineDropReason::AssemblyDrop
                        }]
                    );
                    assert_eq!(
                        report
                            .generated_events
                            .iter()
                            .filter(|event| matches!(
                                event,
                                PipelineGeneratedEvent::FilterStatus {
                                    filter_id: 1,
                                    status: crate::runtime::FilterStatusEvent::Overflow
                                }
                            ))
                            .count(),
                        usize::from(allocation_failed)
                    );
                }
            }
        }
    }

    #[test]
    fn old_pes_allocation_failure_preserves_next_start_boundary_and_delivery() {
        use crate::ts_core::{with_failed_next_pes_reservation_for_test, PesReservationForTest};

        for split in [false, true] {
            let mut outcomes = Vec::new();
            for enabled in [false, true] {
                let old = packet(0x100, 3, true, &[0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0x55]);
                let valid = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x64];
                let mut pipeline = PacketPipeline::default();
                assert!(feed(&mut pipeline, 1, &old, enabled).diagnostics.is_empty());
                if split {
                    let next = packet(0x100, 4, true, &valid[..2]);
                    assert!(feed(&mut pipeline, 1, &next, enabled)
                        .diagnostics
                        .is_empty());
                }
                let detected_cc = if split { 5 } else { 4 };
                let tail = packet(
                    0x100,
                    detected_cc,
                    !split,
                    if split { &valid[2..] } else { &valid },
                );
                let mut report = with_failed_next_pes_reservation_for_test(
                    PesReservationForTest::Payload,
                    || feed(&mut pipeline, 1, &tail, enabled),
                );
                let observation = report
                    .diagnostics
                    .iter_mut()
                    .find_map(|entry| match entry {
                        PipelineDiagnostic::PesAssemblerDrop {
                            reason: PesDropReason::AllocationFailed,
                            boundary,
                            ..
                        } => Some(boundary.take()),
                        _ => None,
                    })
                    .expect("旧PESの割当失敗診断");
                if enabled {
                    let observation = observation.unwrap();
                    assert_eq!(observation.start.unwrap().input.cc, 3);
                    assert_eq!(observation.next_start.unwrap().input.cc, 4);
                    assert_eq!(observation.detected.input.cc, detected_cc);
                } else {
                    assert!(observation.is_none());
                }
                assert!(report.generated_events.iter().any(|event| matches!(
                    event,
                    PipelineGeneratedEvent::PesPacketReady { packet, .. } if packet.raw_bytes == valid
                )));
                // 次のPESは配送済みなので、以降の破棄に旧開始・次開始を持ち越さない。
                let bad = packet(
                    0x100,
                    detected_cc + 1,
                    true,
                    &[0, 0, 2, 0xe0, 0, 4, 0x80, 0, 0, 0x55],
                );
                let mut next = feed(&mut pipeline, 1, &bad, enabled);
                let new_boundary = next
                    .diagnostics
                    .iter_mut()
                    .find_map(|entry| match entry {
                        PipelineDiagnostic::PesAssemblerDrop {
                            reason:
                                PesDropReason::MalformedPes(crate::PesHeaderError::StartCodePrefix),
                            boundary,
                            ..
                        } => Some(boundary.take()),
                        _ => None,
                    })
                    .expect("次の異常の破棄診断");
                if enabled {
                    let observed = new_boundary.unwrap();
                    assert_eq!(observed.start, Some(observed.detected));
                    assert!(observed.next_start.is_none());
                    assert_eq!(observed.detected.input.cc, detected_cc + 1);
                } else {
                    assert!(new_boundary.is_none());
                }
                outcomes.push((report, next));
            }
            assert_eq!(outcomes[0], outcomes[1]);
        }
    }

    #[test]
    fn encrypted_or_error_marked_header_does_not_classify_content() {
        let mut raw = packet(0x100, 0, true, &[0, 0, 1]);
        for flag in [0x80, 0x00] {
            raw[3] = 0x30 | flag;
            raw[1] |= if flag == 0 { 0x80 } else { 0 };
            let metadata = PacketHeaderObservation::from_validated(
                &ValidatedTsPacket::validate(&raw).unwrap(),
            );
            assert_eq!(
                metadata.clear_start_prefix,
                PesPrefixObservation::NotExamined
            );
        }
    }
}
