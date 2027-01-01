use std::cell::Cell;
use std::collections::BTreeSet;

use super::demux::RecordDvrFilterRelationTxn;
use super::watermark_classifier::{
    WatermarkClassifier, WatermarkDecision, WatermarkPolicy, WatermarkQueueSnapshot,
};

#[cfg(not(test))]
use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;
#[cfg(test)]
use maleicacid_tuner_hal2_common::{TsPacketBufferDrain, TsPacketCompletionBuffer, TS_PACKET_SIZE};

const DVR_STATUS_BIT_0: i32 = 1 << 0;
const DVR_STATUS_BIT_1: i32 = 1 << 1;
const DVR_STATUS_BIT_2: i32 = 1 << 2;
const DVR_STATUS_BIT_3: i32 = 1 << 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrKind {
    Record,
    Playback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrDataFormat {
    Ts,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrRuntimeState {
    Open,
    Configured,
    Started,
    Stopped,
    Closing,
    CleanupFailed,
    Closed,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordDvrFilterRelationState {
    Healthy,
    Quarantined,
}

impl DvrRuntimeState {
    pub const fn is_closed_or_failed(self) -> bool {
        matches!(
            self,
            Self::Closing | Self::CleanupFailed | Self::Closed | Self::Failed
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrStatusEvent {
    RecordDataReady,
    RecordLowWater,
    RecordHighWater,
    RecordOverflow,
    PlaybackSpaceEmpty,
    PlaybackSpaceAlmostEmpty,
    PlaybackSpaceAlmostFull,
    PlaybackSpaceFull,
}

impl DvrStatusEvent {
    fn status_bit(self) -> i32 {
        match self {
            Self::RecordDataReady | Self::PlaybackSpaceEmpty => DVR_STATUS_BIT_0,
            Self::RecordLowWater | Self::PlaybackSpaceAlmostEmpty => DVR_STATUS_BIT_1,
            Self::RecordHighWater | Self::PlaybackSpaceAlmostFull => DVR_STATUS_BIT_2,
            Self::RecordOverflow | Self::PlaybackSpaceFull => DVR_STATUS_BIT_3,
        }
    }
}

// 通知maskによる抑止も含め、今回実際に消費したstatusの意味を保持する。
pub(super) struct DvrStatusObservation {
    status: DvrStatusEvent,
    enabled: bool,
}

impl DvrStatusObservation {
    pub(super) fn event(&self) -> Option<DvrStatusEvent> {
        self.enabled.then_some(self.status)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlaybackStats {
    pub injected_bytes: u64,
    pub injected_packets: u64,
    pub malformed_packets: u64,
    pub dropped_bytes: u64,
    pub counter_saturated: bool,
}

impl PlaybackStats {
    fn add_counter(value: &mut u64, amount: u64, saturated: &mut bool) {
        match value.checked_add(amount) {
            Some(next) => {
                *value = next;
                if amount > 0 && next == u64::MAX {
                    *saturated = true;
                }
            }
            None => {
                *value = u64::MAX;
                *saturated = true;
            }
        }
    }

    fn add(&mut self, injected_packets: usize, malformed_packets: usize, malformed_bytes: usize) {
        let injected_packets = u64::try_from(injected_packets).unwrap_or(u64::MAX);
        let malformed_packets = u64::try_from(malformed_packets).unwrap_or(u64::MAX);
        let malformed_bytes = u64::try_from(malformed_bytes).unwrap_or(u64::MAX);
        let packet_size = u64::try_from(TS_PACKET_SIZE).unwrap_or(u64::MAX);
        let injected_bytes = injected_packets.saturating_mul(packet_size);
        let malformed_packet_bytes = malformed_packets.saturating_mul(packet_size);

        Self::add_counter(
            &mut self.injected_bytes,
            injected_bytes,
            &mut self.counter_saturated,
        );
        Self::add_counter(
            &mut self.injected_packets,
            injected_packets,
            &mut self.counter_saturated,
        );
        Self::add_counter(
            &mut self.malformed_packets,
            malformed_packets,
            &mut self.counter_saturated,
        );
        Self::add_counter(
            &mut self.dropped_bytes,
            malformed_bytes,
            &mut self.counter_saturated,
        );
        Self::add_counter(
            &mut self.dropped_bytes,
            malformed_packet_bytes,
            &mut self.counter_saturated,
        );
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlaybackFlushDiagnostic {
    pub flush_count: u64,
    pub total_dropped_bytes: u64,
    pub last_dropped_bytes: u64,
    pub counter_saturated: bool,
}

impl PlaybackFlushDiagnostic {
    fn record(&mut self, dropped_bytes: usize) {
        let dropped_bytes = u64::try_from(dropped_bytes).unwrap_or(u64::MAX);
        PlaybackStats::add_counter(&mut self.flush_count, 1, &mut self.counter_saturated);
        PlaybackStats::add_counter(
            &mut self.total_dropped_bytes,
            dropped_bytes,
            &mut self.counter_saturated,
        );
        self.last_dropped_bytes = dropped_bytes;
    }

    fn augment_last(&mut self, dropped_bytes: usize) {
        let dropped_bytes = u64::try_from(dropped_bytes).unwrap_or(u64::MAX);
        PlaybackStats::add_counter(
            &mut self.total_dropped_bytes,
            dropped_bytes,
            &mut self.counter_saturated,
        );
        PlaybackStats::add_counter(
            &mut self.last_dropped_bytes,
            dropped_bytes,
            &mut self.counter_saturated,
        );
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DvrRuntimeSnapshot {
    pub kind: DvrKind,
    pub state: DvrRuntimeState,
    pub generation: u64,
    pub buffer_size: i32,
    pub callback_present: bool,
    pub status_check_interval_ms: u64,
    pub queue_present: bool,
    #[cfg(test)]
    pub(crate) playback_assembler_present: bool,
    #[cfg(test)]
    playback_completion: TsPacketCompletionBuffer,
    #[cfg(test)]
    playback_processing_buffer: Vec<u8>,
    pub playback_stats: PlaybackStats,
    pub playback_flush_diagnostic: PlaybackFlushDiagnostic,
    pub attached_record_filters: BTreeSet<i32>,
    pub record_filter_relation_generation: u64,
    pub record_filter_relation_state: RecordDvrFilterRelationState,
    pub pending_overflow: bool,
    pub pending_data_ready: bool,
    pub last_watermark_status: Option<DvrStatusEvent>,
    pub status_mask: i32,
    pub low_threshold_bytes: usize,
    pub high_threshold_bytes: usize,
    pub data_format: Option<DvrDataFormat>,
    pub packet_size: Option<i64>,
    pub callback_unhealthy: bool,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct DvrRuntime {
    dvr_id: i32,
    kind: DvrKind,
    state: DvrRuntimeState,
    generation: u64,
    buffer_size: i32,
    callback_present: bool,
    status_check_interval_ms: u64,
    queue_present: bool,
    #[cfg(test)]
    playback_assembler_present: bool,
    #[cfg(test)]
    playback_completion: TsPacketCompletionBuffer,
    #[cfg(test)]
    playback_processing_buffer: Vec<u8>,
    playback_stats: PlaybackStats,
    playback_flush_diagnostic: PlaybackFlushDiagnostic,
    record_filter_relation: RecordDvrFilterRelationTxn,
    pending_overflow: Cell<bool>,
    pending_data_ready: Cell<bool>,
    last_watermark_status: Cell<Option<DvrStatusEvent>>,
    status_mask: i32,
    low_threshold_bytes: usize,
    high_threshold_bytes: usize,
    data_format: Option<DvrDataFormat>,
    packet_size: Option<i64>,
    callback_unhealthy: bool,
}

impl DvrRuntime {
    #[cfg(test)]
    pub(super) fn new(dvr_id: i32, kind: DvrKind, generation: u64) -> Self {
        Self::new_open_request(dvr_id, kind, generation, 0, false)
    }
    pub(crate) fn new_open_request(
        dvr_id: i32,
        kind: DvrKind,
        generation: u64,
        buffer_size: i32,
        callback_present: bool,
    ) -> Self {
        Self {
            dvr_id,
            kind,
            state: DvrRuntimeState::Open,
            generation,
            buffer_size,
            callback_present,
            status_check_interval_ms: 0,
            queue_present: buffer_size > 0,
            #[cfg(test)]
            playback_assembler_present: matches!(kind, DvrKind::Playback),
            #[cfg(test)]
            playback_completion: TsPacketCompletionBuffer::default(),
            #[cfg(test)]
            playback_processing_buffer: Vec::new(),
            playback_stats: PlaybackStats::default(),
            playback_flush_diagnostic: PlaybackFlushDiagnostic::default(),
            record_filter_relation: RecordDvrFilterRelationTxn::new(),
            pending_overflow: Cell::new(false),
            pending_data_ready: Cell::new(false),
            last_watermark_status: Cell::new(None),
            status_mask: 0,
            low_threshold_bytes: 0,
            high_threshold_bytes: 0,
            data_format: None,
            packet_size: None,
            callback_unhealthy: false,
        }
    }
    pub fn dvr_id(&self) -> i32 {
        self.dvr_id
    }
    pub fn kind(&self) -> DvrKind {
        self.kind
    }
    pub fn state(&self) -> DvrRuntimeState {
        self.state
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
    }
    pub fn buffer_size(&self) -> i32 {
        self.buffer_size
    }
    pub fn allows_queue_desc(&self) -> bool {
        matches!(
            self.state,
            DvrRuntimeState::Open
                | DvrRuntimeState::Configured
                | DvrRuntimeState::Started
                | DvrRuntimeState::Stopped
        ) && self.queue_present
    }
    pub fn attached_record_filters(&self) -> &BTreeSet<i32> {
        self.record_filter_relation.filters()
    }
    pub const fn record_filter_relation_generation(&self) -> u64 {
        self.record_filter_relation.generation()
    }
    pub const fn record_filter_relation_state(&self) -> RecordDvrFilterRelationState {
        self.record_filter_relation.state()
    }
    pub fn snapshot(&self) -> DvrRuntimeSnapshot {
        DvrRuntimeSnapshot {
            kind: self.kind,
            state: self.state,
            generation: self.generation,
            buffer_size: self.buffer_size,
            callback_present: self.callback_present,
            status_check_interval_ms: self.status_check_interval_ms,
            queue_present: self.queue_present,
            #[cfg(test)]
            playback_assembler_present: self.playback_assembler_present,
            #[cfg(test)]
            playback_completion: self.playback_completion.clone(),
            #[cfg(test)]
            playback_processing_buffer: self.playback_processing_buffer.clone(),
            playback_stats: self.playback_stats,
            playback_flush_diagnostic: self.playback_flush_diagnostic,
            attached_record_filters: self.attached_record_filters().clone(),
            record_filter_relation_generation: self.record_filter_relation_generation(),
            record_filter_relation_state: self.record_filter_relation_state(),
            pending_overflow: self.pending_overflow.get(),
            pending_data_ready: self.pending_data_ready.get(),
            last_watermark_status: self.last_watermark_status.get(),
            status_mask: self.status_mask,
            low_threshold_bytes: self.low_threshold_bytes,
            high_threshold_bytes: self.high_threshold_bytes,
            data_format: self.data_format,
            packet_size: self.packet_size,
            callback_unhealthy: self.callback_unhealthy,
        }
    }

    #[cfg(test)]
    pub fn restore(&mut self, snapshot: DvrRuntimeSnapshot) {
        self.kind = snapshot.kind;
        self.state = snapshot.state;
        self.generation = snapshot.generation;
        self.buffer_size = snapshot.buffer_size;
        self.callback_present = snapshot.callback_present;
        self.status_check_interval_ms = snapshot.status_check_interval_ms;
        self.queue_present = snapshot.queue_present;
        #[cfg(test)]
        {
            self.playback_assembler_present = snapshot.playback_assembler_present;
            self.playback_completion = snapshot.playback_completion;
            self.playback_processing_buffer = snapshot.playback_processing_buffer;
        }
        self.playback_stats = snapshot.playback_stats;
        self.playback_flush_diagnostic = snapshot.playback_flush_diagnostic;
        self.record_filter_relation.restore(
            snapshot.attached_record_filters,
            snapshot.record_filter_relation_generation,
            snapshot.record_filter_relation_state,
        );
        self.pending_overflow.set(snapshot.pending_overflow);
        self.pending_data_ready.set(snapshot.pending_data_ready);
        self.last_watermark_status
            .set(snapshot.last_watermark_status);
        self.status_mask = snapshot.status_mask;
        self.low_threshold_bytes = snapshot.low_threshold_bytes;
        self.high_threshold_bytes = snapshot.high_threshold_bytes;
        self.data_format = snapshot.data_format;
        self.packet_size = snapshot.packet_size;
        self.callback_unhealthy = snapshot.callback_unhealthy;
    }

    // FMQの読み書きと通知受付は同じqueue epochでも確定する。
    // 設定票を戻す際も現行ownerの確定済み配送・受理状態を取り消さない。
    pub(super) fn reconcile_delivery_for_rollback(&mut self, current: &Self) {
        // watermarkの確定履歴は受付時に復元票へ反映済み。現行値はconfigureで消去され得る。
        self.pending_overflow.set(current.pending_overflow.get());
        self.pending_data_ready
            .set(current.pending_data_ready.get());
        self.playback_stats = current.playback_stats;
        self.playback_flush_diagnostic = current.playback_flush_diagnostic;
        #[cfg(test)]
        {
            self.playback_completion = current.playback_completion.clone();
        }
    }

    // 保存時の設定に対して受付済みstatusを意味の変更なしで反映できるか判定する。
    pub(super) fn retain_status_observation_for_rollback(
        &self,
        current: &Self,
        observation: &DvrStatusObservation,
    ) -> bool {
        match observation.status {
            DvrStatusEvent::RecordDataReady | DvrStatusEvent::RecordOverflow => {
                // 旧maskなら通知される事象を新maskで捨てた場合（および逆）は戻せない。
                self.status_enabled(observation.status.status_bit()) == observation.enabled
            }
            status => {
                if self.status_mask != current.status_mask
                    || self.low_threshold_bytes != current.low_threshold_bytes
                    || self.high_threshold_bytes != current.high_threshold_bytes
                {
                    return false;
                }
                self.last_watermark_status.set(Some(status));
                true
            }
        }
    }

    pub fn configure_with_generation(&mut self, generation: u64) {
        self.generation = generation;
        self.queue_present = true;
        self.state = DvrRuntimeState::Configured;
    }

    #[cfg(test)]
    pub(super) fn install_test_playback_processing_buffer(&mut self, buffer: Vec<u8>) {
        self.playback_assembler_present = matches!(self.kind, DvrKind::Playback);
        self.playback_processing_buffer = buffer;
    }

    #[cfg(test)]
    pub(super) fn push_playback_bytes(&mut self, data: &[u8]) -> TsPacketBufferDrain {
        self.playback_completion.push(data)
    }
    #[cfg(test)]
    pub(super) fn take_playback_processing_buffer(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.playback_processing_buffer)
    }
    #[cfg(test)]
    pub(super) fn restore_playback_processing_buffer(&mut self, buffer: Vec<u8>) {
        self.playback_processing_buffer = buffer;
    }
    #[cfg(test)]
    pub(super) fn drain_playback_completion_for_boundary(&mut self) -> usize {
        let drain = self.playback_completion.drain_for_boundary();
        drain
            .packets
            .len()
            .saturating_mul(TS_PACKET_SIZE)
            .saturating_add(drain.malformed_bytes)
    }
    pub fn playback_stats(&self) -> PlaybackStats {
        self.playback_stats
    }
    pub fn note_playback_consume(
        &mut self,
        injected_packets: usize,
        malformed_packets: usize,
        malformed_bytes: usize,
    ) {
        self.playback_stats
            .add(injected_packets, malformed_packets, malformed_bytes);
    }
    pub fn reset_playback_stats_after_flush(&mut self, dropped_bytes: usize) {
        self.playback_flush_diagnostic.record(dropped_bytes);
        if dropped_bytes > 0 {
            eprintln!(
                "maleicacid-tuner-hal2-dvr-playback-diagnostic: dvr_id={} boundary=flush dropped_bytes={} total_dropped_bytes={}",
                self.dvr_id,
                dropped_bytes,
                self.playback_flush_diagnostic.total_dropped_bytes,
            );
        }
        self.playback_stats = PlaybackStats::default();
    }
    pub fn augment_playback_flush_diagnostic(&mut self, dropped_bytes: usize) {
        if dropped_bytes == 0 {
            return;
        }
        self.playback_flush_diagnostic.augment_last(dropped_bytes);
        eprintln!(
            "maleicacid-tuner-hal2-dvr-playback-diagnostic: dvr_id={} boundary=flush retained_dropped_bytes={} total_dropped_bytes={}",
            self.dvr_id,
            dropped_bytes,
            self.playback_flush_diagnostic.total_dropped_bytes,
        );
    }
    pub(super) fn record_filter_relation_mut(&mut self) -> &mut RecordDvrFilterRelationTxn {
        &mut self.record_filter_relation
    }
    pub fn clear_pending_overflow(&mut self) {
        self.pending_overflow.set(false);
    }
    pub fn mark_pending_overflow(&mut self) {
        self.pending_overflow.set(true);
    }
    pub fn mark_pending_data_ready(&mut self) {
        self.pending_data_ready.set(true);
    }
    pub fn configure_settings(
        &mut self,
        status_mask: i32,
        low_threshold_bytes: usize,
        high_threshold_bytes: usize,
        data_format: DvrDataFormat,
        packet_size: i64,
    ) {
        self.status_mask = status_mask;
        self.low_threshold_bytes = low_threshold_bytes;
        self.high_threshold_bytes = high_threshold_bytes;
        self.data_format = Some(data_format);
        self.packet_size = Some(packet_size);
        self.last_watermark_status.set(None);
    }
    pub fn set_status_check_interval_ms(&mut self, interval_ms: u64) {
        self.status_check_interval_ms = interval_ms;
    }
    pub(super) fn is_callback_unhealthy(&self) -> bool {
        self.callback_unhealthy
    }

    pub fn mark_callback_unhealthy(&mut self) {
        self.callback_unhealthy = true;
    }

    fn status_enabled(&self, bit: i32) -> bool {
        (self.status_mask & bit) != 0
    }

    #[cfg(test)]
    fn status_event_for_snapshot(
        &self,
        readable_bytes: usize,
        writable_bytes: usize,
    ) -> Option<DvrStatusEvent> {
        self.observe_status_for_snapshot(readable_bytes, writable_bytes)
            .and_then(|observation| observation.event())
    }

    pub(super) fn observe_status_for_snapshot(
        &self,
        readable_bytes: usize,
        writable_bytes: usize,
    ) -> Option<DvrStatusObservation> {
        if self.kind == DvrKind::Record && self.pending_overflow.replace(false) {
            return Some(DvrStatusObservation {
                status: DvrStatusEvent::RecordOverflow,
                enabled: self.status_enabled(DVR_STATUS_BIT_3),
            });
        }
        if self.kind == DvrKind::Record && self.pending_data_ready.replace(false) {
            return Some(DvrStatusObservation {
                status: DvrStatusEvent::RecordDataReady,
                enabled: self.status_enabled(DVR_STATUS_BIT_0),
            });
        }

        let policy = match self.kind {
            DvrKind::Record => WatermarkPolicy::OccupancyBand {
                low: self.low_threshold_bytes,
                high: self.high_threshold_bytes,
            },
            DvrKind::Playback => WatermarkPolicy::ReadableWritableBand {
                low: self.low_threshold_bytes,
                high: self.high_threshold_bytes,
            },
        };
        let decision = WatermarkClassifier::new(policy)
            .classify(WatermarkQueueSnapshot::new(readable_bytes, writable_bytes));
        let semantic_status = match (self.kind, decision) {
            (DvrKind::Record, WatermarkDecision::Low) => DvrStatusEvent::RecordLowWater,
            (DvrKind::Record, WatermarkDecision::High) => DvrStatusEvent::RecordHighWater,
            (DvrKind::Playback, WatermarkDecision::Empty) => DvrStatusEvent::PlaybackSpaceEmpty,
            (DvrKind::Playback, WatermarkDecision::Low) => DvrStatusEvent::PlaybackSpaceAlmostEmpty,
            (DvrKind::Playback, WatermarkDecision::High) => DvrStatusEvent::PlaybackSpaceAlmostFull,
            (DvrKind::Playback, WatermarkDecision::Full) => DvrStatusEvent::PlaybackSpaceFull,
            (_, WatermarkDecision::NoTransition)
            | (DvrKind::Record, WatermarkDecision::Empty | WatermarkDecision::Full) => return None,
        };
        if self.last_watermark_status.replace(Some(semantic_status)) == Some(semantic_status) {
            return None;
        }
        Some(DvrStatusObservation {
            status: semantic_status,
            enabled: self.status_enabled(semantic_status.status_bit()),
        })
    }

    pub fn mark_started(&mut self) {
        self.state = DvrRuntimeState::Started;
    }
    pub fn mark_stopped(&mut self) {
        self.state = DvrRuntimeState::Stopped;
    }
    pub fn mark_failed(&mut self) {
        self.state = DvrRuntimeState::Failed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured_runtime(kind: DvrKind, low: usize, high: usize) -> DvrRuntime {
        let mut runtime = DvrRuntime::new(1, kind, 1);
        runtime.configure_settings(0b1111, low, high, DvrDataFormat::Ts, 188);
        runtime
    }

    #[test]
    fn playback_projects_contract_order_and_strict_thresholds() {
        let runtime = configured_runtime(DvrKind::Playback, 3, 8);

        assert_eq!(
            runtime.status_event_for_snapshot(9, 0),
            Some(DvrStatusEvent::PlaybackSpaceFull)
        );
        assert_eq!(
            runtime.status_event_for_snapshot(9, 1),
            Some(DvrStatusEvent::PlaybackSpaceAlmostFull)
        );
        assert_eq!(
            runtime.status_event_for_snapshot(2, 8),
            Some(DvrStatusEvent::PlaybackSpaceAlmostEmpty)
        );
        assert_eq!(runtime.status_event_for_snapshot(3, 7), None);
        assert_eq!(runtime.status_event_for_snapshot(8, 2), None);

        let empty_runtime = configured_runtime(DvrKind::Playback, 0, 8);
        assert_eq!(
            empty_runtime.status_event_for_snapshot(0, 10),
            Some(DvrStatusEvent::PlaybackSpaceEmpty)
        );
    }

    #[test]
    fn record_projects_occupancy_and_preserves_equal_threshold() {
        let runtime = configured_runtime(DvrKind::Record, 3, 8);

        assert_eq!(
            runtime.status_event_for_snapshot(9, 1),
            Some(DvrStatusEvent::RecordHighWater)
        );
        assert_eq!(
            runtime.status_event_for_snapshot(2, 8),
            Some(DvrStatusEvent::RecordLowWater)
        );

        let equal_runtime = configured_runtime(DvrKind::Record, 5, 5);
        assert_eq!(equal_runtime.status_event_for_snapshot(5, 5), None);
    }
}
