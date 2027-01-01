//! tuner_hal2 demux層。
//!
//! parser断片は `parser/` 配下に置く。runtime所有は `runtime/` 配下で再構築し、AV shared memory処理は `av/` 配下へ分ける。

mod av;
pub mod config;
mod parser;
mod runtime;

pub(crate) use parser::{packet_pipeline, sections, ts_core};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum TsInputOrigin {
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

impl TsInputOrigin {
    pub const fn frontend(frontend_generation: u64) -> Self {
        Self::Frontend {
            frontend_generation,
        }
    }

    pub const fn playback_dvr(dvr_id: i32, queue_identity: u64, queue_epoch: u64) -> Self {
        Self::PlaybackDvr {
            dvr_id,
            queue_identity,
            queue_epoch,
        }
    }
}

pub use av::{
    AvDataId, AvDataIdAllocator, AvFileIdentity, AvFlowDiagnosticSnapshot,
    AvHandleReleaseDescriptor, AvHandleReleaseOutcome, AvMediaEventDescriptor,
    AvMediaEventMetadata, AvPayloadDeliveryOutcome, AvSharedBacking, AvSharedBackingError,
    AvSharedHandleExport, VideoTimestampError, VideoTimestampFailure,
};
pub use config::{
    AvSettings, AvStreamKind, AvStreamTypeConfig, FilterConfig, FilterConfigKind, FilterDelayHint,
    FilterDelayHints, FilterDelayReadiness, FilterOpenType, OpenFilterRequest, PesSettings,
    RecordIndexSettings, SectionCondition, SectionConditionKind, PES_STREAM_ID_WILDCARD,
};
pub use parser::packet_pipeline::{
    PacketDescramblePolicyFailure, PacketHeaderObservation, PacketPid, PesDropBoundary,
    PesPacketObservation, PesPrefixObservation, PipelineAssemblySuppressionReason,
    PipelineBoundaryReason, PipelineDeliveryAction, PipelineDiagnostic, PipelineDiagnosticCounters,
    PipelineDiagnosticPidContext, PipelineDropReason, PipelineGeneratedEvent, PipelineReport,
    PipelineReportObservations, PipelineResetReport, TsPacketValidationError, ValidatedTsPacket,
};
pub use parser::record_index::{
    supported_record_sc_index_mask, supported_record_ts_index_mask, TsRecordEventData,
    AVC_SC_B_SLICE, AVC_SC_I_SLICE, AVC_SC_P_SLICE, AVC_SC_SI_SLICE, AVC_SC_SP_SLICE,
    DEMUX_TS_INDEX_ADAPTATION_EXTENSION, DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED,
    DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED, DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED,
    DEMUX_TS_INDEX_DISCONTINUITY, DEMUX_TS_INDEX_FIRST_PACKET, DEMUX_TS_INDEX_OPCR,
    DEMUX_TS_INDEX_PAYLOAD_UNIT_START, DEMUX_TS_INDEX_PCR, DEMUX_TS_INDEX_PRIORITY,
    DEMUX_TS_INDEX_PRIVATE_DATA, DEMUX_TS_INDEX_RANDOM_ACCESS, DEMUX_TS_INDEX_SPLICING_POINT,
    HEVC_SC_AUD, HEVC_SC_BLA_N_LP, HEVC_SC_BLA_W_LP, HEVC_SC_BLA_W_RADL, HEVC_SC_IDR_N_LP,
    HEVC_SC_IDR_W_RADL, HEVC_SC_SPS, HEVC_SC_TRAIL_CRA, RECORD_SC_TYPE_NONE, RECORD_SC_TYPE_SC,
    RECORD_SC_TYPE_SC_AVC, RECORD_SC_TYPE_SC_HEVC, RECORD_SC_TYPE_SC_VVC, VVC_SC_AUD, VVC_SC_CRA,
    VVC_SC_GDR, VVC_SC_IDR_N_LP, VVC_SC_IDR_W_RADL, VVC_SC_SPS, VVC_SC_VPS,
};
pub use parser::sections::{normalize_length_field_bits, parse_section_header, SectionHeader};
pub use parser::ts_core::MAX_PES_BUFFER_BYTES;
pub use parser::ts_core::{PesDropReason, PesHeaderError};
pub use runtime::{
    DemuxRuntime, DemuxRuntimeError, DemuxRuntimeErrorKind, DemuxRuntimeQuarantineRequest,
    DemuxRuntimeRollbackCommitRequest, DemuxRuntimeRollbackFailure,
    DemuxRuntimeRollbackRestoreRequest, DemuxRuntimeRollbackToken,
    DemuxRuntimeRollbackTokenPrepareRequest, DemuxRuntimeSnapshot, DemuxRuntimeState,
    DemuxStreamBoundaryRequest, DemuxStreamGeneration, DvrConfigureOutcome, DvrConfigureReport,
    DvrConfigureStep, DvrDataFormat, DvrFilterLinkRequest, DvrKind, DvrQueueCleanupCommitError,
    DvrQueueCleanupDemuxOutcome, DvrQueueCleanupOutcome, DvrQueueCleanupReport,
    DvrQueueCleanupSkipReason, DvrQueueCleanupStep, DvrQueueCleanupStepOutcome,
    DvrRuntimeConfigureRequest, DvrRuntimeOperationRequest, DvrRuntimeRegistrationRequest,
    DvrRuntimeSnapshot, DvrRuntimeState, DvrStatusEvent, DvrStatusIntervalRuntimeRequest,
    FilterAvHandleReleaseRequest, FilterAvStreamTypeRuntimeRequest, FilterCallbackAdmission,
    FilterCallbackCompletionRejection, FilterCallbackDeferFailure, FilterCallbackDeferOutcome,
    FilterCallbackEvent, FilterCallbackOrder, FilterCallbackOrderPlan, FilterCallbackPermit,
    FilterCallbackStart, FilterConfigureOutcome, FilterConfigureReport, FilterConfigureStep,
    FilterDelayHintRuntimeRequest, FilterDelayReport, FilterDelayReportFailure,
    FilterRuntimeConfigureRequest, FilterRuntimeOperationKind, FilterRuntimeOperationOutcome,
    FilterRuntimeOperationReport, FilterRuntimeOperationRequest, FilterRuntimeOperationSkipReason,
    FilterRuntimeOperationStep, FilterRuntimeOperationStepOutcome,
    FilterRuntimeRegistrationRequest, FilterRuntimeSnapshot, FilterRuntimeState,
    FilterSourceConnectRequest, FilterSourceDisconnectRequest, FilterStatusEvent,
    PlaybackConsumeReport, PlaybackFlushDiagnostic, PlaybackQueueReadTxn, PlaybackStats,
    QueueDescriptorExportPlan, QueueDescriptorExportTarget, QueueDescriptorQueryError,
    QueueDescriptorSnapshot, QueueGrantorDescriptorSnapshot, QueueRuntimeError,
    QueueRuntimeErrorKind, QueueRuntimeLockKind, RecordDvrFilterRelationState,
    ReleaseOnlyFilterAvBacking, ReleaseOnlyFilterAvRetention, SourceBoundaryOutcome,
    SourceBoundaryReport, SourceBoundaryStep, StreamBoundaryError, StreamBoundaryReport,
    ValidatedPacketIngressRequest, WatermarkClassifier, WatermarkDecision, WatermarkPolicy,
    WatermarkQueueSnapshot,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigInputPid;
    use crate::packet_pipeline::{
        FilterPipelineConfig, PacketPid, PipelineBoundaryReason, PipelineOpenKind,
    };
    use crate::runtime::configure_txn::FilterConfigureTxn;
    use crate::runtime::filter::FilterRuntime;
    use crate::runtime::filter::FilterSource;
    use crate::runtime::source_boundary::{
        apply_filter_source_boundary_change, SourceBoundaryOutcome, SourceBoundaryStep,
    };
    use std::os::unix::fs::MetadataExt;
    use std::{thread, time::Duration};

    fn packet_pid(pid: i32) -> PacketPid {
        PacketPid::from_config_pid(ConfigInputPid::validate_tpid(pid).expect("valid test pid"))
    }

    fn pes_start_packet(pid: u16, continuity_counter: u8, payload: &[u8]) -> [u8; 188] {
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = 0x40 | (((pid >> 8) as u8) & 0x1f);
        packet[2] = pid as u8;
        packet[3] = 0x10 | (continuity_counter & 0x0f);
        packet[4..4 + payload.len()].copy_from_slice(payload);
        packet
    }

    fn pts_field(pts_90khz: u64) -> [u8; 5] {
        let pts = pts_90khz & ((1_u64 << 33) - 1);
        [
            0x20 | (((pts >> 30) as u8 & 0x07) << 1) | 0x01,
            (pts >> 22) as u8,
            (((pts >> 15) as u8 & 0x7f) << 1) | 0x01,
            (pts >> 7) as u8,
            ((pts as u8 & 0x7f) << 1) | 0x01,
        ]
    }

    fn video_sequence_pes(pts: u64) -> Vec<u8> {
        let mut pes = vec![0, 0, 1, 0xe0, 0, 13, 0x80, 0x80, 5];
        pes.extend_from_slice(&pts_field(pts));
        pes.extend_from_slice(&[0, 0, 1, 0xb3, 0x55]);
        pes
    }

    fn adts_aac_lc_frame_48khz(body_len: usize) -> Vec<u8> {
        let frame_len = 9 + body_len;
        let mut frame = vec![0u8; frame_len];
        frame[0] = 0xff;
        frame[1] = 0xf8;
        frame[2] = 0x4c;
        frame[3] = 0x80 | ((frame_len >> 11) as u8 & 0x03);
        frame[4] = (frame_len >> 3) as u8;
        frame[5] = ((frame_len & 0x07) as u8) << 5;
        frame[6] = 0;
        frame
    }

    fn bounded_audio_pes(payload: &[u8], pts_90khz: Option<u64>) -> Vec<u8> {
        let optional_header_len = if pts_90khz.is_some() { 5 } else { 0 };
        let packet_length = 3 + optional_header_len + payload.len();
        let mut bytes = vec![
            0x00,
            0x00,
            0x01,
            0xc0,
            (packet_length >> 8) as u8,
            packet_length as u8,
            0x80,
            if pts_90khz.is_some() { 0x80 } else { 0x00 },
            optional_header_len as u8,
        ];
        if let Some(pts_90khz) = pts_90khz {
            bytes.extend_from_slice(&pts_field(pts_90khz));
        }
        bytes.extend_from_slice(payload);
        bytes
    }

    fn av_metadata(report: &PipelineReport, filter_id: i32) -> Option<AvMediaEventMetadata> {
        report
            .generated_events
            .iter()
            .find_map(|event| match event {
                PipelineGeneratedEvent::AvMedia {
                    filter_id: event_filter_id,
                    descriptor,
                } if *event_filter_id == filter_id => Some(descriptor.metadata),
                _ => None,
            })
    }

    fn av_descriptors(report: &PipelineReport, filter_id: i32) -> Vec<AvMediaEventDescriptor> {
        report
            .generated_events
            .iter()
            .filter_map(|event| match event {
                PipelineGeneratedEvent::AvMedia {
                    filter_id: event_filter_id,
                    descriptor,
                } if *event_filter_id == filter_id => Some(descriptor.clone()),
                _ => None,
            })
            .collect()
    }

    fn raw_ts_packet(pid: u16, continuity_counter: u8, payload: &[u8]) -> [u8; 188] {
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = 0x40 | (((pid >> 8) as u8) & 0x1f);
        packet[2] = pid as u8;
        packet[3] = 0x10 | (continuity_counter & 0x0f);
        packet[4..4 + payload.len()].copy_from_slice(payload);
        packet
    }

    fn pcr_packet(pid: u16, continuity_counter: u8, pcr_base_90khz: u64) -> [u8; 188] {
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        packet[2] = pid as u8;
        packet[3] = 0x20 | (continuity_counter & 0x0f);
        packet[4] = (packet.len() - 5) as u8;
        packet[5] = 0x10;
        packet[6] = (pcr_base_90khz >> 25) as u8;
        packet[7] = (pcr_base_90khz >> 17) as u8;
        packet[8] = (pcr_base_90khz >> 9) as u8;
        packet[9] = (pcr_base_90khz >> 1) as u8;
        packet[10] = ((pcr_base_90khz & 1) as u8) << 7 | 0x7e;
        packet[11] = 0;
        packet
    }

    fn pcr_payload_packet(pid: u16, continuity_counter: u8, pcr_base_90khz: u64) -> [u8; 188] {
        let mut packet = pcr_packet(pid, continuity_counter, pcr_base_90khz);
        packet[3] = 0x30 | (continuity_counter & 0x0f);
        packet[4] = 7;
        packet
    }

    fn discontinuity_packet_without_pcr(pid: u16, continuity_counter: u8) -> [u8; 188] {
        let mut packet = [0xffu8; 188];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) & 0x1f;
        packet[2] = pid as u8;
        packet[3] = 0x20 | (continuity_counter & 0x0f);
        packet[4] = (packet.len() - 5) as u8;
        packet[5] = 0x80;
        packet
    }

    fn open_filter_runtime_with_queue(
        filter_id: i32,
        generation: u64,
        open_type: FilterOpenType,
        config: Option<FilterPipelineConfig>,
    ) -> FilterRuntime {
        DemuxRuntime::open_filter_runtime_from_request(
            filter_id,
            generation,
            &OpenFilterRequest {
                open_type,
                buffer_size: 4096,
                callback_present: false,
            },
            config,
        )
    }

    fn started_audio_filter_runtime(filter_id: i32, pid: i32) -> DemuxRuntime {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsAudio,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(pid),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux
            .configure_filter_av_stream_type(
                filter_id,
                AvStreamTypeConfig {
                    kind: AvStreamKind::Audio,
                    stream_type: 0x0f,
                },
            )
            .unwrap();
        let _shared_handle = demux.export_filter_av_shared_handle(filter_id).unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        demux
    }

    fn started_section_filter_runtime(filter_id: i32) -> DemuxRuntime {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsSection,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(0x0020),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        demux
    }

    #[test]
    fn pcr_clock_anchor_advances_and_flush_invalidates_it() {
        let filter_id = 71;
        let pid = 0x0100;
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsPcr,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(pid),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        assert!(!demux.queue_exists(filter_id));
        demux.start_filter_runtime(filter_id).unwrap();

        let base = 90_000;
        let report = demux.push_ts_packet_from_origin(
            &pcr_packet(pid as u16, 0, base),
            TsInputOrigin::frontend(1),
        );
        assert_eq!(report.accepted_packets, 1);
        assert!(report.generated_events.is_empty());
        assert!(demux
            .pcr_clock_time_90khz(filter_id)
            .is_some_and(|value| value >= base));

        demux.flush_filter_runtime(filter_id).unwrap();
        assert_eq!(demux.pcr_clock_time_90khz(filter_id), None);
    }

    #[test]
    fn pcr_discontinuity_requires_a_following_clean_anchor() {
        let filter_id = 72;
        let pid = 0x0100;
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsPcr,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(pid),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(filter_id).unwrap();

        let _ = demux.push_ts_packet_from_origin(
            &pcr_packet(pid as u16, 0, 90_000),
            TsInputOrigin::frontend(1),
        );
        assert!(demux.pcr_clock_time_90khz(filter_id).is_some());

        let mut discontinuity = pcr_packet(pid as u16, 1, 180_000);
        discontinuity[5] |= 0x80;
        let _ = demux.push_ts_packet_from_origin(&discontinuity, TsInputOrigin::frontend(1));
        assert_eq!(demux.pcr_clock_time_90khz(filter_id), None);

        let _ = demux.push_ts_packet_from_origin(
            &pcr_packet(pid as u16, 2, 270_000),
            TsInputOrigin::frontend(1),
        );
        assert!(demux
            .pcr_clock_time_90khz(filter_id)
            .is_some_and(|value| value >= 270_000));
    }

    #[test]
    fn pcr_discontinuity_without_pcr_invalidates_anchor() {
        let filter_id = 75;
        let pid = 0x0100;
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsPcr,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(pid),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        let _ = demux.push_ts_packet_from_origin(
            &pcr_packet(pid as u16, 0, 90_000),
            TsInputOrigin::frontend(1),
        );
        assert!(demux.pcr_clock_time_90khz(filter_id).is_some());

        let _ = demux.push_ts_packet_from_origin(
            &discontinuity_packet_without_pcr(pid as u16, 1),
            TsInputOrigin::frontend(1),
        );

        assert_eq!(demux.pcr_clock_time_90khz(filter_id), None);
    }

    #[test]
    fn duplicate_and_tei_pcr_packets_do_not_replace_clean_anchor() {
        let filter_id = 76;
        let pid = 0x0100;
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsPcr,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(pid),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        let first = pcr_payload_packet(pid as u16, 0, 90_000);
        let _ = demux.push_ts_packet_from_origin(&first, TsInputOrigin::frontend(1));
        let clean_anchor = demux.pcr_anchor_observation_for_test(filter_id).unwrap();

        let _ = demux.push_ts_packet_from_origin(&first, TsInputOrigin::frontend(1));
        assert_eq!(
            demux.pcr_anchor_observation_for_test(filter_id),
            Some(clean_anchor)
        );
        let mut tei = pcr_payload_packet(pid as u16, 1, 1_800_000);
        tei[1] |= 0x80;
        let _ = demux.push_ts_packet_from_origin(&tei, TsInputOrigin::frontend(1));

        assert_eq!(
            demux.pcr_anchor_observation_for_test(filter_id),
            Some(clean_anchor)
        );
        assert!(demux
            .pcr_clock_time_90khz(filter_id)
            .is_some_and(|value| (90_000..450_000).contains(&value)));
    }

    #[test]
    fn ts_delivery_matches_each_filter_once_and_preserves_payload_and_clock() {
        use crate::packet_pipeline::PipelineFilterView;

        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, count, pid, bytes) in [
            (FilterOpenType::TsSection, 8, 0x14, tdt.as_slice()),
            (FilterOpenType::TsPes, 1, 0x100, pes.as_slice()),
            (FilterOpenType::TsPcr, 4, 0x100, &[][..]),
        ] {
            for origin in [
                TsInputOrigin::frontend(1),
                TsInputOrigin::playback_dvr(90, 1, 1),
            ] {
                for matched in [true, false] {
                    for payload in [true, false] {
                        let mut demux = DemuxRuntime::new(1, 1);
                        for id in 1..=count {
                            demux
                                .register_filter(open_filter_runtime_with_queue(id, 1, kind, None))
                                .unwrap();
                            demux
                                .configure_filter_runtime(
                                    id,
                                    FilterPipelineConfig {
                                        tpid: Some(pid),
                                        raw: false,
                                        record_index: None,
                                    },
                                )
                                .unwrap();
                            demux.start_filter_runtime(id).unwrap();
                        }
                        let packet_pid = if matched { pid } else { pid + 1 } as u16;
                        let data = if kind == FilterOpenType::TsSection {
                            [&[0], bytes].concat()
                        } else {
                            bytes.to_vec()
                        };
                        let _ = PipelineFilterView::take_packet_match_calls_for_test();
                        for cc in 0..16 {
                            let base = 90_000 + u64::from(cc) * 90;
                            let packet = if !payload {
                                pcr_packet(packet_pid, 0, base)
                            } else if kind == FilterOpenType::TsPcr {
                                pcr_payload_packet(packet_pid, cc, base)
                            } else {
                                exact_pes_ts(packet_pid, cc, true, false, &data)
                            };
                            assert_eq!(
                                demux
                                    .push_ts_packet_from_origin(&packet, origin)
                                    .accepted_packets,
                                1
                            );
                            for id in 1..=count {
                                if kind == FilterOpenType::TsPcr {
                                    assert_eq!(
                                        demux
                                            .pcr_anchor_observation_for_test(id)
                                            .map(|anchor| anchor.0),
                                        matched.then_some(base)
                                    );
                                } else {
                                    assert_eq!(
                                        demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                                        if matched && payload { bytes } else { &[][..] }
                                    );
                                }
                            }
                        }
                        assert_eq!(PipelineFilterView::take_packet_match_calls_for_test(), count as usize * 16,
                            "kind={kind:?}, matched={matched}, payload={payload}, origin={origin:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn pcr_updated_duplicate_observes_clock_without_second_payload_delivery() {
        let pid = 0x100;
        let origin = TsInputOrigin::frontend(1);
        for updated in [90_000, 90_009, 89_991] {
            for cc in [0, 1] {
                for explicit in [false, true] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    for (id, kind) in [(73, FilterOpenType::TsPcr), (74, FilterOpenType::TsPes)] {
                        demux
                            .register_filter(open_filter_runtime_with_queue(id, 1, kind, None))
                            .unwrap();
                        demux
                            .configure_filter_runtime(
                                id,
                                FilterPipelineConfig {
                                    tpid: Some(pid),
                                    raw: false,
                                    record_index: None,
                                },
                            )
                            .unwrap();
                        demux.start_filter_runtime(id).unwrap();
                    }
                    let make = |cc, base| {
                        let mut packet = pcr_payload_packet(pid as u16, cc, base);
                        packet[1] |= 0x40;
                        if explicit {
                            packet[5] |= 0x80;
                        }
                        packet[12..21].copy_from_slice(&[0, 0, 1, 0xe0, 0, 170, 0x80, 0, 0]);
                        packet
                    };
                    let first = make(0, 90_000);
                    let second = make(cc, updated);
                    let _ = demux.push_ts_packet_from_origin(&first, origin);
                    let initial = demux.pcr_anchor_observation_for_test(73);
                    assert_eq!(initial.is_none(), explicit);
                    let _ = demux.push_ts_packet_from_origin(&second, origin);
                    let observed = demux.pcr_anchor_observation_for_test(73);
                    if (explicit && (cc != 0 || updated == 90_000))
                        || (!explicit && updated < 90_000)
                    {
                        assert_eq!(observed, None);
                    } else if updated == 90_000 && cc == 0 {
                        assert_eq!(observed, initial);
                    } else {
                        let observed = observed.unwrap();
                        assert_eq!(observed.0, updated);
                        if let Some(initial) = initial {
                            assert!(observed.1 >= initial.1);
                        }
                    }
                    assert_eq!(
                        demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                        if cc == 0 {
                            first[12..].to_vec()
                        } else {
                            [first[12..].as_ref(), second[12..].as_ref()].concat()
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn duplicate_candidate_expires_after_same_pid_packet_or_one_repeat() {
        let origin = TsInputOrigin::frontend(1);
        for explicit in [false, true] {
            for (between, stop, kind) in [0, 1, 2, 3].into_iter().flat_map(|between| {
                [None, Some(74), Some(72)]
                    .into_iter()
                    .flat_map(move |stop| {
                        [FilterOpenType::TsPes, FilterOpenType::TsPcr]
                            .map(|kind| (between, stop, kind))
                    })
            }) {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_filter(open_filter_runtime_with_queue(74, 1, kind, None))
                    .unwrap();
                demux
                    .configure_filter_runtime(
                        74,
                        FilterPipelineConfig {
                            tpid: Some(0x100),
                            raw: false,
                            record_index: None,
                        },
                    )
                    .unwrap();
                demux.start_filter_runtime(74).unwrap();
                if stop.is_some() {
                    connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                }
                let make = |base| {
                    let mut p = pcr_payload_packet(0x100, 5, base);
                    p[1] |= 0x40;
                    if explicit {
                        p[5] |= 0x80;
                    }
                    p[12..21].copy_from_slice(&[0, 0, 1, 0xe0, 0, 170, 0x80, 0, 0]);
                    p
                };
                let first = make(90_000);
                let _ = demux.push_ts_packet_from_origin(&first, origin);
                if let Some(stop) = stop {
                    demux.stop_filter_runtime(stop).unwrap();
                }
                match between {
                    0 => {
                        let _ = demux.push_ts_packet_from_origin(&make(90_009), origin);
                    }
                    1 => {
                        let _ =
                            demux.push_ts_packet_from_origin(&pcr_packet(0x100, 5, 90_009), origin);
                    }
                    2 => {
                        let _ =
                            demux.push_ts_packet_from_origin(&pcr_packet(0x101, 5, 90_009), origin);
                    }
                    _ => {}
                }
                if let Some(stop) = stop {
                    demux.start_filter_runtime(stop).unwrap();
                }
                let report = demux.push_ts_packet_from_origin(&make(90_018), origin);
                let is_repeat = report.diagnostics.iter().any(|diagnostic| {
                    matches!(
                        diagnostic,
                        PipelineDiagnostic::DuplicatePacketAssemblySuppressed { .. }
                    )
                });
                assert_eq!(is_repeat, between >= 2);
                if kind == FilterOpenType::TsPes {
                    assert_eq!(
                        demux.read_filter_fmq_bytes_for_test(74).unwrap().len(),
                        if explicit && between < 2 { 352 } else { 176 }
                    );
                } else if explicit {
                    assert_eq!(
                        demux
                            .pcr_anchor_observation_for_test(74)
                            .map(|anchor| anchor.0),
                        (between >= 2).then_some(90_018)
                    );
                }
            }
        }
    }

    #[test]
    fn raw_stop_invalidates_only_descendant_pcr_clocks_at_commit() {
        let origin = TsInputOrigin::frontend(1);
        for (depth, during) in [(1, 0), (1, 1), (1, 2), (1, 3), (2, 0)] {
            let mut demux = DemuxRuntime::new(1, 1);
            for filter_id in [74, 75] {
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        filter_id,
                        1,
                        FilterOpenType::TsPcr,
                        None,
                    ))
                    .unwrap();
                demux
                    .configure_filter_runtime(
                        filter_id,
                        FilterPipelineConfig {
                            tpid: Some(0x100),
                            raw: false,
                            record_index: None,
                        },
                    )
                    .unwrap();
                demux.start_filter_runtime(filter_id).unwrap();
            }
            connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
            if depth == 2 {
                connect_raw_source_for_stop_test(&mut demux, 71, 72, 0x100);
            }
            let first = pcr_payload_packet(0x100, 5, 90_000);
            let _ = demux.push_ts_packet_from_origin(&first, origin);
            assert_eq!(demux.pcr_anchor_observation_for_test(74).unwrap().0, 90_000);
            assert_eq!(demux.pcr_anchor_observation_for_test(75).unwrap().0, 90_000);
            let source = if depth == 2 { 71 } else { 72 };
            demux.stop_filter_runtime(source).unwrap();
            assert!(demux.pcr_clock_time_90khz(74).is_none());
            assert_eq!(demux.pcr_anchor_observation_for_test(75).unwrap().0, 90_000);
            match during {
                1 => {
                    let _ = demux.push_ts_packet_from_origin(&pcr_packet(0x101, 5, 90_009), origin);
                }
                2 => {
                    let _ = demux.push_ts_packet_from_origin(&first, origin);
                }
                3 => {
                    let _ = demux
                        .push_ts_packet_from_origin(&pcr_payload_packet(0x100, 5, 90_009), origin);
                }
                _ => {}
            }
            demux.start_filter_runtime(source).unwrap();
            assert!(demux.pcr_clock_time_90khz(74).is_none());
            assert!(demux.pcr_clock_time_90khz(75).is_some());
            let _ = demux.push_ts_packet_from_origin(&pcr_packet(0x100, 5, 90_018), origin);
            assert_eq!(demux.pcr_anchor_observation_for_test(74).unwrap().0, 90_018);
            assert_eq!(demux.pcr_anchor_observation_for_test(75).unwrap().0, 90_018);
        }
    }

    #[test]
    fn playback_and_raw_boundaries_invalidate_descendant_pcr_repeat_candidates() {
        let pid = 0x100;
        let dvr_id = 87;
        // 同じ世代の再送・Playback flush・Raw flush・同一設定の再指定を区別する。
        for depth in [1, 2] {
            for boundary in [0, 1, 2, 3] {
                let mut demux = DemuxRuntime::new(1, 1);
                for id in [73, 74, 75] {
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            id,
                            1,
                            FilterOpenType::TsPcr,
                            None,
                        ))
                        .unwrap();
                    demux
                        .configure_filter_runtime(
                            id,
                            FilterPipelineConfig {
                                tpid: Some(pid),
                                raw: false,
                                record_index: None,
                            },
                        )
                        .unwrap();
                    demux.start_filter_runtime(id).unwrap();
                }
                connect_raw_source_for_stop_test(&mut demux, 72, 74, pid);
                if depth == 2 {
                    connect_raw_source_for_stop_test(&mut demux, 71, 72, pid);
                }
                connect_raw_source_for_stop_test(&mut demux, 76, 75, pid);
                start_record_test_playback(&mut demux, dvr_id);
                let clock = |demux: &DemuxRuntime, filter| {
                    demux
                        .pcr_anchor_observation_for_test(filter)
                        .map(|(pcr, _)| pcr)
                };
                feed_record_test_playback(
                    &mut demux,
                    dvr_id,
                    &pcr_payload_packet(pid as u16, 4, 89_991),
                );
                let source = if depth == 2 { 71 } else { 72 };
                let mut first = pcr_payload_packet(pid as u16, 5, 90_000);
                first[5] |= 0x80;
                feed_record_test_playback(&mut demux, dvr_id, &first);
                for id in [73, 74, 75] {
                    assert_eq!(clock(&demux, id), None);
                }
                match boundary {
                    1 => {
                        let generation = demux.dvr(dvr_id).unwrap().generation();
                        demux.flush_dvr_runtime(dvr_id).unwrap();
                        assert_eq!(demux.dvr(dvr_id).unwrap().generation(), generation + 1);
                    }
                    2 => {
                        let generation = demux.filter(source).unwrap().generation();
                        demux.flush_filter_runtime(source).unwrap();
                        assert_eq!(demux.filter(source).unwrap().generation(), generation + 1);
                    }
                    3 => {
                        let generation = demux.filter(source).unwrap().generation();
                        demux.stop_filter_runtime(source).unwrap();
                        assert_eq!(
                            demux
                                .configure_filter_runtime_with_typed_request(
                                    FilterRuntimeConfigureRequest::new(
                                        source,
                                        FilterConfig {
                                            open_type: FilterOpenType::TsRaw,
                                            tpid: pid,
                                            kind: FilterConfigKind::TsRaw,
                                        },
                                    )
                                )
                                .1
                                .unwrap(),
                            FilterConfigureOutcome::Noop
                        );
                        assert_eq!(demux.filter(source).unwrap().generation(), generation);
                        demux.start_filter_runtime(source).unwrap();
                    }
                    _ => {}
                }
                let mut updated = pcr_payload_packet(pid as u16, 5, 90_009);
                updated[5] |= 0x80;
                feed_record_test_playback(&mut demux, dvr_id, &updated);
                assert_eq!(clock(&demux, 73), (boundary != 1).then_some(90_009));
                assert_eq!(
                    clock(&demux, 74),
                    (boundary == 0 || boundary == 3).then_some(90_009)
                );
                assert_eq!(clock(&demux, 75), (boundary != 1).then_some(90_009));
                feed_record_test_playback(
                    &mut demux,
                    dvr_id,
                    &pcr_payload_packet(pid as u16, 6, 90_018),
                );
                for id in [73, 74, 75] {
                    assert_eq!(clock(&demux, id), Some(90_018));
                }
            }
        }
    }

    #[test]
    fn unused_or_previous_playback_boundary_preserves_current_frontend_pes() {
        let origin = TsInputOrigin::frontend(1);
        let dvr_id = 87;
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for prior_playback in [false, true] {
            for boundary in [0, 1, 2, 3] {
                let mut demux = started_filter_pair_for_input_test(FilterOpenType::TsPes, 0x100);
                connect_raw_source_for_stop_test(&mut demux, 72, 73, 0x100);
                demux
                    .register_dvr(DemuxRuntime::open_dvr_runtime(
                        dvr_id,
                        1,
                        DvrKind::Playback,
                        8192,
                        true,
                    ))
                    .unwrap();
                demux.configure_dvr_runtime(dvr_id).unwrap();
                if prior_playback {
                    demux.start_dvr_runtime(dvr_id).unwrap();
                    let mut playback_pes = pes;
                    playback_pes[9] = 0x44;
                    let first = exact_pes_ts(0x100, 0, true, false, &playback_pes[..10]);
                    feed_record_test_playback(&mut demux, dvr_id, &first);
                    demux.stop_dvr_runtime(dvr_id).unwrap();
                }
                let _ = demux.push_ts_packet_from_origin(
                    &exact_pes_ts(0x100, 0, true, false, &pes[..10]),
                    origin,
                );
                match boundary {
                    1 => demux.flush_dvr_runtime(dvr_id).unwrap(),
                    2 => demux.remove_dvr(dvr_id).unwrap(),
                    3 => {
                        demux.configure_dvr_runtime(dvr_id).unwrap();
                    }
                    _ => {}
                }
                let _ = demux.push_ts_packet_from_origin(
                    &exact_pes_ts(0x100, 1, false, false, &pes[10..]),
                    origin,
                );
                for id in [73, 74] {
                    assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), pes);
                }
            }
        }
    }

    #[test]
    fn observation_only_raw_branches_do_not_add_delivery_diagnostics_or_counts() {
        let origin = TsInputOrigin::frontend(1);
        let a = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xaa];
        let first = exact_pes_ts(0x100, 5, true, true, &a);
        for (branches, upstream, sibling) in [
            (1, false, false),
            (3, false, false),
            (3, true, false),
            (3, false, true),
            (3, true, true),
        ] {
            let mut demux = DemuxRuntime::new(1, 1);
            let sinks = (0..branches).map(|i| 90 + i).chain(sibling.then_some(99));
            for sink in sinks {
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        sink,
                        1,
                        FilterOpenType::TsPes,
                        None,
                    ))
                    .unwrap();
                demux
                    .configure_filter_runtime(
                        sink,
                        FilterPipelineConfig {
                            tpid: Some(0x100),
                            raw: false,
                            record_index: None,
                        },
                    )
                    .unwrap();
                demux.start_filter_runtime(sink).unwrap();
                if sink == 99 {
                    demux.stop_filter_runtime(sink).unwrap();
                    demux.set_filter_source_non_null(sink, 80).1.unwrap();
                    demux.start_filter_runtime(sink).unwrap();
                } else {
                    connect_raw_source_for_stop_test(&mut demux, sink - 10, sink, 0x100);
                }
            }
            let _ = demux.push_ts_packet_from_origin(&first, origin);
            let stopped: Vec<_> = (0..branches)
                .map(|i| if upstream { 80 + i } else { 90 + i })
                .collect();
            for sink in &stopped {
                demux.stop_filter_runtime(*sink).unwrap();
            }
            let before = demux
                .pipeline_diagnostic_counters()
                .duplicate_packets_observed;
            let report = demux.push_ts_packet_from_origin(&first, origin);
            let expected = if sibling && !upstream { 2 } else { 1 };
            assert_eq!(
                report
                    .diagnostics
                    .iter()
                    .filter(|d| matches!(
                        d,
                        PipelineDiagnostic::DuplicatePacketAssemblySuppressed { .. }
                    ))
                    .count(),
                expected
            );
            assert_eq!(
                demux
                    .pipeline_diagnostic_counters()
                    .duplicate_packets_observed
                    - before,
                expected as u64
            );
            for sink in stopped {
                demux.start_filter_runtime(sink).unwrap();
            }
            let report = demux.push_ts_packet_from_origin(&first, origin);
            assert_eq!(
                report
                    .generated_events
                    .iter()
                    .filter(|e| matches!(e, PipelineGeneratedEvent::PesPacketReady { .. }))
                    .count(),
                branches as usize + usize::from(sibling)
            );
        }
    }

    #[test]
    fn playback_dvr_configure_preserves_and_flush_invalidates_pcr_clock_anchor() {
        let filter_id = 73;
        let dvr_id = 74;
        let pid = 0x0100;
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsPcr,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(pid),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        let _ = demux.push_ts_packet_from_origin(
            &pcr_packet(pid as u16, 0, 90_000),
            TsInputOrigin::frontend(1),
        );
        assert!(demux.pcr_clock_time_90khz(filter_id).is_some());

        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                dvr_id,
                1,
                crate::runtime::DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(dvr_id).unwrap();

        assert!(demux.pcr_clock_time_90khz(filter_id).is_some());
        demux.flush_dvr_runtime(dvr_id).unwrap();
        assert_eq!(demux.pcr_clock_time_90khz(filter_id), None);
    }

    #[test]
    fn av_sync_id_tables_allow_many_media_filters_and_remove_only_the_target_relation() {
        let pcr_filter_id = 77;
        let audio_filter_id = 78;
        let video_filter_id = 79;
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                pcr_filter_id,
                1,
                FilterOpenType::TsPcr,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                pcr_filter_id,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        for (filter_id, open_type, tpid) in [
            (audio_filter_id, FilterOpenType::TsAudio, 0x0101),
            (video_filter_id, FilterOpenType::TsVideo, 0x0102),
        ] {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    filter_id, 1, open_type, None,
                ))
                .unwrap();
            demux
                .configure_filter_runtime(
                    filter_id,
                    FilterPipelineConfig {
                        tpid: Some(tpid),
                        raw: false,
                        record_index: None,
                    },
                )
                .unwrap();
        }

        assert_eq!(
            demux.av_sync_hw_id_for_media_filter(audio_filter_id),
            Some(pcr_filter_id)
        );
        assert_eq!(
            demux.av_sync_hw_id_for_media_filter(video_filter_id),
            Some(pcr_filter_id)
        );
        assert_eq!(
            demux.pcr_filter_id_for_av_sync_hw_id(pcr_filter_id),
            Some(pcr_filter_id)
        );

        demux.remove_filter(audio_filter_id).unwrap();
        assert_eq!(demux.av_sync_hw_id_for_media_filter(audio_filter_id), None);
        assert_eq!(
            demux.av_sync_hw_id_for_media_filter(video_filter_id),
            Some(pcr_filter_id)
        );

        demux.remove_filter(pcr_filter_id).unwrap();
        assert_eq!(demux.av_sync_hw_id_for_media_filter(video_filter_id), None);
        assert_eq!(demux.pcr_filter_id_for_av_sync_hw_id(pcr_filter_id), None);
    }

    fn first_fd_identity(snapshot: QueueDescriptorSnapshot) -> (u64, u64) {
        let (_grantors, fds, _ints, _quantum, _flags) = snapshot.into_parts();
        let metadata = fds[0].metadata().unwrap();
        (metadata.dev(), metadata.ino())
    }

    #[test]
    fn input_origin_generation_keys_are_distinct() {
        assert_ne!(TsInputOrigin::frontend(1), TsInputOrigin::frontend(2));
        assert_ne!(
            TsInputOrigin::playback_dvr(1, 1, 0),
            TsInputOrigin::playback_dvr(1, 2, 0)
        );
        assert_ne!(
            TsInputOrigin::playback_dvr(1, 1, 0),
            TsInputOrigin::playback_dvr(2, 1, 0)
        );
    }

    #[test]
    fn source_boundary_missing_queue_does_not_create_queue() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                10,
                1,
                PipelineOpenKind::Raw,
                None,
            ))
            .unwrap();
        assert!(!demux.queue_exists(10));
        let (report, result) = apply_filter_source_boundary_change(&mut demux, 10, None);
        assert!(result.is_err());
        assert_eq!(
            report.outcome(),
            SourceBoundaryOutcome::Failed {
                step: SourceBoundaryStep::ValidateQueue,
                primary_error: DemuxRuntimeErrorKind::QueueMissing,
            }
        );
        assert!(!report.steps().contains(&SourceBoundaryStep::StreamBoundary));
        assert_eq!(demux.filter(10).unwrap().source_relation_generation(), 1);
        assert!(!demux.queue_exists(10));
    }

    #[test]
    fn source_boundary_missing_queue_preserves_existing_source() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                40,
                1,
                PipelineOpenKind::Raw,
                None,
            ))
            .unwrap();
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                41,
                1,
                PipelineOpenKind::Pes,
                None,
            ))
            .unwrap();
        assert!(demux
            .filter_mut(41)
            .unwrap()
            .set_source_filter_for_test(40, 1));
        assert!(!demux.queue_exists(41));

        let (report, result) = apply_filter_source_boundary_change(&mut demux, 41, None);

        assert!(result.is_err());
        assert_eq!(
            report.outcome(),
            SourceBoundaryOutcome::Failed {
                step: SourceBoundaryStep::ValidateQueue,
                primary_error: DemuxRuntimeErrorKind::QueueMissing,
            }
        );
        assert!(!report.steps().contains(&SourceBoundaryStep::StreamBoundary));
        assert_eq!(
            demux.filter(41).unwrap().snapshot().source,
            FilterSource::SourceFilter {
                source_filter_id: 40,
                source_filter_generation: 1,
            }
        );
    }

    #[test]
    fn set_filter_source_non_null_allows_pes_sink_for_ts_linkcap() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                40,
                1,
                FilterOpenType::TsRaw,
                Some(FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                }),
            ))
            .unwrap();
        demux
            .register_filter(open_filter_runtime_with_queue(
                41,
                1,
                FilterOpenType::TsPes,
                Some(FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: true,
                    record_index: None,
                }),
            ))
            .unwrap();
        demux.create_filter_queue(41).unwrap();
        assert!(demux.filter(41).unwrap().snapshot().queue_present);

        let result = demux.set_filter_source_non_null(41, 40).1;

        result.unwrap();
        let sink = demux.filter(41).unwrap().snapshot();
        assert!(sink.queue_present);
        assert_eq!(
            sink.source,
            FilterSource::SourceFilter {
                source_filter_id: 40,
                source_filter_generation: 1,
            }
        );
    }

    #[test]
    fn set_filter_source_non_null_allows_raw_sink_for_ts_linkcap() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                50,
                1,
                FilterOpenType::TsRaw,
                Some(FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: true,
                    record_index: None,
                }),
            ))
            .unwrap();
        demux
            .register_filter(open_filter_runtime_with_queue(
                51,
                1,
                FilterOpenType::TsRaw,
                Some(FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: true,
                    record_index: None,
                }),
            ))
            .unwrap();
        demux.create_filter_queue(51).unwrap();

        let reset = demux.set_filter_source_non_null(51, 50).1.unwrap();

        assert!(reset.cleared);
        let sink = demux.filter(51).unwrap().snapshot();
        assert_eq!(
            sink.source,
            FilterSource::SourceFilter {
                source_filter_id: 50,
                source_filter_generation: 1,
            }
        );
    }

    #[test]
    fn undefined_ts_uses_the_same_raw_pipeline_kind_as_ts_linkcap_sinks() {
        let filter =
            DemuxRuntime::open_filter_runtime_typed(71, 1, FilterOpenType::TsUndefined, None);
        assert_eq!(filter.snapshot().open_type, FilterOpenType::TsUndefined);
        assert_eq!(filter.open_kind(), PipelineOpenKind::Raw);
    }

    #[test]
    fn set_filter_source_non_null_allows_record_sink_for_ts_linkcap() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                52,
                1,
                FilterOpenType::TsRaw,
                Some(FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: true,
                    record_index: None,
                }),
            ))
            .unwrap();
        demux
            .register_filter(open_filter_runtime_with_queue(
                53,
                1,
                FilterOpenType::TsRecord,
                Some(FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                }),
            ))
            .unwrap();
        demux.create_filter_queue(53).unwrap();

        let reset = demux.set_filter_source_non_null(53, 52).1.unwrap();

        assert!(reset.cleared);
        let sink = demux.filter(53).unwrap().snapshot();
        assert_eq!(
            sink.source,
            FilterSource::SourceFilter {
                source_filter_id: 52,
                source_filter_generation: 1,
            }
        );
    }

    #[test]
    fn source_filter_runtime_routes_raw_ts_and_preserves_downstream_boundaries() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                54,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        demux
            .register_filter(open_filter_runtime_with_queue(
                55,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        for filter_id in [54, 55] {
            demux
                .configure_filter_runtime(
                    filter_id,
                    FilterPipelineConfig {
                        tpid: Some(0x0100),
                        raw: filter_id == 54,
                        record_index: None,
                    },
                )
                .unwrap();
        }
        demux.set_filter_source_non_null(55, 54).1.unwrap();
        assert_eq!(demux.filter(55).unwrap().source_relation_generation(), 2);
        demux.start_filter_runtime(54).unwrap();
        demux.start_filter_runtime(55).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                56,
                1,
                DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(56).unwrap();
        demux.attach_dvr_filter(56, 55).unwrap();
        demux.start_dvr_runtime(56).unwrap();

        let first = raw_ts_packet(0x0100, 0, &[1, 2, 3, 4]);
        let _ = demux.push_ts_packet_from_origin(&first, TsInputOrigin::frontend(1));
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(54).unwrap(),
            first.to_vec()
        );
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(56).unwrap(),
            first.to_vec()
        );

        let old_source_generation = demux.filter(54).unwrap().generation();
        demux.flush_filter_runtime(54).unwrap();
        let new_source_generation = demux.filter(54).unwrap().generation();
        assert_eq!(new_source_generation, old_source_generation + 1);
        assert_eq!(demux.filter(55).unwrap().source_relation_generation(), 3);
        assert_eq!(
            demux.filter(55).unwrap().state(),
            FilterRuntimeState::Started
        );
        assert_eq!(
            demux.filter(55).unwrap().snapshot().source,
            FilterSource::SourceFilter {
                source_filter_id: 54,
                source_filter_generation: new_source_generation,
            }
        );

        let second = raw_ts_packet(0x0100, 1, &[5, 6, 7, 8]);
        let _ = demux.push_ts_packet_from_origin(&second, TsInputOrigin::frontend(1));
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(54).unwrap(),
            second.to_vec()
        );
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(56).unwrap(),
            second.to_vec()
        );

        demux.remove_filter(54).unwrap();
        assert_eq!(demux.filter(55).unwrap().source_relation_generation(), 4);
        assert_eq!(
            demux.filter(55).unwrap().state(),
            FilterRuntimeState::Started
        );
        assert_eq!(
            demux.filter(55).unwrap().snapshot().source,
            FilterSource::DemuxInput
        );
        let third = raw_ts_packet(0x0100, 2, &[9, 10, 11, 12]);
        let _ = demux.push_ts_packet_from_origin(&third, TsInputOrigin::frontend(1));
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(56).unwrap(),
            third.to_vec()
        );
    }

    #[test]
    fn source_reconfigure_rejects_incompatible_connected_sink_without_mutation() {
        let mut demux = DemuxRuntime::new(1, 1);
        for filter_id in [57, 58] {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    filter_id,
                    1,
                    FilterOpenType::TsRaw,
                    None,
                ))
                .unwrap();
            demux
                .configure_filter_runtime(
                    filter_id,
                    FilterPipelineConfig {
                        tpid: Some(0x0100),
                        raw: true,
                        record_index: None,
                    },
                )
                .unwrap();
        }
        demux.set_filter_source_non_null(58, 57).1.unwrap();
        let source_before = demux.filter_snapshot(57).unwrap();
        let sink_before = demux.filter_snapshot(58).unwrap();

        let (_, result) = FilterConfigureTxn::new(57).configure(
            &mut demux,
            PipelineOpenKind::Raw,
            FilterPipelineConfig {
                tpid: Some(0x0101),
                raw: true,
                record_index: None,
            },
        );

        assert_eq!(result.unwrap_err().kind, DemuxRuntimeErrorKind::PidMismatch);
        assert_eq!(demux.filter_snapshot(57).unwrap(), source_before);
        assert_eq!(demux.filter_snapshot(58).unwrap(), sink_before);
    }

    #[test]
    fn source_reconfigure_advances_origin_and_keeps_compatible_connection() {
        let mut demux = DemuxRuntime::new(1, 1);
        for filter_id in [61, 62] {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    filter_id,
                    1,
                    FilterOpenType::TsRaw,
                    None,
                ))
                .unwrap();
            demux
                .configure_filter_runtime(
                    filter_id,
                    FilterPipelineConfig {
                        tpid: Some(0x0100),
                        raw: true,
                        record_index: None,
                    },
                )
                .unwrap();
        }
        demux.set_filter_source_non_null(62, 61).1.unwrap();
        let old_generation = demux.filter(61).unwrap().generation();

        let (_, result) = FilterConfigureTxn::new(61).configure(
            &mut demux,
            PipelineOpenKind::Raw,
            FilterPipelineConfig {
                tpid: Some(0x0100),
                raw: false,
                record_index: None,
            },
        );

        assert!(result.is_ok());
        let new_generation = demux.filter(61).unwrap().generation();
        assert_eq!(new_generation, old_generation + 1);
        assert_eq!(
            demux.filter(62).unwrap().snapshot().source,
            FilterSource::SourceFilter {
                source_filter_id: 61,
                source_filter_generation: new_generation,
            }
        );
    }

    #[test]
    fn source_filter_connection_rejects_indirect_cycle() {
        let mut demux = DemuxRuntime::new(1, 1);
        for filter_id in [59, 60] {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    filter_id,
                    1,
                    FilterOpenType::TsRaw,
                    Some(FilterPipelineConfig {
                        tpid: Some(0x0100),
                        raw: true,
                        record_index: None,
                    }),
                ))
                .unwrap();
        }
        demux.set_filter_source_non_null(60, 59).1.unwrap();

        let error = demux.set_filter_source_non_null(59, 60).1.unwrap_err();

        assert_eq!(error.kind, DemuxRuntimeErrorKind::SelfReference);
        assert_eq!(
            demux.filter(59).unwrap().snapshot().source,
            FilterSource::DemuxInput
        );
    }

    #[test]
    fn source_generation_exhaustion_fails_source_without_failing_downstream() {
        let mut demux = DemuxRuntime::new(1, 1);
        for filter_id in [63, 64] {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    filter_id,
                    u64::MAX,
                    FilterOpenType::TsRaw,
                    Some(FilterPipelineConfig {
                        tpid: Some(0x0100),
                        raw: true,
                        record_index: None,
                    }),
                ))
                .unwrap();
        }
        demux.set_filter_source_non_null(64, 63).1.unwrap();

        let error = demux.flush_filter_runtime(63).unwrap_err();

        assert_eq!(error.kind, DemuxRuntimeErrorKind::GenerationExhausted);
        assert_eq!(
            demux.filter(63).unwrap().state(),
            FilterRuntimeState::Failed
        );
        assert_eq!(
            demux.filter(64).unwrap().state(),
            FilterRuntimeState::Configured
        );
        assert_eq!(
            demux.filter(64).unwrap().snapshot().source,
            FilterSource::SourceFilter {
                source_filter_id: 63,
                source_filter_generation: u64::MAX,
            }
        );
    }

    #[test]
    fn typed_filter_runtime_preserves_audio_video_open_type() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime_typed(
                20,
                1,
                FilterOpenType::TsAudio,
                None,
            ))
            .unwrap();
        demux
            .register_filter(DemuxRuntime::open_filter_runtime_typed(
                21,
                1,
                FilterOpenType::TsVideo,
                None,
            ))
            .unwrap();

        assert_eq!(
            demux.filter(20).unwrap().snapshot().open_type,
            FilterOpenType::TsAudio
        );
        assert_eq!(demux.filter(20).unwrap().open_kind(), PipelineOpenKind::Av);
        assert_eq!(
            demux.filter(21).unwrap().snapshot().open_type,
            FilterOpenType::TsVideo
        );
        assert_eq!(demux.filter(21).unwrap().open_kind(), PipelineOpenKind::Av);
    }

    #[test]
    fn open_filter_runtime_preserves_request_boundary() {
        let request = OpenFilterRequest {
            open_type: FilterOpenType::TsSection,
            buffer_size: 4096,
            callback_present: true,
        };
        let filter = DemuxRuntime::open_filter_runtime_from_request(22, 1, &request, None);

        assert_eq!(filter.snapshot().open_type, FilterOpenType::TsSection);
        assert_eq!(filter.open_kind(), PipelineOpenKind::Section);
        assert_eq!(filter.buffer_size(), 4096);
        assert!(filter.snapshot().callback_present);
    }

    #[test]
    fn open_dvr_runtime_preserves_request_boundary() {
        let dvr =
            DemuxRuntime::open_dvr_runtime(23, 1, crate::runtime::DvrKind::Playback, 8192, true);

        assert_eq!(dvr.kind(), crate::runtime::DvrKind::Playback);
        assert_eq!(dvr.buffer_size(), 8192);
        assert!(dvr.snapshot().callback_present);
        assert!(dvr.snapshot().playback_assembler_present);
    }

    #[test]
    fn raw_filter_queue_desc_is_available_before_configure() {
        let mut demux = DemuxRuntime::new(1, 1);
        let request = OpenFilterRequest {
            open_type: FilterOpenType::TsRaw,
            buffer_size: 4096,
            callback_present: true,
        };
        demux
            .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                24, 1, &request, None,
            ))
            .unwrap();

        let snapshot = demux
            .filter_queue_descriptor_export_plan(24)
            .and_then(|plan| {
                plan.export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)
            })
            .expect("raw filter queue descriptor must exist before configure");

        let (grantors, fds, _ints, quantum, _flags) = snapshot.into_parts();
        assert!(!grantors.is_empty());
        assert!(!fds.is_empty());
        assert!(quantum > 0);
    }

    #[test]
    fn av_filter_queue_desc_is_unavailable() {
        let mut demux = DemuxRuntime::new(1, 1);
        let request = OpenFilterRequest {
            open_type: FilterOpenType::TsVideo,
            buffer_size: 4096,
            callback_present: true,
        };
        demux
            .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                25, 1, &request, None,
            ))
            .unwrap();

        assert!(matches!(
            demux
                .filter_queue_descriptor_export_plan(25)
                .and_then(|plan| plan
                    .export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)),
            Err(QueueDescriptorQueryError::Unavailable(25))
        ));
    }

    #[test]
    fn dvr_queue_desc_exists_at_open_and_keeps_identity_after_configure() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                26,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();

        let open_snapshot = demux
            .dvr_queue_descriptor_export_plan(26)
            .and_then(|plan| {
                plan.export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)
            })
            .expect("open DVR queue descriptor must exist");
        let open_identity = first_fd_identity(open_snapshot);

        demux.configure_dvr_runtime(26).unwrap();
        let snapshot = demux
            .dvr_queue_descriptor_export_plan(26)
            .and_then(|plan| {
                plan.export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)
            })
            .expect("configured DVR queue descriptor must exist");
        let (grantors, fds, _ints, quantum, _flags) = snapshot.into_parts();
        assert!(!grantors.is_empty());
        assert!(!fds.is_empty());
        assert!(quantum > 0);
        let metadata = fds[0].metadata().unwrap();
        assert_eq!(open_identity, (metadata.dev(), metadata.ino()));
    }

    #[test]
    fn unconfigured_playback_flush_checks_lifecycle_before_generation() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                94,
                u64::MAX,
                DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();

        let error = demux.flush_dvr_runtime(94).unwrap_err();

        assert_eq!(error.kind, DemuxRuntimeErrorKind::InvalidState);
        assert_eq!(demux.dvr(94).unwrap().state(), DvrRuntimeState::Open);
        assert_eq!(demux.dvr(94).unwrap().generation(), u64::MAX);
    }

    #[test]
    fn raw_filter_queue_desc_preserves_backing_across_reconfigure() {
        let mut demux = DemuxRuntime::new(1, 1);
        let request = OpenFilterRequest {
            open_type: FilterOpenType::TsRaw,
            buffer_size: 4096,
            callback_present: true,
        };
        demux
            .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                27, 1, &request, None,
            ))
            .unwrap();
        let first = demux
            .filter_queue_descriptor_export_plan(27)
            .and_then(|plan| {
                plan.export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)
            })
            .unwrap();
        let first_identity = first_fd_identity(first);

        FilterConfigureTxn::new(27)
            .configure(
                &mut demux,
                PipelineOpenKind::Raw,
                FilterPipelineConfig {
                    tpid: Some(0x0123),
                    raw: false,
                    record_index: None,
                },
            )
            .1
            .unwrap();
        let second = demux
            .filter_queue_descriptor_export_plan(27)
            .and_then(|plan| {
                plan.export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)
            })
            .unwrap();

        assert_eq!(first_identity, first_fd_identity(second));
    }

    #[test]
    fn dvr_queue_desc_preserves_backing_across_reconfigure() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                28,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();

        demux
            .configure_dvr_runtime_with_typed_request(DvrRuntimeConfigureRequest::new(
                28,
                1,
                188,
                376,
                DvrDataFormat::Ts,
                188,
            ))
            .1
            .unwrap();
        let first = demux
            .dvr_queue_descriptor_export_plan(28)
            .and_then(|plan| {
                plan.export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)
            })
            .unwrap();
        let first_identity = first_fd_identity(first);

        demux
            .configure_dvr_runtime_with_typed_request(DvrRuntimeConfigureRequest::new(
                28,
                3,
                376,
                752,
                DvrDataFormat::Ts,
                188,
            ))
            .1
            .unwrap();
        let second = demux
            .dvr_queue_descriptor_export_plan(28)
            .and_then(|plan| {
                plan.export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)
            })
            .unwrap();

        assert_eq!(first_identity, first_fd_identity(second));
    }

    #[test]
    fn playback_dvr_start_stop_and_flush_follow_state_machine() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                34,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                34,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(34).unwrap();
        demux
            .register_filter(open_filter_runtime_with_queue(
                36,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                36,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(36).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                37,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(37).unwrap();
        demux.attach_dvr_filter(37, 36).unwrap();
        demux.start_dvr_runtime(37).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                35,
                1,
                crate::runtime::DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();

        demux.configure_dvr_runtime(35).unwrap();
        assert_eq!(demux.dvr(35).unwrap().state(), DvrRuntimeState::Configured);

        let first_packet = raw_ts_packet(0x0100, 0, &[0x01, 0x02, 0x03, 0x04]);
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(35, &first_packet)
                .unwrap(),
            188
        );
        assert_eq!(
            demux.consume_playback_dvr_queue_for_test(35).unwrap(),
            crate::runtime::PlaybackConsumeReport::default()
        );
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(34).unwrap(),
            Vec::<u8>::new()
        );

        demux.start_dvr_runtime(35).unwrap();
        assert_eq!(demux.dvr(35).unwrap().state(), DvrRuntimeState::Started);
        let first_consume = demux.consume_playback_dvr_queue_for_test(35).unwrap();
        assert_eq!(first_consume.bytes_read, 188);
        assert_eq!(first_consume.completed_packets, 1);
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(34).unwrap(),
            first_packet.to_vec()
        );
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(37).unwrap(),
            first_packet.to_vec()
        );

        demux.stop_dvr_runtime(35).unwrap();
        assert_eq!(demux.dvr(35).unwrap().state(), DvrRuntimeState::Stopped);

        let second_packet = raw_ts_packet(0x0100, 1, &[0x05, 0x06, 0x07, 0x08]);
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(35, &second_packet)
                .unwrap(),
            188
        );
        demux.start_dvr_runtime(35).unwrap();
        let second_consume = demux.consume_playback_dvr_queue_for_test(35).unwrap();
        assert_eq!(second_consume.bytes_read, 188);
        assert_eq!(second_consume.completed_packets, 1);
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(34).unwrap(),
            [first_packet.to_vec(), second_packet.to_vec()].concat()
        );
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(37).unwrap(),
            second_packet.to_vec()
        );

        demux.stop_dvr_runtime(35).unwrap();
        assert_eq!(demux.dvr(35).unwrap().state(), DvrRuntimeState::Stopped);
        let third_packet = raw_ts_packet(0x0100, 2, &[0x09, 0x0a, 0x0b, 0x0c]);
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(35, &third_packet)
                .unwrap(),
            188
        );
        demux.flush_dvr_runtime(35).unwrap();
        demux.start_dvr_runtime(35).unwrap();
        let after_flush = demux.consume_playback_dvr_queue_for_test(35).unwrap();
        assert_eq!(after_flush.bytes_read, 0);
        assert_eq!(after_flush.completed_packets, 0);
    }

    #[test]
    fn playback_dvr_consumes_when_record_is_the_only_started_output() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                80,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                80,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(80).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                81,
                1,
                DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(81).unwrap();
        demux.attach_dvr_filter(81, 80).unwrap();
        demux.start_dvr_runtime(81).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                82,
                1,
                DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(82).unwrap();
        demux.start_dvr_runtime(82).unwrap();

        let packet = raw_ts_packet(0x0100, 0, &[1, 2, 3, 4]);
        demux
            .write_playback_dvr_queue_bytes_for_test(82, &packet)
            .unwrap();
        let report = demux.consume_playback_dvr_queue_for_test(82).unwrap();

        assert_eq!(report.completed_packets, 1);
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(81).unwrap(),
            packet.to_vec()
        );
    }

    #[test]
    fn playback_stats_count_injection_and_flush_records_exact_boundary_drop() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                83,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                83,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: true,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(83).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                84,
                1,
                DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(84).unwrap();
        demux.start_dvr_runtime(84).unwrap();

        let valid = raw_ts_packet(0x0100, 0, &[1, 2, 3, 4]);
        let mut malformed = valid;
        malformed[3] = 0;
        let first_input = [valid.to_vec(), malformed.to_vec()].concat();
        demux
            .write_playback_dvr_queue_bytes_for_test(84, &first_input)
            .unwrap();
        let report = demux.consume_playback_dvr_queue_for_test(84).unwrap();

        assert_eq!(report.completed_packets, 2);
        assert_eq!(report.malformed_packets, 1);
        assert_eq!(report.dropped_bytes, 188);
        assert_eq!(
            demux.dvr_snapshot(84).unwrap().playback_stats,
            PlaybackStats {
                injected_bytes: 188,
                injected_packets: 1,
                malformed_packets: 1,
                dropped_bytes: 188,
                counter_saturated: false,
            }
        );

        demux
            .write_playback_dvr_queue_bytes_for_test(84, &valid[..100])
            .unwrap();
        demux.consume_playback_dvr_queue_for_test(84).unwrap();
        demux
            .write_playback_dvr_queue_bytes_for_test(84, &valid[100..120])
            .unwrap();
        demux.flush_dvr_runtime(84).unwrap();

        let snapshot = demux.dvr_snapshot(84).unwrap();
        assert_eq!(snapshot.playback_stats, PlaybackStats::default());
        assert_eq!(
            snapshot.playback_flush_diagnostic,
            PlaybackFlushDiagnostic {
                flush_count: 1,
                total_dropped_bytes: 120,
                last_dropped_bytes: 120,
                counter_saturated: false,
            }
        );
    }

    #[test]
    fn playback_reconfigure_preserves_prefill_residual_and_stats() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                92,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                92,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: true,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(92).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                93,
                1,
                DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(93).unwrap();
        demux.start_dvr_runtime(93).unwrap();

        let first = raw_ts_packet(0x0100, 0, &[1, 2, 3, 4]);
        let second = raw_ts_packet(0x0100, 1, &[5, 6, 7, 8]);
        demux
            .write_playback_dvr_queue_bytes_for_test(
                93,
                &[first.to_vec(), second[..100].to_vec()].concat(),
            )
            .unwrap();
        assert_eq!(
            demux
                .consume_playback_dvr_queue_for_test(93)
                .unwrap()
                .completed_packets,
            1
        );
        let before = demux.dvr_snapshot(93).unwrap();
        assert_eq!(before.playback_stats.injected_packets, 1);
        demux.stop_dvr_runtime(93).unwrap();

        demux.configure_dvr_runtime(93).unwrap();
        let reconfigured = demux.dvr_snapshot(93).unwrap();
        assert_eq!(reconfigured.generation, before.generation + 1);
        assert_eq!(reconfigured.playback_stats, before.playback_stats);
        demux.start_dvr_runtime(93).unwrap();
        demux
            .write_playback_dvr_queue_bytes_for_test(93, &second[100..])
            .unwrap();
        assert_eq!(
            demux
                .consume_playback_dvr_queue_for_test(93)
                .unwrap()
                .completed_packets,
            1
        );
        assert_eq!(
            demux.dvr_snapshot(93).unwrap().playback_stats,
            PlaybackStats {
                injected_bytes: 376,
                injected_packets: 2,
                malformed_packets: 0,
                dropped_bytes: 0,
                counter_saturated: false,
            }
        );
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(92).unwrap(),
            [first.to_vec(), second.to_vec()].concat()
        );
    }

    #[test]
    fn playback_flush_preserves_record_output_offset_and_record_fmq() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                85,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                85,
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
        demux.start_filter_runtime(85).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                86,
                1,
                DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(86).unwrap();
        demux.attach_dvr_filter(86, 85).unwrap();
        demux.start_dvr_runtime(86).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                87,
                1,
                DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(87).unwrap();
        demux.start_dvr_runtime(87).unwrap();

        let first = raw_ts_packet(0x0100, 0, &[1, 2, 3, 4]);
        demux
            .write_playback_dvr_queue_bytes_for_test(87, &first)
            .unwrap();
        let first_report = demux.consume_playback_dvr_queue_for_test(87).unwrap();
        assert!(first_report.packet_reports[0]
            .generated_events
            .iter()
            .any(|event| matches!(
                event,
                PipelineGeneratedEvent::RecordIndex { filter_id: 85, data }
                    if data.byte_number == 0
            )));

        demux.flush_dvr_runtime(87).unwrap();
        let second = raw_ts_packet(0x0100, 1, &[5, 6, 7, 8]);
        demux
            .write_playback_dvr_queue_bytes_for_test(87, &second)
            .unwrap();
        let second_report = demux.consume_playback_dvr_queue_for_test(87).unwrap();
        assert!(second_report.packet_reports[0]
            .generated_events
            .iter()
            .any(|event| matches!(
                event,
                PipelineGeneratedEvent::RecordIndex { filter_id: 85, data }
                    if data.byte_number == 188
            )));
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(86).unwrap(),
            [first.to_vec(), second.to_vec()].concat()
        );
    }

    #[test]
    fn record_dvr_start_succeeds_without_attached_filter() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                35,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();

        demux.configure_dvr_runtime(35).unwrap();

        demux.start_dvr_runtime(35).unwrap();

        assert_eq!(demux.dvr(35).unwrap().state(), DvrRuntimeState::Started);
        assert!(demux.dvr(35).unwrap().attached_record_filters().is_empty());
    }

    #[test]
    fn record_dvr_attach_detach_and_mirror_follow_runtime_contract() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                36,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                36,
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
        demux.start_filter_runtime(36).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                37,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(37).unwrap();

        demux.attach_dvr_filter(37, 36).unwrap();
        demux.attach_dvr_filter(37, 36).unwrap();
        assert_eq!(demux.dvr(37).unwrap().attached_record_filters().len(), 1);
        assert_eq!(
            demux.dvr(37).unwrap().record_filter_relation_generation(),
            1
        );

        demux.start_dvr_runtime(37).unwrap();
        assert_eq!(demux.dvr(37).unwrap().state(), DvrRuntimeState::Started);

        let packet = raw_ts_packet(0x0100, 0, &[0x01, 0x02, 0x03, 0x04]);
        let report = demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
        assert!(report
            .delivery_actions
            .contains(&crate::packet_pipeline::PipelineDeliveryAction::DvrMirror { dvr_id: 36 }));
        assert!(report.generated_events.iter().any(|event| matches!(
            event,
            PipelineGeneratedEvent::RecordIndex { filter_id: 36, data }
                if data.byte_number == 0
                    && data.ts_index_mask
                        == (DEMUX_TS_INDEX_FIRST_PACKET | DEMUX_TS_INDEX_PAYLOAD_UNIT_START)
        )));
        assert!(demux.flush_dvr_runtime(37).is_err());
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(37).unwrap(),
            packet.to_vec()
        );
        demux.stop_dvr_runtime(37).unwrap();
        demux.flush_dvr_runtime(37).unwrap();
        demux.start_dvr_runtime(37).unwrap();
        let second_packet = raw_ts_packet(0x0100, 1, &[0x05, 0x06, 0x07, 0x08]);
        let after_flush =
            demux.push_ts_packet_from_origin(&second_packet, TsInputOrigin::frontend(1));
        assert!(after_flush.generated_events.iter().any(|event| matches!(
            event,
            PipelineGeneratedEvent::RecordIndex { filter_id: 36, data }
                if data.byte_number == 188
        )));
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(37).unwrap(),
            second_packet.to_vec()
        );

        demux.stop_dvr_runtime(37).unwrap();
        assert_eq!(demux.dvr(37).unwrap().state(), DvrRuntimeState::Stopped);
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(37).unwrap(),
            Vec::<u8>::new()
        );

        demux.detach_dvr_filter(37, 36).unwrap();
        demux.detach_dvr_filter(37, 36).unwrap();
        assert!(demux.dvr(37).unwrap().attached_record_filters().is_empty());
        assert_eq!(
            demux.dvr(37).unwrap().record_filter_relation_generation(),
            2
        );
    }

    #[test]
    fn record_relation_precommit_failure_keeps_old_relation_and_generation() {
        use crate::runtime::demux::RecordDvrFilterRelationCommitFault;

        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                136,
                1,
                PipelineOpenKind::Record,
                None,
            ))
            .unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                137,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.inject_next_record_filter_relation_commit_fault(
            RecordDvrFilterRelationCommitFault::RejectBeforeCommit,
        );

        let error = demux.attach_dvr_filter(137, 136).unwrap_err();
        assert_eq!(error.kind, DemuxRuntimeErrorKind::PipelineFailed);
        let dvr = demux.dvr(137).unwrap();
        assert!(dvr.attached_record_filters().is_empty());
        assert_eq!(dvr.record_filter_relation_generation(), 0);
        assert_eq!(
            dvr.record_filter_relation_state(),
            RecordDvrFilterRelationState::Healthy
        );

        demux.attach_dvr_filter(137, 136).unwrap();
        assert_eq!(
            demux.dvr(137).unwrap().record_filter_relation_generation(),
            1
        );
    }

    #[test]
    fn record_relation_commit_unknown_quarantines_only_the_relation_route() {
        use crate::runtime::demux::RecordDvrFilterRelationCommitFault;

        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                138,
                1,
                PipelineOpenKind::Record,
                None,
            ))
            .unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                139,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.inject_next_record_filter_relation_commit_fault(
            RecordDvrFilterRelationCommitFault::UnknownAfterApply,
        );

        let error = demux.attach_dvr_filter(139, 138).unwrap_err();
        assert_eq!(error.kind, DemuxRuntimeErrorKind::RelationCommitUnknown);
        let dvr = demux.dvr(139).unwrap();
        assert_eq!(
            dvr.record_filter_relation_state(),
            RecordDvrFilterRelationState::Quarantined
        );
        assert_eq!(demux.state(), DemuxRuntimeState::Open);
        assert_eq!(
            demux.detach_dvr_filter(139, 138).unwrap_err().kind,
            DemuxRuntimeErrorKind::InvalidState
        );
    }

    #[test]
    fn record_filter_removal_cleans_quarantined_relation_without_reopening_it() {
        use crate::runtime::demux::RecordDvrFilterRelationCommitFault;

        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                74,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                75,
                1,
                DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(75).unwrap();
        demux.inject_next_record_filter_relation_commit_fault(
            RecordDvrFilterRelationCommitFault::UnknownAfterApply,
        );
        assert_eq!(
            demux.attach_dvr_filter(75, 74).unwrap_err().kind,
            DemuxRuntimeErrorKind::RelationCommitUnknown
        );
        assert_eq!(
            demux.dvr(75).unwrap().record_filter_relation_state(),
            RecordDvrFilterRelationState::Quarantined
        );
        assert!(demux
            .dvr(75)
            .unwrap()
            .attached_record_filters()
            .contains(&74));
        demux.close_filter_producer_gate_for_test(74);
        demux.remove_filter(74).unwrap();
        let dvr = demux.dvr(75).unwrap();
        assert!(dvr.attached_record_filters().is_empty());
        assert_eq!(dvr.record_filter_relation_generation(), 2);
        assert_eq!(
            dvr.record_filter_relation_state(),
            RecordDvrFilterRelationState::Quarantined
        );
        demux.remove_dvr(75).unwrap();
    }

    #[test]
    fn record_filter_removal_relation_failure_keeps_filter_failed_and_registered() {
        use crate::runtime::demux::RecordDvrFilterRelationCommitFault;

        for (fault, exhausted, expected_error) in [
            (
                Some(RecordDvrFilterRelationCommitFault::RejectBeforeCommit),
                false,
                DemuxRuntimeErrorKind::PipelineFailed,
            ),
            (
                Some(RecordDvrFilterRelationCommitFault::UnknownAfterApply),
                false,
                DemuxRuntimeErrorKind::RelationCommitUnknown,
            ),
            (None, true, DemuxRuntimeErrorKind::GenerationExhausted),
        ] {
            let mut demux = record_index_demux(
                None,
                DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                RECORD_SC_TYPE_NONE,
                0,
            );
            let before = if exhausted {
                let mut snapshot = demux.dvr(75).unwrap().snapshot();
                snapshot.record_filter_relation_generation = u64::MAX;
                demux.dvr_mut(75).unwrap().restore(snapshot);
                u64::MAX
            } else {
                demux.dvr(75).unwrap().record_filter_relation_generation()
            };
            if let Some(fault) = fault {
                demux.inject_next_record_filter_relation_commit_fault(fault);
            }
            demux.close_filter_producer_gate_for_test(74);
            assert_eq!(demux.remove_filter(74).unwrap_err().kind, expected_error);
            assert_eq!(
                demux.filter(74).unwrap().state(),
                FilterRuntimeState::Failed
            );
            assert!(demux.start_filter_runtime(74).is_err());
            let dvr = demux.dvr(75).unwrap();
            let applied = fault == Some(RecordDvrFilterRelationCommitFault::UnknownAfterApply);
            assert_eq!(
                dvr.record_filter_relation_generation(),
                if applied { before + 1 } else { before }
            );
            assert_eq!(dvr.attached_record_filters().contains(&74), !applied);
            if exhausted {
                assert_eq!(
                    dvr.record_filter_relation_state(),
                    RecordDvrFilterRelationState::Quarantined
                );
                assert_eq!(demux.remove_filter(74).unwrap_err().kind, expected_error);
                assert!(demux.filter(74).is_some());
            } else {
                // 既知の未commitと反映後状態の双方から寿命後片付けを再試行できる。
                demux.remove_filter(74).unwrap();
                let dvr = demux.dvr(75).unwrap();
                assert!(dvr.attached_record_filters().is_empty());
                assert_eq!(dvr.record_filter_relation_generation(), before + 1);
            }
        }
    }

    #[test]
    fn record_relation_generation_exhaustion_never_reuses_generation() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                140,
                1,
                PipelineOpenKind::Record,
                None,
            ))
            .unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                141,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        let dvr = demux.dvr_mut(141).unwrap();
        let mut snapshot = dvr.snapshot();
        snapshot.record_filter_relation_generation = u64::MAX;
        dvr.restore(snapshot);

        let error = demux.attach_dvr_filter(141, 140).unwrap_err();
        assert_eq!(error.kind, DemuxRuntimeErrorKind::GenerationExhausted);
        let dvr = demux.dvr(141).unwrap();
        assert!(dvr.attached_record_filters().is_empty());
        assert_eq!(dvr.record_filter_relation_generation(), u64::MAX);
        assert_eq!(
            dvr.record_filter_relation_state(),
            RecordDvrFilterRelationState::Quarantined
        );
    }

    #[test]
    fn rollback_preserves_record_relation_quarantine() {
        use crate::runtime::demux::RecordDvrFilterRelationCommitFault;
        const FILTER_ID: i32 = 140;
        const DVR_ID: i32 = 141;
        for state in [
            DvrRuntimeState::Open,
            DvrRuntimeState::Configured,
            DvrRuntimeState::Started,
            DvrRuntimeState::Stopped,
        ] {
            for detach in [false, true] {
                for (generation, fault, already_quarantined, expected_error) in [
                    (
                        u64::MAX,
                        None,
                        false,
                        Some(DemuxRuntimeErrorKind::GenerationExhausted),
                    ),
                    (
                        u64::MAX,
                        None,
                        true,
                        Some(DemuxRuntimeErrorKind::InvalidState),
                    ),
                    (
                        0,
                        Some(RecordDvrFilterRelationCommitFault::RejectBeforeCommit),
                        false,
                        Some(DemuxRuntimeErrorKind::PipelineFailed),
                    ),
                    (
                        0,
                        Some(RecordDvrFilterRelationCommitFault::UnknownAfterApply),
                        false,
                        Some(DemuxRuntimeErrorKind::RelationCommitUnknown),
                    ),
                    (u64::MAX - 1, None, false, None),
                ] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    demux
                        .register_filter(DemuxRuntime::open_filter_runtime(
                            FILTER_ID,
                            1,
                            PipelineOpenKind::Record,
                            None,
                        ))
                        .unwrap();
                    demux
                        .register_dvr(DemuxRuntime::open_dvr_runtime(
                            DVR_ID,
                            1,
                            DvrKind::Record,
                            8192,
                            true,
                        ))
                        .unwrap();
                    if detach {
                        demux.attach_dvr_filter(DVR_ID, FILTER_ID).unwrap();
                    }
                    if state != DvrRuntimeState::Open {
                        demux.configure_dvr_runtime(DVR_ID).unwrap();
                    }
                    if matches!(state, DvrRuntimeState::Started | DvrRuntimeState::Stopped) {
                        demux.start_dvr_runtime(DVR_ID).unwrap();
                    }
                    if state == DvrRuntimeState::Stopped {
                        demux.stop_dvr_runtime(DVR_ID).unwrap();
                    }
                    let mut snapshot = demux.dvr_snapshot(DVR_ID).unwrap();
                    snapshot.record_filter_relation_generation =
                        generation.max(snapshot.record_filter_relation_generation);
                    demux.dvr_mut(DVR_ID).unwrap().restore(snapshot);
                    let modify = |demux: &mut DemuxRuntime| {
                        if detach {
                            demux.detach_dvr_filter(DVR_ID, FILTER_ID)
                        } else {
                            demux.attach_dvr_filter(DVR_ID, FILTER_ID)
                        }
                    };
                    if already_quarantined {
                        assert_eq!(
                            modify(&mut demux).unwrap_err().kind,
                            DemuxRuntimeErrorKind::GenerationExhausted
                        );
                    }
                    let before = demux.dvr_snapshot(DVR_ID).unwrap();
                    let token = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    demux.set_dvr_status_check_interval(DVR_ID, 250).unwrap();
                    if let Some(fault) = fault {
                        demux.inject_next_record_filter_relation_commit_fault(fault);
                    }
                    let result = modify(&mut demux);
                    if let Some(error) = expected_error {
                        assert_eq!(result.unwrap_err().kind, error);
                    } else {
                        result.unwrap();
                        assert_eq!(
                            demux
                                .dvr(DVR_ID)
                                .unwrap()
                                .record_filter_relation_generation(),
                            u64::MAX
                        );
                    }
                    let live_dvr = demux.dvr_snapshot(DVR_ID).unwrap();
                    let live_filter = demux.filter_snapshot(FILTER_ID).unwrap();
                    let result = demux.restore_from_rollback_request(
                        DemuxRuntimeRollbackRestoreRequest::new(token),
                    );
                    let newly_quarantined = matches!(
                        expected_error,
                        Some(
                            DemuxRuntimeErrorKind::GenerationExhausted
                                | DemuxRuntimeErrorKind::RelationCommitUnknown
                        )
                    );
                    assert_eq!(
                        live_dvr.record_filter_relation_state,
                        if newly_quarantined || already_quarantined {
                            RecordDvrFilterRelationState::Quarantined
                        } else {
                            RecordDvrFilterRelationState::Healthy
                        }
                    );
                    if newly_quarantined {
                        let error = result.unwrap_err().error().clone();
                        assert_eq!(
                            error.kind,
                            DemuxRuntimeErrorKind::InvalidState,
                            "{state:?} detach={detach} fault={fault:?}"
                        );
                        assert_eq!(error.id, Some(DVR_ID));
                        assert_eq!(demux.dvr_snapshot(DVR_ID).unwrap(), live_dvr);
                        assert_eq!(demux.filter_snapshot(FILTER_ID).unwrap(), live_filter);
                        assert_eq!(
                            modify(&mut demux).unwrap_err().kind,
                            DemuxRuntimeErrorKind::InvalidState
                        );
                    } else if expected_error.is_none() {
                        // 成功した関係変更の確定済みFilter境界は従来どおり戻せない。
                        let error = result.unwrap_err().error().clone();
                        assert_eq!(error.kind, DemuxRuntimeErrorKind::InvalidState);
                        assert_eq!(error.id, Some(FILTER_ID));
                        assert_eq!(demux.dvr_snapshot(DVR_ID).unwrap(), live_dvr);
                        assert_eq!(demux.filter_snapshot(FILTER_ID).unwrap(), live_filter);
                    } else {
                        result.unwrap();
                        assert_eq!(
                            demux.dvr_snapshot(DVR_ID).unwrap(),
                            before,
                            "{state:?} detach={detach} fault={fault:?}"
                        );
                    }
                    assert_eq!(demux.state(), DemuxRuntimeState::Open);
                }
            }
        }
    }

    #[test]
    fn rollback_does_not_remove_added_record_dvr_with_quarantined_relation() {
        use crate::runtime::demux::RecordDvrFilterRelationCommitFault;
        const FILTER_ID: i32 = 140;
        const DVR_ID: i32 = 141;
        for detach in [false, true] {
            for (generation, fault, expected_error) in [
                (
                    u64::MAX,
                    None,
                    Some(DemuxRuntimeErrorKind::GenerationExhausted),
                ),
                (
                    0,
                    Some(RecordDvrFilterRelationCommitFault::RejectBeforeCommit),
                    Some(DemuxRuntimeErrorKind::PipelineFailed),
                ),
                (
                    0,
                    Some(RecordDvrFilterRelationCommitFault::UnknownAfterApply),
                    Some(DemuxRuntimeErrorKind::RelationCommitUnknown),
                ),
                (u64::MAX - 1, None, None),
            ] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_filter(DemuxRuntime::open_filter_runtime(
                        FILTER_ID,
                        1,
                        PipelineOpenKind::Record,
                        None,
                    ))
                    .unwrap();
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                demux
                    .register_dvr(DemuxRuntime::open_dvr_runtime(
                        DVR_ID,
                        1,
                        DvrKind::Record,
                        8192,
                        true,
                    ))
                    .unwrap();
                if detach {
                    demux.attach_dvr_filter(DVR_ID, FILTER_ID).unwrap();
                }
                let mut snapshot = demux.dvr_snapshot(DVR_ID).unwrap();
                snapshot.record_filter_relation_generation =
                    generation.max(snapshot.record_filter_relation_generation);
                demux.dvr_mut(DVR_ID).unwrap().restore(snapshot);
                if let Some(fault) = fault {
                    demux.inject_next_record_filter_relation_commit_fault(fault);
                }
                let result = if detach {
                    demux.detach_dvr_filter(DVR_ID, FILTER_ID)
                } else {
                    demux.attach_dvr_filter(DVR_ID, FILTER_ID)
                };
                if let Some(error) = expected_error {
                    assert_eq!(result.unwrap_err().kind, error);
                } else {
                    result.unwrap();
                    assert_eq!(
                        demux
                            .dvr(DVR_ID)
                            .unwrap()
                            .record_filter_relation_generation(),
                        u64::MAX
                    );
                }
                let live = demux.dvr_snapshot(DVR_ID).unwrap();
                let result = demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token));
                let quarantined = matches!(
                    expected_error,
                    Some(
                        DemuxRuntimeErrorKind::GenerationExhausted
                            | DemuxRuntimeErrorKind::RelationCommitUnknown
                    )
                );
                let applied = expected_error.is_none()
                    || expected_error == Some(DemuxRuntimeErrorKind::RelationCommitUnknown);
                let remains_attached = detach != applied;
                assert_eq!(
                    live.record_filter_relation_state,
                    if quarantined {
                        RecordDvrFilterRelationState::Quarantined
                    } else {
                        RecordDvrFilterRelationState::Healthy
                    }
                );
                assert_eq!(
                    live.attached_record_filters.contains(&FILTER_ID),
                    remains_attached
                );
                if quarantined || remains_attached {
                    let error = result.unwrap_err().error().clone();
                    assert_eq!(error.kind, DemuxRuntimeErrorKind::InvalidState);
                    assert_eq!(error.id, Some(DVR_ID));
                    assert_eq!(demux.dvr_snapshot(DVR_ID).unwrap(), live);
                } else {
                    result.unwrap();
                    assert!(demux.dvr(DVR_ID).is_none());
                }
            }
        }
    }

    #[test]
    fn record_dvr_writes_union_match_once_and_keeps_per_filter_indexes() {
        let mut demux = DemuxRuntime::new(1, 1);
        for filter_id in [38, 39] {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    filter_id,
                    1,
                    FilterOpenType::TsRecord,
                    None,
                ))
                .unwrap();
            demux
                .configure_filter_runtime(
                    filter_id,
                    FilterPipelineConfig {
                        tpid: Some(0x0100),
                        raw: false,
                        record_index: Some(RecordIndexSettings {
                            ts_index_mask: DEMUX_TS_INDEX_FIRST_PACKET,
                            sc_index_type: RECORD_SC_TYPE_NONE,
                            sc_index_mask: 0,
                        }),
                    },
                )
                .unwrap();
            demux.start_filter_runtime(filter_id).unwrap();
        }
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                40,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(40).unwrap();
        demux.attach_dvr_filter(40, 38).unwrap();
        demux.attach_dvr_filter(40, 39).unwrap();
        demux.start_dvr_runtime(40).unwrap();

        let packet = raw_ts_packet(0x0100, 0, &[0x01, 0x02, 0x03, 0x04]);
        let report = demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));

        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(40).unwrap(),
            packet.to_vec()
        );
        for filter_id in [38, 39] {
            assert!(report.generated_events.iter().any(|event| matches!(
                event,
                PipelineGeneratedEvent::RecordIndex {
                    filter_id: event_filter_id,
                    data,
                } if *event_filter_id == filter_id && data.byte_number == 0
            )));
        }
    }

    #[test]
    fn shared_record_dvr_preserves_each_origin_index_mode_and_real_retransmission() {
        let origin = TsInputOrigin::frontend(1);
        let mut demux = DemuxRuntime::new(1, 1);
        for filter_id in [38, 39] {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    filter_id,
                    1,
                    FilterOpenType::TsRecord,
                    None,
                ))
                .unwrap();
            demux
                .configure_filter_runtime(
                    filter_id,
                    FilterPipelineConfig {
                        tpid: Some(0x100),
                        raw: false,
                        record_index: Some(RecordIndexSettings {
                            ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                            sc_index_type: RECORD_SC_TYPE_NONE,
                            sc_index_mask: 0,
                        }),
                    },
                )
                .unwrap();
        }
        demux
            .register_filter(open_filter_runtime_with_queue(
                37,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                37,
                FilterPipelineConfig {
                    tpid: Some(0x100),
                    raw: true,
                    record_index: None,
                },
            )
            .unwrap();
        demux.set_filter_source_non_null(39, 37).1.unwrap();
        demux.start_filter_runtime(37).unwrap();
        demux.start_filter_runtime(38).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                40,
                1,
                DvrKind::Record,
                2 * 188,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(40).unwrap();
        demux.attach_dvr_filter(40, 38).unwrap();
        demux.attach_dvr_filter(40, 39).unwrap();
        demux.start_dvr_runtime(40).unwrap();

        let payload = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xaa];
        let packet = exact_pes_ts(0x100, 0, true, false, &payload);
        let initial = demux.push_ts_packet_from_origin(&packet, origin);
        assert!(initial.generated_events.iter().any(|event| matches!(event, PipelineGeneratedEvent::RecordIndex { filter_id:38, data } if data.byte_number == 0)));
        demux.start_filter_runtime(39).unwrap();
        // 直結originは再送、後から開始したRaw側originは初回受理。両方の判定を混ぜない。
        let repeat = demux.push_ts_packet_from_origin(&packet, origin);
        assert!(!repeat.generated_events.iter().any(|event| matches!(
            event,
            PipelineGeneratedEvent::RecordIndex { filter_id: 38, .. }
        )));
        assert!(repeat.generated_events.iter().any(|event| matches!(event, PipelineGeneratedEvent::RecordIndex { filter_id:39,data } if data.byte_number == 0)));
        assert!(!repeat.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            PipelineDiagnostic::RecordDvrMirrorOverflow { .. }
        )));

        let next = exact_pes_ts(0x100, 1, true, false, &payload);
        let overflow = demux.push_ts_packet_from_origin(&next, origin);
        for filter_id in [38, 39] {
            assert!(overflow.diagnostics.iter().any(|d| matches!(d, PipelineDiagnostic::RecordDvrMirrorOverflow { source_filter_id, dvr_id:40,.. } if *source_filter_id == filter_id)));
        }
        assert!(overflow
            .generated_events
            .iter()
            .all(|event| !matches!(event, PipelineGeneratedEvent::RecordIndex { .. })));
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(40).unwrap(),
            [packet, packet].concat()
        );

        let next = exact_pes_ts(0x100, 2, true, false, &payload);
        let recovery = demux.push_ts_packet_from_origin(&next, origin);
        for (id, expected) in [(38, 376), (39, 188)] {
            assert!(recovery.generated_events.iter().any(|event| matches!(event, PipelineGeneratedEvent::RecordIndex { filter_id,data } if *filter_id == id && data.byte_number == expected)));
        }
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(40).unwrap(),
            next
        );
    }

    #[test]
    fn record_index_skips_counter_collision_but_keeps_committed_byte_position() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                88,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                88,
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
        demux.start_filter_runtime(88).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                89,
                1,
                DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(89).unwrap();
        demux.attach_dvr_filter(89, 88).unwrap();
        demux.start_dvr_runtime(89).unwrap();

        let first = raw_ts_packet(0x0100, 0, &[1, 2, 3, 4]);
        let first_report = demux.push_ts_packet_from_origin(&first, TsInputOrigin::frontend(1));
        assert!(first_report.generated_events.iter().any(|event| matches!(
            event,
            PipelineGeneratedEvent::RecordIndex { filter_id: 88, data }
                if data.byte_number == 0
        )));

        let mut collision = first;
        collision[20] ^= 0x01;
        let collision_report =
            demux.push_ts_packet_from_origin(&collision, TsInputOrigin::frontend(1));
        assert!(collision_report
            .generated_events
            .iter()
            .all(|event| !matches!(
                event,
                PipelineGeneratedEvent::RecordIndex { filter_id: 88, .. }
            )));

        let third = raw_ts_packet(0x0100, 1, &[5, 6, 7, 8]);
        let third_report = demux.push_ts_packet_from_origin(&third, TsInputOrigin::frontend(1));
        assert!(third_report.generated_events.iter().any(|event| matches!(
            event,
            PipelineGeneratedEvent::RecordIndex { filter_id: 88, data }
                if data.byte_number == 376
        )));
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(89).unwrap(),
            [first.to_vec(), collision.to_vec(), third.to_vec()].concat()
        );
    }

    #[test]
    fn record_index_parses_adaptation_only_and_keyless_scrambled_commits() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                90,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                90,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: Some(RecordIndexSettings {
                        ts_index_mask: DEMUX_TS_INDEX_PCR | DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED,
                        sc_index_type: RECORD_SC_TYPE_NONE,
                        sc_index_mask: 0,
                    }),
                },
            )
            .unwrap();
        demux.start_filter_runtime(90).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                91,
                1,
                DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(91).unwrap();
        demux.attach_dvr_filter(91, 90).unwrap();
        demux.start_dvr_runtime(91).unwrap();

        let adaptation_only = pcr_packet(0x0100, 0, 90_000);
        let adaptation_report =
            demux.push_ts_packet_from_origin(&adaptation_only, TsInputOrigin::frontend(1));
        assert!(adaptation_report
            .generated_events
            .iter()
            .any(|event| matches!(
                event,
                PipelineGeneratedEvent::RecordIndex { filter_id: 90, data }
                    if data.byte_number == 0 && data.ts_index_mask == DEMUX_TS_INDEX_PCR
            )));

        let mut scrambled = raw_ts_packet(0x0100, 0, &[1, 2, 3, 4]);
        scrambled[3] = 0x90;
        let scrambled_report =
            demux.push_ts_packet_from_origin(&scrambled, TsInputOrigin::frontend(1));
        assert!(scrambled_report
            .generated_events
            .iter()
            .any(|event| matches!(
                event,
                PipelineGeneratedEvent::RecordIndex { filter_id: 90, data }
                    if data.byte_number == 188
                        && data.ts_index_mask == DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED
            )));
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(91).unwrap(),
            [adaptation_only.to_vec(), scrambled.to_vec()].concat()
        );
    }

    #[test]
    fn record_dvr_closed_gate_generates_delivery_failure_without_filter_fmq_payload() {
        let filter_id = 47;
        let dvr_id = 48;
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: Some(RecordIndexSettings {
                        ts_index_mask: DEMUX_TS_INDEX_FIRST_PACKET,
                        sc_index_type: RECORD_SC_TYPE_NONE,
                        sc_index_mask: 0,
                    }),
                },
            )
            .unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                dvr_id,
                1,
                crate::runtime::DvrKind::Record,
                4096,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(dvr_id).unwrap();
        demux.attach_dvr_filter(dvr_id, filter_id).unwrap();
        demux.start_dvr_runtime(dvr_id).unwrap();
        // 実データ配送より先にRecord Gateだけを閉じ、既存の失敗診断経路を通す。
        demux.close_filter_producer_gate_for_test(filter_id);
        let packet = raw_ts_packet(0x0100, 0, &[1, 2, 3, 4]);
        let report = demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
        assert!(report.diagnostics.iter().any(|diagnostic| {
            matches!(
                diagnostic,
                PipelineDiagnostic::FilterQueuePayloadDeliveryFailure {
                    filter_id: reported_id,
                    ..
                } if *reported_id == filter_id
            )
        }));
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(dvr_id).unwrap(),
            Vec::<u8>::new()
        );
        assert!(!FilterOpenType::TsRecord.uses_filter_fmq_for_payload());
    }

    #[test]
    fn record_dvr_mirror_overflow_is_diagnostic() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                36,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                36,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: Some(RecordIndexSettings {
                        ts_index_mask: DEMUX_TS_INDEX_FIRST_PACKET,
                        sc_index_type: RECORD_SC_TYPE_NONE,
                        sc_index_mask: 0,
                    }),
                },
            )
            .unwrap();
        demux.start_filter_runtime(36).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                37,
                1,
                crate::runtime::DvrKind::Record,
                1,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(37).unwrap();
        demux.attach_dvr_filter(37, 36).unwrap();
        demux.start_dvr_runtime(37).unwrap();
        let packet = raw_ts_packet(0x0100, 0, &[0x01, 0x02, 0x03, 0x04]);

        let report = demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));

        assert!(report.diagnostics.contains(
            &crate::packet_pipeline::PipelineDiagnostic::RecordDvrMirrorOverflow {
                pid: packet_pid(0x0100),
                source_filter_id: 36,
                dvr_id: 37,
            }
        ));
        assert!(demux.dvr(37).unwrap().snapshot().pending_overflow);
        assert!(report
            .generated_events
            .iter()
            .all(|event| !matches!(event, PipelineGeneratedEvent::RecordIndex { .. })));
        demux.stop_dvr_runtime(37).unwrap();
        demux.flush_dvr_runtime(37).unwrap();
        assert!(!demux.dvr(37).unwrap().snapshot().pending_overflow);
    }

    #[test]
    fn demux_runtime_malformed_packet_reports_drop_without_accepting_packet() {
        let mut demux = DemuxRuntime::new(1, 1);
        let malformed = [0xffu8; 187];

        let report = demux.push_ts_packet_from_origin(&malformed, TsInputOrigin::frontend(1));

        assert_eq!(report.accepted_packets, 0);
        assert_eq!(report.dropped_packets, 1);
        assert_eq!(report.malformed_packets, 1);
        assert_eq!(demux.pipeline_diagnostic_counters().malformed_ts_packets, 1);
        assert!(report
            .drop_reasons
            .contains(&crate::packet_pipeline::PipelineDropReason::MalformedPacket));
        assert!(report.diagnostics.contains(
            &crate::packet_pipeline::PipelineDiagnostic::MalformedTsPacket {
                reason: TsPacketValidationError::WrongLength,
            }
        ));
    }

    #[test]
    fn record_dvr_attach_rejects_non_record_filter() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                38,
                1,
                PipelineOpenKind::Raw,
                None,
            ))
            .unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                39,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(39).unwrap();

        let error = demux.attach_dvr_filter(39, 38).unwrap_err();
        assert_eq!(
            error.kind,
            crate::runtime::DemuxRuntimeErrorKind::InvalidDvrFilter
        );
    }

    #[test]
    fn playback_dvr_rejects_attach_and_detach() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                40,
                1,
                PipelineOpenKind::Record,
                None,
            ))
            .unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                41,
                1,
                crate::runtime::DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();

        assert_eq!(
            demux.attach_dvr_filter(41, 999).unwrap_err().kind,
            crate::runtime::DemuxRuntimeErrorKind::UnsupportedDvrOperation,
        );
        assert_eq!(
            demux.detach_dvr_filter(41, 999).unwrap_err().kind,
            crate::runtime::DemuxRuntimeErrorKind::UnsupportedDvrOperation,
        );

        demux.configure_dvr_runtime(41).unwrap();

        assert_eq!(
            demux.attach_dvr_filter(41, 40).unwrap_err().kind,
            crate::runtime::DemuxRuntimeErrorKind::UnsupportedDvrOperation,
        );
        assert_eq!(
            demux.detach_dvr_filter(41, 40).unwrap_err().kind,
            crate::runtime::DemuxRuntimeErrorKind::UnsupportedDvrOperation,
        );
    }

    #[test]
    fn dvr_status_check_interval_hint_updates_without_state_transition() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                42,
                1,
                crate::runtime::DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();

        demux.set_dvr_status_check_interval(42, 250).unwrap();
        assert_eq!(
            demux.dvr(42).unwrap().snapshot().status_check_interval_ms,
            250
        );
        assert_eq!(demux.dvr(42).unwrap().state(), DvrRuntimeState::Open);

        demux.configure_dvr_runtime(42).unwrap();
        demux.start_dvr_runtime(42).unwrap();
        demux.set_dvr_status_check_interval(42, 500).unwrap();
        assert_eq!(
            demux.dvr(42).unwrap().snapshot().status_check_interval_ms,
            500
        );
        assert_eq!(demux.dvr(42).unwrap().state(), DvrRuntimeState::Started);

        demux.stop_dvr_runtime(42).unwrap();
        demux.set_dvr_status_check_interval(42, 750).unwrap();
        assert_eq!(
            demux.dvr(42).unwrap().snapshot().status_check_interval_ms,
            750
        );
        assert_eq!(demux.dvr(42).unwrap().state(), DvrRuntimeState::Stopped);
    }

    #[test]
    fn dvr_status_events_follow_record_and_playback_threshold_axes() {
        let mut demux = DemuxRuntime::new(1, 1);
        let packet = raw_ts_packet(0x0100, 0, &[0x01, 0x02, 0x03, 0x04]);

        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                420,
                1,
                crate::runtime::DvrKind::Record,
                188,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(420).unwrap();
        demux
            .dvr_mut(420)
            .unwrap()
            .configure_settings(0b1111, 0, 188, DvrDataFormat::Ts, 188);
        let record_settings = demux.dvr_snapshot(420).unwrap();
        assert_eq!(record_settings.data_format, Some(DvrDataFormat::Ts));
        assert_eq!(record_settings.packet_size, Some(188));
        assert_eq!(demux.dvr_status_event(420).unwrap(), None);
        demux
            .dvr_mut(420)
            .unwrap()
            .configure_settings(0b1111, 1, 187, DvrDataFormat::Ts, 188);
        assert_eq!(
            demux.dvr_status_event(420).unwrap(),
            Some(crate::runtime::DvrStatusEvent::RecordLowWater)
        );
        demux.dvr_mut(420).unwrap().mark_pending_overflow();
        assert_eq!(
            demux.dvr_status_event(420).unwrap(),
            Some(crate::runtime::DvrStatusEvent::RecordOverflow)
        );

        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                421,
                1,
                crate::runtime::DvrKind::Playback,
                188,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(421).unwrap();
        demux
            .dvr_mut(421)
            .unwrap()
            .configure_settings(0b1111, 47, 141, DvrDataFormat::Ts, 188);
        let playback_settings = demux.dvr_snapshot(421).unwrap();
        assert_eq!(playback_settings.data_format, Some(DvrDataFormat::Ts));
        assert_eq!(playback_settings.packet_size, Some(188));
        assert_eq!(
            demux.dvr_status_event(421).unwrap(),
            Some(crate::runtime::DvrStatusEvent::PlaybackSpaceAlmostEmpty)
        );
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(421, &packet)
                .unwrap(),
            188
        );
        assert_eq!(
            demux.dvr_status_event(421).unwrap(),
            Some(crate::runtime::DvrStatusEvent::PlaybackSpaceFull)
        );
    }

    #[test]
    fn masked_record_event_does_not_fall_through_to_watermark_in_same_evaluation() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                422,
                1,
                crate::runtime::DvrKind::Record,
                188,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(422).unwrap();
        demux
            .dvr_mut(422)
            .unwrap()
            .configure_settings(0b0010, 1, 187, DvrDataFormat::Ts, 188);
        demux.dvr_mut(422).unwrap().mark_pending_overflow();

        assert_eq!(demux.dvr_status_event(422).unwrap(), None);
        assert_eq!(
            demux.dvr_status_event(422).unwrap(),
            Some(crate::runtime::DvrStatusEvent::RecordLowWater)
        );
    }

    #[test]
    fn callback_unhealthy_dvr_rejects_restart() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                422,
                1,
                crate::runtime::DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(422).unwrap();
        demux.mark_dvr_callback_unhealthy(422).unwrap();
        assert_eq!(
            demux.start_dvr_runtime(422).unwrap_err().kind,
            crate::runtime::DemuxRuntimeErrorKind::InvalidState
        );
    }

    #[test]
    fn record_dvr_read_rejects_wrong_kind_or_unconfigured_state() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                43,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        assert_eq!(
            demux
                .read_record_dvr_queue_bytes_for_test(43)
                .unwrap_err()
                .kind,
            crate::runtime::DemuxRuntimeErrorKind::InvalidState
        );
        demux.configure_dvr_runtime(43).unwrap();
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(43).unwrap(),
            Vec::<u8>::new()
        );

        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                44,
                1,
                crate::runtime::DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(44).unwrap();
        assert_eq!(
            demux
                .read_record_dvr_queue_bytes_for_test(44)
                .unwrap_err()
                .kind,
            crate::runtime::DemuxRuntimeErrorKind::InvalidState
        );
    }

    #[test]
    fn playback_dvr_write_rejects_wrong_kind_or_unconfigured_state() {
        let mut demux = DemuxRuntime::new(1, 1);
        let packet = raw_ts_packet(0x0100, 0, &[0x01, 0x02, 0x03, 0x04]);

        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                45,
                1,
                crate::runtime::DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(45, &packet)
                .unwrap_err()
                .kind,
            crate::runtime::DemuxRuntimeErrorKind::InvalidState
        );

        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                46,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(46).unwrap();
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(46, &packet)
                .unwrap_err()
                .kind,
            crate::runtime::DemuxRuntimeErrorKind::InvalidState
        );
    }

    #[test]
    fn playback_dvr_write_uses_backpressure_without_eviction() {
        let mut demux = DemuxRuntime::new(1, 1);
        let packet = raw_ts_packet(0x0100, 0, &[0x01, 0x02, 0x03, 0x04]);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                47,
                1,
                crate::runtime::DvrKind::Playback,
                64,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(47).unwrap();

        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(47, &packet)
                .unwrap(),
            0
        );
    }

    #[test]
    fn playback_dvr_preserves_partial_packet_across_stop_and_clears_it_on_flush() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                48,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                48,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(48).unwrap();
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                49,
                1,
                crate::runtime::DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(49).unwrap();
        demux.start_dvr_runtime(49).unwrap();

        let packet = raw_ts_packet(0x0100, 0, &[0x01, 0x02, 0x03, 0x04]);
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(49, &packet[..100])
                .unwrap(),
            100
        );
        let first = demux.consume_playback_dvr_queue_for_test(49).unwrap();
        assert_eq!(first.completed_packets, 0);
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(48).unwrap(),
            Vec::<u8>::new()
        );

        demux.stop_dvr_runtime(49).unwrap();
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(49, &packet[100..])
                .unwrap(),
            88
        );
        demux.start_dvr_runtime(49).unwrap();
        let second = demux.consume_playback_dvr_queue_for_test(49).unwrap();
        assert_eq!(second.completed_packets, 1);
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(48).unwrap(),
            packet.to_vec()
        );

        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(49, &packet[..100])
                .unwrap(),
            100
        );
        let third = demux.consume_playback_dvr_queue_for_test(49).unwrap();
        assert_eq!(third.completed_packets, 0);
        demux.flush_dvr_runtime(49).unwrap();
        assert_eq!(
            demux
                .write_playback_dvr_queue_bytes_for_test(49, &packet[100..])
                .unwrap(),
            88
        );
        let after_flush = demux.consume_playback_dvr_queue_for_test(49).unwrap();
        assert_eq!(after_flush.completed_packets, 0);
    }

    #[test]
    fn demux_restore_preserves_exported_filter_queue_backing() {
        let mut demux = DemuxRuntime::new(1, 1);
        let request = OpenFilterRequest {
            open_type: FilterOpenType::TsRaw,
            buffer_size: 4096,
            callback_present: true,
        };
        demux
            .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                29, 1, &request, None,
            ))
            .unwrap();
        let before_restore = demux
            .filter_queue_descriptor_export_plan(29)
            .and_then(|plan| {
                plan.export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)
            })
            .unwrap();
        let before_identity = first_fd_identity(before_restore);
        let token = demux
            .rollback_token_from_typed_request(DemuxRuntimeRollbackTokenPrepareRequest::new(1))
            .unwrap();
        demux
            .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
            .unwrap();
        let after_restore = demux
            .filter_queue_descriptor_export_plan(29)
            .and_then(|plan| {
                plan.export_descriptor()
                    .map_err(QueueDescriptorQueryError::Runtime)
            })
            .unwrap();

        assert_eq!(before_identity, first_fd_identity(after_restore));
    }

    #[test]
    fn filter_configure_missing_target_is_rejected_before_apply() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                11,
                1,
                PipelineOpenKind::Raw,
                None,
            ))
            .unwrap();
        let before = demux.filter(11).unwrap().snapshot();
        let (txn, result) = FilterConfigureTxn::new(12).configure(
            &mut demux,
            PipelineOpenKind::Raw,
            FilterPipelineConfig {
                tpid: Some(100),
                raw: true,
                record_index: None,
            },
        );
        assert_eq!(result, Err(DemuxRuntimeError::filter_missing(12)));
        assert_eq!(
            txn.outcome(),
            Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateState,
            })
        );
        assert_eq!(demux.filter(11).unwrap().snapshot(), before);
        assert!(demux.filter(12).is_none());
        assert_eq!(demux.state(), DemuxRuntimeState::Open);
    }

    #[test]
    fn filter_configure_failure_rolls_back_runtime_snapshot() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                11,
                1,
                PipelineOpenKind::Raw,
                Some(FilterPipelineConfig {
                    tpid: Some(100),
                    raw: false,
                    record_index: None,
                }),
            ))
            .unwrap();
        demux.create_filter_queue(11).unwrap();
        let before = demux.filter(11).unwrap().snapshot();
        let (txn, result) = FilterConfigureTxn::new(11).configure(
            &mut demux,
            PipelineOpenKind::Pes,
            FilterPipelineConfig {
                tpid: Some(101),
                raw: true,
                record_index: None,
            },
        );
        assert!(result.is_err());
        assert_eq!(
            txn.outcome(),
            Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateSettings
            })
        );
        assert_eq!(demux.filter(11).unwrap().snapshot(), before);
    }

    #[test]
    fn filter_configure_creates_queue_and_reconfigure_clears_old_queue() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                12,
                1,
                PipelineOpenKind::Raw,
                None,
            ))
            .unwrap();

        let (txn, result) = FilterConfigureTxn::new(12).configure(
            &mut demux,
            PipelineOpenKind::Raw,
            FilterPipelineConfig {
                tpid: Some(100),
                raw: false,
                record_index: None,
            },
        );

        assert!(result.is_ok());
        assert_eq!(txn.outcome(), Some(FilterConfigureOutcome::Committed));
        assert!(demux.queue_exists(12));

        let (txn, result) = FilterConfigureTxn::new(12).configure(
            &mut demux,
            PipelineOpenKind::Raw,
            FilterPipelineConfig {
                tpid: Some(101),
                raw: false,
                record_index: None,
            },
        );

        assert!(result.is_ok());
        assert_eq!(txn.outcome(), Some(FilterConfigureOutcome::Committed));
        assert!(demux.queue_exists(12));
        assert_eq!(demux.filter(12).unwrap().snapshot().tpid, Some(101));
    }

    #[test]
    fn filter_reconfigure_preserves_compatible_source_binding() {
        let mut demux = DemuxRuntime::new(1, 1);
        for filter_id in [60, 61] {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    filter_id,
                    1,
                    FilterOpenType::TsRaw,
                    Some(FilterPipelineConfig {
                        tpid: Some(0x0100),
                        raw: true,
                        record_index: None,
                    }),
                ))
                .unwrap();
            demux.create_filter_queue(filter_id).unwrap();
        }
        demux.set_filter_source_non_null(61, 60).1.unwrap();

        let (_, result) = FilterConfigureTxn::new(61).configure(
            &mut demux,
            PipelineOpenKind::Raw,
            FilterPipelineConfig {
                tpid: Some(0x0100),
                raw: false,
                record_index: None,
            },
        );

        assert!(result.is_ok());
        assert_eq!(
            demux.filter(61).unwrap().snapshot().source,
            FilterSource::SourceFilter {
                source_filter_id: 60,
                source_filter_generation: 1,
            }
        );
    }

    #[test]
    fn filter_reconfigure_rejects_incompatible_source_pid_without_mutation() {
        let mut demux = DemuxRuntime::new(1, 1);
        for filter_id in [62, 63] {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    filter_id,
                    1,
                    FilterOpenType::TsRaw,
                    Some(FilterPipelineConfig {
                        tpid: Some(0x0100),
                        raw: true,
                        record_index: None,
                    }),
                ))
                .unwrap();
            demux.create_filter_queue(filter_id).unwrap();
        }
        demux.set_filter_source_non_null(63, 62).1.unwrap();
        let before = demux.filter(63).unwrap().snapshot();

        let (txn, result) = FilterConfigureTxn::new(63).configure(
            &mut demux,
            PipelineOpenKind::Raw,
            FilterPipelineConfig {
                tpid: Some(0x0101),
                raw: false,
                record_index: None,
            },
        );

        assert!(result.is_err());
        assert_eq!(
            txn.outcome(),
            Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateSettings,
            })
        );
        assert_eq!(demux.filter(63).unwrap().snapshot(), before);
    }

    #[test]
    fn started_filter_rejects_reconfigure_and_preserves_state() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                13,
                1,
                FilterOpenType::TsRaw,
                Some(FilterPipelineConfig {
                    tpid: Some(100),
                    raw: false,
                    record_index: None,
                }),
            ))
            .unwrap();
        demux.start_filter_runtime(13).unwrap();
        let before = demux.filter(13).unwrap().snapshot();

        let (txn, result) = FilterConfigureTxn::new(13).configure(
            &mut demux,
            PipelineOpenKind::Raw,
            FilterPipelineConfig {
                tpid: Some(101),
                raw: false,
                record_index: None,
            },
        );

        assert!(result.is_err());
        assert_eq!(
            txn.outcome(),
            Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateState
            })
        );
        assert_eq!(demux.filter(13).unwrap().snapshot(), before);
    }

    #[test]
    fn filter_start_stop_flush_state_machine() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                14,
                1,
                FilterOpenType::TsPes,
                Some(FilterPipelineConfig {
                    tpid: Some(200),
                    raw: true,
                    record_index: None,
                }),
            ))
            .unwrap();

        demux.start_filter_runtime(14).unwrap();
        assert_eq!(
            demux.filter(14).unwrap().state(),
            FilterRuntimeState::Started
        );
        demux.start_filter_runtime(14).unwrap();
        assert_eq!(
            demux.filter(14).unwrap().state(),
            FilterRuntimeState::Started
        );
        demux.flush_filter_runtime(14).unwrap();
        assert_eq!(
            demux.filter(14).unwrap().state(),
            FilterRuntimeState::Started
        );
        demux.stop_filter_runtime(14).unwrap();
        assert_eq!(
            demux.filter(14).unwrap().state(),
            FilterRuntimeState::Stopped
        );
        demux.stop_filter_runtime(14).unwrap();
        assert_eq!(
            demux.filter(14).unwrap().state(),
            FilterRuntimeState::Stopped
        );
    }

    #[test]
    fn open_filter_stop_is_noop_but_start_and_flush_fail() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                15,
                1,
                PipelineOpenKind::Raw,
                None,
            ))
            .unwrap();

        assert!(demux.start_filter_runtime(15).is_err());
        demux.stop_filter_runtime(15).unwrap();
        assert!(demux.flush_filter_runtime(15).is_err());
        assert_eq!(demux.filter(15).unwrap().state(), FilterRuntimeState::Open);
    }

    #[test]
    fn open_dvr_stop_is_noop() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                50,
                1,
                crate::runtime::DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();

        demux.stop_dvr_runtime(50).unwrap();

        assert_eq!(demux.dvr(50).unwrap().state(), DvrRuntimeState::Open);
    }

    #[test]
    fn av_stream_type_hint_keeps_delivered_allocation_until_release() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                16,
                1,
                PipelineOpenKind::Av,
                Some(FilterPipelineConfig {
                    tpid: Some(300),
                    raw: false,
                    record_index: None,
                }),
            ))
            .unwrap();

        let hint = AvStreamTypeConfig {
            kind: AvStreamKind::Video,
            stream_type: 27,
        };
        demux.configure_filter_av_stream_type(16, hint).unwrap();
        assert_eq!(
            demux.filter(16).unwrap().snapshot().av_stream_type_hint,
            Some(hint)
        );

        demux
            .configure_filter_runtime(
                16,
                FilterPipelineConfig {
                    tpid: Some(301),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        assert_eq!(
            demux.filter(16).unwrap().snapshot().av_stream_type_hint,
            None
        );
    }

    #[test]
    fn reconfigure_after_first_start_generates_unique_nonzero_start_ids() {
        let mut demux = DemuxRuntime::new(1, 1);
        let config = FilterPipelineConfig {
            tpid: Some(300),
            raw: false,
            record_index: None,
        };
        demux
            .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                72,
                1,
                &OpenFilterRequest {
                    open_type: FilterOpenType::TsRaw,
                    buffer_size: 4096,
                    callback_present: true,
                },
                Some(config.clone()),
            ))
            .unwrap();
        demux.create_filter_queue(72).unwrap();

        assert_eq!(demux.pending_filter_start_id(72).unwrap(), None);
        demux.start_filter_runtime(72).unwrap();
        demux.stop_filter_runtime(72).unwrap();
        FilterConfigureTxn::new(72)
            .configure(&mut demux, PipelineOpenKind::Raw, config.clone())
            .1
            .unwrap();
        assert_eq!(demux.pending_filter_start_id(72).unwrap(), Some(1));
        assert!(!demux.commit_pending_filter_start_id(72, 1).unwrap());
        demux.start_filter_runtime(72).unwrap();
        assert!(demux.commit_pending_filter_start_id(72, 1).unwrap());
        assert_eq!(demux.pending_filter_start_id(72).unwrap(), None);

        demux.stop_filter_runtime(72).unwrap();
        FilterConfigureTxn::new(72)
            .configure(&mut demux, PipelineOpenKind::Raw, config)
            .1
            .unwrap();
        assert_eq!(demux.pending_filter_start_id(72).unwrap(), Some(2));
        assert!(!demux.commit_pending_filter_start_id(72, 2).unwrap());
        demux.start_filter_runtime(72).unwrap();
        assert!(demux.commit_pending_filter_start_id(72, 2).unwrap());

        demux.stop_filter_runtime(72).unwrap();
        FilterConfigureTxn::new(72)
            .configure(
                &mut demux,
                PipelineOpenKind::Raw,
                FilterPipelineConfig {
                    tpid: Some(300),
                    raw: false,
                    record_index: None,
                },
            )
            .1
            .unwrap();
        demux.start_filter_runtime(72).unwrap();
        demux.flush_filter_runtime(72).unwrap();
        assert_eq!(demux.pending_filter_start_id(72).unwrap(), Some(3));
        assert!(demux.commit_pending_filter_start_id(72, 3).unwrap());
        demux.flush_filter_runtime(72).unwrap();
        assert_eq!(demux.pending_filter_start_id(72).unwrap(), None);
    }

    #[test]
    fn rollback_does_not_reissue_started_callback_on_same_owner() {
        let id = 74;
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, pid, payload) in [
            (
                FilterOpenType::TsSection,
                0x14,
                [&[0], tdt.as_slice()].concat(),
            ),
            (FilterOpenType::TsPes, 0x100, pes.to_vec()),
        ] {
            for raw in [false, true] {
                let cfg = FilterConfig {
                    open_type: kind,
                    tpid: pid,
                    kind: if kind == FilterOpenType::TsSection {
                        FilterConfigKind::TsSection {
                            check_crc: false,
                            repeat: true,
                            raw,
                            length_field_bits: 12,
                            condition: crate::config::SectionRuntimeConfig::match_all_repeat()
                                .condition,
                        }
                    } else {
                        FilterConfigKind::TsPes(PesSettings {
                            stream_id: PES_STREAM_ID_WILDCARD,
                            raw,
                        })
                    },
                };
                for depth in 0..=3 {
                    for playback in [None, Some(87)] {
                        for snapshot_armed in [false, true] {
                            for restore_first in [false, true] {
                                for commit in [false, true] {
                                    let mut demux = DemuxRuntime::new(1, 1);
                                    demux
                                        .register_filter_from_typed_request(
                                            FilterRuntimeRegistrationRequest::new(
                                                id,
                                                &OpenFilterRequest {
                                                    open_type: kind,
                                                    buffer_size: 4096,
                                                    callback_present: true,
                                                },
                                                64,
                                            ),
                                        )
                                        .unwrap();
                                    demux
                                        .configure_filter_runtime_with_typed_request(
                                            FilterRuntimeConfigureRequest::new(id, cfg.clone()),
                                        )
                                        .1
                                        .unwrap();
                                    demux.start_filter_runtime(id).unwrap();
                                    for layer in 0..depth {
                                        connect_raw_source_for_stop_test(
                                            &mut demux,
                                            id - layer - 1,
                                            id - layer,
                                            pid,
                                        );
                                    }
                                    if let Some(dvr) = playback {
                                        start_record_test_playback(&mut demux, dvr);
                                    }
                                    demux.stop_filter_runtime(id).unwrap();
                                    demux
                                        .configure_filter_runtime_with_typed_request(
                                            FilterRuntimeConfigureRequest::new(id, cfg.clone()),
                                        )
                                        .1
                                        .unwrap();
                                    let pending =
                                        demux.pending_filter_start_id(id).unwrap().unwrap();
                                    if snapshot_armed {
                                        demux.start_filter_runtime(id).unwrap();
                                    }
                                    let token = demux
                                        .rollback_token_from_typed_request(
                                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                                        )
                                        .unwrap();
                                    if !snapshot_armed {
                                        demux.start_filter_runtime(id).unwrap();
                                    }
                                    let packet = exact_pes_ts(pid as u16, 0, true, false, &payload);
                                    let orders = if let Some(dvr) = playback {
                                        assert_eq!(
                                            demux
                                                .write_playback_dvr_queue_bytes_for_test(
                                                    dvr, &packet
                                                )
                                                .unwrap(),
                                            188
                                        );
                                        demux
                                            .consume_playback_dvr_queue_for_test(dvr)
                                            .unwrap()
                                            .packet_reports
                                            .iter_mut()
                                            .flat_map(|report| report.take_callback_orders())
                                            .collect()
                                    } else {
                                        demux
                                            .push_ts_packet_from_origin(
                                                &packet,
                                                TsInputOrigin::frontend(1),
                                            )
                                            .take_callback_orders()
                                    };
                                    let order = orders
                                        .iter()
                                        .find(|order| order.filter_id() == id)
                                        .unwrap();
                                    let FilterCallbackOrderPlan::StartId(start) =
                                        demux.plan_filter_callback_order(order).unwrap()
                                    else {
                                        panic!("開始通知の配送権を取得できない");
                                    };
                                    assert_eq!(start.start_id(), pending);
                                    let mut permit = demux
                                        .filter_start_callback_admission(&start)
                                        .unwrap()
                                        .unwrap()
                                        .acquire()
                                        .unwrap()
                                        .unwrap();
                                    assert!(demux
                                        .begin_callback_delivery_call(id, &mut permit, &[])
                                        .unwrap());
                                    let mut token = Some(token);
                                    if restore_first {
                                        demux
                                            .restore_from_rollback_request(
                                                DemuxRuntimeRollbackRestoreRequest::new(
                                                    token.take().unwrap(),
                                                ),
                                            )
                                            .unwrap();
                                    }
                                    if commit {
                                        demux.commit_callback_delivery(id, permit).unwrap();
                                    } else {
                                        drop(permit);
                                    }
                                    if let Some(token) = token {
                                        demux
                                            .restore_from_rollback_request(
                                                DemuxRuntimeRollbackRestoreRequest::new(token),
                                            )
                                            .unwrap();
                                    }
                                    if !snapshot_armed {
                                        demux.start_filter_runtime(id).unwrap();
                                    }
                                    assert!(!matches!(
                                        demux.plan_filter_callback_order(order).unwrap(),
                                        FilterCallbackOrderPlan::StartId(_)
                                    ));
                                    if let Some(admission) =
                                        demux.filter_start_callback_admission(&start).unwrap()
                                    {
                                        assert!(admission.acquire().unwrap().is_none());
                                    }
                                    if commit {
                                        assert_eq!(
                                            demux.pending_filter_start_id(id).unwrap(),
                                            None
                                        );
                                        assert!(matches!(
                                            demux.plan_filter_callback_order(order).unwrap(),
                                            FilterCallbackOrderPlan::Ready
                                        ));
                                        let mut data_permit = demux
                                            .filter_callback_admission(order)
                                            .unwrap()
                                            .unwrap()
                                            .acquire()
                                            .unwrap()
                                            .unwrap();
                                        assert!(demux
                                            .begin_callback_delivery_call(
                                                id,
                                                &mut data_permit,
                                                &[order]
                                            )
                                            .unwrap());
                                        demux.commit_callback_delivery(id, data_permit).unwrap();
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rollback_keeps_live_delay_batch_accounting_for_section_and_pes() {
        let id = 74;
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, pid, payload, data_length) in [
            (
                FilterOpenType::TsSection,
                0x14,
                [&[0], tdt.as_slice()].concat(),
                8,
            ),
            (FilterOpenType::TsPes, 0x100, pes.to_vec(), 12),
        ] {
            for raw_source in [false, true] {
                for time_hint in [false, true] {
                    // 0:不変、1:flush、2:配送、3:空から保留、4:イベント追加、5:遅延設定変更。
                    for scenario in 0..6 {
                        let mut demux = DemuxRuntime::new(1, 1);
                        demux
                            .register_filter(open_filter_runtime_with_queue(id, 1, kind, None))
                            .unwrap();
                        demux.configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                            id, FilterConfig {
                                open_type: kind, tpid: pid,
                                kind: if kind == FilterOpenType::TsSection {
                                    FilterConfigKind::TsSection {
                                        check_crc: false, repeat: true, raw: false, length_field_bits: 12,
                                        condition: crate::config::SectionRuntimeConfig::match_all_repeat().condition,
                                    }
                                } else {
                                    FilterConfigKind::TsPes(PesSettings { stream_id: PES_STREAM_ID_WILDCARD, raw: false })
                                },
                            },
                        )).1.unwrap();
                        demux.start_filter_runtime(id).unwrap();
                        if raw_source {
                            connect_raw_source_for_stop_test(&mut demux, id - 1, id, pid);
                        }
                        let size_threshold = if scenario == 4 { 3 } else { 2 } * data_length;
                        let hint = if time_hint {
                            FilterDelayHint::TimeDelayMs(60_000)
                        } else {
                            FilterDelayHint::DataSizeDelayBytes(size_threshold)
                        };
                        demux.set_filter_delay_hint(id, hint).unwrap();
                        let lengths = |orders: &[FilterCallbackOrder]| -> Vec<usize> {
                            orders
                                .iter()
                                .filter(|order| order.filter_id() == id)
                                .filter_map(|order| match order.event() {
                                    FilterCallbackEvent::Section { data_length, .. }
                                    | FilterCallbackEvent::Pes { data_length, .. } => {
                                        Some(*data_length)
                                    }
                                    _ => None,
                                })
                                .collect()
                        };
                        let push = |demux: &mut DemuxRuntime, cc: u8| {
                            let mut packet = payload.clone();
                            if let Some(last) = packet.last_mut() {
                                *last ^= cc;
                            }
                            let packet = exact_pes_ts(pid as u16, cc, true, false, &packet);
                            lengths(
                                &demux
                                    .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1))
                                    .take_callback_orders(),
                            )
                        };
                        if scenario != 3 {
                            assert!(push(&mut demux, 0).is_empty());
                        }
                        let token = demux
                            .rollback_token_from_typed_request(
                                DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                            )
                            .unwrap();
                        match scenario {
                            1 => demux.flush_filter_runtime(id).unwrap(),
                            2 if time_hint => {
                                // 入力処理の所要時間に依存しないよう、配送直前だけ期限を短縮する。
                                demux
                                    .set_filter_delay_hint(id, FilterDelayHint::TimeDelayMs(1))
                                    .unwrap();
                                let deadline = demux.next_filter_delivery_deadline().unwrap();
                                std::thread::sleep(
                                    deadline.saturating_duration_since(std::time::Instant::now())
                                        + std::time::Duration::from_millis(1),
                                );
                                assert_eq!(
                                    lengths(
                                        &demux
                                            .take_ready_filter_callback_report()
                                            .unwrap()
                                            .take_callback_orders()
                                    ),
                                    [data_length]
                                );
                                assert_eq!(
                                    demux.filter_snapshot(id).unwrap().delivery_not_before,
                                    None
                                );
                                // 空になった後は保存時と同じヒントへ戻す。配送済みの期限は復活させない。
                                demux.set_filter_delay_hint(id, hint).unwrap();
                            }
                            2 => assert_eq!(push(&mut demux, 1), [data_length, data_length]),
                            3 | 4 => assert!(push(&mut demux, 1).is_empty()),
                            5 => {
                                demux
                                    .set_filter_delay_hint(
                                        id,
                                        if time_hint {
                                            FilterDelayHint::TimeDelayMs(30_000)
                                        } else {
                                            FilterDelayHint::DataSizeDelayBytes(3 * data_length)
                                        },
                                    )
                                    .unwrap();
                                let live = demux.filter_snapshot(id).unwrap();
                                assert_eq!(
                                    demux
                                        .restore_from_rollback_request(
                                            DemuxRuntimeRollbackRestoreRequest::new(token)
                                        )
                                        .unwrap_err()
                                        .error()
                                        .kind,
                                    DemuxRuntimeErrorKind::InvalidState
                                );
                                assert_eq!(demux.filter_snapshot(id).unwrap(), live);
                                continue;
                            }
                            _ => {}
                        }
                        let expected_count = [1, 0, 0, 1, 2][scenario];
                        let live = demux.filter_snapshot(id).unwrap();
                        assert_eq!(live.queued_bytes, expected_count * data_length);
                        demux
                            .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                                token,
                            ))
                            .unwrap();
                        let restored = demux.filter_snapshot(id).unwrap();
                        assert_eq!(
                            restored.queued_bytes,
                            expected_count * data_length,
                            "kind={kind:?} raw={raw_source} time={time_hint} scenario={scenario}"
                        );
                        assert_eq!(restored.delivery_not_before, live.delivery_not_before);
                        if expected_count == 0 {
                            for _ in 0..3 {
                                assert!(lengths(
                                    &demux
                                        .take_ready_filter_callback_report()
                                        .unwrap()
                                        .take_callback_orders()
                                )
                                .is_empty());
                                assert_eq!(demux.next_filter_delivery_deadline(), None);
                            }
                        }
                        let next = push(&mut demux, 2);
                        if time_hint {
                            assert!(next.is_empty(), "new event delivered before new deadline");
                            demux
                                .set_filter_delay_hint(id, FilterDelayHint::TimeDelayMs(1))
                                .unwrap();
                            let deadline = demux.next_filter_delivery_deadline().unwrap();
                            std::thread::sleep(
                                deadline.saturating_duration_since(std::time::Instant::now())
                                    + std::time::Duration::from_millis(1),
                            );
                            assert_eq!(
                                lengths(
                                    &demux
                                        .take_ready_filter_callback_report()
                                        .unwrap()
                                        .take_callback_orders()
                                ),
                                vec![data_length; expected_count + 1]
                            );
                        } else if expected_count + 1 == size_threshold / data_length {
                            assert_eq!(next, vec![data_length; expected_count + 1]);
                        } else {
                            assert!(next.is_empty());
                            assert_eq!(push(&mut demux, 3), [data_length, data_length]);
                        }
                        assert_eq!(demux.filter_snapshot(id).unwrap().queued_bytes, 0);
                    }
                }
            }
        }
    }

    #[test]
    fn rollback_does_not_reopen_empty_quarantined_demux() {
        for removed_filter in [false, true] {
            for already_quarantined in [false, true] {
                let mut demux = DemuxRuntime::new(1, 1);
                if removed_filter {
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            74,
                            1,
                            FilterOpenType::TsPes,
                            None,
                        ))
                        .unwrap();
                    demux.remove_filter(74).unwrap();
                }
                if already_quarantined {
                    demux.quarantine().unwrap();
                }
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                demux.quarantine().unwrap();
                let result = demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token));
                if already_quarantined {
                    result.unwrap();
                } else {
                    assert_eq!(
                        result.unwrap_err().error().kind,
                        DemuxRuntimeErrorKind::InvalidState
                    );
                }
                assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
            }
        }
    }

    #[test]
    fn rollback_does_not_clear_confirmed_callback_failure() {
        const FILTER_ID: i32 = 74;
        const DVR_ID: i32 = 75;
        for kind in [DvrKind::Record, DvrKind::Playback] {
            // 0:正常対照、1:Filter障害、2:DVR障害、3:両方の障害。
            for failed in 0..4 {
                for already_unhealthy in [false, true] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    demux
                        .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
                            FILTER_ID,
                            &OpenFilterRequest {
                                open_type: FilterOpenType::TsPes,
                                buffer_size: 4096,
                                callback_present: true,
                            },
                            16,
                        ))
                        .unwrap();
                    demux
                        .register_dvr(DemuxRuntime::open_dvr_runtime(DVR_ID, 1, kind, 8192, true))
                        .unwrap();
                    let mark_failure = |demux: &mut DemuxRuntime| {
                        if failed & 1 != 0 {
                            demux.mark_filter_callback_unhealthy(FILTER_ID).unwrap();
                        }
                        if failed & 2 != 0 {
                            demux.mark_dvr_callback_unhealthy(DVR_ID).unwrap();
                        }
                    };
                    if already_unhealthy {
                        mark_failure(&mut demux);
                    }
                    let saved_filter = demux.filter_snapshot(FILTER_ID).unwrap();
                    let saved_dvr = demux.dvr_snapshot(DVR_ID).unwrap();
                    let token = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    demux.set_dvr_status_check_interval(DVR_ID, 250).unwrap();
                    mark_failure(&mut demux);
                    let live_filter = demux.filter_snapshot(FILTER_ID).unwrap();
                    let live_dvr = demux.dvr_snapshot(DVR_ID).unwrap();
                    let result = demux.restore_from_rollback_request(
                        DemuxRuntimeRollbackRestoreRequest::new(token),
                    );
                    if failed == 0 || already_unhealthy {
                        result.unwrap();
                        assert_eq!(demux.filter_snapshot(FILTER_ID).unwrap(), saved_filter);
                        assert_eq!(demux.dvr_snapshot(DVR_ID).unwrap(), saved_dvr);
                    } else {
                        assert_eq!(
                            result.unwrap_err().error().kind,
                            DemuxRuntimeErrorKind::InvalidState
                        );
                        assert_eq!(demux.filter_snapshot(FILTER_ID).unwrap(), live_filter);
                        assert_eq!(demux.dvr_snapshot(DVR_ID).unwrap(), live_dvr);
                    }
                    assert_eq!(
                        demux.filter_snapshot(FILTER_ID).unwrap().callback_unhealthy,
                        failed & 1 != 0,
                    );
                    assert_eq!(
                        demux.dvr_snapshot(DVR_ID).unwrap().callback_unhealthy,
                        failed & 2 != 0,
                    );
                }
            }
        }
    }

    #[test]
    fn rollback_does_not_remove_added_owner_with_confirmed_callback_failure() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            for failed in 0..4 {
                let mut demux = DemuxRuntime::new(1, 1);
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                demux
                    .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
                        74,
                        &OpenFilterRequest {
                            open_type: FilterOpenType::TsPes,
                            buffer_size: 4096,
                            callback_present: true,
                        },
                        16,
                    ))
                    .unwrap();
                demux
                    .register_dvr(DemuxRuntime::open_dvr_runtime(75, 1, kind, 8192, true))
                    .unwrap();
                if failed & 1 != 0 {
                    demux.mark_filter_callback_unhealthy(74).unwrap();
                }
                if failed & 2 != 0 {
                    demux.mark_dvr_callback_unhealthy(75).unwrap();
                }
                let result = demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token));
                if failed == 0 {
                    result.unwrap();
                    assert!(demux.filter_snapshot(74).is_err());
                    assert!(demux.dvr_snapshot(75).is_err());
                } else {
                    assert_eq!(
                        result.unwrap_err().error().kind,
                        DemuxRuntimeErrorKind::InvalidState
                    );
                    assert_eq!(
                        demux.filter_snapshot(74).unwrap().callback_unhealthy,
                        failed & 1 != 0,
                    );
                    assert_eq!(
                        demux.dvr_snapshot(75).unwrap().callback_unhealthy,
                        failed & 2 != 0,
                    );
                }
            }
        }
    }

    #[test]
    fn rollback_rejects_closed_delay_gate_without_reviving_pending_delivery() {
        let id = 74;
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, pid, payload, data_length) in [
            (
                FilterOpenType::TsSection,
                0x14,
                [&[0], tdt.as_slice()].concat(),
                8,
            ),
            (FilterOpenType::TsPes, 0x100, pes.to_vec(), 12),
        ] {
            for capacity in [1, 64] {
                for time_hint in [false, true] {
                    for scenario in 0..3 {
                        let mut demux = DemuxRuntime::new(1, 1);
                        demux
                            .register_filter_from_typed_request(
                                FilterRuntimeRegistrationRequest::new(
                                    id,
                                    &OpenFilterRequest {
                                        open_type: kind,
                                        buffer_size: 4096,
                                        callback_present: true,
                                    },
                                    capacity,
                                ),
                            )
                            .unwrap();
                        demux.configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                            id, FilterConfig {
                                open_type: kind, tpid: pid,
                                kind: if kind == FilterOpenType::TsSection {
                                    FilterConfigKind::TsSection {
                                        check_crc: false, repeat: true, raw: false, length_field_bits: 12,
                                        condition: crate::config::SectionRuntimeConfig::match_all_repeat().condition,
                                    }
                                } else {
                                    FilterConfigKind::TsPes(PesSettings { stream_id: PES_STREAM_ID_WILDCARD, raw: false })
                                },
                            },
                        )).1.unwrap();
                        demux.start_filter_runtime(id).unwrap();
                        let hint = if time_hint {
                            FilterDelayHint::TimeDelayMs(60_000)
                        } else {
                            FilterDelayHint::DataSizeDelayBytes((capacity + 2) * data_length)
                        };
                        demux.set_filter_delay_hint(id, hint).unwrap();
                        let token = demux
                            .rollback_token_from_typed_request(
                                DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                            )
                            .unwrap();
                        for index in 0..(capacity + usize::from(scenario == 0)) {
                            let mut data = payload.clone();
                            *data.last_mut().unwrap() ^= index as u8;
                            let packet =
                                exact_pes_ts(pid as u16, (index & 15) as u8, true, false, &data);
                            let mut report = demux
                                .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                            assert!(!report.take_callback_orders().iter().any(|order| matches!(
                                order.event(),
                                FilterCallbackEvent::Section { .. }
                                    | FilterCallbackEvent::Pes { .. }
                            )));
                        }
                        if scenario == 1 {
                            demux
                                .quarantine_runtime_from_typed_request(
                                    DemuxRuntimeQuarantineRequest::new(),
                                )
                                .unwrap();
                        }
                        let before = demux.filter_snapshot(id).unwrap();
                        let state = demux.state();
                        if scenario < 2 {
                            assert_eq!(before.state, FilterRuntimeState::Failed);
                            assert_eq!(demux.next_filter_delivery_deadline(), None);
                            let result = demux.restore_from_rollback_request(
                                DemuxRuntimeRollbackRestoreRequest::new(token),
                            );
                            assert_eq!(
                                result.unwrap_err().error().kind,
                                DemuxRuntimeErrorKind::InvalidState
                            );
                            assert_eq!(demux.state(), state);
                            for _ in 0..3 {
                                let mut report = demux.take_ready_filter_callback_report().unwrap();
                                assert!(report.take_callback_orders().is_empty());
                                assert_eq!(demux.filter_snapshot(id).unwrap(), before);
                                assert_eq!(demux.next_filter_delivery_deadline(), None);
                            }
                        } else {
                            assert_eq!(before.state, FilterRuntimeState::Started);
                            assert_eq!(before.queued_bytes, capacity * data_length);
                            demux
                                .restore_from_rollback_request(
                                    DemuxRuntimeRollbackRestoreRequest::new(token),
                                )
                                .unwrap();
                            let restored = demux.filter_snapshot(id).unwrap();
                            assert_eq!(restored.state, before.state);
                            assert_eq!(restored.queued_bytes, before.queued_bytes);
                            assert_eq!(restored.delivery_not_before, before.delivery_not_before);
                            if time_hint {
                                demux
                                    .set_filter_delay_hint(id, FilterDelayHint::TimeDelayMs(1))
                                    .unwrap();
                                let deadline = demux.next_filter_delivery_deadline().unwrap();
                                std::thread::sleep(
                                    deadline.saturating_duration_since(std::time::Instant::now())
                                        + std::time::Duration::from_millis(1),
                                );
                            } else {
                                demux
                                    .set_filter_delay_hint(
                                        id,
                                        FilterDelayHint::DataSizeDelayBytes(capacity * data_length),
                                    )
                                    .unwrap();
                            }
                            for count in [capacity, 0, 0] {
                                let mut report = demux.take_ready_filter_callback_report().unwrap();
                                let payload_count = report
                                    .take_callback_orders()
                                    .iter()
                                    .filter(|order| {
                                        matches!(
                                            order.event(),
                                            FilterCallbackEvent::Section { .. }
                                                | FilterCallbackEvent::Pes { .. }
                                        )
                                    })
                                    .count();
                                assert_eq!(payload_count, count);
                                assert_eq!(demux.next_filter_delivery_deadline(), None);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rollback_preserves_accepted_section_pes_and_one_shot_input_history() {
        let id = 74;
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, repeat, pid, payload, data_length) in [
            (
                FilterOpenType::TsSection,
                true,
                0x14,
                [&[0], tdt.as_slice()].concat(),
                8,
            ),
            (
                FilterOpenType::TsSection,
                false,
                0x14,
                [&[0], tdt.as_slice()].concat(),
                8,
            ),
            (FilterOpenType::TsPes, true, 0x100, pes.to_vec(), 12),
        ] {
            for raw_source in [false, true] {
                for playback in [None, Some(87)] {
                    for duplicate in [false, true] {
                        for restore in [false, true] {
                            let mut demux = DemuxRuntime::new(1, 1);
                            demux
                                .register_filter(open_filter_runtime_with_queue(id, 1, kind, None))
                                .unwrap();
                            demux.configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                                id, FilterConfig {
                                    open_type: kind, tpid: pid,
                                    kind: if kind == FilterOpenType::TsSection {
                                        FilterConfigKind::TsSection {
                                            check_crc: false, repeat, raw: false, length_field_bits: 12,
                                            condition: crate::config::SectionRuntimeConfig::match_all_repeat().condition,
                                        }
                                    } else {
                                        FilterConfigKind::TsPes(PesSettings { stream_id: PES_STREAM_ID_WILDCARD, raw: false })
                                    },
                                },
                            )).1.unwrap();
                            demux.start_filter_runtime(id).unwrap();
                            if raw_source {
                                connect_raw_source_for_stop_test(&mut demux, id - 1, id, pid);
                            }
                            if let Some(dvr) = playback {
                                start_record_test_playback(&mut demux, dvr);
                            }
                            demux
                                .set_filter_delay_hint(
                                    id,
                                    FilterDelayHint::DataSizeDelayBytes(2 * data_length),
                                )
                                .unwrap();
                            let count_data = |orders: &[FilterCallbackOrder]| {
                                orders
                                    .iter()
                                    .filter(|order| {
                                        order.filter_id() == id
                                            && matches!(
                                                order.event(),
                                                FilterCallbackEvent::Section { .. }
                                                    | FilterCallbackEvent::Pes { .. }
                                            )
                                    })
                                    .count()
                            };
                            let push = |demux: &mut DemuxRuntime, packet: &[u8; 188]| {
                                let orders = if let Some(dvr) = playback {
                                    assert_eq!(
                                        demux
                                            .write_playback_dvr_queue_bytes_for_test(dvr, packet)
                                            .unwrap(),
                                        188
                                    );
                                    demux
                                        .consume_playback_dvr_queue_for_test(dvr)
                                        .unwrap()
                                        .packet_reports
                                        .iter_mut()
                                        .flat_map(|report| report.take_callback_orders())
                                        .collect::<Vec<_>>()
                                } else {
                                    demux
                                        .push_ts_packet_from_origin(
                                            packet,
                                            TsInputOrigin::frontend(1),
                                        )
                                        .take_callback_orders()
                                };
                                count_data(&orders)
                            };
                            let token = demux
                                .rollback_token_from_typed_request(
                                    DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                                )
                                .unwrap();
                            let first = exact_pes_ts(pid as u16, 0, true, false, &payload);
                            assert_eq!(push(&mut demux, &first), 0);
                            if restore {
                                demux
                                    .restore_from_rollback_request(
                                        DemuxRuntimeRollbackRestoreRequest::new(token),
                                    )
                                    .unwrap();
                            } else {
                                demux
                                    .commit_rollback_request(
                                        DemuxRuntimeRollbackCommitRequest::new(token),
                                    )
                                    .unwrap();
                            }
                            let second = if duplicate {
                                first
                            } else {
                                let mut data = payload.clone();
                                *data.last_mut().unwrap() ^= 1;
                                exact_pes_ts(pid as u16, 1, true, false, &data)
                            };
                            let expect_two = !duplicate && repeat;
                            assert_eq!(push(&mut demux, &second), if expect_two { 2 } else { 0 },
                                "kind={kind:?} repeat={repeat} raw={raw_source} playback={playback:?} duplicate={duplicate} restore={restore}");
                            demux
                                .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(0))
                                .unwrap();
                            assert_eq!(
                                count_data(
                                    &demux
                                        .take_ready_filter_callback_report()
                                        .unwrap()
                                        .take_callback_orders()
                                ),
                                usize::from(!expect_two)
                            );
                            assert_eq!(demux.filter_snapshot(id).unwrap().queued_bytes, 0);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rollback_of_added_empty_filter_retains_callback_progress_even_after_cc_wrap() {
        let id = 74;
        let pid = 0x100;
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for new_input in [false, true] {
            let mut demux = DemuxRuntime::new(1, 1);
            start_wildcard_pes_filter_for_test(&mut demux, id, pid);
            let deliver = |demux: &mut DemuxRuntime, cc| {
                let packet = exact_pes_ts(pid as u16, cc, true, false, &pes);
                let orders = demux
                    .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1))
                    .take_callback_orders();
                assert_eq!(
                    orders
                        .iter()
                        .filter(|order| matches!(order.event(), FilterCallbackEvent::Pes { .. }))
                        .count(),
                    1
                );
                for order in &orders {
                    let mut permit = demux
                        .filter_callback_admission(order)
                        .unwrap()
                        .unwrap()
                        .acquire()
                        .unwrap()
                        .unwrap();
                    assert!(demux
                        .begin_callback_delivery_call(id, &mut permit, &[order])
                        .unwrap());
                    demux.commit_callback_delivery(id, permit).unwrap();
                }
            };
            deliver(&mut demux, 0);
            let initial_pipeline = demux.pipeline().clone();
            let token = demux
                .rollback_token_from_typed_request(DemuxRuntimeRollbackTokenPrepareRequest::new(1))
                .unwrap();
            // 新規Filterを追加する前の復元票と異なる構成になったが、旧Filterの入力は進行し得る。
            demux
                .register_filter(open_filter_runtime_with_queue(
                    id + 1,
                    1,
                    FilterOpenType::TsPes,
                    None,
                ))
                .unwrap();
            if new_input {
                for cc in 1..=16 {
                    deliver(&mut demux, cc & 0x0f);
                }
                assert_eq!(
                    demux.pipeline().continuity_trackers,
                    initial_pipeline.continuity_trackers
                );
                assert_eq!(demux.filter_snapshot(id).unwrap().queued_bytes, 0);
                let saved = demux.filter_snapshot(id).unwrap();
                demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
                    .unwrap();
                assert_eq!(demux.filter_snapshot(id).unwrap(), saved);
                assert!(demux.filter_snapshot(id + 1).is_err());
                let duplicate = exact_pes_ts(pid as u16, 0, true, false, &pes);
                assert!(!demux
                    .push_ts_packet_from_origin(&duplicate, TsInputOrigin::frontend(1))
                    .take_callback_orders()
                    .iter()
                    .any(|order| matches!(order.event(), FilterCallbackEvent::Pes { .. })));
            } else {
                demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
                    .unwrap();
                assert!(demux.filter_snapshot(id + 1).is_err());
            }
        }
    }

    #[test]
    fn rollback_rejects_committed_stream_boundary_even_without_new_input() {
        let id = 74;
        let pid = 0x100;
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for new_input in [false, true] {
            let mut demux = DemuxRuntime::new(1, 1);
            start_wildcard_pes_filter_for_test(&mut demux, id, pid);
            let packet = exact_pes_ts(pid as u16, 0, true, false, &pes);
            let count_data = |orders: &[FilterCallbackOrder]| {
                orders
                    .iter()
                    .filter(|order| matches!(order.event(), FilterCallbackEvent::Pes { .. }))
                    .count()
            };
            let first = demux
                .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1))
                .take_callback_orders();
            assert_eq!(count_data(&first), 1);
            let generation = demux.generation();
            let token = demux
                .rollback_token_from_typed_request(DemuxRuntimeRollbackTokenPrepareRequest::new(1))
                .unwrap();
            demux
                .apply_stream_boundary(PipelineBoundaryReason::TuneStart)
                .unwrap();
            if new_input {
                let packet = exact_pes_ts(pid as u16, 1, true, false, &pes);
                let second = demux
                    .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(2))
                    .take_callback_orders();
                assert_eq!(count_data(&second), 1);
                assert_eq!(demux.filter_snapshot(id).unwrap().queued_bytes, 0);
                let current = demux.filter_snapshot(id).unwrap();
                let current_generation = demux.generation();
                assert_eq!(
                    demux
                        .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                            token
                        ))
                        .unwrap_err()
                        .error()
                        .kind,
                    DemuxRuntimeErrorKind::InvalidState
                );
                assert_eq!(demux.generation(), current_generation);
                assert_eq!(demux.filter_snapshot(id).unwrap(), current);
                assert_eq!(
                    count_data(
                        &demux
                            .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(2))
                            .take_callback_orders()
                    ),
                    0
                );
            } else {
                let current_generation = demux.generation();
                let current = demux.filter_snapshot(id).unwrap();
                assert_ne!(current_generation, generation);
                assert_eq!(
                    demux
                        .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                            token
                        ))
                        .unwrap_err()
                        .error()
                        .kind,
                    DemuxRuntimeErrorKind::InvalidState
                );
                assert_eq!(demux.generation(), current_generation);
                assert_eq!(demux.filter_snapshot(id).unwrap(), current);
            }
        }
    }

    fn add_empty_rollback_owner(demux: &mut DemuxRuntime, added: Option<DvrKind>) {
        match added {
            None => demux
                .register_filter(open_filter_runtime_with_queue(
                    99,
                    1,
                    FilterOpenType::TsPes,
                    None,
                ))
                .unwrap(),
            Some(kind) => demux
                .register_dvr_from_open_request(99, kind, 4096, false)
                .unwrap(),
        }
    }

    #[test]
    fn rollback_preserves_successful_first_start_for_next_reconfigure() {
        let id = 74;
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, pid, payload) in [
            (FilterOpenType::TsRaw, 0x100, pes.to_vec()),
            (
                FilterOpenType::TsSection,
                0x14,
                [&[0], tdt.as_slice()].concat(),
            ),
            (FilterOpenType::TsPes, 0x100, pes.to_vec()),
        ] {
            for extra in [
                None,
                Some(None),
                Some(Some(DvrKind::Record)),
                Some(Some(DvrKind::Playback)),
            ] {
                for changed_pid in [false, true] {
                    // 保存後に初回startした復元は各追加owner・配送有無で確認する。
                    // 未開始・保存前に開始済み・commit対照はowner追加なしだけで確認する。
                    for (started_before, started_after, restore, delivered) in [
                        (false, true, true, false),
                        (false, true, true, true),
                        (false, false, true, false),
                        (true, false, true, true),
                        (false, true, false, true),
                    ] {
                        if extra.is_some() && (started_before || !started_after || !restore) {
                            continue;
                        }
                        let ever_started = started_before || started_after;
                        let config = |pid| FilterConfig {
                            open_type: kind,
                            tpid: pid,
                            kind: match kind {
                                FilterOpenType::TsRaw => FilterConfigKind::TsRaw,
                                FilterOpenType::TsSection => FilterConfigKind::TsSection {
                                    check_crc: false,
                                    repeat: true,
                                    raw: false,
                                    length_field_bits: 12,
                                    condition:
                                        crate::config::SectionRuntimeConfig::match_all_repeat()
                                            .condition,
                                },
                                FilterOpenType::TsPes => FilterConfigKind::TsPes(PesSettings {
                                    stream_id: PES_STREAM_ID_WILDCARD,
                                    raw: false,
                                }),
                                // 外側の列挙でTsRaw、TsSection、TsPesだけを試験入力とする。
                                _ => unreachable!(),
                            },
                        };
                        let configure = |demux: &mut DemuxRuntime, pid| {
                            demux
                                .configure_filter_runtime_with_typed_request(
                                    FilterRuntimeConfigureRequest::new(id, config(pid)),
                                )
                                .1
                                .unwrap();
                        };
                        let start_stop = |demux: &mut DemuxRuntime| {
                            demux
                                .start_filter_runtime_from_typed_request(
                                    FilterRuntimeOperationRequest::new(id),
                                )
                                .unwrap();
                            assert_eq!(demux.active_filter_callback_start_id(id).unwrap(), None);
                            if delivered {
                                let orders = demux
                                    .push_ts_packet_from_origin(
                                        &exact_pes_ts(pid as u16, 0, true, false, &payload),
                                        TsInputOrigin::frontend(1),
                                    )
                                    .take_callback_orders();
                                assert!(!orders.is_empty());
                                for order in &orders {
                                    assert!(matches!(
                                        demux.plan_filter_callback_order(order).unwrap(),
                                        FilterCallbackOrderPlan::Ready
                                    ));
                                    let mut permit = demux
                                        .filter_callback_admission(order)
                                        .unwrap()
                                        .unwrap()
                                        .acquire()
                                        .unwrap()
                                        .unwrap();
                                    assert!(demux
                                        .begin_callback_delivery_call(id, &mut permit, &[order])
                                        .unwrap());
                                    demux.commit_callback_delivery(id, permit).unwrap();
                                }
                            }
                            demux
                                .stop_filter_runtime_with_typed_request(
                                    FilterRuntimeOperationRequest::new(id),
                                )
                                .1
                                .unwrap();
                        };
                        let mut demux = DemuxRuntime::new(1, 1);
                        demux
                            .register_filter_from_typed_request(
                                FilterRuntimeRegistrationRequest::new(
                                    id,
                                    &OpenFilterRequest {
                                        open_type: kind,
                                        buffer_size: 4096,
                                        callback_present: true,
                                    },
                                    64,
                                ),
                            )
                            .unwrap();
                        configure(&mut demux, pid);
                        if started_before {
                            start_stop(&mut demux);
                        }
                        let token = demux
                            .rollback_token_from_typed_request(
                                DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                            )
                            .unwrap();
                        if let Some(added) = extra {
                            add_empty_rollback_owner(&mut demux, added);
                        }
                        if started_after {
                            start_stop(&mut demux);
                        }
                        if restore {
                            demux
                                .restore_from_rollback_request(
                                    DemuxRuntimeRollbackRestoreRequest::new(token),
                                )
                                .unwrap();
                            assert!(demux.filter_snapshot(99).is_err());
                            assert!(demux.dvr_snapshot(99).is_err());
                        } else {
                            demux
                                .commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(
                                    token,
                                ))
                                .unwrap();
                        }
                        let next_pid = if changed_pid { pid + 1 } else { pid };
                        configure(&mut demux, next_pid);
                        let expected = ever_started.then_some(1);
                        assert_eq!(
                            demux.pending_filter_start_id(id).unwrap(),
                            expected,
                            "kind={kind:?} extra={extra:?} changed_pid={changed_pid} started_before={started_before} started_after={started_after} restore={restore} delivered={delivered}",
                        );
                        assert_eq!(demux.active_filter_callback_start_id(id).unwrap(), None);
                        demux
                            .start_filter_runtime_from_typed_request(
                                FilterRuntimeOperationRequest::new(id),
                            )
                            .unwrap();
                        assert_eq!(demux.active_filter_callback_start_id(id).unwrap(), expected);
                        // startId-only通知が必要な場合には先頭eventから実配送票を取得できる。
                        let mut next_payload = payload.clone();
                        *next_payload.last_mut().unwrap() ^= 1;
                        let orders = demux
                            .push_ts_packet_from_origin(
                                &exact_pes_ts(next_pid as u16, 1, true, false, &next_payload),
                                TsInputOrigin::frontend(1),
                            )
                            .take_callback_orders();
                        let order = orders.iter().find(|order| order.filter_id() == id).unwrap();
                        match (demux.plan_filter_callback_order(order).unwrap(), expected) {
                            (FilterCallbackOrderPlan::Ready, None) => {}
                            (FilterCallbackOrderPlan::StartId(start), Some(id_value)) => {
                                assert_eq!(start.start_id(), id_value);
                                let mut permit = demux
                                    .filter_start_callback_admission(&start)
                                    .unwrap()
                                    .unwrap()
                                    .acquire()
                                    .unwrap()
                                    .unwrap();
                                assert!(demux
                                    .begin_callback_delivery_call(id, &mut permit, &[])
                                    .unwrap());
                                demux.commit_callback_delivery(id, permit).unwrap();
                                assert_eq!(demux.pending_filter_start_id(id).unwrap(), None);
                                assert!(matches!(
                                    demux.plan_filter_callback_order(order).unwrap(),
                                    FilterCallbackOrderPlan::Ready
                                ));
                            }
                            (actual, expected) => panic!(
                                "unexpected callback plan: {actual:?}, expected={expected:?}"
                            ),
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rollback_of_added_empty_owner_retains_existing_payload_and_discontinuity() {
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for added in [None, Some(DvrKind::Record), Some(DvrKind::Playback)] {
            for (kind, raw, pid, payload) in [
                (
                    FilterOpenType::TsSection,
                    false,
                    0x14,
                    [&[0], tdt.as_slice()].concat(),
                ),
                (FilterOpenType::TsPes, false, 0x100, pes.to_vec()),
                (FilterOpenType::TsPes, true, 0x100, pes.to_vec()),
            ] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_filter(open_filter_runtime_with_queue(74, 1, kind, None))
                    .unwrap();
                demux
                    .configure_filter_runtime(
                        74,
                        FilterPipelineConfig {
                            tpid: Some(pid),
                            raw,
                            record_index: None,
                        },
                    )
                    .unwrap();
                demux.start_filter_runtime(74).unwrap();
                demux
                    .set_filter_delay_hint(74, FilterDelayHint::DataSizeDelayBytes(1000))
                    .unwrap();
                let first = exact_pes_ts(pid as u16, 0, true, false, &payload);
                feed_test_input(&mut demux, None, &first);
                let before = demux.filter_snapshot(74).unwrap().queued_bytes;
                assert!(before > 0);
                let bytes = demux.snapshot_filter_queue_bytes_for_test(74).unwrap();
                assert!(!bytes.is_empty());
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                add_empty_rollback_owner(&mut demux, added);
                demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
                    .unwrap();
                assert_eq!(demux.filter_snapshot(74).unwrap().queued_bytes, before);
                feed_test_input(&mut demux, None, &first);
                assert_eq!(demux.filter_snapshot(74).unwrap().queued_bytes, before);
                assert_eq!(
                    demux.snapshot_filter_queue_bytes_for_test(74).unwrap(),
                    bytes
                );
                assert!(demux.filter_snapshot(99).is_err());
                assert!(demux.dvr_snapshot(99).is_err());
            }
            for (kind, pid, payload) in [
                (
                    FilterOpenType::TsSection,
                    0x14,
                    [&[0], tdt.as_slice()].concat(),
                ),
                (FilterOpenType::TsPes, 0x100, pes.to_vec()),
            ] {
                let mut demux = started_filter_pair_for_input_test(kind, pid);
                let first = exact_pes_ts(pid as u16, 0, true, false, &payload[..6]);
                feed_test_input(&mut demux, None, &first);
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                add_empty_rollback_owner(&mut demux, added);
                feed_test_input(
                    &mut demux,
                    None,
                    &discontinuity_packet_without_pcr(pid as u16, 1),
                );
                demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
                    .unwrap();
                feed_test_input(
                    &mut demux,
                    None,
                    &exact_pes_ts(pid as u16, 1, false, false, &payload[6..]),
                );
                for id in [73, 74] {
                    assert!(demux.read_filter_fmq_bytes_for_test(id).unwrap().is_empty());
                }
                feed_test_input(
                    &mut demux,
                    None,
                    &exact_pes_ts(pid as u16, 2, true, false, &payload),
                );
                for id in [73, 74] {
                    assert_eq!(
                        demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                        if kind == FilterOpenType::TsSection {
                            &payload[1..]
                        } else {
                            &payload[..]
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn rollback_does_not_remove_added_owner_that_has_started_delivery() {
        let mut demux = started_filter_pair_for_input_test(FilterOpenType::TsPes, 0x100);
        let token = demux
            .rollback_token_from_typed_request(DemuxRuntimeRollbackTokenPrepareRequest::new(1))
            .unwrap();
        add_empty_rollback_owner(&mut demux, None);
        demux
            .configure_filter_runtime(
                99,
                FilterPipelineConfig {
                    tpid: Some(0x101),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(99).unwrap();
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        feed_test_input(&mut demux, None, &exact_pes_ts(0x101, 0, true, false, &pes));
        let before = demux.filter_snapshot(99).unwrap();
        let bytes = demux.snapshot_filter_queue_bytes_for_test(99).unwrap();
        assert_eq!(bytes, pes);
        assert_eq!(
            demux
                .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
                .unwrap_err()
                .error()
                .kind,
            DemuxRuntimeErrorKind::InvalidState
        );
        assert_eq!(demux.filter_snapshot(99).unwrap(), before);
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(99).unwrap(),
            bytes
        );
    }

    #[test]
    fn incompatible_rollback_accepts_unchanged_sibling_buffered_before_save() {
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, pid, payload, expected) in [
            (
                FilterOpenType::TsSection,
                0x14,
                [&[0], tdt.as_slice()].concat(),
                tdt.as_slice(),
            ),
            (FilterOpenType::TsPes, 0x100, pes.to_vec(), pes.as_slice()),
        ] {
            for (av_type, av_kind) in [
                (FilterOpenType::TsVideo, AvStreamKind::Video),
                (FilterOpenType::TsAudio, AvStreamKind::Audio),
            ] {
                for changed in [false, true] {
                    let mut demux = started_filter_pair_for_input_test(kind, pid);
                    demux
                        .register_filter(open_filter_runtime_with_queue(75, 1, av_type, None))
                        .unwrap();
                    for id in [73, 74] {
                        demux
                            .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(1000))
                            .unwrap();
                    }
                    let first = exact_pes_ts(pid as u16, 0, true, false, &payload);
                    feed_test_input(&mut demux, None, &first);
                    let before = demux.filter_snapshot(74).unwrap().queued_bytes;
                    assert_eq!(before, expected.len());
                    let token = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    demux
                        .register_filter(open_filter_runtime_with_queue(76, 1, av_type, None))
                        .unwrap();
                    assert!(demux.av_flow_diagnostic_snapshot(76).is_some());
                    demux
                        .configure_filter_av_stream_type(
                            75,
                            AvStreamTypeConfig {
                                kind: av_kind,
                                stream_type: 5,
                            },
                        )
                        .unwrap();
                    if changed {
                        feed_test_input(
                            &mut demux,
                            None,
                            &exact_pes_ts(pid as u16, 1, true, false, &payload),
                        );
                    }
                    let result = demux.restore_from_rollback_request(
                        DemuxRuntimeRollbackRestoreRequest::new(token),
                    );
                    if changed {
                        assert_eq!(
                            result.unwrap_err().error().kind,
                            DemuxRuntimeErrorKind::InvalidState
                        );
                    } else {
                        result.unwrap();
                        assert!(demux.filter(76).is_none());
                        assert!(demux.av_flow_diagnostic_snapshot(76).is_none());
                        demux
                            .configure_filter_runtime(
                                75,
                                FilterPipelineConfig {
                                    tpid: Some(401),
                                    raw: false,
                                    record_index: None,
                                },
                            )
                            .unwrap();
                    }
                    for id in [73, 74] {
                        assert_eq!(
                            demux.filter_snapshot(id).unwrap().queued_bytes,
                            if changed { 2 * before } else { before }
                        );
                        assert_eq!(
                            demux.snapshot_filter_queue_bytes_for_test(id).unwrap(),
                            if changed {
                                [expected, expected].concat()
                            } else {
                                expected.to_vec()
                            }
                        );
                        demux
                            .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(0))
                            .unwrap();
                    }
                    let orders = demux
                        .take_ready_filter_callback_report()
                        .unwrap()
                        .take_callback_orders();
                    assert_eq!(
                        orders
                            .iter()
                            .filter(|order| matches!(
                                order.event(),
                                FilterCallbackEvent::Section { .. }
                                    | FilterCallbackEvent::Pes { .. }
                            ))
                            .count(),
                        if changed { 4 } else { 2 }
                    );
                }
            }
        }
    }

    #[test]
    fn rollback_configuration_precommit_and_committed_boundaries_without_input() {
        for operation in 0..3 {
            for committed in [false, true] {
                let mut demux = DemuxRuntime::new(1, 1);
                let pid = 0x100;
                let (sink_kind, first_kind) = if operation == 0 {
                    (
                        FilterOpenType::TsRecord,
                        FilterConfigKind::TsRecord(RecordIndexSettings {
                            ts_index_mask: DEMUX_TS_INDEX_FIRST_PACKET,
                            sc_index_type: RECORD_SC_TYPE_NONE,
                            sc_index_mask: 0,
                        }),
                    )
                } else {
                    (
                        FilterOpenType::TsPes,
                        FilterConfigKind::TsPes(PesSettings {
                            stream_id: PES_STREAM_ID_WILDCARD,
                            raw: false,
                        }),
                    )
                };
                demux
                    .register_filter(open_filter_runtime_with_queue(74, 1, sink_kind, None))
                    .unwrap();
                let config = |tpid, kind| {
                    FilterRuntimeConfigureRequest::new(
                        74,
                        FilterConfig {
                            open_type: sink_kind,
                            tpid,
                            kind,
                        },
                    )
                };
                demux
                    .configure_filter_runtime_with_typed_request(config(pid, first_kind.clone()))
                    .1
                    .unwrap();
                if operation == 2 {
                    for (id, source_pid) in [(72, pid), (73, pid + 1)] {
                        demux
                            .register_filter(open_filter_runtime_with_queue(
                                id,
                                1,
                                FilterOpenType::TsRaw,
                                None,
                            ))
                            .unwrap();
                        demux
                            .configure_filter_runtime_with_typed_request(
                                FilterRuntimeConfigureRequest::new(
                                    id,
                                    FilterConfig {
                                        open_type: FilterOpenType::TsRaw,
                                        tpid: source_pid,
                                        kind: FilterConfigKind::TsRaw,
                                    },
                                ),
                            )
                            .1
                            .unwrap();
                    }
                }
                let before = demux.filter_snapshot(74).unwrap();
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                let operation_result = match operation {
                    0 => demux
                        .configure_filter_runtime_with_typed_request(config(
                            if committed { pid } else { -1 },
                            FilterConfigKind::TsRecord(RecordIndexSettings {
                                ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                                sc_index_type: RECORD_SC_TYPE_NONE,
                                sc_index_mask: 0,
                            }),
                        ))
                        .1
                        .map(|_| ()),
                    1 => demux
                        .configure_filter_runtime_with_typed_request(config(
                            if committed { pid + 1 } else { -1 },
                            first_kind,
                        ))
                        .1
                        .map(|_| ()),
                    _ => demux
                        .set_filter_source_non_null(74, if committed { 72 } else { 73 })
                        .1
                        .map(|_| ()),
                };
                assert_eq!(operation_result.is_ok(), committed);
                let current = demux.filter_snapshot(74).unwrap();
                let result = demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token));
                if committed {
                    assert_eq!(
                        result.unwrap_err().error().kind,
                        DemuxRuntimeErrorKind::InvalidState
                    );
                    assert_eq!(demux.filter_snapshot(74).unwrap(), current);
                } else {
                    result.unwrap();
                    assert_eq!(demux.filter_snapshot(74).unwrap(), before);
                }
            }
        }
    }

    #[test]
    fn rollback_does_not_depend_on_pipeline_diagnostic_counters() {
        for changed_owner in [false, true] {
            for malformed_count in [0, 1, 3] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        75,
                        1,
                        FilterOpenType::TsVideo,
                        None,
                    ))
                    .unwrap();
                let before = demux.filter_snapshot(75).unwrap();
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                if changed_owner {
                    demux
                        .configure_filter_av_stream_type(
                            75,
                            AvStreamTypeConfig {
                                kind: AvStreamKind::Video,
                                stream_type: 5,
                            },
                        )
                        .unwrap();
                }
                for _ in 0..malformed_count {
                    let report = demux
                        .note_malformed_playback_packet(TsPacketValidationError::MissingSyncByte);
                    assert_eq!(report.malformed_packets, 1);
                }
                let diagnostics = demux.pipeline_diagnostic_counters();
                assert_eq!(diagnostics.malformed_ts_packets, malformed_count);
                demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
                    .unwrap();
                assert_eq!(demux.filter_snapshot(75).unwrap(), before);
                assert_eq!(demux.pipeline_diagnostic_counters(), diagnostics);
            }
        }
    }

    #[test]
    fn rollback_moves_live_avc_buffer_only_after_all_validation() {
        use crate::av::avc_timing::tests::au;
        use std::os::unix::fs::FileExt;

        let id = 39;
        let pid = 0x140;
        let origin = TsInputOrigin::frontend(1);
        for filler_size in [4096, 65536, 2 * 1024 * 1024] {
            for scenario in 0..3 {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        id,
                        1,
                        FilterOpenType::TsVideo,
                        None,
                    ))
                    .unwrap();
                demux
                    .configure_filter_runtime(
                        id,
                        FilterPipelineConfig {
                            tpid: Some(pid),
                            raw: false,
                            record_index: None,
                        },
                    )
                    .unwrap();
                demux
                    .configure_filter_av_stream_type(
                        id,
                        AvStreamTypeConfig {
                            kind: AvStreamKind::Video,
                            stream_type: 5,
                        },
                    )
                    .unwrap();
                demux.start_filter_runtime(id).unwrap();
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        75,
                        1,
                        FilterOpenType::TsVideo,
                        None,
                    ))
                    .unwrap();
                let mut cc = 0;
                let mut feed = |demux: &mut DemuxRuntime, payload: &[u8], pts| {
                    let mut pes = bounded_audio_pes(payload, pts);
                    pes[3] = 0xe0;
                    let mut descriptors = Vec::new();
                    for (index, chunk) in pes.chunks(182).enumerate() {
                        let report = demux.push_ts_packet_from_origin(
                            &exact_pes_ts(pid as u16, cc, index == 0, false, chunk),
                            origin,
                        );
                        cc = (cc + 1) & 0xf;
                        descriptors.extend(av_descriptors(&report, id));
                    }
                    descriptors
                };

                let mut first = au(true, true, 60, 0, 1001, 30000);
                let mut filler = vec![0, 0, 0, 1, 12];
                filler.extend(std::iter::repeat(0xff).take(filler_size));
                filler.push(0x80);
                assert!(feed(&mut demux, &first, Some(90_000)).is_empty());
                let early_token = (scenario == 0).then(|| {
                    demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap()
                });
                for chunk in filler.chunks(32 * 1024) {
                    assert!(feed(&mut demux, chunk, None).is_empty());
                }
                first.extend_from_slice(&filler);
                let token = early_token.unwrap_or_else(|| {
                    demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap()
                });
                if scenario == 1 {
                    demux
                        .configure_filter_av_stream_type(
                            75,
                            AvStreamTypeConfig {
                                kind: AvStreamKind::Video,
                                stream_type: 5,
                            },
                        )
                        .unwrap();
                } else if scenario == 2 {
                    // 保存外の開始済みownerにより、全Filterの照合後でも復元を拒否する。
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            88,
                            1,
                            FilterOpenType::TsPes,
                            None,
                        ))
                        .unwrap();
                    demux
                        .configure_filter_runtime(
                            88,
                            FilterPipelineConfig {
                                tpid: Some(pid + 1),
                                raw: false,
                                record_index: None,
                            },
                        )
                        .unwrap();
                    demux.start_filter_runtime(88).unwrap();
                }
                let buffer = demux.filter(id).unwrap().buffered_video_payload_for_test();
                assert_eq!(buffer, first);
                let allocation = buffer.as_ptr();
                let result = demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token));
                if scenario == 2 {
                    assert_eq!(
                        result.unwrap_err().error(),
                        &DemuxRuntimeError::invalid_state(88)
                    );
                } else {
                    result.unwrap();
                }
                let buffer = demux.filter(id).unwrap().buffered_video_payload_for_test();
                assert_eq!(buffer.as_ptr(), allocation);
                assert_eq!(buffer, first);
                let mut next = au(false, false, 2, 0, 1001, 30000);
                next.extend_from_slice(&[0, 0, 0, 1, 9, 0x10]);
                let descriptors = feed(&mut demux, &next, None);
                assert_eq!(descriptors.len(), 2);
                assert_eq!(descriptors[0].metadata.pts_90khz, Some(90_000));
                assert_eq!(descriptors[1].metadata.pts_90khz, Some(96_006));
                assert_eq!(descriptors[0].data_length, first.len());
                let mut observed = vec![0; descriptors[0].data_length];
                descriptors[0]
                    .event_local_file
                    .as_ref()
                    .unwrap()
                    .read_exact_at(&mut observed, descriptors[0].offset as u64)
                    .unwrap();
                assert_eq!(observed, first);
            }
        }
    }

    #[test]
    fn incompatible_rollback_rejects_assembly_changes_even_when_last_ts_matches() {
        let mut section = vec![0x80, 0x70, 0x60];
        section.resize(3 + 0x60, 0x55);
        let mut pes = vec![0, 0, 1, 0xe0, 0, 0x60, 0x80, 0, 0];
        pes.resize(6 + 0x60, 0x55);
        for (kind, pid, expected) in [
            (FilterOpenType::TsSection, 0x14, section.as_slice()),
            (FilterOpenType::TsPes, 0x100, pes.as_slice()),
        ] {
            for count in [0, 15, 16, 17, 31, 32, 33] {
                for discontinuity in [false, true] {
                    // 無入力の対照では不連続も発生させず、他条件では組立履歴を変化させる。
                    let mut demux = started_filter_pair_for_input_test(kind, pid);
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            75,
                            1,
                            FilterOpenType::TsVideo,
                            None,
                        ))
                        .unwrap();
                    let split = 10;
                    let start = if kind == FilterOpenType::TsSection {
                        [&[0], &expected[..split]].concat()
                    } else {
                        expected[..split].to_vec()
                    };
                    feed_test_input(
                        &mut demux,
                        None,
                        &exact_pes_ts(pid as u16, 0, true, false, &start),
                    );
                    let last =
                        exact_pes_ts(pid as u16, 1, false, false, &expected[split..split + 1]);
                    feed_test_input(&mut demux, None, &last);
                    let prior = demux.pipeline().clone();
                    let token = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    demux
                        .configure_filter_av_stream_type(
                            75,
                            AvStreamTypeConfig {
                                kind: AvStreamKind::Video,
                                stream_type: 5,
                            },
                        )
                        .unwrap();
                    for n in 1..=count {
                        feed_test_input(
                            &mut demux,
                            None,
                            &exact_pes_ts(pid as u16, ((1 + n) & 0xf) as u8, false, false, &[0x55]),
                        );
                    }
                    if discontinuity {
                        feed_test_input(
                            &mut demux,
                            None,
                            &discontinuity_packet_without_pcr(pid as u16, 1),
                        );
                        feed_test_input(&mut demux, None, &last);
                    }
                    if count % 16 == 0 || discontinuity {
                        assert_eq!(
                            demux.pipeline().continuity_trackers,
                            prior.continuity_trackers
                        );
                    }
                    let current = demux.pipeline().clone();
                    let changed = count != 0 || discontinuity;
                    let result = demux.restore_from_rollback_request(
                        DemuxRuntimeRollbackRestoreRequest::new(token),
                    );
                    if changed {
                        assert_eq!(
                            result.unwrap_err().error().kind,
                            DemuxRuntimeErrorKind::InvalidState,
                            "kind={kind:?} count={count} discontinuity={discontinuity}"
                        );
                    } else {
                        result.unwrap();
                    }
                    assert!(demux.pipeline().same_input_history_for_rollback(&current));
                    let (next_cc, rest) = if discontinuity {
                        (2, &expected[split + 1..])
                    } else {
                        (((2 + count) & 0xf) as u8, &expected[split + 1 + count..])
                    };
                    feed_test_input(
                        &mut demux,
                        None,
                        &exact_pes_ts(pid as u16, next_cc, false, false, rest),
                    );
                    for id in [73, 74] {
                        assert_eq!(
                            demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                            if discontinuity { &[][..] } else { expected },
                            "kind={kind:?} count={count} discontinuity={discontinuity}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn incompatible_rollback_does_not_revive_discontinuity_or_pcr_loss() {
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        for changed in [false, true] {
            for pcr in [false, true] {
                let pid = 0x14;
                let mut demux = started_filter_pair_for_input_test(
                    if pcr {
                        FilterOpenType::TsPcr
                    } else {
                        FilterOpenType::TsSection
                    },
                    pid,
                );
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        75,
                        1,
                        FilterOpenType::TsVideo,
                        None,
                    ))
                    .unwrap();
                if pcr {
                    feed_test_input(&mut demux, None, &pcr_packet(pid as u16, 0, 90_000));
                    assert!(demux.pcr_anchor_observation_for_test(74).is_some());
                } else {
                    feed_test_input(
                        &mut demux,
                        None,
                        &exact_pes_ts(pid as u16, 0, true, false, &[&[0], &tdt[..5]].concat()),
                    );
                }
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                demux
                    .configure_filter_av_stream_type(
                        75,
                        AvStreamTypeConfig {
                            kind: AvStreamKind::Video,
                            stream_type: 5,
                        },
                    )
                    .unwrap();
                if changed {
                    feed_test_input(
                        &mut demux,
                        None,
                        &discontinuity_packet_without_pcr(pid as u16, 1),
                    );
                }
                let result = demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token));
                if changed {
                    assert_eq!(
                        result.unwrap_err().error().kind,
                        DemuxRuntimeErrorKind::InvalidState
                    );
                } else {
                    result.unwrap();
                }
                if pcr {
                    assert_eq!(demux.pcr_anchor_observation_for_test(74).is_none(), changed);
                } else {
                    feed_test_input(
                        &mut demux,
                        None,
                        &exact_pes_ts(pid as u16, 1, false, false, &tdt[5..]),
                    );
                    assert_eq!(
                        demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                        if changed { &[][..] } else { tdt.as_slice() }
                    );
                }
            }
        }
    }

    #[test]
    fn rollback_retains_same_owner_pcr_observation_and_invalidation() {
        let id = 74;
        let pid = 0x100;
        for added in [
            None,
            Some(None),
            Some(Some(DvrKind::Record)),
            Some(Some(DvrKind::Playback)),
        ] {
            for discontinuity in [false, true] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        id,
                        1,
                        FilterOpenType::TsPcr,
                        None,
                    ))
                    .unwrap();
                demux
                    .configure_filter_runtime(
                        id,
                        FilterPipelineConfig {
                            tpid: Some(pid),
                            raw: false,
                            record_index: None,
                        },
                    )
                    .unwrap();
                demux.start_filter_runtime(id).unwrap();
                let _report = demux.push_ts_packet_from_origin(
                    &pcr_packet(pid as u16, 0, 90_000),
                    TsInputOrigin::frontend(1),
                );
                assert_eq!(demux.pcr_anchor_observation_for_test(id).unwrap().0, 90_000);
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                if let Some(added) = added {
                    add_empty_rollback_owner(&mut demux, added);
                }
                let packet = if discontinuity {
                    discontinuity_packet_without_pcr(pid as u16, 1)
                } else {
                    pcr_packet(pid as u16, 1, 180_000)
                };
                let _report = demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                let current = demux.pcr_anchor_observation_for_test(id);
                assert_eq!(
                    current.map(|anchor| anchor.0),
                    (!discontinuity).then_some(180_000)
                );
                demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
                    .unwrap();
                assert_eq!(demux.pcr_anchor_observation_for_test(id), current);
            }
        }
    }

    #[test]
    fn rollback_retains_raw_immediate_delivery_without_a_delayed_hint_conflict() {
        let id = 74;
        for old_hint in [0, 1000] {
            let mut demux = DemuxRuntime::new(1, 1);
            demux
                .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
                    id,
                    &OpenFilterRequest {
                        open_type: FilterOpenType::TsRaw,
                        buffer_size: 4096,
                        callback_present: true,
                    },
                    64,
                ))
                .unwrap();
            demux
                .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                    id,
                    FilterConfig {
                        open_type: FilterOpenType::TsRaw,
                        tpid: 0x100,
                        kind: FilterConfigKind::TsRaw,
                    },
                ))
                .1
                .unwrap();
            demux.start_filter_runtime(id).unwrap();
            demux
                .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(old_hint))
                .unwrap();
            let token = demux
                .rollback_token_from_typed_request(DemuxRuntimeRollbackTokenPrepareRequest::new(1))
                .unwrap();
            let packet = exact_pes_ts(0x100, 0, true, false, &[0x55; 5]);
            let orders = demux
                .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1))
                .take_callback_orders();
            assert!(!orders.is_empty());
            for order in &orders {
                let mut permit = demux
                    .filter_callback_admission(order)
                    .unwrap()
                    .unwrap()
                    .acquire()
                    .unwrap()
                    .unwrap();
                assert!(demux
                    .begin_callback_delivery_call(id, &mut permit, &[order])
                    .unwrap());
                demux.commit_callback_delivery(id, permit).unwrap();
            }
            assert_eq!(demux.filter_snapshot(id).unwrap().queued_bytes, 188);
            demux
                .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(2000))
                .unwrap();
            demux
                .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
                .unwrap();
            let snapshot = demux.filter_snapshot(id).unwrap();
            assert_eq!(
                snapshot.delay_hints.data_size_delay_bytes,
                (old_hint != 0).then_some(old_hint)
            );
            assert_eq!(snapshot.queued_bytes, 188);
            assert_eq!(demux.next_filter_delivery_deadline(), None);
            assert!(demux
                .take_ready_filter_callback_report()
                .unwrap()
                .take_callback_orders()
                .is_empty());
            assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), packet);
        }
    }

    #[test]
    fn foreign_rollback_token_cannot_consume_matching_recipient_token() {
        // 同じAV allocatorを共有しても、Demuxの復元票は各取得で異なる。
        for foreign_commit in [false, true] {
            for local_commit in [false, true] {
                let allocator = std::sync::Arc::new(AvDataIdAllocator::default());
                let mut issuer =
                    DemuxRuntime::new_with_av_data_id_allocator(1, 1, allocator.clone());
                let mut receiver = DemuxRuntime::new_with_av_data_id_allocator(1, 1, allocator);
                let prepare = |demux: &mut DemuxRuntime| {
                    demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap()
                };
                let foreign = prepare(&mut issuer);
                let local = prepare(&mut receiver);
                let rejection = if foreign_commit {
                    receiver
                        .commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(foreign))
                } else {
                    receiver.restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                        foreign,
                    ))
                };
                let rejection = rejection.unwrap_err();
                assert_eq!(rejection.error().kind, DemuxRuntimeErrorKind::InvalidState);
                let DemuxRuntimeRollbackFailure::Rejected {
                    error,
                    token: foreign,
                } = rejection
                else {
                    panic!("別発行元の票を返さず消費した");
                };
                assert_eq!(error.kind, DemuxRuntimeErrorKind::InvalidState);
                let foreign = *foreign;
                if foreign_commit {
                    issuer
                        .commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(foreign))
                        .unwrap();
                } else {
                    issuer
                        .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                            foreign,
                        ))
                        .unwrap();
                }
                if local_commit {
                    receiver
                        .commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(local))
                        .unwrap();
                } else {
                    receiver
                        .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                            local,
                        ))
                        .unwrap();
                }
            }
        }
    }

    #[test]
    fn rejected_rollback_preserves_newer_tokens_and_filter_owner() {
        let id = 74;
        for raw in [false, true] {
            for old_operation in 0..3 {
                for restore_new in [false, true] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    let open = OpenFilterRequest {
                        open_type: FilterOpenType::TsPes,
                        buffer_size: 4096,
                        callback_present: true,
                    };
                    let cfg = FilterConfig {
                        open_type: FilterOpenType::TsPes,
                        tpid: 0x100,
                        kind: FilterConfigKind::TsPes(PesSettings {
                            stream_id: PES_STREAM_ID_WILDCARD,
                            raw,
                        }),
                    };
                    demux
                        .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
                            id, &open, 64,
                        ))
                        .unwrap();
                    let reconfigure = |demux: &mut DemuxRuntime| {
                        demux
                            .configure_filter_runtime_with_typed_request(
                                FilterRuntimeConfigureRequest::new(id, cfg.clone()),
                            )
                            .1
                            .unwrap();
                        demux.start_filter_runtime(id).unwrap();
                    };
                    reconfigure(&mut demux);
                    demux.stop_filter_runtime(id).unwrap();
                    reconfigure(&mut demux);
                    let old = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    demux.stop_filter_runtime(id).unwrap();
                    reconfigure(&mut demux);
                    let new = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    let before = demux.filter_snapshot(id).unwrap();
                    let reg = demux.register_filter_from_typed_request(
                        FilterRuntimeRegistrationRequest::new(id, &open, 64),
                    );
                    assert_eq!(reg.unwrap_err().kind, DemuxRuntimeErrorKind::InvalidState);
                    assert_eq!(demux.filter_snapshot(id).unwrap(), before);
                    match old_operation {
                        0 => assert_eq!(
                            demux
                                .restore_from_rollback_request(
                                    DemuxRuntimeRollbackRestoreRequest::new(old)
                                )
                                .unwrap_err()
                                .error()
                                .kind,
                            DemuxRuntimeErrorKind::InvalidState
                        ),
                        1 => demux
                            .commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(old))
                            .unwrap(),
                        _ => {}
                    }
                    if restore_new {
                        demux
                            .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                                new,
                            ))
                            .unwrap();
                    } else {
                        demux
                            .commit_rollback_request(DemuxRuntimeRollbackCommitRequest::new(new))
                            .unwrap();
                    }
                    assert_eq!(demux.filter_snapshot(id).unwrap(), before);
                    let old_owner = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    let removed_owner = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    demux
                        .remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(id))
                        .unwrap();
                    assert_eq!(
                        demux
                            .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                                removed_owner
                            ))
                            .unwrap_err()
                            .error()
                            .kind,
                        DemuxRuntimeErrorKind::InvalidState
                    );
                    assert!(demux.filter_snapshot(id).is_err());
                    demux
                        .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
                            id, &open, 64,
                        ))
                        .unwrap();
                    let new_owner = demux.filter_snapshot(id).unwrap();
                    assert_eq!(
                        demux
                            .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                                old_owner
                            ))
                            .unwrap_err()
                            .error()
                            .kind,
                        DemuxRuntimeErrorKind::InvalidState
                    );
                    assert_eq!(demux.filter_snapshot(id).unwrap(), new_owner);
                }
            }
        }
    }

    #[test]
    fn exhausted_start_id_reconfigure_preserves_prior_filter_and_fmq() {
        for changed in [false, true] {
            for armed in [false, true] {
                for exhausted in [false, true] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    let config = FilterPipelineConfig {
                        tpid: Some(300),
                        raw: false,
                        record_index: None,
                    };
                    demux
                        .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                            72,
                            1,
                            &OpenFilterRequest {
                                open_type: FilterOpenType::TsRaw,
                                buffer_size: 4096,
                                callback_present: true,
                            },
                            Some(config.clone()),
                        ))
                        .unwrap();
                    demux.create_filter_queue(72).unwrap();
                    demux.start_filter_runtime(72).unwrap();
                    let packet = exact_pes_ts(300, 0, true, false, &[0xaa, 0xbb]);
                    let mut report =
                        demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                    let orders = report.take_callback_orders();
                    assert!(!orders.is_empty());
                    demux.stop_filter_runtime(72).unwrap();
                    // 実FMQを保持したまま最後の発行可能IDを予約する。試験でのみcounterを境界へ置く。
                    let mut fixture = demux.filter_snapshot(72).unwrap();
                    fixture.next_start_id = if exhausted {
                        i32::MAX - 1
                    } else {
                        i32::MAX - 2
                    };
                    demux.filter_mut(72).unwrap().restore(fixture);
                    FilterConfigureTxn::new(72)
                        .configure(&mut demux, PipelineOpenKind::Raw, config.clone())
                        .1
                        .unwrap();
                    if armed {
                        demux.start_filter_runtime(72).unwrap();
                        demux.stop_filter_runtime(72).unwrap();
                    }
                    let before = demux.filter_snapshot(72).unwrap();
                    let before_generation = demux.filter_delivery_generation(72).unwrap();
                    let before_pending_id = demux.pending_filter_start_id(72).unwrap();
                    let next = FilterConfig {
                        open_type: FilterOpenType::TsRaw,
                        tpid: if changed { 301 } else { 300 },
                        kind: FilterConfigKind::TsRaw,
                    };
                    let (report, result) = demux.configure_filter_runtime_with_typed_request(
                        FilterRuntimeConfigureRequest::new(72, next.clone()),
                    );
                    if exhausted {
                        assert_eq!(
                            result.unwrap_err().kind,
                            DemuxRuntimeErrorKind::GenerationExhausted
                        );
                        assert_eq!(
                            report.outcome(),
                            Some(FilterConfigureOutcome::Failed {
                                failed_step: FilterConfigureStep::ValidateSettings
                            })
                            .as_ref()
                        );
                        assert_eq!(
                            report.steps(),
                            &[
                                FilterConfigureStep::ValidateState,
                                FilterConfigureStep::ValidateSettings,
                            ]
                        );
                        assert_eq!(demux.filter_snapshot(72).unwrap(), before);
                        assert_eq!(
                            demux.filter_delivery_generation(72).unwrap(),
                            before_generation
                        );
                        assert_eq!(
                            demux.pending_filter_start_id(72).unwrap(),
                            before_pending_id
                        );
                        assert!(orders.iter().all(|order| demux
                            .is_filter_callback_order_current(72, order)
                            .unwrap()));
                        assert_eq!(demux.read_filter_fmq_bytes_for_test(72).unwrap(), packet);
                    } else {
                        let expected = if changed {
                            FilterConfigureOutcome::Committed
                        } else {
                            FilterConfigureOutcome::Noop
                        };
                        assert_eq!(result.unwrap(), expected);
                        assert_eq!(report.outcome(), Some(&expected));
                        assert_eq!(
                            report.steps(),
                            &[
                                FilterConfigureStep::ValidateState,
                                FilterConfigureStep::ValidateSettings,
                                if changed {
                                    FilterConfigureStep::ApplySoftDemuxConfig
                                } else {
                                    FilterConfigureStep::ValidateCallbackDelivery
                                },
                                FilterConfigureStep::Commit,
                            ]
                        );
                        assert_eq!(
                            demux.filter_snapshot(72).unwrap().pipeline_config,
                            Some(next.pipeline_config())
                        );
                        assert_eq!(
                            demux.pending_filter_start_id(72).unwrap(),
                            Some(i32::MAX - 1)
                        );
                        assert_eq!(
                            demux.read_filter_fmq_bytes_for_test(72).unwrap(),
                            if changed { Vec::new() } else { packet.to_vec() }
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn av_configure_uses_av_backing_marker_and_start_stop_preserve_axes() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                18,
                1,
                PipelineOpenKind::Av,
                None,
            ))
            .unwrap();

        demux
            .configure_filter_runtime(
                18,
                FilterPipelineConfig {
                    tpid: Some(400),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        assert!(demux.filter(18).unwrap().av_backing_present());
        assert!(!demux.filter(18).unwrap().snapshot().queue_present);
        demux
            .configure_filter_av_stream_type(
                18,
                AvStreamTypeConfig {
                    kind: AvStreamKind::Video,
                    stream_type: 15,
                },
            )
            .unwrap();

        demux.start_filter_runtime(18).unwrap();
        assert_eq!(
            demux.filter(18).unwrap().state(),
            FilterRuntimeState::Started
        );
        assert!(demux.filter(18).unwrap().av_backing_present());
        assert_eq!(
            demux.filter(18).unwrap().snapshot().av_stream_type_hint,
            Some(AvStreamTypeConfig {
                kind: AvStreamKind::Video,
                stream_type: 15
            })
        );
        demux.stop_filter_runtime(18).unwrap();
        assert_eq!(
            demux.filter(18).unwrap().state(),
            FilterRuntimeState::Stopped
        );
        assert!(demux.filter(18).unwrap().av_backing_present());
    }

    #[test]
    fn audio_media_event_associates_complete_adts_frames_from_exact_sample_count() {
        let filter_id = 38;
        let pid = 0x0101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let frame = adts_aac_lc_frame_48khz(4);

        let explicit = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 0, &bounded_audio_pes(&frame, Some(90_000))),
            TsInputOrigin::frontend(1),
        );
        assert_eq!(av_metadata(&explicit, filter_id), None);

        demux.stop_filter_runtime(filter_id).unwrap();
        demux.start_filter_runtime(filter_id).unwrap();

        let associated = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 1, &bounded_audio_pes(&frame, None)),
            TsInputOrigin::frontend(1),
        );
        let descriptors = av_descriptors(&associated, filter_id);
        assert_eq!(descriptors.len(), 2);
        assert_eq!(descriptors[0].data_length, frame.len());
        assert_eq!(descriptors[0].metadata.pts_90khz, Some(90_000));
        assert!(descriptors[0].metadata.is_pts_present);
        assert_eq!(descriptors[1].data_length, frame.len());
        assert_eq!(descriptors[1].metadata.pts_90khz, Some(91_920));
        assert!(!descriptors[1].metadata.is_pts_present);
    }

    #[test]
    fn audio_media_event_keeps_timeline_across_a_mid_frame_pes_boundary() {
        let filter_id = 40;
        let pid = 0x0101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let first_frame = adts_aac_lc_frame_48khz(8);
        let second_frame = adts_aac_lc_frame_48khz(4);
        let split_at = 12;

        let explicit = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                0,
                &bounded_audio_pes(&first_frame[..split_at], Some(90_000)),
            ),
            TsInputOrigin::frontend(1),
        );
        assert_eq!(av_metadata(&explicit, filter_id), None);

        let mut continuation = first_frame[split_at..].to_vec();
        continuation.extend_from_slice(&second_frame);
        let associated = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 1, &bounded_audio_pes(&continuation, None)),
            TsInputOrigin::frontend(1),
        );
        let descriptors = av_descriptors(&associated, filter_id);
        assert_eq!(descriptors.len(), 2);
        assert_eq!(descriptors[0].data_length, first_frame.len());
        assert_eq!(descriptors[0].metadata.pts_90khz, Some(90_000));
        assert!(descriptors[0].metadata.is_pts_present);
        assert_eq!(descriptors[1].data_length, second_frame.len());
        assert_eq!(descriptors[1].metadata.pts_90khz, Some(91_920));
        assert!(!descriptors[1].metadata.is_pts_present);
    }

    #[test]
    fn audio_media_event_cold_start_skips_a_continuation_prefix_before_the_first_au() {
        let filter_id = 41;
        let pid = 0x0101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let frame = adts_aac_lc_frame_48khz(4);
        let mut cold_start_payload = vec![0x11, 0x22, 0x33, 0x44];
        cold_start_payload.extend_from_slice(&frame);

        let explicit = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                0,
                &bounded_audio_pes(&cold_start_payload, Some(90_000)),
            ),
            TsInputOrigin::frontend(1),
        );
        assert_eq!(av_metadata(&explicit, filter_id), None);

        let associated = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 1, &bounded_audio_pes(&frame, None)),
            TsInputOrigin::frontend(1),
        );
        let descriptors = av_descriptors(&associated, filter_id);
        assert_eq!(descriptors.len(), 2);
        assert_eq!(descriptors[0].data_length, frame.len());
        assert_eq!(descriptors[0].metadata.pts_90khz, Some(90_000));
        assert!(descriptors[0].metadata.is_pts_present);
        assert_eq!(descriptors[1].data_length, frame.len());
        assert_eq!(descriptors[1].metadata.pts_90khz, Some(91_920));
        assert!(!descriptors[1].metadata.is_pts_present);
    }

    #[test]
    fn audio_media_event_accepts_three_confirmed_frames_from_one_cold_start_chain() {
        let filter_id = 45;
        let pid = 0x0101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let frame = adts_aac_lc_frame_48khz(4);
        let mut payload = frame.clone();
        payload.extend_from_slice(&frame);
        payload.extend_from_slice(&frame);

        let events = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 0, &bounded_audio_pes(&payload, Some(90_000))),
            TsInputOrigin::frontend(1),
        );
        let descriptors = av_descriptors(&events, filter_id);
        assert_eq!(descriptors.len(), 3);
        assert_eq!(descriptors[0].data_length, frame.len());
        assert_eq!(descriptors[1].data_length, frame.len());
        assert_eq!(descriptors[2].data_length, frame.len());
        assert_eq!(descriptors[0].metadata.pts_90khz, Some(90_000));
        assert_eq!(descriptors[1].metadata.pts_90khz, Some(91_920));
        assert_eq!(descriptors[2].metadata.pts_90khz, Some(93_840));
        assert!(descriptors[0].metadata.is_pts_present);
        assert!(descriptors[1].metadata.is_pts_present);
        assert!(descriptors[2].metadata.is_pts_present);
    }

    #[test]
    fn audio_media_event_defers_ambiguous_cold_start_and_emits_exact_au_ranges() {
        let filter_id = 42;
        let pid = 0x0101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let false_candidate = adts_aac_lc_frame_48khz(200);
        let first_frame = adts_aac_lc_frame_48khz(8);
        let second_frame = adts_aac_lc_frame_48khz(4);
        let disambiguating_frame = adts_aac_lc_frame_48khz(40);
        let split_at = 12;
        let mut first_payload = false_candidate[..7].to_vec();
        first_payload.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        first_payload.extend_from_slice(&first_frame[..split_at]);

        let deferred = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                0,
                &bounded_audio_pes(&first_payload, Some(90_000)),
            ),
            TsInputOrigin::frontend(1),
        );
        assert!(av_descriptors(&deferred, filter_id).is_empty());

        let mut continuation = first_frame[split_at..].to_vec();
        continuation.extend_from_slice(&second_frame);
        let still_deferred = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 1, &bounded_audio_pes(&continuation, None)),
            TsInputOrigin::frontend(1),
        );
        assert!(av_descriptors(&still_deferred, filter_id).is_empty());

        let mut disambiguating_frames = Vec::new();
        for _ in 0..2 {
            disambiguating_frames.extend_from_slice(&disambiguating_frame);
        }
        let still_ambiguous = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                2,
                &bounded_audio_pes(&disambiguating_frames, None),
            ),
            TsInputOrigin::frontend(1),
        );
        assert!(av_descriptors(&still_ambiguous, filter_id).is_empty());

        let confirmed = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                3,
                &bounded_audio_pes(&disambiguating_frames, None),
            ),
            TsInputOrigin::frontend(1),
        );
        let descriptors = av_descriptors(&confirmed, filter_id);
        assert_eq!(descriptors.len(), 6);
        assert_eq!(descriptors[0].data_length, first_frame.len());
        assert_eq!(descriptors[0].metadata.pts_90khz, Some(90_000));
        assert!(descriptors[0].metadata.is_pts_present);
        assert_eq!(descriptors[1].data_length, second_frame.len());
        assert_eq!(descriptors[1].metadata.pts_90khz, Some(91_920));
        assert!(!descriptors[1].metadata.is_pts_present);
    }

    #[test]
    fn audio_media_event_never_publishes_a_confirmed_false_cold_start_candidate() {
        let filter_id = 43;
        let pid = 0x0101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let false_first_frame = adts_aac_lc_frame_48khz(0);
        let false_continuation_frame = adts_aac_lc_frame_48khz(200);
        let real_first_frame = adts_aac_lc_frame_48khz(8);
        let real_second_frame = adts_aac_lc_frame_48khz(4);
        let split_at = 12;
        let mut first_payload = false_first_frame;
        first_payload.extend_from_slice(&false_continuation_frame[..7]);
        first_payload.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);
        first_payload.extend_from_slice(&real_first_frame[..split_at]);

        let deferred = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                0,
                &bounded_audio_pes(&first_payload, Some(90_000)),
            ),
            TsInputOrigin::frontend(1),
        );
        assert!(av_descriptors(&deferred, filter_id).is_empty());

        let mut continuation = real_first_frame[split_at..].to_vec();
        continuation.extend_from_slice(&real_second_frame);
        let rejected = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 1, &bounded_audio_pes(&continuation, None)),
            TsInputOrigin::frontend(1),
        );
        assert!(av_descriptors(&rejected, filter_id).is_empty());
    }

    #[test]
    fn audio_media_event_never_publishes_a_later_confirmed_false_cold_start_candidate() {
        let filter_id = 44;
        let pid = 0x0101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let mut real_first_frame = adts_aac_lc_frame_48khz(60);
        let false_first_frame = adts_aac_lc_frame_48khz(0);
        let false_continuation_frame = adts_aac_lc_frame_48khz(200);
        let real_second_frame = adts_aac_lc_frame_48khz(4);
        let false_offset = 11;
        let false_next_offset = false_offset + false_first_frame.len();
        real_first_frame[false_offset..false_next_offset].copy_from_slice(&false_first_frame);
        real_first_frame[false_next_offset..false_next_offset + 9]
            .copy_from_slice(&false_continuation_frame[..9]);
        let split_at = 40;

        let deferred = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                0,
                &bounded_audio_pes(&real_first_frame[..split_at], Some(90_000)),
            ),
            TsInputOrigin::frontend(1),
        );
        assert!(av_descriptors(&deferred, filter_id).is_empty());

        let mut continuation = real_first_frame[split_at..].to_vec();
        continuation.extend_from_slice(&real_second_frame);
        let rejected = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 1, &bounded_audio_pes(&continuation, None)),
            TsInputOrigin::frontend(1),
        );
        assert!(av_descriptors(&rejected, filter_id).is_empty());
    }

    #[test]
    fn av_allocation_failure_emits_overflow_and_retries_the_next_input() {
        let filter_id = 51;
        let pid = 0x101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let shared = demux.export_filter_av_shared_handle(filter_id).unwrap();
        assert!(shared.file.is_none());
        assert_eq!(shared.size_bytes, 0);
        let frame = adts_aac_lc_frame_48khz(4);
        let payload = [frame.as_slice(), frame.as_slice()].concat();
        let failed = crate::av::shared_backing::with_failed_dmabuf_allocations_for_test(|| {
            demux.push_ts_packet_from_origin(
                &pes_start_packet(pid as u16, 0, &bounded_audio_pes(&payload, Some(90_000))),
                TsInputOrigin::frontend(1),
            )
        });
        assert!(av_descriptors(&failed, filter_id).is_empty());
        assert!(failed.generated_events.iter().any(|event| matches!(event,
            PipelineGeneratedEvent::FilterStatus { filter_id: id, status: FilterStatusEvent::Overflow } if *id == filter_id)));
        assert!(failed.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            PipelineDiagnostic::AvSharedBackingFailure {
                error: AvSharedBackingError::AllocationFailed,
                ..
            }
        )));
        assert!(!demux
            .filter(filter_id)
            .unwrap()
            .state()
            .is_closed_or_failed());
        let retried = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 1, &bounded_audio_pes(&payload, Some(180_000))),
            TsInputOrigin::frontend(1),
        );
        let descriptors = av_descriptors(&retried, filter_id);
        assert_eq!(descriptors.len(), 2);
        assert!(descriptors.iter().all(|descriptor| descriptor.data_id.0 > 0
            && descriptor.data_length == frame.len()
            && descriptor.event_local_file.is_some()));
        assert_eq!(descriptors[0].data_id.0, 1);
        assert_eq!(descriptors[1].data_id.0, 2);
    }

    #[test]
    fn video_diagnostics_separate_invalid_pts_from_a_valid_pes_without_pts() {
        let filter_id = 39;
        let pid = 0x0140;
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsVideo,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(pid),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        let _handle = demux.export_filter_av_shared_handle(filter_id).unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        let origin = TsInputOrigin::frontend(1);

        let is_media_or_overflow = |event: &PipelineGeneratedEvent| {
            matches!(
                event,
                PipelineGeneratedEvent::AvMedia { .. }
                    | PipelineGeneratedEvent::FilterStatus {
                        status: FilterStatusEvent::Overflow,
                        ..
                    }
            )
        };

        let invalid = [0, 0, 1, 0xe0, 0, 9, 0x80, 0x80, 5, 0x20, 0, 1, 0, 1, 0xaa];
        let report =
            demux.push_ts_packet_from_origin(&pes_start_packet(pid as u16, 0, &invalid), origin);
        assert_eq!(
            report.drop_reasons,
            [crate::packet_pipeline::PipelineDropReason::AssemblyDrop]
        );
        assert!(report
            .diagnostics
            .contains(&PipelineDiagnostic::PesAssemblerDrop {
                pid: packet_pid(pid),
                filter_id,
                reason: crate::ts_core::PesDropReason::MalformedPes(
                    crate::ts_core::PesHeaderError::InvalidPts
                ),
                drop_generation: 1,
                boundary: None,
            }));
        assert!(!report.generated_events.iter().any(is_media_or_overflow));

        let no_pts = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xaa];
        let report =
            demux.push_ts_packet_from_origin(&pes_start_packet(pid as u16, 1, &no_pts), origin);
        assert!(report.diagnostics.contains(
            &PipelineDiagnostic::AvAuthoritativeTimestampUnavailable {
                pid: packet_pid(pid),
                filter_id,
                video_failure: Some(crate::VideoTimestampFailure::MissingAnchor.into()),
                pes_pts_90khz: None,
            }
        ));
        assert!(!report.generated_events.iter().any(is_media_or_overflow));

        demux
            .configure_filter_av_stream_type(
                filter_id,
                AvStreamTypeConfig {
                    kind: AvStreamKind::Video,
                    stream_type: 5,
                },
            )
            .unwrap();
        let au = [0, 0, 1, 0x09, 0x10, 0, 0, 1, 0x65, 0xe0];
        let with_pts = |pts| {
            let mut pes = bounded_audio_pes(&au, Some(pts));
            pes[3] = 0xe0;
            pes
        };
        let first_au = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 2, &with_pts(90_000)),
            origin,
        );
        assert!(!first_au.generated_events.iter().any(is_media_or_overflow));
        let report = demux
            .push_ts_packet_from_origin(&pes_start_packet(pid as u16, 3, &with_pts(1_234)), origin);
        assert!(report.diagnostics.contains(
            &PipelineDiagnostic::AvAuthoritativeTimestampUnavailable {
                pid: packet_pid(pid),
                filter_id,
                video_failure: Some(crate::VideoTimestampError {
                    reason: crate::VideoTimestampFailure::MissingParameterSet,
                    au_pts_90khz: Some(90_000),
                }),
                pes_pts_90khz: Some(1_234),
            }
        ));
    }

    #[test]
    fn video_pes_completion_precedes_following_interruption() {
        use crate::av::avc_timing::tests::au;

        let filter_id = 39;
        let pid = 0x140;
        let origin = TsInputOrigin::frontend(1);
        for unbounded in [false, true] {
            for last_private_byte in [0, 0x55] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        filter_id,
                        1,
                        FilterOpenType::TsVideo,
                        None,
                    ))
                    .unwrap();
                demux
                    .configure_filter_runtime(
                        filter_id,
                        FilterPipelineConfig {
                            tpid: Some(pid),
                            raw: false,
                            record_index: None,
                        },
                    )
                    .unwrap();
                demux
                    .configure_filter_av_stream_type(
                        filter_id,
                        AvStreamTypeConfig {
                            kind: AvStreamKind::Video,
                            stream_type: 5,
                        },
                    )
                    .unwrap();
                let _handle = demux.export_filter_av_shared_handle(filter_id).unwrap();
                demux.start_filter_runtime(filter_id).unwrap();

                let video = |pts, unbounded| {
                    let mut pes = bounded_audio_pes(&au(true, true, 2, 0, 1001, 30000), Some(pts));
                    pes[3] = 0xe0;
                    if unbounded {
                        pes[4..6].fill(0);
                    }
                    pes
                };
                let mut partial = vec![0, 0, 1, 0xe0, 0, 35, 0x80, 0x81, 22];
                partial.extend_from_slice(&pts_field(102_012));
                partial.push(0x8e);
                partial.extend_from_slice(&[0x55; 15]);
                partial.extend_from_slice(&[last_private_byte, 0]);
                let mut delivered = Vec::new();
                let mut interrupted = 0;
                for (cc, pes) in [
                    video(90_000, false),
                    video(96_006, unbounded),
                    partial,
                    video(108_018, false),
                    video(114_024, false),
                ]
                .iter()
                .enumerate()
                {
                    let report = demux.push_ts_packet_from_origin(
                        &exact_pes_ts(pid as u16, cc as u8, true, false, pes),
                        origin,
                    );
                    delivered.extend(
                        av_descriptors(&report, filter_id)
                            .into_iter()
                            .map(|d| d.metadata.pts_90khz),
                    );
                    interrupted += report
                        .diagnostics
                        .iter()
                        .filter(|diagnostic| {
                            matches!(
                                diagnostic,
                                PipelineDiagnostic::PesAssemblerDrop {
                                    filter_id: 39,
                                    reason: PesDropReason::InterruptedPes {
                                        discarded_pts_90khz: Some(102_012),
                                        discarded_payload: true
                                    },
                                    ..
                                }
                            )
                        })
                        .count();
                    assert!(!report.generated_events.iter().any(|event| matches!(
                        event,
                        PipelineGeneratedEvent::PesAssemblyGap { .. }
                    )));
                }
                assert_eq!(interrupted, 1);
                assert_eq!(
                    delivered,
                    [Some(90_000), Some(108_018)],
                    "unbounded={unbounded}, last_private_byte={last_private_byte}"
                );
            }
        }
    }

    #[test]
    fn avc_terminal_pes_rejection_fences_old_au_before_later_payload() {
        use crate::av::avc_timing::tests::au;
        use std::os::unix::fs::FileExt;
        let pid = 0x140;
        let filter_id = 39;
        let origin = TsInputOrigin::frontend(1);
        let video = |bytes: &[u8], pts, unbounded| {
            let mut pes = bounded_audio_pes(bytes, pts);
            pes[3] = 0xe0;
            if unbounded {
                pes[4..6].fill(0);
            }
            pes
        };
        let first = au(true, true, 2, 0, 1001, 30000);
        let target = au(true, true, 4, 0, 1001, 30000);
        let fresh = au(true, true, 6, 0, 1001, 30000);
        let last = au(true, true, 8, 0, 1001, 30000);
        for previous_unbounded in [false, true] {
            for malformed in [false, true] {
                for bounded in [false, true] {
                    // 無界の空本文は次PUSIを待つ。private_data内の開始符号は
                    // 終端検証で棄却される。宣言長を確定させた既存の対照も同じ理由となる。
                    let mut optional = pts_field(102_012).to_vec();
                    optional.push(0xbe);
                    let mut private = [0x55; 16];
                    if malformed {
                        private[..3].copy_from_slice(&[0, 0, 1]);
                    }
                    optional.extend_from_slice(&private);
                    optional.extend_from_slice(&[0x80, 0x80, 0x60, 0]);
                    let mut middle = vec![
                        0,
                        0,
                        1,
                        0xe0,
                        0,
                        if bounded {
                            (3 + optional.len()) as u8
                        } else {
                            0
                        },
                        0x80,
                        0x81,
                        optional.len() as u8,
                    ];
                    middle.extend_from_slice(&optional);
                    for split in std::iter::once(None).chain((1..middle.len()).map(Some)) {
                        let mut demux = DemuxRuntime::new(1, 1);
                        demux
                            .register_filter(open_filter_runtime_with_queue(
                                filter_id,
                                1,
                                FilterOpenType::TsVideo,
                                None,
                            ))
                            .unwrap();
                        demux
                            .configure_filter_runtime(
                                filter_id,
                                FilterPipelineConfig {
                                    tpid: Some(pid),
                                    raw: false,
                                    record_index: None,
                                },
                            )
                            .unwrap();
                        demux
                            .configure_filter_av_stream_type(
                                filter_id,
                                AvStreamTypeConfig {
                                    kind: AvStreamKind::Video,
                                    stream_type: 5,
                                },
                            )
                            .unwrap();
                        demux.start_filter_runtime(filter_id).unwrap();
                        let mut cc = 0u8;
                        let mut descriptors = Vec::new();
                        let mut failures = Vec::new();
                        let mut feed = |pes: &[u8], split_at: Option<usize>| {
                            let chunks = match split_at {
                                Some(at) => vec![&pes[..at], &pes[at..]],
                                None => vec![pes],
                            };
                            for (index, chunk) in chunks.into_iter().enumerate() {
                                let report = demux.push_ts_packet_from_origin(
                                    &exact_pes_ts(pid as u16, cc, index == 0, false, chunk),
                                    origin,
                                );
                                cc = (cc + 1) & 15;
                                descriptors.extend(av_descriptors(&report, filter_id));
                                failures.extend(report.diagnostics.into_iter().filter_map(
                                    |diagnostic| match diagnostic {
                                        PipelineDiagnostic::PesAssemblerDrop {
                                            filter_id: 39,
                                            reason,
                                            ..
                                        } => Some(reason),
                                        _ => None,
                                    },
                                ));
                            }
                        };
                        feed(&video(&first, Some(90_000), false), None);
                        feed(
                            &video(&target[..10], Some(96_006), previous_unbounded),
                            None,
                        );
                        feed(&middle, split);
                        feed(&video(&target[10..], None, false), None);
                        feed(&video(&fresh, Some(108_018), false), None);
                        feed(&video(&last, Some(114_024), false), None);
                        let expected_reason = if previous_unbounded {
                            PesDropReason::MalformedNextPes {
                                cause: PesHeaderError::OptionalFields,
                                discarded_pts_90khz: Some(96_006),
                            }
                        } else if bounded {
                            PesDropReason::MalformedPes(PesHeaderError::OptionalFields)
                        } else {
                            PesDropReason::MalformedBufferedPes(PesHeaderError::OptionalFields)
                        };
                        assert_eq!(failures, if malformed { vec![expected_reason] } else { vec![] }, "previous_unbounded={previous_unbounded} bounded={bounded} split={split:?}");
                        let mut observed = Vec::new();
                        for descriptor in descriptors {
                            let mut bytes = vec![0; descriptor.data_length];
                            descriptor
                                .event_local_file
                                .as_ref()
                                .unwrap()
                                .read_exact_at(&mut bytes, descriptor.offset as u64)
                                .unwrap();
                            observed.push((descriptor.metadata.pts_90khz, bytes));
                        }
                        assert_eq!(observed, if malformed && previous_unbounded {
                            // 直前の無界PESも棄却され、その中のAUDによる先行AUの終端確認も成立しない。
                            vec![(Some(108_018), fresh.clone())]
                        } else if malformed {
                            vec![(Some(90_000), first.clone()), (Some(108_018), fresh.clone())]
                        } else {
                            vec![(Some(90_000), first.clone()), (Some(96_006), target.clone()), (Some(108_018), fresh.clone())]
                        }, "previous_unbounded={previous_unbounded} bounded={bounded} split={split:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn audio_timestamp_association_is_fenced_by_flush_and_transport_discontinuity() {
        let filter_id = 39;
        let pid = 0x0101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let frame = adts_aac_lc_frame_48khz(4);
        let mut anchor_payload = frame.clone();
        anchor_payload.extend_from_slice(&frame);
        let origin = TsInputOrigin::frontend(1);

        let explicit = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                0,
                &bounded_audio_pes(&anchor_payload, Some(90_000)),
            ),
            origin,
        );
        assert!(av_metadata(&explicit, filter_id).is_some());
        demux.flush_filter_runtime(filter_id).unwrap();

        let after_flush = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 1, &bounded_audio_pes(&frame, None)),
            origin,
        );
        assert_eq!(av_metadata(&after_flush, filter_id), None);
        assert!(after_flush.diagnostics.contains(
            &PipelineDiagnostic::AvAuthoritativeTimestampUnavailable {
                pid: packet_pid(pid),
                filter_id,
                video_failure: None,
                pes_pts_90khz: None,
            }
        ));

        let reanchored = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                2,
                &bounded_audio_pes(&anchor_payload, Some(180_000)),
            ),
            origin,
        );
        assert!(av_metadata(&reanchored, filter_id).is_some());
        let _ = demux
            .push_ts_packet_from_origin(&discontinuity_packet_without_pcr(pid as u16, 3), origin);
        let after_discontinuity = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 3, &bounded_audio_pes(&frame, None)),
            origin,
        );
        assert_eq!(av_metadata(&after_discontinuity, filter_id), None);
        assert!(after_discontinuity.diagnostics.contains(
            &PipelineDiagnostic::AvAuthoritativeTimestampUnavailable {
                pid: packet_pid(pid),
                filter_id,
                video_failure: None,
                pes_pts_90khz: None,
            }
        ));
    }

    #[test]
    fn short_buffered_pes_keeps_the_next_delivery_and_timestamp_association() {
        let filter_id = 39;
        let pid = 0x0101;
        let mut demux = started_audio_filter_runtime(filter_id, pid);
        let frame = adts_aac_lc_frame_48khz(4);
        let anchor_payload = [frame.as_slice(), frame.as_slice()].concat();
        let origin = TsInputOrigin::frontend(1);
        let explicit = demux.push_ts_packet_from_origin(
            &pes_start_packet(
                pid as u16,
                0,
                &bounded_audio_pes(&anchor_payload, Some(90_000)),
            ),
            origin,
        );
        assert_eq!(av_descriptors(&explicit, filter_id).len(), 2);
        let short = [0, 0, 1, 0xc0, 0, 2, 0x80, 0];
        let mut short_packet = pes_start_packet(pid as u16, 1, &[]);
        let payload_start = short_packet.len() - short.len();
        short_packet[3] |= 0x20;
        short_packet[4] = (payload_start - 5) as u8;
        short_packet[5] = 0;
        short_packet[payload_start..].copy_from_slice(&short);
        let _ = demux.push_ts_packet_from_origin(&short_packet, origin);
        let report = demux.push_ts_packet_from_origin(
            &pes_start_packet(pid as u16, 2, &bounded_audio_pes(&frame, None)),
            origin,
        );
        assert_eq!(report.dropped_packets, 0);
        assert!(report.drop_reasons.is_empty());
        assert!(report
            .diagnostics
            .contains(&PipelineDiagnostic::PesAssemblerDrop {
                pid: packet_pid(pid),
                filter_id,
                reason: crate::PesDropReason::MalformedBufferedPes(
                    crate::ts_core::PesHeaderError::PacketLength
                ),
                drop_generation: 1,
                boundary: None,
            }));
        assert_eq!(
            av_metadata(&report, filter_id).and_then(|metadata| metadata.pts_90khz),
            Some(93_840)
        );
    }

    #[test]
    fn av_release_fails_when_marker_has_no_runtime_backing() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                19,
                1,
                PipelineOpenKind::Av,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                19,
                FilterPipelineConfig {
                    tpid: Some(400),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        assert!(demux.filter(19).unwrap().av_backing_present());
        assert!(demux.remove_filter_av_backing_for_test(19));

        let error = demux
            .release_filter_av_handle(19, AvHandleReleaseDescriptor::Empty, 0)
            .unwrap_err();

        assert_eq!(
            error.kind,
            crate::runtime::DemuxRuntimeErrorKind::AvBackingFailure
        );
    }

    #[test]
    fn av_configure_stream_type_keeps_delivered_slots_and_backing_exported() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                19,
                1,
                PipelineOpenKind::Av,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                19,
                FilterPipelineConfig {
                    tpid: Some(401),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.export_filter_av_shared_handle_for_test(19).unwrap();
        let data_id = match demux.allocate_filter_av_payload_for_test(19, 188).unwrap() {
            AvPayloadDeliveryOutcome::Delivered(event) => event.data_id,
            other => panic!("unexpected AV allocation outcome: {other:?}"),
        };
        assert_eq!(
            demux.filter_av_active_allocation_count_for_test(19),
            Some(1)
        );

        demux
            .configure_filter_av_stream_type(
                19,
                AvStreamTypeConfig {
                    kind: AvStreamKind::Video,
                    stream_type: 27,
                },
            )
            .unwrap();

        assert_eq!(
            demux.filter_av_active_allocation_count_for_test(19),
            Some(1)
        );
        assert_eq!(
            demux
                .release_filter_av_handle(19, AvHandleReleaseDescriptor::Empty, data_id.0)
                .unwrap(),
            AvHandleReleaseOutcome::AllocationReleased { data_id }
        );
        assert!(matches!(
            demux.allocate_filter_av_payload_for_test(19, 188).unwrap(),
            AvPayloadDeliveryOutcome::Delivered(_)
        ));
    }

    #[test]
    fn av_flush_keeps_delivered_slots_until_explicit_release() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                20,
                1,
                PipelineOpenKind::Av,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                20,
                FilterPipelineConfig {
                    tpid: Some(402),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.export_filter_av_shared_handle_for_test(20).unwrap();
        let data_id = match demux.allocate_filter_av_payload_for_test(20, 188).unwrap() {
            AvPayloadDeliveryOutcome::Delivered(event) => event.data_id,
            other => panic!("unexpected AV allocation outcome: {other:?}"),
        };

        demux.flush_filter_runtime(20).unwrap();

        assert_eq!(
            demux.filter_av_active_allocation_count_for_test(20),
            Some(1)
        );
        assert_eq!(
            demux
                .release_filter_av_handle(20, AvHandleReleaseDescriptor::Empty, data_id.0)
                .unwrap(),
            AvHandleReleaseOutcome::AllocationReleased { data_id }
        );
        assert!(matches!(
            demux.allocate_filter_av_payload_for_test(20, 188).unwrap(),
            AvPayloadDeliveryOutcome::Delivered(_)
        ));
    }

    #[test]
    fn closed_av_filter_release_accepts_active_token_once() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                21,
                1,
                PipelineOpenKind::Av,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                21,
                FilterPipelineConfig {
                    tpid: Some(403),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.export_filter_av_shared_handle_for_test(21).unwrap();
        let stale_data_id = match demux.allocate_filter_av_payload_for_test(21, 188).unwrap() {
            AvPayloadDeliveryOutcome::Delivered(event) => event.data_id,
            other => panic!("unexpected AV allocation outcome: {other:?}"),
        };
        demux.flush_filter_runtime(21).unwrap();
        let filter = demux.filter_mut(21).unwrap();
        let mut snapshot = filter.snapshot();
        snapshot.state = FilterRuntimeState::Closed;
        filter.restore(snapshot);

        assert_eq!(
            demux
                .release_filter_av_handle(21, AvHandleReleaseDescriptor::Empty, 999)
                .unwrap(),
            AvHandleReleaseOutcome::UnknownDataId
        );
        assert_eq!(
            demux
                .release_filter_av_handle(21, AvHandleReleaseDescriptor::Empty, stale_data_id.0,)
                .unwrap(),
            AvHandleReleaseOutcome::AllocationReleased {
                data_id: stale_data_id
            }
        );
        assert_eq!(
            demux
                .release_filter_av_handle(21, AvHandleReleaseDescriptor::Empty, stale_data_id.0,)
                .unwrap(),
            AvHandleReleaseOutcome::UnknownDataId
        );
    }

    #[test]
    fn filter_delay_hint_updates_independent_time_and_data_axes() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                17,
                1,
                PipelineOpenKind::Section,
                None,
            ))
            .unwrap();

        demux
            .set_filter_delay_hint(17, FilterDelayHint::TimeDelayMs(10))
            .unwrap();
        demux
            .set_filter_delay_hint(17, FilterDelayHint::DataSizeDelayBytes(188))
            .unwrap();
        let hints = demux.filter(17).unwrap().snapshot().delay_hints;
        assert_eq!(hints.time_delay_ms, Some(10));
        assert_eq!(hints.data_size_delay_bytes, Some(188));

        demux
            .set_filter_delay_hint(17, FilterDelayHint::TimeDelayMs(0))
            .unwrap();
        demux
            .set_filter_delay_hint(17, FilterDelayHint::DataSizeDelayBytes(0))
            .unwrap();
        let hints = demux.filter(17).unwrap().snapshot().delay_hints;
        assert_eq!(hints.time_delay_ms, None);
        assert_eq!(hints.data_size_delay_bytes, None);
    }

    #[test]
    fn filter_delay_readiness_uses_or_for_time_and_data_conditions() {
        let hints = FilterDelayHints {
            time_delay_ms: Some(1_000),
            data_size_delay_bytes: Some(188),
        };

        assert_eq!(
            hints.delivery_readiness(999, 187),
            FilterDelayReadiness::WaitingForTime
        );
        assert_eq!(
            hints.delivery_readiness(1_000, 0),
            FilterDelayReadiness::Ready
        );
        assert_eq!(
            hints.delivery_readiness(0, 188),
            FilterDelayReadiness::Ready
        );
    }

    #[test]
    fn filter_delay_hint_time_only_rearms_after_queue_drain() {
        let mut demux = started_section_filter_runtime(30);
        demux
            .set_filter_delay_hint(30, FilterDelayHint::TimeDelayMs(20))
            .unwrap();

        demux.enqueue_filter_queue_payload(30, &[1, 2, 3]).unwrap();
        assert_eq!(
            demux.filter_delivery_readiness_for_test(30).unwrap(),
            FilterDelayReadiness::WaitingForTime
        );
        thread::sleep(Duration::from_millis(25));
        assert_eq!(
            demux.filter_delivery_readiness_for_test(30).unwrap(),
            FilterDelayReadiness::Ready
        );
        assert_eq!(
            demux.drain_filter_queue_for_delivery_for_test(30).unwrap(),
            vec![vec![1, 2, 3]]
        );

        demux.enqueue_filter_queue_payload(30, &[4, 5, 6]).unwrap();
        assert_eq!(
            demux.filter_delivery_readiness_for_test(30).unwrap(),
            FilterDelayReadiness::WaitingForTime
        );
    }

    #[test]
    fn filter_delay_hint_data_size_waits_for_threshold() {
        let mut demux = started_section_filter_runtime(31);
        demux
            .set_filter_delay_hint(31, FilterDelayHint::DataSizeDelayBytes(5))
            .unwrap();

        demux.enqueue_filter_queue_payload(31, &[1, 2, 3]).unwrap();
        assert_eq!(
            demux.filter_delivery_readiness_for_test(31).unwrap(),
            FilterDelayReadiness::WaitingForDataSize
        );

        demux.enqueue_filter_queue_payload(31, &[4, 5]).unwrap();
        assert_eq!(
            demux.filter_delivery_readiness_for_test(31).unwrap(),
            FilterDelayReadiness::Ready
        );
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(31).unwrap(),
            vec![1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn filter_delay_hint_time_and_data_use_or_condition_for_delivery() {
        let mut demux = started_section_filter_runtime(32);
        demux
            .set_filter_delay_hint(32, FilterDelayHint::TimeDelayMs(10_000))
            .unwrap();
        demux
            .set_filter_delay_hint(32, FilterDelayHint::DataSizeDelayBytes(3))
            .unwrap();

        demux.enqueue_filter_queue_payload(32, &[1, 2, 3]).unwrap();
        assert_eq!(
            demux.filter_delivery_readiness_for_test(32).unwrap(),
            FilterDelayReadiness::Ready
        );

        let mut demux = started_section_filter_runtime(33);
        demux
            .set_filter_delay_hint(33, FilterDelayHint::TimeDelayMs(20))
            .unwrap();
        demux
            .set_filter_delay_hint(33, FilterDelayHint::DataSizeDelayBytes(64))
            .unwrap();

        demux.enqueue_filter_queue_payload(33, &[1, 2, 3]).unwrap();
        assert_eq!(
            demux.filter_delivery_readiness_for_test(33).unwrap(),
            FilterDelayReadiness::WaitingForTime
        );
        thread::sleep(Duration::from_millis(25));
        assert_eq!(
            demux.filter_delivery_readiness_for_test(33).unwrap(),
            FilterDelayReadiness::Ready
        );
    }

    fn start_repeated_length_filter(
        demux: &mut DemuxRuntime,
        id: i32,
        kind: FilterOpenType,
        pid: i32,
        raw: bool,
    ) -> FilterConfig {
        let config = FilterConfig {
            open_type: kind,
            tpid: pid,
            kind: if kind == FilterOpenType::TsSection {
                FilterConfigKind::TsSection {
                    check_crc: true,
                    repeat: true,
                    raw,
                    length_field_bits: 12,
                    condition: crate::config::SectionRuntimeConfig::match_all_repeat().condition,
                }
            } else {
                FilterConfigKind::TsPes(PesSettings {
                    stream_id: PES_STREAM_ID_WILDCARD,
                    raw,
                })
            },
        };
        demux
            .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
                id,
                &OpenFilterRequest {
                    open_type: kind,
                    buffer_size: 4096,
                    callback_present: true,
                },
                64,
            ))
            .unwrap();
        demux
            .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                id,
                config.clone(),
            ))
            .1
            .unwrap();
        demux.start_filter_runtime(id).unwrap();
        config
    }

    fn length_notifications(orders: &[FilterCallbackOrder], id: i32) -> Vec<usize> {
        orders
            .iter()
            .filter(|order| order.filter_id() == id)
            .filter_map(|order| match order.event() {
                FilterCallbackEvent::Section { data_length, .. }
                | FilterCallbackEvent::Pes { data_length, .. } => Some(*data_length),
                _ => None,
            })
            .collect()
    }

    fn commit_length_test_notifications(demux: &mut DemuxRuntime, orders: &[FilterCallbackOrder]) {
        for order in orders {
            let id = order.filter_id();
            if let FilterCallbackOrderPlan::StartId(start) =
                demux.plan_filter_callback_order(order).unwrap()
            {
                let mut permit = demux
                    .filter_start_callback_admission(&start)
                    .unwrap()
                    .unwrap()
                    .acquire()
                    .unwrap()
                    .unwrap();
                assert!(demux
                    .begin_callback_delivery_call(id, &mut permit, &[])
                    .unwrap());
                demux.commit_callback_delivery(id, permit).unwrap();
            }
            assert!(matches!(
                demux.plan_filter_callback_order(order).unwrap(),
                FilterCallbackOrderPlan::Ready
            ));
            let mut permit = demux
                .filter_callback_admission(order)
                .unwrap()
                .unwrap()
                .acquire()
                .unwrap()
                .unwrap();
            assert!(demux
                .begin_callback_delivery_call(id, &mut permit, &[order])
                .unwrap());
            demux.commit_callback_delivery(id, permit).unwrap();
        }
    }

    #[test]
    fn ready_length_batch_is_extracted_before_next_payload() {
        length_batch_before_next_payload(false);
    }

    #[test]
    fn raw_section_pes_have_no_typed_pending_limit() {
        length_batch_before_next_payload(true);
    }

    fn length_batch_before_next_payload(raw: bool) {
        let id = 74;
        let pat = section_table_test_pat(1, 0);
        let pes = vec![0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 1, 2, 3];
        for (kind, pid, data, payload) in [
            (
                FilterOpenType::TsSection,
                0,
                pat.clone(),
                [&[0][..], &pat].concat(),
            ),
            (FilterOpenType::TsPes, 0x100, pes.clone(), pes),
        ] {
            for depth in [0, 1, 3] {
                for time_hint in [false, true] {
                    for &poll_first in if raw {
                        &[false][..]
                    } else {
                        &[false, true][..]
                    } {
                        let mut demux = DemuxRuntime::new(1, 1);
                        start_repeated_length_filter(&mut demux, id, kind, pid, raw);
                        for layer in 0..depth {
                            connect_raw_source_for_stop_test(
                                &mut demux,
                                id - layer - 1,
                                id - layer,
                                pid,
                            );
                        }
                        demux
                            .set_filter_delay_hint(
                                id,
                                if time_hint {
                                    FilterDelayHint::TimeDelayMs(60_000)
                                } else {
                                    FilterDelayHint::DataSizeDelayBytes(65 * data.len())
                                },
                            )
                            .unwrap();
                        let mut delivered = 0;
                        for index in 0..66 {
                            let mut expected = Vec::new();
                            if index == 64 && !raw {
                                demux
                                    .set_filter_delay_hint(
                                        id,
                                        if time_hint {
                                            FilterDelayHint::TimeDelayMs(1)
                                        } else {
                                            FilterDelayHint::DataSizeDelayBytes(64 * data.len())
                                        },
                                    )
                                    .unwrap();
                                if time_hint {
                                    let deadline = demux.next_filter_delivery_deadline().unwrap();
                                    thread::sleep(
                                        deadline
                                            .saturating_duration_since(std::time::Instant::now())
                                            + Duration::from_millis(1),
                                    );
                                }
                                expected = vec![data.len(); 64];
                                if poll_first {
                                    let orders = demux
                                        .take_ready_filter_callback_report()
                                        .unwrap()
                                        .take_callback_orders();
                                    assert_eq!(length_notifications(&orders, id), expected);
                                    commit_length_test_notifications(&mut demux, &orders);
                                    delivered += expected.len();
                                    expected.clear();
                                }
                            }
                            let packet =
                                exact_pes_ts(pid as u16, (index & 15) as u8, true, false, &payload);
                            let mut report = demux
                                .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                            assert!(report.diagnostics.is_empty(), "kind={kind:?} raw={raw} depth={depth} time={time_hint} poll={poll_first} index={index}: {:?}", report.diagnostics);
                            let orders = report.take_callback_orders();
                            let lengths = length_notifications(&orders, id);
                            if time_hint && !raw && index >= 64 {
                                assert!(lengths.len() >= expected.len());
                                assert!(lengths.iter().all(|length| *length == data.len()));
                                assert!(delivered + lengths.len() <= index + 1);
                            } else {
                                assert_eq!(lengths, expected);
                            }
                            delivered += lengths.len();
                            assert!(orders.iter().any(|order| order.filter_id() == id
                                && matches!(
                                    order.event(),
                                    FilterCallbackEvent::Status(FilterStatusEvent::DataReady)
                                )));
                            commit_length_test_notifications(&mut demux, &orders);
                            assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), data);
                            for layer in 0..depth {
                                assert_eq!(
                                    demux
                                        .read_filter_fmq_bytes_for_test(id - layer - 1)
                                        .unwrap(),
                                    packet
                                );
                            }
                            assert_eq!(
                                demux.filter_snapshot(id).unwrap().state,
                                FilterRuntimeState::Started
                            );
                        }
                        if !raw {
                            demux
                                .set_filter_delay_hint(
                                    id,
                                    if time_hint {
                                        FilterDelayHint::TimeDelayMs(0)
                                    } else {
                                        FilterDelayHint::DataSizeDelayBytes(0)
                                    },
                                )
                                .unwrap();
                            let orders = demux
                                .take_ready_filter_callback_report()
                                .unwrap()
                                .take_callback_orders();
                            let lengths = length_notifications(&orders, id);
                            assert!(lengths.iter().all(|length| *length == data.len()));
                            delivered += lengths.len();
                            assert_eq!(delivered, 66);
                            commit_length_test_notifications(&mut demux, &orders);
                        } else {
                            assert_eq!(delivered, 0);
                            // 即時通知したFMQ確定履歴はrollback照合に必要だが、通知期限はない。
                            assert_eq!(
                                demux.filter_snapshot(id).unwrap().queued_bytes,
                                66 * data.len()
                            );
                            let before = demux.filter_snapshot(id).unwrap();
                            assert_eq!(demux.next_filter_delivery_deadline(), None);
                            assert!(length_notifications(
                                &demux
                                    .take_ready_filter_callback_report()
                                    .unwrap()
                                    .take_callback_orders(),
                                id
                            )
                            .is_empty());
                            assert_eq!(demux.filter_snapshot(id).unwrap(), before);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn multi_pes_fmq_failure_delivers_only_committed_prefix_and_preserves_other_filter() {
        let id = 74;
        let first = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0x55];
        let mut second = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x01, 17, 0x8e];
        second.extend_from_slice(&[0x55; 15]);
        second.push(0);
        let third = vec![0, 0, 1, 0xe0, 0, 8, 0x80, 0, 0, 1, 2, 3, 4, 5];
        let packets = [first, second, third];
        #[cfg(not(target_os = "android"))]
        let failure_positions = [None, Some(1), Some(2), Some(3)];
        #[cfg(target_os = "android")]
        let failure_positions: [Option<usize>; 1] = [None];
        for raw in [false, true] {
            for depth in [0, 1, 3] {
                for delay in [false, true] {
                    for fail_at in failure_positions {
                        let mut demux = DemuxRuntime::new(1, 1);
                        let config = start_repeated_length_filter(
                            &mut demux,
                            id,
                            FilterOpenType::TsPes,
                            0x100,
                            raw,
                        );
                        start_repeated_length_filter(
                            &mut demux,
                            id + 1,
                            FilterOpenType::TsPes,
                            0x100,
                            false,
                        );
                        for layer in 0..depth {
                            connect_raw_source_for_stop_test(
                                &mut demux,
                                id - layer - 1,
                                id - layer,
                                0x100,
                            );
                        }
                        demux.stop_filter_runtime(id).unwrap();
                        demux
                            .configure_filter_runtime_with_typed_request(
                                FilterRuntimeConfigureRequest::new(id, config),
                            )
                            .1
                            .unwrap();
                        demux.start_filter_runtime(id).unwrap();
                        if delay {
                            demux
                                .set_filter_delay_hint(
                                    id,
                                    FilterDelayHint::DataSizeDelayBytes(4096),
                                )
                                .unwrap();
                        }
                        #[cfg(not(target_os = "android"))]
                        if let Some(at) = fail_at {
                            demux
                                .fail_filter_fmq_write_on_attempt_for_test(id, at)
                                .unwrap();
                        }
                        let mut lengths = Vec::new();
                        let mut sibling = Vec::new();
                        let expected_delivered = fail_at.map_or(3, |at| at - 1);
                        for (cc, packet) in packets.iter().enumerate() {
                            let mut report = demux.push_ts_packet_from_origin(
                                &exact_pes_ts(0x100, cc as u8, true, false, packet),
                                TsInputOrigin::frontend(1),
                            );
                            let orders = report.take_callback_orders();
                            lengths.extend(length_notifications(&orders, id));
                            sibling.extend(length_notifications(&orders, id + 1));
                            commit_length_test_notifications(&mut demux, &orders);
                        }
                        assert_eq!(sibling, [10, 26, 14]);
                        assert_eq!(
                            demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                            packets[..expected_delivered].concat(),
                            "raw={raw} depth={depth} delay={delay} fail={fail_at:?}"
                        );
                        let expected_lengths = if raw || (delay && fail_at.is_none()) {
                            vec![]
                        } else {
                            packets[..expected_delivered].iter().map(Vec::len).collect()
                        };
                        assert_eq!(lengths, expected_lengths);
                        if fail_at.is_some() {
                            assert_eq!(
                                demux.filter_snapshot(id).unwrap().state,
                                FilterRuntimeState::Failed
                            );
                        } else {
                            assert_eq!(
                                demux.filter_snapshot(id).unwrap().state,
                                FilterRuntimeState::Started
                            );
                        }
                        let poll = demux
                            .take_ready_filter_callback_report()
                            .unwrap()
                            .take_callback_orders();
                        assert!(length_notifications(&poll, id).is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn multi_pes_prefix_receipts_are_invalidated_by_data_boundary_and_record_is_written_once() {
        let id = 73;
        let first = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0x55];
        let mut second = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x01, 17, 0x8e];
        second.extend_from_slice(&[0x55; 15]);
        second.push(0);
        let third = vec![0, 0, 1, 0xe0, 0, 8, 0x80, 0, 0, 1, 2, 3, 4, 5];
        let packets = [first, second, third];
        #[cfg(not(target_os = "android"))]
        let failure_positions = [None, Some(1), Some(2), Some(3)];
        #[cfg(target_os = "android")]
        let failure_positions: [Option<usize>; 1] = [None];
        for fail_at in failure_positions {
            let mut demux = record_index_demux(
                None,
                DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                RECORD_SC_TYPE_NONE,
                0,
            );
            let config =
                start_repeated_length_filter(&mut demux, id, FilterOpenType::TsPes, 0x100, false);
            connect_raw_source_for_stop_test(&mut demux, 72, id, 0x100);
            // Recordは直結とRaw下流の両方から同一DVRへ到達する。
            let record = 76;
            demux
                .register_filter(open_filter_runtime_with_queue(
                    record,
                    1,
                    FilterOpenType::TsRecord,
                    None,
                ))
                .unwrap();
            demux
                .configure_filter_runtime(
                    record,
                    FilterPipelineConfig {
                        tpid: Some(0x100),
                        raw: false,
                        record_index: Some(RecordIndexSettings {
                            ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                            sc_index_type: RECORD_SC_TYPE_NONE,
                            sc_index_mask: 0,
                        }),
                    },
                )
                .unwrap();
            demux.set_filter_source_non_null(record, 72).1.unwrap();
            demux.attach_dvr_filter(75, record).unwrap();
            demux.start_filter_runtime(record).unwrap();
            demux.stop_filter_runtime(id).unwrap();
            demux
                .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                    id, config,
                ))
                .1
                .unwrap();
            demux.start_filter_runtime(id).unwrap();
            #[cfg(not(target_os = "android"))]
            if let Some(at) = fail_at {
                demux
                    .fail_filter_fmq_write_on_attempt_for_test(id, at)
                    .unwrap();
            }
            let mut input = Vec::new();
            let mut orders = Vec::new();
            for (cc, packet) in packets.iter().enumerate() {
                let ts = exact_pes_ts(0x100, cc as u8, true, false, packet);
                input.extend_from_slice(&ts);
                orders.extend(
                    demux
                        .push_ts_packet_from_origin(&ts, TsInputOrigin::frontend(1))
                        .take_callback_orders()
                        .into_iter()
                        .filter(|order| order.filter_id() == id),
                );
            }
            let expected_count = fail_at.map_or(3, |at| at - 1);
            assert_eq!(
                length_notifications(&orders, id),
                packets[..expected_count]
                    .iter()
                    .map(Vec::len)
                    .collect::<Vec<_>>()
            );
            assert_eq!(orders.is_empty(), expected_count == 0);
            if let Some(order) = orders.first() {
                assert!(matches!(
                    demux.plan_filter_callback_order(order).unwrap(),
                    FilterCallbackOrderPlan::StartId(_)
                ));
            }
            assert_eq!(
                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                input
            );
            // Failedではflush不可という既存ライフサイクルを変更せずcloseを使う。
            if fail_at.is_none() {
                demux.flush_filter_runtime(id).unwrap();
                assert!(demux.read_filter_fmq_bytes_for_test(id).unwrap().is_empty());
            } else {
                demux.remove_filter(id).unwrap();
            }
            for order in &orders {
                assert!(matches!(
                    demux.plan_filter_callback_order(order).unwrap(),
                    FilterCallbackOrderPlan::Stale
                ));
            }
        }
    }

    #[test]
    fn push_ts_packet_enqueues_raw_filter_queue_payload_for_delay_gating() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                34,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                34,
                FilterPipelineConfig {
                    tpid: Some(0x0030),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(34).unwrap();
        demux
            .set_filter_delay_hint(34, FilterDelayHint::DataSizeDelayBytes(188))
            .unwrap();

        let packet = raw_ts_packet(0x0030, 0, &[1, 2, 3, 4]);
        let report = demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));

        assert_eq!(report.accepted_packets, 1);
        assert!(report
            .generated_events
            .contains(&packet_pipeline::PipelineGeneratedEvent::DataReady { filter_id: 34 }));
        assert_eq!(
            demux.filter_delivery_readiness_for_test(34).unwrap(),
            FilterDelayReadiness::Ready
        );
        assert_eq!(
            demux.snapshot_filter_queue_bytes_for_test(34).unwrap(),
            packet.to_vec()
        );
    }

    // host native FMQ shimのwake失敗を通し、payloadと再通知の実状態を検証する。
    fn started_raw_filter_with_fmq(filter_id: i32) -> DemuxRuntime {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(0x0030),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        demux
    }

    #[test]
    fn failed_event_flag_wake_commits_payload_then_retries_without_duplicate() {
        let filter_id = 45;
        let mut demux = started_raw_filter_with_fmq(filter_id);
        demux.fail_next_filter_wakes_for_test(filter_id, 1);
        let first = raw_ts_packet(0x0030, 0, &[1, 2, 3, 4]);
        let report = demux.push_ts_packet_from_origin(&first, TsInputOrigin::frontend(1));
        assert!(report.diagnostics.iter().any(|diagnostic| {
            matches!(
                diagnostic,
                PipelineDiagnostic::FilterQueueWakeDeferred {
                    filter_id: id,
                    ..
                } if *id == filter_id
            )
        }));
        let first_read = demux.read_filter_fmq_bytes_for_test(filter_id).unwrap();
        assert_eq!(first_read, first);
        assert!(demux
            .read_filter_fmq_bytes_for_test(filter_id)
            .unwrap()
            .is_empty());
        let second = raw_ts_packet(0x0030, 1, &[5, 6, 7, 8]);
        let retried = demux.push_ts_packet_from_origin(&second, TsInputOrigin::frontend(1));
        assert!(!retried.diagnostics.iter().any(|diagnostic| {
            matches!(
                diagnostic,
                PipelineDiagnostic::FilterQueueWakeDeferred { .. }
            )
        }));
        let mut expected = first.to_vec();
        expected.extend_from_slice(&second);
        let second_read = demux.read_filter_fmq_bytes_for_test(filter_id).unwrap();
        assert_eq!(second_read, second);
        assert!(demux
            .read_filter_fmq_bytes_for_test(filter_id)
            .unwrap()
            .is_empty());
        let mut readback = first_read;
        readback.extend_from_slice(&second_read);
        assert_eq!(readback, expected);
    }

    #[test]
    fn failed_event_flag_retry_keeps_committed_payload_and_records_failure() {
        let filter_id = 46;
        let mut demux = started_raw_filter_with_fmq(filter_id);
        demux.fail_next_filter_wakes_for_test(filter_id, 2);
        let first = raw_ts_packet(0x0030, 0, &[1, 2, 3, 4]);
        let deferred = demux.push_ts_packet_from_origin(&first, TsInputOrigin::frontend(1));
        assert!(deferred.diagnostics.iter().any(|diagnostic| {
            matches!(
                diagnostic,
                PipelineDiagnostic::FilterQueueWakeDeferred { .. }
            )
        }));
        let second = raw_ts_packet(0x0030, 1, &[5, 6, 7, 8]);
        let rejected = demux.push_ts_packet_from_origin(&second, TsInputOrigin::frontend(1));
        assert!(rejected.diagnostics.iter().any(|diagnostic| {
            matches!(
                diagnostic,
                PipelineDiagnostic::FilterQueuePayloadDeliveryFailure {
                    error: DemuxRuntimeError {
                        kind: DemuxRuntimeErrorKind::FmqDeliveryFailed(
                            maleicacid_tuner_hal2_common::FmqFailureKind::EventFlagWakeFailed
                        ),
                        ..
                    },
                    ..
                }
            )
        }));
        let first_read = demux.read_filter_fmq_bytes_for_test(filter_id).unwrap();
        assert_eq!(first_read, first);
        // 再試行失敗したpacketは書き込まず、read位置も進めない。
        assert!(demux
            .read_filter_fmq_bytes_for_test(filter_id)
            .unwrap()
            .is_empty());
        let third = raw_ts_packet(0x0030, 2, &[9, 10, 11, 12]);
        let after_recovery = demux.push_ts_packet_from_origin(&third, TsInputOrigin::frontend(1));
        assert!(!after_recovery.diagnostics.iter().any(|diagnostic| {
            matches!(
                diagnostic,
                PipelineDiagnostic::FilterQueuePayloadDeliveryFailure { .. }
            )
        }));
        let mut expected = first.to_vec();
        expected.extend_from_slice(&third);
        let third_read = demux.read_filter_fmq_bytes_for_test(filter_id).unwrap();
        assert_eq!(third_read, third);
        assert!(demux
            .read_filter_fmq_bytes_for_test(filter_id)
            .unwrap()
            .is_empty());
        let mut readback = first_read;
        readback.extend_from_slice(&third_read);
        assert_eq!(readback, expected);
    }

    #[test]
    fn filter_flush_clears_partial_pes_state_and_keeps_runtime_started() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                22,
                1,
                FilterOpenType::TsPes,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                22,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(22).unwrap();

        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        let origin = TsInputOrigin::frontend(1);
        let report = demux
            .push_ts_packet_from_origin(&exact_pes_ts(0x100, 0, true, false, &pes[..5]), origin);
        assert_eq!(report.accepted_packets, 1);
        assert!(demux.queue_exists(22));
        demux.flush_filter_runtime(22).unwrap();
        assert_eq!(
            demux.filter(22).unwrap().state(),
            FilterRuntimeState::Started
        );
        assert!(demux.queue_exists(22));
        let tail = demux
            .push_ts_packet_from_origin(&exact_pes_ts(0x100, 1, false, false, &pes[5..]), origin);
        assert!(!tail.generated_events.iter().any(|event| matches!(
            event,
            PipelineGeneratedEvent::PesPacketReady { filter_id: 22, .. }
        )));
        assert!(demux.read_filter_fmq_bytes_for_test(22).unwrap().is_empty());
        let _ =
            demux.push_ts_packet_from_origin(&exact_pes_ts(0x100, 2, true, false, &pes), origin);
        assert_eq!(demux.read_filter_fmq_bytes_for_test(22).unwrap(), pes);
    }

    fn exact_pes_ts(pid: u16, cc: u8, start: bool, discontinuity: bool, bytes: &[u8]) -> [u8; 188] {
        let mut packet = pes_start_packet(pid, cc, &[]);
        if !start {
            packet[1] &= !0x40;
        }
        packet[3] |= 0x20;
        let offset = packet.len() - bytes.len();
        packet[4] = (offset - 5) as u8;
        packet[5] = if discontinuity { 0x80 } else { 0 };
        packet[offset..].copy_from_slice(bytes);
        packet
    }

    fn retransmission_demux() -> DemuxRuntime {
        let mut demux = DemuxRuntime::new(1, 1);
        for (id, kind) in [
            (73, FilterOpenType::TsPes),
            (74, FilterOpenType::TsRaw),
            (75, FilterOpenType::TsRecord),
        ] {
            demux
                .register_filter(open_filter_runtime_with_queue(id, 1, kind, None))
                .unwrap();
            demux
                .configure_filter_runtime(
                    id,
                    FilterPipelineConfig {
                        tpid: Some(0x100),
                        raw: false,
                        record_index: None,
                    },
                )
                .unwrap();
            demux.start_filter_runtime(id).unwrap();
        }
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                76,
                1,
                DvrKind::Record,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(76).unwrap();
        demux.attach_dvr_filter(76, 75).unwrap();
        demux.start_dvr_runtime(76).unwrap();
        demux
    }

    #[test]
    fn pcr_update_only_retransmission_preserves_split_pes_and_record_bytes() {
        let origin = TsInputOrigin::frontend(1);
        let mut pes = vec![0x55; 360];
        pes[..9].copy_from_slice(&[0, 0, 1, 0xe0, 1, 0x62, 0x80, 0, 0]);
        // PCR基値・拡張値の正常な更新と、他の内容が変わる場合を区別する。
        for discontinuity in [false, true] {
            for variant in 0..8 {
                if discontinuity && variant >= 4 {
                    continue;
                }
                let mut demux = retransmission_demux();
                let mut first = pcr_payload_packet(0x100, 5, 90_000);
                first[1] |= 0x40;
                if discontinuity {
                    first[5] |= 0x80;
                }
                first[12..].copy_from_slice(&pes[..176]);
                let mut repeat = first;
                match variant {
                    0 | 1 => {} // 再送なし／完全一致
                    2 | 3 => {
                        let mut updated = pcr_payload_packet(
                            0x100,
                            5,
                            if variant == 2 { 90_009 } else { 90_004 },
                        );
                        if variant == 3 {
                            updated[11] = 150;
                        }
                        repeat[6..12].copy_from_slice(&updated[6..12]);
                    }
                    4 => repeat[100] ^= 1,
                    5 => repeat[5] ^= 0x40,
                    6 => repeat[10] &= !0x02,
                    7 => {
                        repeat[10] |= 1;
                        repeat[11] = 44;
                    } // 拡張値300は有効PCR値ではない。
                    // 外側のvariantは0..8に限定され、0～7を全て処理済み。
                    _ => unreachable!(),
                }
                let mut tail = raw_ts_packet(0x100, 6, &pes[176..]);
                tail[1] &= !0x40;
                let mut packets = vec![first];
                if variant != 0 {
                    packets.push(repeat);
                }
                packets.push(tail);
                let mut delivered = Vec::new();
                let mut duplicates = 0;
                let mut collisions = 0;
                for packet in &packets {
                    let report = demux.push_ts_packet_from_origin(packet, origin);
                    duplicates += report
                        .diagnostics
                        .iter()
                        .filter(|entry| {
                            matches!(
                                entry,
                                PipelineDiagnostic::DuplicatePacketAssemblySuppressed { .. }
                            )
                        })
                        .count();
                    collisions+=report.diagnostics.iter().filter(|entry|matches!(entry,PipelineDiagnostic::ContinuityCounterCollisionAssemblySuppressed{..})).count();
                    delivered.extend(report.generated_events.into_iter().filter_map(|event| {
                        match event {
                            PipelineGeneratedEvent::PesPacketReady {
                                filter_id: 73,
                                packet,
                                ..
                            } => Some(packet.raw_bytes),
                            _ => None,
                        }
                    }));
                }
                let accepted = variant < 4;
                assert_eq!(delivered, if accepted { vec![pes.clone()] } else { vec![] });
                assert_eq!(
                    demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                    if accepted { pes.clone() } else { vec![] }
                );
                assert_eq!(duplicates, usize::from(variant > 0 && accepted));
                assert_eq!(collisions, usize::from(!accepted));
                assert_eq!(
                    demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                    packets.concat()
                );
                assert_eq!(
                    demux.read_record_dvr_queue_bytes_for_test(76).unwrap(),
                    packets.concat()
                );
            }
        }
    }

    fn record_index_demux(
        companion: Option<FilterOpenType>,
        ts_index_mask: i32,
        sc_index_type: i32,
        sc_index_mask: i32,
    ) -> DemuxRuntime {
        record_index_demux_with_capacity(
            companion,
            ts_index_mask,
            sc_index_type,
            sc_index_mask,
            8192,
        )
    }

    fn record_index_demux_with_capacity(
        companion: Option<FilterOpenType>,
        ts_index_mask: i32,
        sc_index_type: i32,
        sc_index_mask: i32,
        capacity: i32,
    ) -> DemuxRuntime {
        let mut demux = DemuxRuntime::new(1, 1);
        for (id, kind) in companion
            .map(|kind| (73, kind))
            .into_iter()
            .chain([(74, FilterOpenType::TsRecord)])
        {
            demux
                .register_filter(open_filter_runtime_with_queue(id, 1, kind, None))
                .unwrap();
            demux
                .configure_filter_runtime(
                    id,
                    FilterPipelineConfig {
                        tpid: Some(0x100),
                        raw: false,
                        record_index: (id == 74).then_some(RecordIndexSettings {
                            ts_index_mask,
                            sc_index_type,
                            sc_index_mask,
                        }),
                    },
                )
                .unwrap();
            demux.start_filter_runtime(id).unwrap();
        }
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                75,
                1,
                DvrKind::Record,
                capacity,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(75).unwrap();
        demux.attach_dvr_filter(75, 74).unwrap();
        demux.start_dvr_runtime(75).unwrap();
        demux
    }

    fn start_record_test_playback(demux: &mut DemuxRuntime, dvr_id: i32) {
        demux
            .register_dvr(DemuxRuntime::open_dvr_runtime(
                dvr_id,
                1,
                DvrKind::Playback,
                8192,
                true,
            ))
            .unwrap();
        demux.configure_dvr_runtime(dvr_id).unwrap();
        demux.start_dvr_runtime(dvr_id).unwrap();
    }

    fn feed_test_input_report(
        demux: &mut DemuxRuntime,
        playback: Option<i32>,
        ts: &[u8; 188],
    ) -> PipelineReport {
        if let Some(id) = playback {
            assert_eq!(
                demux
                    .write_playback_dvr_queue_bytes_for_test(id, ts)
                    .unwrap(),
                ts.len()
            );
            let mut consumed = demux.consume_playback_dvr_queue_for_test(id).unwrap();
            assert_eq!(consumed.completed_packets, 1);
            assert_eq!(consumed.packet_reports.len(), 1);
            consumed.packet_reports.pop().unwrap()
        } else {
            demux.push_ts_packet_from_origin(ts, TsInputOrigin::frontend(1))
        }
    }

    fn feed_record_test_playback(
        demux: &mut DemuxRuntime,
        dvr_id: i32,
        packet: &[u8; 188],
    ) -> Vec<PipelineGeneratedEvent> {
        feed_test_input_report(demux, Some(dvr_id), packet).generated_events
    }

    fn feed_test_input(
        demux: &mut DemuxRuntime,
        playback_dvr_id: Option<i32>,
        packet: &[u8; 188],
    ) -> Vec<PipelineGeneratedEvent> {
        feed_test_input_report(demux, playback_dvr_id, packet).generated_events
    }

    #[test]
    fn playback_flush_and_input_switch_fence_record_partial_indices() {
        let dvr_id = 87;
        for raw in [false, true] {
            for split in [11, 16] {
                for boundary in [0, 1, 2, 3] {
                    let mut demux = record_index_demux(
                        None,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_SC,
                        1 << 3,
                    );
                    if raw {
                        connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                    }
                    start_record_test_playback(&mut demux, dvr_id);
                    let pes = video_sequence_pes(90_000);
                    let first = exact_pes_ts(0x100, 0, true, false, &pes[..split]);
                    let tail = exact_pes_ts(0x100, 1, false, false, &pes[split..]);
                    // Record側のflush後、初回commitで解析状態とoriginを再構成する。
                    demux.stop_dvr_runtime(75).unwrap();
                    demux.flush_dvr_runtime(75).unwrap();
                    demux.start_dvr_runtime(75).unwrap();
                    let mut events = feed_record_test_playback(&mut demux, dvr_id, &first);
                    match boundary {
                        1 => demux.flush_dvr_runtime(dvr_id).unwrap(),
                        2 => {
                            demux.stop_dvr_runtime(dvr_id).unwrap();
                            demux.flush_dvr_runtime(dvr_id).unwrap();
                            demux.start_dvr_runtime(dvr_id).unwrap();
                        }
                        3 => demux.stop_dvr_runtime(dvr_id).unwrap(),
                        _ => {}
                    }
                    events.extend(if boundary == 3 {
                        demux
                            .push_ts_packet_from_origin(&tail, TsInputOrigin::frontend(1))
                            .generated_events
                    } else {
                        feed_record_test_playback(&mut demux, dvr_id, &tail)
                    });
                    let starts: Vec<_> = events
                        .iter()
                        .filter_map(|event| match event {
                            PipelineGeneratedEvent::RecordIndex {
                                filter_id: 74,
                                data,
                            } if data.ts_index_mask == DEMUX_TS_INDEX_PAYLOAD_UNIT_START => {
                                Some((data.byte_number, data.pts))
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        starts,
                        [(
                            0,
                            if boundary != 0 && split == 11 {
                                -1
                            } else {
                                90_000
                            }
                        )]
                    );
                    let sequence = events.iter().find_map(|event| match event {
                        PipelineGeneratedEvent::RecordIndex {
                            filter_id: 74,
                            data,
                        } if data.sc_index_mask_bits == 1 << 3 => {
                            Some((data.byte_number, data.pts))
                        }
                        _ => None,
                    });
                    if boundary == 0 {
                        assert_eq!(
                            sequence,
                            Some((if split == 16 { 186 } else { 371 }, 90_000))
                        );
                    } else {
                        // 先頭符号が後続TS内に完結した場合にも旧PTSを継承しない。
                        assert_eq!(sequence, if split == 16 { None } else { Some((371, -1)) });
                    }
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        [first, tail].concat()
                    );
                }
            }
        }
    }

    #[test]
    fn playback_input_boundaries_preserve_committed_record_scrambling_index() {
        let dvr_id = 87;
        let mask = DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED
            | DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED
            | DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED;
        for raw in [false, true] {
            for boundary in [0, 1, 2, 3] {
                for (next_scrambling, next_index) in [
                    (0, DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED),
                    (2, 0),
                    (3, DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED),
                ] {
                    let mut demux = record_index_demux(None, mask, RECORD_SC_TYPE_NONE, 0);
                    if raw {
                        connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                    }
                    start_record_test_playback(&mut demux, dvr_id);
                    let mut first = raw_ts_packet(0x100, 4, &[1, 2, 3]);
                    first[3] |= 2 << 6;
                    let mut next = raw_ts_packet(0x100, 5, &[4, 5, 6]);
                    next[3] |= next_scrambling << 6;
                    let mut events = feed_record_test_playback(&mut demux, dvr_id, &first);
                    match boundary {
                        1 => demux.flush_dvr_runtime(dvr_id).unwrap(),
                        2 => {
                            demux.stop_dvr_runtime(dvr_id).unwrap();
                            demux.start_dvr_runtime(dvr_id).unwrap();
                        }
                        3 => demux.stop_dvr_runtime(dvr_id).unwrap(),
                        _ => {}
                    }
                    events.extend(if boundary == 3 {
                        demux
                            .push_ts_packet_from_origin(&next, TsInputOrigin::frontend(1))
                            .generated_events
                    } else {
                        feed_record_test_playback(&mut demux, dvr_id, &next)
                    });
                    let indices: Vec<_> = events
                        .into_iter()
                        .filter_map(|event| match event {
                            PipelineGeneratedEvent::RecordIndex {
                                filter_id: 74,
                                data,
                            } => Some((data.byte_number, data.ts_index_mask)),
                            _ => None,
                        })
                        .collect();
                    let mut expected = vec![(0, DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED)];
                    if next_index != 0 {
                        expected.push((188, next_index));
                    }
                    assert_eq!(indices, expected);
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        [first, next].concat()
                    );
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum RecordInputBoundary {
        None,
        FlushAncestor,
        RemoveAncestor,
        FlushImmediate,
        RemoveImmediate,
        StopStart,
        SameSettings,
        ChangeSource,
        DisconnectSource,
        StreamBoundary,
    }

    #[test]
    fn record_input_boundaries_preserve_scrambling_comparison_and_fence_retransmission() {
        let scrambling_mask = DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED
            | DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED
            | DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED;
        let mask = scrambling_mask | DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        let scrambling = [
            (0, DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED),
            (2, DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED),
            (3, DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED),
        ];
        let raw_config = FilterConfig {
            open_type: FilterOpenType::TsRaw,
            tpid: 0x100,
            kind: FilterConfigKind::TsRaw,
        };
        let packet = |cc, value: u8| {
            let mut ts = record_output_test_ts(cc, &[0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55], None);
            ts[3] |= value << 6;
            ts
        };
        for layers in 1..=3 {
            for playback in [None, Some(87)] {
                for boundary in [
                    RecordInputBoundary::None,
                    RecordInputBoundary::FlushAncestor,
                    RecordInputBoundary::RemoveAncestor,
                    RecordInputBoundary::FlushImmediate,
                    RecordInputBoundary::RemoveImmediate,
                    RecordInputBoundary::StopStart,
                    RecordInputBoundary::SameSettings,
                    RecordInputBoundary::ChangeSource,
                    RecordInputBoundary::DisconnectSource,
                    RecordInputBoundary::StreamBoundary,
                ] {
                    if layers == 1
                        && matches!(
                            boundary,
                            RecordInputBoundary::FlushImmediate
                                | RecordInputBoundary::RemoveImmediate
                        )
                    {
                        continue;
                    }
                    for replay in [false, true] {
                        for (prior, prior_mask) in scrambling {
                            for (next, next_mask) in scrambling {
                                let mut demux = record_output_test_demux(
                                    layers,
                                    playback,
                                    mask,
                                    RECORD_SC_TYPE_NONE,
                                    0,
                                );
                                let feed = |demux: &mut DemuxRuntime, ts: &[u8; 188]| -> Vec<_> {
                                    feed_test_input(demux, playback, ts)
                                        .into_iter()
                                        .filter_map(|event| match event {
                                            PipelineGeneratedEvent::RecordIndex {
                                                filter_id: 74,
                                                data,
                                            } => Some((data.byte_number, data.ts_index_mask)),
                                            _ => None,
                                        })
                                        .collect()
                                };
                                let top = 73 - layers;
                                let first = packet(4, prior);
                                assert_eq!(
                                    feed(&mut demux, &first),
                                    [(
                                        0,
                                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START
                                            | if prior == 0 { 0 } else { prior_mask }
                                    )]
                                );
                                match boundary {
                                    RecordInputBoundary::None => {}
                                    RecordInputBoundary::FlushAncestor => {
                                        demux.flush_filter_runtime(top).unwrap()
                                    }
                                    RecordInputBoundary::RemoveAncestor => {
                                        demux.remove_filter(top).unwrap();
                                    }
                                    RecordInputBoundary::FlushImmediate => {
                                        demux.flush_filter_runtime(72).unwrap()
                                    }
                                    RecordInputBoundary::RemoveImmediate => {
                                        demux.remove_filter(72).unwrap();
                                    }
                                    RecordInputBoundary::StopStart => {
                                        demux.stop_filter_runtime(top).unwrap();
                                        demux.start_filter_runtime(top).unwrap();
                                    }
                                    RecordInputBoundary::SameSettings => {
                                        let generation = demux.filter(top).unwrap().generation();
                                        demux.stop_filter_runtime(top).unwrap();
                                        assert_eq!(
                                            demux
                                                .configure_filter_runtime_with_typed_request(
                                                    FilterRuntimeConfigureRequest::new(
                                                        top,
                                                        raw_config.clone()
                                                    )
                                                )
                                                .1
                                                .unwrap(),
                                            FilterConfigureOutcome::Noop
                                        );
                                        assert_eq!(
                                            demux.filter(top).unwrap().generation(),
                                            generation
                                        );
                                        demux.start_filter_runtime(top).unwrap();
                                    }
                                    RecordInputBoundary::ChangeSource => {
                                        demux.stop_filter_runtime(74).unwrap();
                                        demux.set_filter_source_non_null(74, 73).1.unwrap();
                                        demux.start_filter_runtime(74).unwrap();
                                    }
                                    RecordInputBoundary::DisconnectSource => {
                                        demux.stop_filter_runtime(74).unwrap();
                                        demux.disconnect_filter_source(74).1.unwrap();
                                        demux.start_filter_runtime(74).unwrap();
                                    }
                                    RecordInputBoundary::StreamBoundary => {
                                        demux
                                            .apply_stream_boundary(
                                                PipelineBoundaryReason::TuneStart,
                                            )
                                            .unwrap();
                                    }
                                }
                                let fenced = !matches!(
                                    boundary,
                                    RecordInputBoundary::None
                                        | RecordInputBoundary::StopStart
                                        | RecordInputBoundary::SameSettings
                                );
                                let mut expected_recorded = first.to_vec();
                                if replay {
                                    assert_eq!(
                                        feed(&mut demux, &first),
                                        if fenced { vec![(188, DEMUX_TS_INDEX_PAYLOAD_UNIT_START)] } else { vec![] },
                                        "layers={layers} playback={playback:?} boundary={boundary:?} prior={prior} replay"
                                    );
                                    expected_recorded.extend(first);
                                }
                                let following = packet(5, next);
                                assert_eq!(
                                    feed(&mut demux, &following),
                                    [(expected_recorded.len() as i64, DEMUX_TS_INDEX_PAYLOAD_UNIT_START | if prior == next {0} else {next_mask})],
                                    "layers={layers} playback={playback:?} boundary={boundary:?} prior={prior} next={next} replay={replay}"
                                );
                                expected_recorded.extend(following);
                                assert_eq!(
                                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                    expected_recorded
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn uncommitted_record_input_preserves_committed_scrambling_comparison() {
        let playback_id = 87;
        let mask = DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED
            | DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED
            | DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED;
        for stop_target in [72, 74, 75] {
            for missed in [0u8, 1, 16, 17] {
                for boundary in [0, 1, 2] {
                    for (next_scrambling, next_index) in [
                        (0, DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED),
                        (2, 0),
                        (3, DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED),
                    ] {
                        let mut demux = record_index_demux(
                            Some(FilterOpenType::TsRaw),
                            mask,
                            RECORD_SC_TYPE_NONE,
                            0,
                        );
                        if stop_target == 72 {
                            connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                        }
                        start_record_test_playback(&mut demux, playback_id);
                        let mut first = raw_ts_packet(0x100, 4, &[1, 2, 3]);
                        first[3] |= 2 << 6;
                        let mut events = feed_record_test_playback(&mut demux, playback_id, &first);
                        if stop_target == 75 {
                            demux.stop_dvr_runtime(stop_target).unwrap();
                        } else {
                            demux.stop_filter_runtime(stop_target).unwrap();
                        }
                        for i in 1..=missed {
                            let packet = raw_ts_packet(0x100, (4 + i) & 0x0f, &[i]);
                            events.extend(feed_record_test_playback(
                                &mut demux,
                                playback_id,
                                &packet,
                            ));
                        }
                        if stop_target == 75 {
                            demux.start_dvr_runtime(stop_target).unwrap();
                        } else {
                            demux.start_filter_runtime(stop_target).unwrap();
                        }
                        match boundary {
                            1 => demux.flush_dvr_runtime(playback_id).unwrap(),
                            2 => demux.stop_dvr_runtime(playback_id).unwrap(),
                            _ => {}
                        }
                        let mut next = raw_ts_packet(0x100, (5 + missed) & 0x0f, &[4, 5, 6]);
                        next[3] |= next_scrambling << 6;
                        events.extend(if boundary == 2 {
                            demux
                                .push_ts_packet_from_origin(&next, TsInputOrigin::frontend(1))
                                .generated_events
                        } else {
                            feed_record_test_playback(&mut demux, playback_id, &next)
                        });
                        let indices: Vec<_> = events
                            .into_iter()
                            .filter_map(|event| match event {
                                PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } => Some((data.byte_number, data.ts_index_mask)),
                                _ => None,
                            })
                            .collect();
                        let mut expected = vec![(0, DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED)];
                        if next_index != 0 {
                            expected.push((188, next_index));
                        }
                        assert_eq!(indices, expected, "stop={stop_target} missed={missed} boundary={boundary} next={next_scrambling}");
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                            [first, next].concat()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn record_fmq_overflow_preserves_committed_scrambling_comparison() {
        let mask = DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED | DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED;
        for (next_scrambling, next_index) in [(0, DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED), (2, 0)] {
            let mut demux = record_index_demux(None, mask, RECORD_SC_TYPE_NONE, 0);
            let origin = TsInputOrigin::frontend(1);
            let mut written = Vec::new();
            let mut indices = Vec::new();
            let filter_indices = |report: PipelineReport| {
                report
                    .generated_events
                    .into_iter()
                    .filter_map(|event| match event {
                        PipelineGeneratedEvent::RecordIndex {
                            filter_id: 74,
                            data,
                        } => Some((data.byte_number, data.ts_index_mask)),
                        _ => None,
                    })
            };
            // 準備済み録画FMQを188バイトpacketで満たして1個の未commitを生じさせる。
            let capacity_packets = usize::try_from(demux.dvr(75).unwrap().buffer_size()).unwrap()
                / maleicacid_tuner_hal2_common::TS_PACKET_SIZE;
            for i in 0..capacity_packets {
                let mut packet = raw_ts_packet(0x100, (i & 0x0f) as u8, &[i as u8]);
                packet[3] |= 2 << 6;
                indices.extend(filter_indices(
                    demux.push_ts_packet_from_origin(&packet, origin),
                ));
                written.extend_from_slice(&packet);
            }
            let missed = raw_ts_packet(0x100, (capacity_packets & 0x0f) as u8, &[0x77]);
            let report = demux.push_ts_packet_from_origin(&missed, origin);
            assert!(report.diagnostics.iter().any(|diagnostic| matches!(
                diagnostic,
                PipelineDiagnostic::RecordDvrMirrorOverflow { .. }
            )));
            assert_eq!(filter_indices(report).count(), 0);
            assert_eq!(
                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                written
            );
            let mut next = raw_ts_packet(0x100, ((capacity_packets + 1) & 0x0f) as u8, &[0x88]);
            next[3] |= next_scrambling << 6;
            indices.extend(filter_indices(
                demux.push_ts_packet_from_origin(&next, origin),
            ));
            let mut expected = vec![(0, DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED)];
            if next_index != 0 {
                expected.push((written.len() as i64, next_index));
            }
            assert_eq!(indices, expected);
            assert_eq!(
                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                next
            );
        }
    }

    #[test]
    fn record_indexes_first_committed_copy_of_input_retransmission() {
        let playback_id = 87;
        for (raw, stop_target) in [
            (false, None),
            (true, None),
            (true, Some(72)),
            (false, Some(74)),
            (false, Some(75)),
            (true, Some(74)),
            (true, Some(75)),
        ] {
            for playback in [false, true] {
                for prelude in [false, true] {
                    for mask in [
                        DEMUX_TS_INDEX_FIRST_PACKET,
                        DEMUX_TS_INDEX_FIRST_PACKET | DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                    ] {
                        for updated_pcr in [false, true] {
                            let mut demux = record_index_demux(
                                Some(FilterOpenType::TsRaw),
                                mask,
                                RECORD_SC_TYPE_NONE,
                                0,
                            );
                            if raw {
                                connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                            }
                            if playback {
                                start_record_test_playback(&mut demux, playback_id);
                            }
                            let feed = |demux: &mut DemuxRuntime, packet: &[u8; 188]| {
                                feed_test_input(demux, playback.then_some(playback_id), packet)
                            };
                            let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
                            let packet = |cc, pcr| {
                                if updated_pcr {
                                    let mut ts = pcr_payload_packet(0x100, cc, pcr);
                                    ts[1] |= 0x40;
                                    ts[12..12 + pes.len()].copy_from_slice(&pes);
                                    ts
                                } else {
                                    exact_pes_ts(0x100, cc, true, false, &pes)
                                }
                            };
                            let mut written = Vec::new();
                            let mut events = Vec::new();
                            let mut expected = Vec::new();
                            let start_mask = mask & DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
                            let mut expect_index = |offset: usize| {
                                let index_mask = if offset == 0 { mask } else { start_mask };
                                if index_mask != 0 {
                                    expected.push((offset as i64, index_mask));
                                }
                            };
                            if prelude {
                                let first = packet(3, 80_000);
                                events.extend(feed(&mut demux, &first));
                                expect_index(written.len());
                                written.extend_from_slice(&first);
                            }
                            match stop_target {
                                Some(75) => demux.stop_dvr_runtime(75).unwrap(),
                                Some(id) => demux.stop_filter_runtime(id).unwrap(),
                                None => {}
                            }
                            let original = packet(4, 90_000);
                            events.extend(feed(&mut demux, &original));
                            if stop_target.is_none() {
                                expect_index(written.len());
                                written.extend_from_slice(&original);
                            }
                            match stop_target {
                                Some(75) => demux.start_dvr_runtime(75).unwrap(),
                                Some(id) => demux.start_filter_runtime(id).unwrap(),
                                None => {}
                            }
                            let retransmission = packet(4, 90_100);
                            events.extend(feed(&mut demux, &retransmission));
                            if stop_target.is_some() {
                                expect_index(written.len());
                            }
                            written.extend_from_slice(&retransmission);
                            let next = packet(5, 100_000);
                            events.extend(feed(&mut demux, &next));
                            expect_index(written.len());
                            written.extend_from_slice(&next);
                            let indices: Vec<_> = events
                                .into_iter()
                                .filter_map(|event| match event {
                                    PipelineGeneratedEvent::RecordIndex {
                                        filter_id: 74,
                                        data,
                                    } => Some((data.byte_number, data.ts_index_mask)),
                                    _ => None,
                                })
                                .collect();
                            assert_eq!(indices, expected, "raw={raw} stop={stop_target:?} playback={playback} prelude={prelude} mask={mask} updated_pcr={updated_pcr}");
                            assert_eq!(
                                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                written
                            );
                        }
                    }
                }
            }
        }
    }

    // 製品と同じ1つの録画DVRへ2本目のRecordを接続する。
    fn attach_second_record_test_filter(
        demux: &mut DemuxRuntime,
        filter_id: i32,
        ts_index_mask: i32,
    ) {
        demux
            .register_filter(open_filter_runtime_with_queue(
                filter_id,
                1,
                FilterOpenType::TsRecord,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                filter_id,
                FilterPipelineConfig {
                    tpid: Some(0x100),
                    raw: false,
                    record_index: Some(RecordIndexSettings {
                        ts_index_mask,
                        sc_index_type: RECORD_SC_TYPE_NONE,
                        sc_index_mask: 0,
                    }),
                },
            )
            .unwrap();
        demux.start_filter_runtime(filter_id).unwrap();
        demux.attach_dvr_filter(75, filter_id).unwrap();
    }

    #[test]
    fn nested_record_retransmission_distinguishes_each_record_commit() {
        let mask = DEMUX_TS_INDEX_FIRST_PACKET | DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        for stop_target in [71, 72, 74] {
            for playback in [false, true] {
                for discontinuity in [false, true] {
                    for prelude in [false, true] {
                        for updated_pcr in [false, true] {
                            for missed in [false, true] {
                                let mut demux =
                                    record_index_demux(None, mask, RECORD_SC_TYPE_NONE, 0);
                                connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                                connect_raw_source_for_stop_test(&mut demux, 71, 72, 0x100);
                                attach_second_record_test_filter(&mut demux, 76, mask);
                                if playback {
                                    start_record_test_playback(&mut demux, 87);
                                }
                                let feed = |demux: &mut DemuxRuntime, packet: &[u8; 188]| {
                                    feed_test_input(demux, playback.then_some(87), packet)
                                };
                                let packet = |cc, pcr, boundary| {
                                    let mut ts = exact_pes_ts(0x100, cc, true, boundary, &pes);
                                    if updated_pcr {
                                        ts[5] |= 0x10;
                                        ts[6..12]
                                            .copy_from_slice(&pcr_packet(0x100, cc, pcr)[6..12]);
                                    }
                                    ts
                                };
                                let mut events = Vec::new();
                                let mut recorded = Vec::new();
                                if prelude {
                                    let ts = packet(3, 80_000, false);
                                    events.extend(feed(&mut demux, &ts));
                                    recorded.extend_from_slice(&ts);
                                }
                                if missed {
                                    demux.stop_filter_runtime(stop_target).unwrap();
                                }
                                let first = packet(4, 90_000, discontinuity);
                                events.extend(feed(&mut demux, &first));
                                recorded.extend_from_slice(&first);
                                if !missed {
                                    demux.stop_filter_runtime(stop_target).unwrap();
                                }
                                demux.start_filter_runtime(stop_target).unwrap();
                                let repeated = packet(4, 90_100, discontinuity);
                                let next = packet(5, 100_000, false);
                                for ts in [repeated, next] {
                                    events.extend(feed(&mut demux, &ts));
                                    recorded.extend_from_slice(&ts);
                                }
                                for (id, missed_original) in [(74, missed), (76, false)] {
                                    let indices: Vec<_> = events
                                        .iter()
                                        .filter_map(|event| match event {
                                            PipelineGeneratedEvent::RecordIndex {
                                                filter_id,
                                                data,
                                            } if *filter_id == id => {
                                                Some((data.byte_number, data.ts_index_mask))
                                            }
                                            _ => None,
                                        })
                                        .collect();
                                    let mut expected = vec![(0, mask)];
                                    if prelude {
                                        expected.push((188, DEMUX_TS_INDEX_PAYLOAD_UNIT_START));
                                    }
                                    let next_offset = ((if prelude { 1 } else { 0 })
                                        + if missed_original { 1 } else { 2 })
                                        * 188;
                                    expected.push((next_offset, DEMUX_TS_INDEX_PAYLOAD_UNIT_START));
                                    assert_eq!(indices, expected, "id={id} stop={stop_target} playback={playback} boundary={discontinuity} prelude={prelude} pcr={updated_pcr} missed={missed}");
                                }
                                assert_eq!(
                                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                    recorded
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn record_pcr_only_indexes_first_recorded_retransmission() {
        for layers in 1..=3 {
            for stop_target in std::iter::once(74).chain((0..layers).map(|depth| 72 - depth)) {
                for playback in [false, true] {
                    for prelude in [false, true] {
                        let mut demux = record_output_test_demux(
                            layers,
                            playback.then_some(87),
                            DEMUX_TS_INDEX_PCR,
                            RECORD_SC_TYPE_NONE,
                            0,
                        );
                        let feed = |demux: &mut DemuxRuntime, packet: &[u8; 188]| {
                            feed_test_input(demux, playback.then_some(87), packet)
                        };
                        let mut written = Vec::new();
                        if prelude {
                            let ts = raw_ts_packet(0x100, 3, &[0x55]);
                            assert!(!feed(&mut demux, &ts).iter().any(|e| matches!(
                                e,
                                PipelineGeneratedEvent::RecordIndex { filter_id: 74, .. }
                            )));
                            written.extend_from_slice(&ts);
                        }
                        demux.stop_filter_runtime(stop_target).unwrap();
                        let original = pcr_payload_packet(0x100, 4, 90_000);
                        assert!(!feed(&mut demux, &original).iter().any(|e| matches!(
                            e,
                            PipelineGeneratedEvent::RecordIndex { filter_id: 74, .. }
                        )));
                        demux.start_filter_runtime(stop_target).unwrap();
                        let repeated = pcr_payload_packet(0x100, 4, 90_009);
                        let events = feed(&mut demux, &repeated);
                        let indices: Vec<_> = events
                            .into_iter()
                            .filter_map(|e| match e {
                                PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } => Some((data.byte_number, data.ts_index_mask)),
                                _ => None,
                            })
                            .collect();
                        assert_eq!(indices, [(written.len() as i64, DEMUX_TS_INDEX_PCR)]);
                        written.extend_from_slice(&repeated);
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                            written
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn missed_pusi_finalizes_only_proven_previous_recorded_header() {
        let mut optional = pts_field(45_000).to_vec();
        optional.push(0x8e);
        optional.extend_from_slice(&[0x55; 15]);
        optional.push(0);
        let mut first_pes = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x81, optional.len() as u8];
        first_pes.extend_from_slice(&optional);
        first_pes.push(0);
        let first = exact_pes_ts(0x100, 0, true, false, &first_pes);
        let normal_pes = |pts| {
            let mut pes = vec![0, 0, 1, 0xe0, 0, 9, 0x80, 0x80, 5];
            pes.extend_from_slice(&pts_field(pts));
            pes.push(0x55);
            pes
        };
        for stop_target in [None, Some(72), Some(74), Some(75)] {
            for playback in [false, true] {
                for condition in 0..6 {
                    let mut demux = record_index_demux_with_capacity(
                        Some(FilterOpenType::TsRaw),
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_NONE,
                        0,
                        188,
                    );
                    if stop_target == Some(72) {
                        connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                    }
                    if playback {
                        start_record_test_playback(&mut demux, 87);
                    }
                    let feed = |demux: &mut DemuxRuntime, packet: &[u8; 188]| {
                        feed_test_input(demux, playback.then_some(87), packet)
                    };
                    let first_events = feed(&mut demux, &first);
                    assert!(!first_events.iter().any(|e| matches!(
                        e,
                        PipelineGeneratedEvent::RecordIndex { filter_id: 74, .. }
                    )));
                    if let Some(id) = stop_target {
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                            first
                        );
                        if id == 75 {
                            demux.stop_dvr_runtime(id).unwrap();
                        } else {
                            demux.stop_filter_runtime(id).unwrap();
                        }
                    }
                    let cc = if condition == 4 { 2 } else { 1 };
                    let mut missed = if condition == 1 {
                        exact_pes_ts(0x100, cc, false, false, &[0x01])
                    } else {
                        exact_pes_ts(0x100, cc, true, condition == 2, &normal_pes(60_000))
                    };
                    if condition == 3 {
                        missed[1] |= 0x80;
                    }
                    if condition == 5 {
                        missed[3] |= 2 << 6;
                    }
                    let missed_events = feed(&mut demux, &missed);
                    assert!(!missed_events.iter().any(|e| matches!(
                        e,
                        PipelineGeneratedEvent::RecordIndex { filter_id: 74, .. }
                    )));
                    if let Some(id) = stop_target {
                        if id == 75 {
                            demux.start_dvr_runtime(id).unwrap();
                        } else {
                            demux.start_filter_runtime(id).unwrap();
                        }
                        assert!(demux
                            .read_record_dvr_queue_bytes_for_test(75)
                            .unwrap()
                            .is_empty());
                    } else {
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                            first
                        );
                    }
                    let next = exact_pes_ts(0x100, cc + 1, true, false, &normal_pes(90_000));
                    let events = feed(&mut demux, &next);
                    let indices: Vec<_> = events
                        .into_iter()
                        .filter_map(|e| match e {
                            PipelineGeneratedEvent::RecordIndex {
                                filter_id: 74,
                                data,
                            } => Some((data.byte_number, data.pts)),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        indices,
                        [
                            (
                                0,
                                if condition == 0 || condition == 5 {
                                    45_000
                                } else {
                                    -1
                                }
                            ),
                            (188, 90_000)
                        ],
                        "stop={stop_target:?} playback={playback} condition={condition}"
                    );
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        next
                    );
                }
            }
        }
    }

    fn record_output_test_demux(
        layers: i32,
        playback: Option<i32>,
        ts_mask: i32,
        sc_type: i32,
        sc_mask: i32,
    ) -> DemuxRuntime {
        let mut demux = record_index_demux(Some(FilterOpenType::TsRaw), ts_mask, sc_type, sc_mask);
        for depth in 0..layers {
            connect_raw_source_for_stop_test(
                &mut demux,
                72 - depth,
                if depth == 0 { 74 } else { 73 - depth },
                0x100,
            );
        }
        if let Some(id) = playback {
            start_record_test_playback(&mut demux, id);
        }
        demux
    }

    fn record_output_test_ts(cc: u8, pes: &[u8], pcr: Option<u64>) -> [u8; 188] {
        let mut ts = exact_pes_ts(0x100, cc, true, false, pes);
        if let Some(pcr) = pcr {
            ts[5] |= 0x10;
            ts[6..12].copy_from_slice(&pcr_packet(0x100, cc, pcr)[6..12]);
        }
        ts
    }

    fn shared_record_delay_test_demux(
        layers: i32,
        playback: Option<i32>,
        capacity: i32,
    ) -> DemuxRuntime {
        let ts_mask = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        let mut demux =
            record_index_demux_with_capacity(None, ts_mask, RECORD_SC_TYPE_NONE, 0, capacity);
        for depth in 0..layers {
            connect_raw_source_for_stop_test(
                &mut demux,
                72 - depth,
                if depth == 0 { 74 } else { 73 - depth },
                0x100,
            );
        }
        attach_second_record_test_filter(&mut demux, 73, ts_mask);
        if let Some(id) = playback {
            start_record_test_playback(&mut demux, id);
        }
        demux
    }

    #[test]
    fn ready_record_index_batch_is_extracted_before_next_dvr_write() {
        use crate::runtime::demux::TEST_PENDING_FILTER_EVENT_CAPACITY;
        let pending_limit = TEST_PENDING_FILTER_EVENT_CAPACITY;
        let ts_mask = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                for time_hint in [false, true] {
                    for poll_first in [false, true] {
                        for overflow in [false, true] {
                            let mut demux = shared_record_delay_test_demux(
                                layers,
                                playback,
                                ((pending_limit + if overflow { 0 } else { 2 })
                                    * maleicacid_tuner_hal2_common::TS_PACKET_SIZE)
                                    as i32,
                            );
                            let sibling = 73;
                            demux
                                .set_filter_delay_hint(
                                    74,
                                    if time_hint {
                                        FilterDelayHint::TimeDelayMs(60_000)
                                    } else {
                                        FilterDelayHint::DataSizeDelayBytes(
                                            (pending_limit + 2) * 188,
                                        )
                                    },
                                )
                                .unwrap();
                            let mut recorded = Vec::new();
                            let mut expected = Vec::new();
                            let mut delivered = Vec::new();
                            let mut sibling_delivered = Vec::new();
                            let positions = |orders: &[FilterCallbackOrder], id| {
                                orders
                                    .iter()
                                    .filter_map(|order| match order.event() {
                                        FilterCallbackEvent::RecordIndex(data)
                                            if order.filter_id() == id =>
                                        {
                                            Some((data.byte_number, data.pts, data.ts_index_mask))
                                        }
                                        _ => None,
                                    })
                                    .collect::<Vec<_>>()
                            };

                            for index in 0..pending_limit + 2 {
                                if index == pending_limit {
                                    demux
                                        .set_filter_delay_hint(
                                            74,
                                            if time_hint {
                                                FilterDelayHint::TimeDelayMs(1)
                                            } else {
                                                FilterDelayHint::DataSizeDelayBytes(
                                                    pending_limit * 188,
                                                )
                                            },
                                        )
                                        .unwrap();
                                    if time_hint {
                                        let deadline =
                                            demux.next_filter_delivery_deadline().unwrap();
                                        thread::sleep(
                                            deadline.saturating_duration_since(
                                                std::time::Instant::now(),
                                            ) + Duration::from_millis(1),
                                        );
                                    }
                                    if poll_first {
                                        let orders = demux
                                            .take_ready_filter_callback_report()
                                            .unwrap()
                                            .take_callback_orders();
                                        delivered.extend(positions(&orders, 74));
                                        assert_eq!(delivered, expected);
                                        commit_length_test_notifications(&mut demux, &orders);
                                    }
                                }
                                let pts = 90_000 + (index as u64) * 6006;
                                let ts = record_output_test_ts(
                                    (index & 15) as u8,
                                    &video_sequence_pes(pts),
                                    None,
                                );
                                let mut report = feed_test_input_report(&mut demux, playback, &ts);
                                if overflow && index == pending_limit {
                                    for id in [74, sibling] {
                                        assert!(report.diagnostics.contains(
                                            &PipelineDiagnostic::RecordDvrMirrorOverflow {
                                                pid: packet_pid(0x100),
                                                source_filter_id: id,
                                                dvr_id: 75,
                                            }
                                        ));
                                    }
                                } else {
                                    assert!(report.diagnostics.is_empty(),
                                        "layers={layers} playback={playback:?} time={time_hint} poll={poll_first} overflow={overflow} index={index}: {:?}", report.diagnostics);
                                    expected.push((
                                        expected.len() as i64 * 188,
                                        pts as i64,
                                        ts_mask,
                                    ));
                                    recorded.extend_from_slice(&ts);
                                }
                                let orders = report.take_callback_orders();
                                delivered.extend(positions(&orders, 74));
                                sibling_delivered.extend(positions(&orders, sibling));
                                if index < pending_limit {
                                    assert!(delivered.is_empty());
                                } else {
                                    assert_eq!(
                                        &delivered[..pending_limit],
                                        &expected[..pending_limit]
                                    );
                                }
                                if !time_hint {
                                    let expected_delivered = if index < pending_limit {
                                        0
                                    } else {
                                        pending_limit
                                    };
                                    assert_eq!(delivered.len(), expected_delivered);
                                    assert_eq!(
                                        demux.filter_snapshot(74).unwrap().queued_bytes,
                                        (expected.len() - expected_delivered) * 188,
                                    );
                                }
                                assert_eq!(sibling_delivered, expected);
                                commit_length_test_notifications(&mut demux, &orders);
                                for depth in 0..layers {
                                    assert_eq!(
                                        demux.read_filter_fmq_bytes_for_test(72 - depth).unwrap(),
                                        ts,
                                    );
                                }
                                for id in [74, sibling] {
                                    assert_eq!(
                                        demux.filter_snapshot(id).unwrap().state,
                                        FilterRuntimeState::Started
                                    );
                                }
                                if overflow && index == pending_limit {
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                        recorded
                                    );
                                    recorded.clear();
                                }
                            }
                            demux
                                .set_filter_delay_hint(74, FilterDelayHint::DataSizeDelayBytes(0))
                                .unwrap();
                            demux
                                .set_filter_delay_hint(74, FilterDelayHint::TimeDelayMs(0))
                                .unwrap();
                            let orders = demux
                                .take_ready_filter_callback_report()
                                .unwrap()
                                .take_callback_orders();
                            delivered.extend(positions(&orders, 74));
                            assert_eq!(delivered, expected);
                            assert_eq!(sibling_delivered, expected);
                            commit_length_test_notifications(&mut demux, &orders);
                            assert!(demux
                                .take_ready_filter_callback_report()
                                .unwrap()
                                .take_callback_orders()
                                .is_empty());
                            assert_eq!(
                                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                recorded
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ready_record_index_gate_failure_preserves_sibling_delivery() {
        for layers in [0, 2] {
            for playback in [None, Some(87)] {
                for (failed, healthy) in [(73, 74), (74, 73)] {
                    let mut demux = shared_record_delay_test_demux(layers, playback, 8192);
                    for id in [73, 74] {
                        demux
                            .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(2 * 188))
                            .unwrap();
                    }
                    let first = record_output_test_ts(0, &video_sequence_pes(90_000), None);
                    let next = record_output_test_ts(1, &video_sequence_pes(96_006), None);
                    let mut before = feed_test_input_report(&mut demux, playback, &first);
                    assert!(before.diagnostics.is_empty());
                    let orders = before.take_callback_orders();
                    assert!(!orders
                        .iter()
                        .any(|order| matches!(order.event(), FilterCallbackEvent::RecordIndex(_))));
                    commit_length_test_notifications(&mut demux, &orders);

                    for id in [73, 74] {
                        demux
                            .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(188))
                            .unwrap();
                    }
                    demux.poison_filter_producer_gate_for_test(failed);
                    let mut report = feed_test_input_report(&mut demux, playback, &next);
                    let errors: Vec<_> = report
                        .diagnostics
                        .iter()
                        .filter_map(|diagnostic| match diagnostic {
                            PipelineDiagnostic::FilterQueuePayloadDeliveryFailure {
                                filter_id,
                                error,
                                ..
                            } if *filter_id == failed => Some(error),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(errors.len(), 1, "{:?}", report.diagnostics);
                    assert_eq!(errors[0].id, Some(failed));
                    assert!(matches!(
                        errors[0].kind,
                        DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                    ));
                    let secondary = errors[0].isolation_error().unwrap();
                    assert_eq!(secondary.id, Some(failed));
                    assert!(matches!(
                        secondary.kind,
                        DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                    ));

                    let orders = report.take_callback_orders();
                    let positions: Vec<_> = orders
                        .iter()
                        .filter_map(|order| match order.event() {
                            FilterCallbackEvent::RecordIndex(data) => {
                                Some((order.filter_id(), data.byte_number, data.pts))
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(positions, [(healthy, 0, 90_000), (healthy, 188, 96_006)]);
                    commit_length_test_notifications(&mut demux, &orders);
                    assert_eq!(
                        demux.filter_snapshot(failed).unwrap().state,
                        FilterRuntimeState::Failed
                    );
                    assert_eq!(
                        demux.filter_snapshot(healthy).unwrap().state,
                        FilterRuntimeState::Started
                    );
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        [first, next].concat()
                    );
                }
            }
        }
    }

    #[test]
    fn raw_downstream_candidates_are_collected_once_per_input() {
        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                let mut demux = record_output_test_demux(
                    layers,
                    playback,
                    DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                    RECORD_SC_TYPE_NONE,
                    0,
                );
                let ts = record_output_test_ts(0, &pes, None);
                let _ = DemuxRuntime::take_raw_downstream_candidate_inserts_for_test();
                let _ = feed_test_input(&mut demux, playback, &ts);
                assert_eq!(
                    DemuxRuntime::take_raw_downstream_candidate_inserts_for_test(),
                    layers as usize
                );
                assert_eq!(demux.read_record_dvr_queue_bytes_for_test(75).unwrap(), ts);
            }
        }
    }

    #[test]
    fn raw_delivery_selection_preserves_each_connected_branch() {
        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        let pid = 0x100;
        for count in [1, 2, 4, 8, 16] {
            for layers in [1, 2] {
                for (source_started, sink_started) in [(true, true), (true, false), (false, true)] {
                    for playback in [None, Some(87)] {
                        let mut demux = DemuxRuntime::new(1, 1);
                        let direct_id = (layers + 1) * count + 1;
                        start_wildcard_pes_filter_for_test(&mut demux, direct_id, pid);
                        for index in 0..count {
                            let source = (layers + 1) * index + 1;
                            let sink = source + layers;
                            start_wildcard_pes_filter_for_test(&mut demux, sink, pid);
                            for id in (source..sink).rev() {
                                connect_raw_source_for_stop_test(&mut demux, id, id + 1, pid);
                            }
                            if !sink_started {
                                demux.stop_filter_runtime(sink).unwrap();
                            }
                            if !source_started {
                                demux.stop_filter_runtime(source).unwrap();
                            }
                        }
                        if let Some(id) = playback {
                            start_record_test_playback(&mut demux, id);
                        }
                        let ts = exact_pes_ts(pid as u16, 0, true, false, &pes);
                        let _ = DemuxRuntime::take_raw_downstream_candidate_inserts_for_test();
                        let events = feed_test_input(&mut demux, playback, &ts);
                        assert_eq!(
                            DemuxRuntime::take_raw_downstream_candidate_inserts_for_test(),
                            (count * layers) as usize,
                        );
                        assert_eq!(
                            events
                                .iter()
                                .filter(|event| matches!(
                                    event,
                                    PipelineGeneratedEvent::PesPacketReady { .. }
                                ))
                                .count(),
                            1 + if source_started && sink_started {
                                count as usize
                            } else {
                                0
                            },
                        );
                        for index in 0..count {
                            let source = (layers + 1) * index + 1;
                            let sink = source + layers;
                            for id in source..sink {
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                                    if source_started {
                                        ts.to_vec()
                                    } else {
                                        Vec::new()
                                    },
                                );
                            }
                            assert_eq!(
                                demux.read_filter_fmq_bytes_for_test(sink).unwrap(),
                                if source_started && sink_started {
                                    pes.to_vec()
                                } else {
                                    Vec::new()
                                },
                            );
                        }
                        assert_eq!(
                            demux.read_filter_fmq_bytes_for_test(direct_id).unwrap(),
                            pes
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn stopped_raw_downstreams_only_visit_connected_children() {
        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        let pid = 0x100;
        for count in [1, 4, 8, 16] {
            for direct in [false, true] {
                for playback in [None, Some(87)] {
                    // Playbackは開始済み出力のない間は入力を消費しない。
                    if playback.is_some() && !direct {
                        continue;
                    }
                    let mut demux = DemuxRuntime::new(1, 1);
                    for index in 0..count {
                        let source = 2 * index + 1;
                        let sink = source + 1;
                        start_wildcard_pes_filter_for_test(&mut demux, sink, pid);
                        connect_raw_source_for_stop_test(&mut demux, source, sink, pid);
                        demux.stop_filter_runtime(sink).unwrap();
                        demux.stop_filter_runtime(source).unwrap();
                    }
                    let direct_id = 2 * count + 1;
                    if direct {
                        start_wildcard_pes_filter_for_test(&mut demux, direct_id, pid);
                    }
                    if let Some(id) = playback {
                        start_record_test_playback(&mut demux, id);
                    }
                    let _ = FilterRuntime::take_pipeline_view_calls_for_test();
                    for cc in 0..16 {
                        let ts = exact_pes_ts(pid as u16, cc, true, false, &pes);
                        let events = feed_test_input(&mut demux, playback, &ts);
                        assert_eq!(
                            events
                                .iter()
                                .filter(|event| matches!(
                                    event,
                                    PipelineGeneratedEvent::PesPacketReady { filter_id, .. }
                                        if *filter_id == direct_id
                                ))
                                .count(),
                            usize::from(direct)
                        );
                        assert!(!events.iter().any(|event| matches!(
                            event,
                            PipelineGeneratedEvent::PesPacketReady { filter_id, .. }
                                if *filter_id != direct_id
                        )));
                    }
                    // 初回の全Filter走査、各Rawの再確認、子の状態確認と観測だけに限る。
                    assert_eq!(
                        FilterRuntime::take_pipeline_view_calls_for_test(),
                        (5 * count as usize
                            + usize::from(direct)
                            + if playback.is_some() {
                                2 * count as usize + 1
                            } else {
                                0
                            })
                            * 16,
                        "count={count} direct={direct} playback={playback:?}"
                    );
                    for index in 0..count {
                        let source = 2 * index + 1;
                        let sink = source + 1;
                        assert!(demux
                            .read_filter_fmq_bytes_for_test(source)
                            .unwrap()
                            .is_empty());
                        assert!(demux
                            .read_filter_fmq_bytes_for_test(sink)
                            .unwrap()
                            .is_empty());
                    }
                    if direct {
                        assert_eq!(
                            demux.read_filter_fmq_bytes_for_test(direct_id).unwrap(),
                            pes.repeat(16)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn record_filter_only_flush_preserves_retransmission_commit_receipt() {
        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        let mask = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                for updated_pcr in [false, true] {
                    for missed_by in [None, Some(74), Some(75)]
                        .into_iter()
                        .chain((0..layers).map(|depth| Some(72 - depth)))
                    {
                        for boundary in [0, 1, 2, 3] {
                            for replay in [false, true] {
                                let mut demux = record_output_test_demux(
                                    layers,
                                    playback,
                                    mask,
                                    RECORD_SC_TYPE_NONE,
                                    0,
                                );
                                let packet = |cc, pcr| {
                                    record_output_test_ts(cc, &pes, updated_pcr.then_some(pcr))
                                };
                                // 直前に既録画の候補がある場合でも、未録画の次候補と区別する。
                                let prelude = packet(3, 80_000);
                                let mut events = feed_test_input(&mut demux, playback, &prelude);
                                let mut recorded = prelude.to_vec();
                                match missed_by {
                                    Some(75) => demux.stop_dvr_runtime(75).unwrap(),
                                    Some(id) => demux.stop_filter_runtime(id).unwrap(),
                                    None => {}
                                }
                                let original = packet(4, 90_000);
                                events.extend(feed_test_input(&mut demux, playback, &original));
                                let mut expected = vec![0];
                                if missed_by.is_none() {
                                    expected.push(recorded.len() as i64);
                                    recorded.extend_from_slice(&original);
                                }
                                match missed_by {
                                    Some(75) => demux.start_dvr_runtime(75).unwrap(),
                                    Some(id) => demux.start_filter_runtime(id).unwrap(),
                                    None => {}
                                }
                                match boundary {
                                    1 => demux.flush_filter_runtime(74).unwrap(),
                                    2 | 3 => {
                                        demux.stop_filter_runtime(74).unwrap();
                                        if boundary == 2 {
                                            demux.flush_filter_runtime(74).unwrap();
                                        }
                                        demux.start_filter_runtime(74).unwrap();
                                    }
                                    _ => {}
                                }
                                if replay {
                                    let duplicate = packet(4, 90_100);
                                    events
                                        .extend(feed_test_input(&mut demux, playback, &duplicate));
                                    if missed_by.is_some() {
                                        expected.push(recorded.len() as i64);
                                    }
                                    recorded.extend_from_slice(&duplicate);
                                }
                                let next = packet(5, 100_000);
                                expected.push(recorded.len() as i64);
                                events.extend(feed_test_input(&mut demux, playback, &next));
                                recorded.extend_from_slice(&next);
                                let indices: Vec<_> = events
                                    .into_iter()
                                    .filter_map(|event| match event {
                                        PipelineGeneratedEvent::RecordIndex {
                                            filter_id: 74,
                                            data,
                                        } if data.ts_index_mask == mask => Some(data.byte_number),
                                        _ => None,
                                    })
                                    .collect();
                                assert_eq!(indices, expected, "layers={layers} playback={playback:?} PCR={updated_pcr} missed={missed_by:?} boundary={boundary} replay={replay}");
                                assert_eq!(
                                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                    recorded
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn apply_record_output_boundary_for_test(
        demux: &mut DemuxRuntime,
        boundary: i32,
        layers: i32,
    ) -> i32 {
        let mut dvr_id = 75;
        match boundary {
            1 | 4 => {
                demux.stop_dvr_runtime(75).unwrap();
                if boundary == 1 {
                    demux.flush_dvr_runtime(75).unwrap();
                }
                demux.start_dvr_runtime(75).unwrap();
            }
            2 => {
                demux.detach_dvr_filter(75, 74).unwrap();
                demux.attach_dvr_filter(75, 74).unwrap();
            }
            3 => {
                demux.detach_dvr_filter(75, 74).unwrap();
                demux.stop_dvr_runtime(75).unwrap();
                demux.remove_dvr(75).unwrap();
                dvr_id = 76;
                demux
                    .register_dvr(DemuxRuntime::open_dvr_runtime(
                        dvr_id,
                        1,
                        DvrKind::Record,
                        8192,
                        true,
                    ))
                    .unwrap();
                demux.configure_dvr_runtime(dvr_id).unwrap();
                demux.attach_dvr_filter(dvr_id, 74).unwrap();
                demux.start_dvr_runtime(dvr_id).unwrap();
            }
            5 => demux.attach_dvr_filter(75, 74).unwrap(),
            6 => demux.flush_filter_runtime(74).unwrap(),
            7 => demux.flush_filter_runtime(72).unwrap(),
            8 => demux.flush_filter_runtime(73 - layers).unwrap(),
            _ => {}
        }
        dvr_id
    }

    #[test]
    fn record_output_boundaries_preserve_index_receipt_and_cumulative_position() {
        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        for mask in [
            DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            DEMUX_TS_INDEX_FIRST_PACKET | DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
        ] {
            for layers in 0..=3 {
                for playback in [None, Some(87)] {
                    for updated_pcr in [false, true] {
                        for prelude in [false, true] {
                            for missed in [false, true] {
                                // DVR flush、同じ・別DVRへ接続、Record単独flushと無変更対照。
                                for boundary in 0..=8 {
                                    if (boundary >= 7 && layers == 0)
                                        || (boundary == 8 && layers == 1)
                                    {
                                        continue;
                                    }
                                    let mut demux = record_output_test_demux(
                                        layers,
                                        playback,
                                        mask,
                                        RECORD_SC_TYPE_NONE,
                                        0,
                                    );
                                    let packet = |cc, pcr| {
                                        record_output_test_ts(cc, &pes, updated_pcr.then_some(pcr))
                                    };
                                    let mut events = Vec::new();
                                    let mut recorded = Vec::new();
                                    let mut expected = Vec::new();
                                    let index = |offset: usize| {
                                        (
                                            offset as i64,
                                            if offset == 0 {
                                                mask
                                            } else {
                                                DEMUX_TS_INDEX_PAYLOAD_UNIT_START
                                            },
                                        )
                                    };
                                    if prelude {
                                        let ts = packet(3, 80_000);
                                        events.extend(feed_test_input(&mut demux, playback, &ts));
                                        expected.push(index(0));
                                        recorded.extend_from_slice(&ts);
                                    }
                                    if missed {
                                        demux.stop_dvr_runtime(75).unwrap();
                                    }
                                    let original = packet(4, 90_000);
                                    events.extend(feed_test_input(&mut demux, playback, &original));
                                    if !missed {
                                        expected.push(index(recorded.len()));
                                        recorded.extend_from_slice(&original);
                                    } else {
                                        demux.start_dvr_runtime(75).unwrap();
                                    }
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                        recorded
                                    );
                                    let dvr_id = apply_record_output_boundary_for_test(
                                        &mut demux, boundary, layers,
                                    );
                                    let duplicate = packet(4, 90_100);
                                    events
                                        .extend(feed_test_input(&mut demux, playback, &duplicate));
                                    if missed || boundary >= 7 {
                                        expected.push(index(recorded.len()));
                                    }
                                    let next = packet(5, 100_000);
                                    expected.push(index(recorded.len() + duplicate.len()));
                                    events.extend(feed_test_input(&mut demux, playback, &next));
                                    let indices: Vec<_> = events
                                        .into_iter()
                                        .filter_map(|event| match event {
                                            PipelineGeneratedEvent::RecordIndex {
                                                filter_id: 74,
                                                data,
                                            } => Some((data.byte_number, data.ts_index_mask)),
                                            _ => None,
                                        })
                                        .collect();
                                    assert_eq!(indices, expected, "mask={mask} layers={layers} playback={playback:?} PCR={updated_pcr} prelude={prelude} missed={missed} boundary={boundary}");
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(dvr_id).unwrap(),
                                        [duplicate, next].concat()
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn record_retransmission_preserves_original_continuity_boundary() {
        let pusi = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        let even = DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED;
        let odd = DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED;
        let clear = DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED;
        let discontinuity = DEMUX_TS_INDEX_DISCONTINUITY;
        let mask = pusi | even | odd | clear | discontinuity;
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                // 正常、CC gap、明示不連続、CC衝突、TEI。
                for (cc, explicit, tei) in [
                    (4, false, false),
                    (8, false, false),
                    (4, true, false),
                    (3, false, false),
                    (4, false, true),
                ] {
                    for scrambling in [0, 2, 3] {
                        // PCRなし・同一PCRの再送・PCRだけ更新。
                        for (pcr, updated) in [
                            (None, None),
                            (Some(90_000), Some(90_000)),
                            (Some(90_000), Some(90_100)),
                        ] {
                            let packet = |cc, pts, tsc: u8, pcr| {
                                let pes = video_sequence_pes(pts);
                                let mut ts = record_output_test_ts(cc, &pes, pcr);
                                ts[3] |= tsc << 6;
                                ts
                            };
                            let first = packet(3, 80_000, 2, pcr);
                            let mut original = packet(cc, 90_000, scrambling, pcr);
                            if explicit {
                                original[5] |= 0x80;
                            }
                            if tei {
                                original[1] |= 0x80;
                            }
                            let mut duplicate = original;
                            if let Some(updated) = updated {
                                duplicate[6..12]
                                    .copy_from_slice(&pcr_packet(0x100, cc, updated)[6..12]);
                            }
                            let next = packet((cc + 1) & 0x0f, 100_000, 0, pcr);
                            // Record/DVR/各Raw段停止で初回または再送だけを失う。
                            // 停止なしも、録画済みの再送で索引を再発行しない対照とする。
                            for missed_by in [74, 75]
                                .into_iter()
                                .chain((0..layers).map(|depth| 72 - depth))
                            {
                                for missed_first in [Some(false), Some(true), None] {
                                    if missed_first.is_none() && missed_by != 74 {
                                        continue;
                                    }
                                    let mut demux = record_output_test_demux(
                                        layers,
                                        playback,
                                        mask,
                                        RECORD_SC_TYPE_NONE,
                                        0,
                                    );
                                    let mut events = feed_test_input(&mut demux, playback, &first);
                                    let mut recorded = first.to_vec();
                                    for (is_original, ts) in [(true, original), (false, duplicate)]
                                    {
                                        let missed = missed_first == Some(is_original);
                                        if missed {
                                            if missed_by == 75 {
                                                demux.stop_dvr_runtime(75).unwrap();
                                            } else {
                                                demux.stop_filter_runtime(missed_by).unwrap();
                                            }
                                        }
                                        events.extend(feed_test_input(&mut demux, playback, &ts));
                                        if missed {
                                            if missed_by == 75 {
                                                demux.start_dvr_runtime(75).unwrap();
                                            } else {
                                                demux.start_filter_runtime(missed_by).unwrap();
                                            }
                                        } else {
                                            recorded.extend_from_slice(&ts);
                                        }
                                    }
                                    let next_offset = recorded.len() as i64;
                                    events.extend(feed_test_input(&mut demux, playback, &next));
                                    recorded.extend_from_slice(&next);
                                    let indexes: Vec<_> = events
                                        .into_iter()
                                        .filter_map(|event| match event {
                                            PipelineGeneratedEvent::RecordIndex {
                                                filter_id: 74,
                                                data,
                                            } => Some((
                                                data.byte_number,
                                                data.ts_index_mask,
                                                data.pts,
                                            )),
                                            _ => None,
                                        })
                                        .collect();
                                    let suppressed = cc == 3 || tei;
                                    let reset = cc == 8 || explicit;
                                    let mut expected = vec![(0, pusi | even, -1)];
                                    if !suppressed {
                                        let change = match scrambling {
                                            0 if !reset => clear,
                                            2 if reset => even,
                                            3 => odd,
                                            _ => 0,
                                        };
                                        expected.push((
                                            188,
                                            pusi | change
                                                | if explicit { discontinuity } else { 0 },
                                            if scrambling == 0 { 90_000 } else { -1 },
                                        ));
                                    }
                                    expected.push((
                                        next_offset,
                                        pusi | if !suppressed && scrambling != 0 {
                                            clear
                                        } else {
                                            0
                                        },
                                        100_000,
                                    ));
                                    assert_eq!(indexes, expected,
                                        "layers={layers} playback={playback:?} cc={cc} explicit={explicit} tei={tei} tsc={scrambling} pcr={pcr:?}/{updated:?} missed={missed_by}/{missed_first:?}");
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                        recorded,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn record_gap_replay_candidate_expires_on_same_pid_not_other_pid() {
        let pusi = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        let even = DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED;
        let clear = DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED;
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                // 別PIDでは候補を維持し、同PIDのadaptation-onlyまたはTEIで失効する。
                for interrupted in [false, true] {
                    for tei in [false, true] {
                        if tei && !interrupted {
                            continue;
                        }
                        let mut demux = record_output_test_demux(
                            layers,
                            playback,
                            pusi | even | clear,
                            RECORD_SC_TYPE_NONE,
                            0,
                        );
                        let packet = |cc, payload| {
                            let mut ts = exact_pes_ts(0x100, cc, true, false, &[payload]);
                            ts[3] |= 2 << 6;
                            ts
                        };
                        let first = packet(3, 0x55);
                        let gap = packet(8, 0x66);
                        let next = packet(9, 0x77);
                        let mut events = feed_test_input(&mut demux, playback, &first);
                        demux.stop_dvr_runtime(75).unwrap();
                        assert!(feed_test_input(&mut demux, playback, &gap).into_iter().all(
                            |event| !matches!(event, PipelineGeneratedEvent::RecordIndex { .. })
                        ));
                        demux.start_dvr_runtime(75).unwrap();
                        let mut middle =
                            pcr_packet(if interrupted { 0x100 } else { 0x101 }, 8, 90_000);
                        if tei {
                            middle[1] |= 0x80;
                        }
                        events.extend(feed_test_input(&mut demux, playback, &middle));
                        events.extend(feed_test_input(&mut demux, playback, &gap));
                        events.extend(feed_test_input(&mut demux, playback, &next));
                        let indexes: Vec<_> = events
                            .into_iter()
                            .filter_map(|event| match event {
                                PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } => Some((data.byte_number, data.ts_index_mask, data.pts)),
                                _ => None,
                            })
                            .collect();
                        // 非TEI adaptation-onlyは録画上の平文観測値を通知する。
                        // 再送候補失効後の同CCは衝突として抑止し、次の正常TSだけを索引化する。
                        let expected = if !interrupted {
                            vec![
                                (0, pusi | even, -1),
                                (188, pusi | even, -1),
                                (376, pusi, -1),
                            ]
                        } else if tei {
                            vec![(0, pusi | even, -1), (564, pusi | even, -1)]
                        } else {
                            vec![
                                (0, pusi | even, -1),
                                (188, clear, -1),
                                (564, pusi | even, -1),
                            ]
                        };
                        assert_eq!(indexes, expected, "layers={layers} playback={playback:?} interrupted={interrupted} tei={tei}");
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                            if interrupted {
                                [first, middle, gap, next].concat()
                            } else {
                                [first, gap, next].concat()
                            }
                        );
                    }
                }
            }
        }
    }

    fn take_record_index_callback_positions_for_test(
        report: &mut FilterDelayReport,
    ) -> Vec<(i32, i64, i64)> {
        report
            .take_callback_orders()
            .into_iter()
            .filter_map(|order| match order.event() {
                FilterCallbackEvent::RecordIndex(data) => {
                    Some((order.filter_id(), data.byte_number, data.pts))
                }
                _ => None,
            })
            .collect()
    }

    fn delayed_record_index_packets() -> [[u8; 188]; 4] {
        let mut pending = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x81, 22];
        pending.extend_from_slice(&pts_field(90_000));
        pending.push(0x8e);
        pending.extend_from_slice(&[0x55; 15]);
        pending.extend_from_slice(&[0, 0]);
        [
            exact_pes_ts(0x100, 4, true, false, &pending),
            exact_pes_ts(0x100, 5, true, false, &video_sequence_pes(96_006)),
            exact_pes_ts(0x100, 6, true, false, &video_sequence_pes(102_012)),
            exact_pes_ts(0x100, 7, true, false, &video_sequence_pes(108_018)),
        ]
    }

    #[test]
    fn record_empty_payload_pusi_preserves_pending_pes_header() {
        let [first, next_pusi, ..] = delayed_record_index_packets();
        let pusi = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        let adaptation = DEMUX_TS_INDEX_PCR | DEMUX_TS_INDEX_RANDOM_ACCESS;
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                for empty_pusi in [false, true] {
                    for discontinuity in [false, true] {
                        for next_is_pusi in [false, true] {
                            let mut demux = record_output_test_demux(
                                layers,
                                playback,
                                pusi | adaptation | DEMUX_TS_INDEX_DISCONTINUITY,
                                RECORD_SC_TYPE_NONE,
                                0,
                            );
                            let mut middle = pcr_packet(0x100, 4, 90_000);
                            if empty_pusi {
                                middle[1] |= 0x40;
                            }
                            middle[5] |= 0x40;
                            if discontinuity {
                                middle[5] |= 0x80;
                            }
                            let next = if next_is_pusi {
                                next_pusi
                            } else {
                                exact_pes_ts(0x100, 5, false, false, &[1, 0x55])
                            };
                            let feed = |demux: &mut DemuxRuntime, ts| {
                                feed_test_input(demux, playback, ts)
                                    .into_iter()
                                    .filter_map(|event| match event {
                                        PipelineGeneratedEvent::RecordIndex {
                                            filter_id: 74,
                                            data,
                                        } => Some((data.byte_number, data.ts_index_mask, data.pts)),
                                        _ => None,
                                    })
                                    .collect::<Vec<_>>()
                            };

                            assert!(feed(&mut demux, &first).is_empty());
                            let mut expected_middle = Vec::new();
                            if discontinuity {
                                expected_middle.push((0, pusi, -1));
                            }
                            // TSヘッダーとadaptationの索引は保持するが、空のPUSIにPTSを付けない。
                            expected_middle.push((
                                188,
                                adaptation
                                    | if empty_pusi { pusi } else { 0 }
                                    | if discontinuity {
                                        DEMUX_TS_INDEX_DISCONTINUITY
                                    } else {
                                        0
                                    },
                                -1,
                            ));
                            assert_eq!(
                                feed(&mut demux, &middle),
                                expected_middle,
                                "layers={layers} playback={playback:?} empty_pusi={empty_pusi} discontinuity={discontinuity} next_is_pusi={next_is_pusi}",
                            );
                            let mut expected_next = Vec::new();
                            if !discontinuity {
                                expected_next.push((
                                    0,
                                    pusi,
                                    if next_is_pusi { 90_000 } else { -1 },
                                ));
                            }
                            if next_is_pusi {
                                expected_next.push((376, pusi, 96_006));
                            }
                            assert_eq!(
                                feed(&mut demux, &next),
                                expected_next,
                                "layers={layers} playback={playback:?} empty_pusi={empty_pusi} discontinuity={discontinuity} next_is_pusi={next_is_pusi}",
                            );
                            assert_eq!(
                                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                [first, middle, next].concat()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn record_output_boundary_discards_waiting_index_notifications_and_delay_bytes() {
        let packets = delayed_record_index_packets();
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                for boundary in 0..=6 {
                    let mut demux = record_output_test_demux(
                        layers,
                        playback,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_NONE,
                        0,
                    );
                    demux
                        .set_filter_delay_hint(74, FilterDelayHint::DataSizeDelayBytes(376))
                        .unwrap();
                    let feed = |demux: &mut DemuxRuntime, packet| -> Vec<_> {
                        feed_test_input(demux, playback, packet)
                            .into_iter()
                            .filter_map(|event| match event {
                                PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } => Some((data.byte_number, data.pts)),
                                _ => None,
                            })
                            .collect()
                    };
                    assert!(feed(&mut demux, &packets[0]).is_empty());
                    assert!(feed(&mut demux, &packets[1]).is_empty());
                    let dvr_id =
                        apply_record_output_boundary_for_test(&mut demux, boundary, layers);
                    let third = feed(&mut demux, &packets[2]);
                    let fourth = feed(&mut demux, &packets[3]);
                    if matches!(boundary, 1 | 2 | 3 | 6) {
                        assert!(third.is_empty(), "layers={layers} playback={playback:?} boundary={boundary} third={third:?}");
                        assert_eq!(fourth, [(376, 102_012), (564, 108_018)]);
                    } else {
                        assert_eq!(third, [(0, 90_000), (188, 96_006), (376, 102_012)]);
                        assert!(fourth.is_empty());
                    }
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(dvr_id).unwrap(),
                        if matches!(boundary, 1 | 3) {
                            packets[2..].concat()
                        } else {
                            packets.concat()
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn record_disconnect_and_removal_discard_waiting_indexes_before_timer_delivery() {
        let packets = delayed_record_index_packets();
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                // 0:無操作、1:detach、2:detach後のDVR flush、3:接続中のDVR削除、
                // 4:停止再開、5:重複attach。次のTSを使わず時間遅延の配送を検査する。
                for boundary in 0..=5 {
                    let mut demux = record_output_test_demux(
                        layers,
                        playback,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_NONE,
                        0,
                    );
                    demux
                        .set_filter_delay_hint(74, FilterDelayHint::DataSizeDelayBytes(376))
                        .unwrap();
                    demux
                        .set_filter_delay_hint(74, FilterDelayHint::TimeDelayMs(10_000))
                        .unwrap();
                    for packet in &packets[..2] {
                        assert!(feed_test_input(&mut demux, playback, packet).iter().all(
                            |event| !matches!(
                                event,
                                PipelineGeneratedEvent::RecordIndex { filter_id: 74, .. }
                            )
                        ));
                    }
                    assert!(demux.next_filter_delivery_deadline().is_some());
                    let mut early = demux.take_ready_filter_callback_report().unwrap();
                    assert!(take_record_index_callback_positions_for_test(&mut early).is_empty());
                    match boundary {
                        1 | 2 => {
                            demux
                                .detach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(
                                    75, 74,
                                ))
                                .unwrap();
                            if boundary == 2 {
                                demux.stop_dvr_runtime(75).unwrap();
                                demux.flush_dvr_runtime(75).unwrap();
                            }
                        }
                        3 => demux
                            .remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(75))
                            .unwrap(),
                        4 => {
                            demux.stop_dvr_runtime(75).unwrap();
                            demux.start_dvr_runtime(75).unwrap();
                        }
                        5 => demux.attach_dvr_filter(75, 74).unwrap(),
                        _ => {}
                    }
                    let discarded = matches!(boundary, 1..=3);
                    let snapshot = demux.filter(74).unwrap().snapshot();
                    assert_eq!(snapshot.delay_hints.time_delay_ms, Some(10_000));
                    assert_eq!(snapshot.delay_hints.data_size_delay_bytes, Some(376));
                    if boundary != 3 {
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                            if boundary == 2 {
                                Vec::new()
                            } else {
                                packets[..2].concat()
                            }
                        );
                    }
                    // 期限前の操作完了を安定して検査した後、実際の配送入口を期限後に呼ぶ。
                    demux
                        .set_filter_delay_hint(74, FilterDelayHint::TimeDelayMs(1))
                        .unwrap();
                    if let Some(deadline) = demux.next_filter_delivery_deadline() {
                        std::thread::sleep(
                            deadline.saturating_duration_since(std::time::Instant::now())
                                + std::time::Duration::from_millis(1),
                        );
                    }
                    let mut report = demux.take_ready_filter_callback_report().unwrap();
                    let callback_indexes =
                        take_record_index_callback_positions_for_test(&mut report);
                    let indexes: Vec<_> = report
                        .generated_events()
                        .iter()
                        .filter_map(|event| match event {
                            PipelineGeneratedEvent::RecordIndex {
                                filter_id: 74,
                                data,
                            } => Some((data.byte_number, data.pts)),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        indexes,
                        if discarded {
                            vec![]
                        } else {
                            vec![(0, 90_000), (188, 96_006)]
                        },
                        "layers={layers} playback={playback:?} boundary={boundary}"
                    );
                    assert_eq!(
                        callback_indexes,
                        indexes
                            .iter()
                            .map(|(byte, pts)| (74, *byte, *pts))
                            .collect::<Vec<_>>()
                    );
                    let mut next = demux.take_ready_filter_callback_report().unwrap();
                    assert!(take_record_index_callback_positions_for_test(&mut next).is_empty());
                    assert_eq!(snapshot.delivery_not_before.is_none(), discarded);
                }
            }
        }
    }

    #[test]
    fn dvr_relation_and_flush_keep_post_boundary_record_notifications() {
        let packets = delayed_record_index_packets();
        for layers in [0, 2] {
            for playback in [None, Some(87)] {
                for move_to_second_dvr in [false, true] {
                    let mut demux = record_output_test_demux(
                        layers,
                        playback,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_NONE,
                        0,
                    );
                    demux
                        .register_dvr(DemuxRuntime::open_dvr_runtime(
                            76,
                            1,
                            DvrKind::Record,
                            8192,
                            true,
                        ))
                        .unwrap();
                    demux.configure_dvr_runtime(76).unwrap();
                    demux
                        .set_filter_delay_hint(74, FilterDelayHint::DataSizeDelayBytes(376))
                        .unwrap();
                    let indexes = |events: Vec<PipelineGeneratedEvent>| -> Vec<_> {
                        events
                            .into_iter()
                            .filter_map(|event| match event {
                                PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } => Some((data.byte_number, data.pts)),
                                _ => None,
                            })
                            .collect()
                    };
                    assert!(indexes(feed_test_input(&mut demux, playback, &packets[0])).is_empty());
                    demux.stop_dvr_runtime(75).unwrap();
                    let initial = demux
                        .execute_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(75))
                        .unwrap();
                    assert_eq!(initial.runtime_state_result, Ok(()));
                    assert_eq!(initial.record_index_reset, Ok(true));
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        Vec::<u8>::new()
                    );

                    let current = if move_to_second_dvr {
                        demux
                            .detach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(75, 74))
                            .unwrap();
                        demux
                            .attach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(76, 74))
                            .unwrap();
                        76
                    } else {
                        75
                    };
                    let other = if current == 75 { 76 } else { 75 };
                    demux.start_dvr_runtime(current).unwrap();
                    assert!(indexes(feed_test_input(&mut demux, playback, &packets[1])).is_empty());
                    // 重複attach・非ownerのdetach・attach拒否は現在の通知を消さない。
                    demux
                        .attach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(
                            current, 74,
                        ))
                        .unwrap();
                    demux
                        .detach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(other, 74))
                        .unwrap();
                    assert!(demux
                        .attach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(other, 74))
                        .is_err());
                    // 関係のない旧DVRへの現在のflushでも消さない。
                    let result = demux
                        .execute_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(other))
                        .unwrap();
                    assert_eq!(result.record_index_reset, Ok(true));
                    assert!(demux
                        .dvr(current)
                        .unwrap()
                        .attached_record_filters()
                        .contains(&74));
                    assert!(demux
                        .dvr(other)
                        .unwrap()
                        .attached_record_filters()
                        .is_empty());
                    assert_eq!(
                        indexes(feed_test_input(&mut demux, playback, &packets[2])),
                        vec![(188, 96_006), (376, 102_012)]
                    );
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(current).unwrap(),
                        packets[1..3].concat()
                    );
                }
            }
        }
    }

    #[test]
    fn shared_record_dvr_disconnect_invalidates_only_detached_filter_until_flush() {
        let packets = delayed_record_index_packets();
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                // 0: 74だけdetach、1: detach後DVR flush、2: 接続したままDVR flush、
                // 3: 74だけ再接続。共有FMQは一つ、通知状態はFilterごとに保持する。
                for boundary in 0..=3 {
                    let mut demux = record_output_test_demux(
                        layers,
                        playback,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_NONE,
                        0,
                    );
                    attach_second_record_test_filter(
                        &mut demux,
                        76,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                    );
                    for id in [74, 76] {
                        demux
                            .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(376))
                            .unwrap();
                        demux
                            .set_filter_delay_hint(id, FilterDelayHint::TimeDelayMs(10_000))
                            .unwrap();
                    }
                    for packet in &packets[..2] {
                        assert!(feed_test_input(&mut demux, playback, packet).iter().all(
                            |event| !matches!(event, PipelineGeneratedEvent::RecordIndex { .. })
                        ));
                    }
                    let mut early = demux.take_ready_filter_callback_report().unwrap();
                    assert!(take_record_index_callback_positions_for_test(&mut early).is_empty());
                    if boundary != 2 {
                        demux.detach_dvr_filter(75, 74).unwrap();
                    }
                    if matches!(boundary, 1 | 2) {
                        demux.stop_dvr_runtime(75).unwrap();
                        demux.flush_dvr_runtime(75).unwrap();
                    } else if boundary == 3 {
                        demux.attach_dvr_filter(75, 74).unwrap();
                    }
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        if matches!(boundary, 1 | 2) {
                            Vec::new()
                        } else {
                            packets[..2].concat()
                        }
                    );
                    for id in [74, 76] {
                        let snapshot = demux.filter(id).unwrap().snapshot();
                        assert_eq!(snapshot.delay_hints.time_delay_ms, Some(10_000));
                        assert_eq!(snapshot.delay_hints.data_size_delay_bytes, Some(376));
                        demux
                            .set_filter_delay_hint(id, FilterDelayHint::TimeDelayMs(1))
                            .unwrap();
                    }
                    if let Some(deadline) = demux.next_filter_delivery_deadline() {
                        std::thread::sleep(
                            deadline.saturating_duration_since(std::time::Instant::now())
                                + std::time::Duration::from_millis(2),
                        );
                    }
                    let mut report = demux.take_ready_filter_callback_report().unwrap();
                    let callback_indexes =
                        take_record_index_callback_positions_for_test(&mut report);
                    let indexes: Vec<_> = report
                        .generated_events()
                        .iter()
                        .filter_map(|event| match event {
                            PipelineGeneratedEvent::RecordIndex { filter_id, data } => {
                                Some((*filter_id, data.byte_number, data.pts))
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        indexes,
                        if matches!(boundary, 1 | 2) {
                            vec![]
                        } else {
                            vec![(76, 0, 90_000), (76, 188, 96_006)]
                        },
                        "layers={layers} playback={playback:?} boundary={boundary}"
                    );
                    assert_eq!(callback_indexes, indexes);
                    let mut next = demux.take_ready_filter_callback_report().unwrap();
                    assert!(take_record_index_callback_positions_for_test(&mut next).is_empty());
                }
            }
        }
    }

    #[test]
    fn record_output_boundary_discards_unfinished_start_code() {
        let pes = video_sequence_pes(90_000);
        let first = exact_pes_ts(0x100, 4, true, false, &pes[..16]);
        let tail = exact_pes_ts(0x100, 5, false, false, &pes[16..]);
        let next = exact_pes_ts(0x100, 6, true, false, &pes);
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                for boundary in 0..=6 {
                    let mut demux = record_output_test_demux(
                        layers,
                        playback,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_SC,
                        1 << 3,
                    );
                    let mut events = feed_test_input(&mut demux, playback, &first);
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        first
                    );
                    let dvr_id =
                        apply_record_output_boundary_for_test(&mut demux, boundary, layers);
                    events.extend(feed_test_input(&mut demux, playback, &tail));
                    events.extend(feed_test_input(&mut demux, playback, &next));
                    let codes: Vec<_> = events
                        .iter()
                        .filter_map(|event| match event {
                            PipelineGeneratedEvent::RecordIndex {
                                filter_id: 74,
                                data,
                            } if data.sc_index_mask_bits == 1 << 3 => {
                                Some((data.byte_number, data.pts))
                            }
                            _ => None,
                        })
                        .collect();
                    let expected = if matches!(boundary, 1 | 2 | 3 | 6) {
                        vec![(559, 90_000)]
                    } else {
                        vec![(186, 90_000), (559, 90_000)]
                    };
                    assert_eq!(
                        codes, expected,
                        "layers={layers} playback={playback:?} boundary={boundary}"
                    );
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(dvr_id).unwrap(),
                        [tail, next].concat()
                    );
                }
            }
        }
    }

    #[test]
    fn recorded_duplicate_after_output_boundary_updates_scrambling_comparison_only() {
        let mask = DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED
            | DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED
            | DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED;
        for layers in 0..=3 {
            for playback in [None, Some(87)] {
                for updated_pcr in [false, true] {
                    for (prior, prior_index) in [
                        (0, 0),
                        (2, DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED),
                        (3, DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED),
                    ] {
                        for (next_scrambling, next_mask) in [
                            (0, DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED),
                            (2, DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED),
                            (3, DEMUX_TS_INDEX_CHANGE_TO_ODD_SCRAMBLED),
                        ] {
                            for boundary in 0..=6 {
                                for duplicate_committed in [false, true] {
                                    let mut demux = record_output_test_demux(
                                        layers,
                                        playback,
                                        mask,
                                        RECORD_SC_TYPE_NONE,
                                        0,
                                    );
                                    let packet = |cc, pcr, scrambling: u8| {
                                        let mut ts = record_output_test_ts(
                                            cc,
                                            &[0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55],
                                            updated_pcr.then_some(pcr),
                                        );
                                        ts[3] |= scrambling << 6;
                                        ts
                                    };
                                    let indices = |events: Vec<PipelineGeneratedEvent>| -> Vec<_> {
                                        events
                                            .into_iter()
                                            .filter_map(|event| match event {
                                                PipelineGeneratedEvent::RecordIndex {
                                                    filter_id: 74,
                                                    data,
                                                } => Some((data.byte_number, data.ts_index_mask)),
                                                _ => None,
                                            })
                                            .collect()
                                    };
                                    let first = packet(4, 90_000, prior);
                                    let first_indices =
                                        indices(feed_test_input(&mut demux, playback, &first));
                                    assert_eq!(
                                        first_indices,
                                        if prior_index != 0 {
                                            vec![(0, prior_index)]
                                        } else {
                                            vec![]
                                        }
                                    );
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                        first
                                    );
                                    let dvr_id = apply_record_output_boundary_for_test(
                                        &mut demux, boundary, layers,
                                    );
                                    if !duplicate_committed {
                                        demux.stop_dvr_runtime(dvr_id).unwrap();
                                    }
                                    let duplicate = packet(4, 90_100, prior);
                                    assert!(indices(feed_test_input(
                                        &mut demux, playback, &duplicate
                                    ))
                                    .is_empty());
                                    if !duplicate_committed {
                                        demux.start_dvr_runtime(dvr_id).unwrap();
                                    }
                                    let next = packet(5, 100_000, next_scrambling);
                                    let actual =
                                        indices(feed_test_input(&mut demux, playback, &next));
                                    let previous = if duplicate_committed
                                        || !matches!(boundary, 1 | 2 | 3 | 6)
                                    {
                                        Some(prior)
                                    } else {
                                        None
                                    };
                                    let expected = if previous == Some(next_scrambling)
                                        || (previous.is_none() && next_scrambling == 0)
                                    {
                                        vec![]
                                    } else {
                                        vec![(
                                            if duplicate_committed { 376 } else { 188 },
                                            next_mask,
                                        )]
                                    };
                                    assert_eq!(actual, expected, "layers={layers} playback={playback:?} PCR={updated_pcr} prior={prior} next={next_scrambling} boundary={boundary} duplicate_committed={duplicate_committed}");
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(dvr_id).unwrap(),
                                        if duplicate_committed {
                                            [duplicate, next].concat()
                                        } else {
                                            next.to_vec()
                                        }
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn already_drained_failed_record_allows_repeated_dvr_flush_and_removal() {
        use crate::runtime::demux::TEST_PENDING_FILTER_EVENT_CAPACITY;
        use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;
        let capacity = i64::try_from(TEST_PENDING_FILTER_EVENT_CAPACITY).unwrap();
        let delay_bytes = (TEST_PENDING_FILTER_EVENT_CAPACITY + 2) * TS_PACKET_SIZE;
        let mask = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        for count in [capacity, capacity + 1, 2 * capacity] {
            for raw in [false, true] {
                for playback in [None, Some(87)] {
                    for flush_first in [false, true] {
                        let mut demux = record_index_demux_with_capacity(
                            None,
                            mask,
                            RECORD_SC_TYPE_NONE,
                            0,
                            18_800,
                        );
                        attach_second_record_test_filter(&mut demux, 76, mask);
                        if raw {
                            connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                        }
                        if let Some(id) = playback {
                            start_record_test_playback(&mut demux, id);
                        }
                        demux
                            .set_filter_delay_hint(
                                74,
                                FilterDelayHint::DataSizeDelayBytes(delay_bytes),
                            )
                            .unwrap();
                        demux
                            .set_filter_delay_hint(76, FilterDelayHint::DataSizeDelayBytes(376))
                            .unwrap();
                        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
                        let packet = |i| record_output_test_ts((i & 15) as u8, &pes, None);
                        let sibling_indices = |events: Vec<PipelineGeneratedEvent>| -> Vec<_> {
                            events
                                .into_iter()
                                .filter_map(|event| match event {
                                    PipelineGeneratedEvent::RecordIndex {
                                        filter_id: 76,
                                        data,
                                    } => Some(data.byte_number),
                                    _ => None,
                                })
                                .collect()
                        };
                        let feed = |demux: &mut DemuxRuntime, packet: &[u8; 188]| {
                            let events = feed_test_input(demux, playback, packet);
                            if raw {
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(72).unwrap(),
                                    *packet
                                );
                            }
                            sibling_indices(events)
                        };
                        let mut indices = Vec::new();
                        for i in 0..count {
                            let ts = packet(i);
                            indices.extend(feed(&mut demux, &ts));
                            assert_eq!(demux.read_record_dvr_queue_bytes_for_test(75).unwrap(), ts);
                        }
                        assert_eq!(
                            indices,
                            (0..(count / 2 * 2)).map(|i| i * 188).collect::<Vec<_>>()
                        );
                        let delayed_state = if count > capacity {
                            FilterRuntimeState::Failed
                        } else {
                            FilterRuntimeState::Started
                        };
                        assert_eq!(demux.filter(74).unwrap().state(), delayed_state);
                        assert_eq!(
                            demux.filter(76).unwrap().state(),
                            FilterRuntimeState::Started
                        );
                        assert_eq!(demux.state(), DemuxRuntimeState::Open);
                        demux.stop_dvr_runtime(75).unwrap();
                        if flush_first {
                            demux.flush_dvr_runtime(75).unwrap();
                            demux.flush_dvr_runtime(75).unwrap();
                            assert_eq!(demux.filter(76).unwrap().snapshot().queued_bytes, 0);
                            // 兄弟の累積位置と設定値を維持し、新しい録画2個でのみ通知する。
                            demux.start_dvr_runtime(75).unwrap();
                            assert!(feed(&mut demux, &packet(count)).is_empty());
                            assert_eq!(
                                feed(&mut demux, &packet(count + 1)),
                                [count * 188, (count + 1) * 188]
                            );
                            assert_eq!(
                                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                [packet(count), packet(count + 1)].concat()
                            );
                            demux.stop_dvr_runtime(75).unwrap();
                        }
                        demux
                            .remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(75))
                            .unwrap();
                        assert!(demux.dvr(75).is_none());
                        assert_eq!(demux.filter(74).unwrap().state(), delayed_state);
                        assert_eq!(
                            demux.filter(76).unwrap().state(),
                            FilterRuntimeState::Started
                        );
                        assert_eq!(demux.filter(76).unwrap().snapshot().queued_bytes, 0);
                        assert_eq!(demux.state(), DemuxRuntimeState::Open);
                        // 存在しないDVRの削除を成功にはしない。
                        assert_eq!(
                            demux
                                .remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(75))
                                .unwrap_err()
                                .kind,
                            DemuxRuntimeErrorKind::DvrMissing
                        );

                        // 同じ兄弟Filterを新しい録画先に接続しても動作し、旧通知は出ない。
                        demux
                            .register_dvr(DemuxRuntime::open_dvr_runtime(
                                77,
                                1,
                                DvrKind::Record,
                                18_800,
                                true,
                            ))
                            .unwrap();
                        demux.configure_dvr_runtime(77).unwrap();
                        demux.attach_dvr_filter(77, 76).unwrap();
                        demux.start_dvr_runtime(77).unwrap();
                        let offset = count + if flush_first { 2 } else { 0 };
                        assert!(feed(&mut demux, &packet(offset)).is_empty());
                        assert_eq!(
                            feed(&mut demux, &packet(offset + 1)),
                            [offset * 188, (offset + 1) * 188]
                        );
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(77).unwrap(),
                            [packet(offset), packet(offset + 1)].concat()
                        );
                        demux.stop_dvr_runtime(77).unwrap();
                        demux
                            .remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(77))
                            .unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn record_output_boundary_failure_preserves_relation_and_continues_to_sibling() {
        let mask = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        for attach in [false, true] {
            let mut demux = record_output_test_demux(0, None, mask, RECORD_SC_TYPE_NONE, 0);
            if attach {
                demux.detach_dvr_filter(75, 74).unwrap();
            }
            let generation = demux.dvr(75).unwrap().record_filter_relation_generation();
            demux.close_filter_producer_gate_for_test(74);
            let result = if attach {
                demux.attach_dvr_filter(75, 74)
            } else {
                demux.detach_dvr_filter(75, 74)
            };
            assert!(result.is_err());
            assert_eq!(
                demux.filter(74).unwrap().state(),
                FilterRuntimeState::Failed
            );
            assert_eq!(demux.state(), DemuxRuntimeState::Open);
            assert_eq!(
                demux.dvr(75).unwrap().record_filter_relation_generation(),
                generation
            );
            assert_eq!(
                demux
                    .dvr(75)
                    .unwrap()
                    .attached_record_filters()
                    .contains(&74),
                !attach
            );
        }

        // 失効に失敗したFilter以外にも同じDVR flush/削除の通知破棄を行う。
        for remove in [false, true] {
            let mut demux = record_output_test_demux(0, None, mask, RECORD_SC_TYPE_NONE, 0);
            attach_second_record_test_filter(&mut demux, 76, mask);
            demux
                .set_filter_delay_hint(76, FilterDelayHint::DataSizeDelayBytes(376))
                .unwrap();
            let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
            let first = record_output_test_ts(4, &pes, None);
            let sibling_indices = |events: &[PipelineGeneratedEvent]| -> Vec<_> {
                events
                    .iter()
                    .filter_map(|event| match event {
                        PipelineGeneratedEvent::RecordIndex {
                            filter_id: 76,
                            data,
                        } => Some(data.byte_number),
                        _ => None,
                    })
                    .collect()
            };
            assert!(sibling_indices(&feed_test_input(&mut demux, None, &first)).is_empty());
            demux.close_filter_producer_gate_for_test(74);
            demux.stop_dvr_runtime(75).unwrap();
            let result = if remove {
                demux.remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(75))
            } else {
                demux.flush_dvr_runtime(75)
            };
            assert!(result.is_err());
            assert_eq!(
                demux.filter(74).unwrap().state(),
                FilterRuntimeState::Failed
            );
            assert_eq!(
                demux.filter(76).unwrap().state(),
                FilterRuntimeState::Started
            );
            assert_eq!(demux.state(), DemuxRuntimeState::Open);
            if remove {
                assert!(demux.dvr(75).is_some());
                assert_eq!(demux.filter(76).unwrap().snapshot().queued_bytes, 0);
                demux
                    .set_filter_delay_hint(76, FilterDelayHint::DataSizeDelayBytes(0))
                    .unwrap();
                let mut report = demux.take_ready_filter_callback_report().unwrap();
                assert!(take_record_index_callback_positions_for_test(&mut report).is_empty());
                assert!(sibling_indices(report.generated_events()).is_empty());
                demux
                    .remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(75))
                    .unwrap();
                assert!(demux.dvr(75).is_none());
                continue;
            }
            demux.flush_dvr_runtime(75).unwrap();
            demux.start_dvr_runtime(75).unwrap();
            let next = record_output_test_ts(5, &pes, None);
            assert!(sibling_indices(&feed_test_input(&mut demux, None, &next)).is_empty());
            let third = record_output_test_ts(6, &pes, None);
            assert_eq!(
                sibling_indices(&feed_test_input(&mut demux, None, &third)),
                [188, 376]
            );
            assert_eq!(
                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                [next, third].concat()
            );
        }
    }

    #[test]
    fn record_bulk_boundary_preserves_later_actual_isolation_failure() {
        let mask = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        for remove in [false, true] {
            for (closed, poisoned) in [
                (Some(74), None),
                (None, Some(76)),
                (Some(74), Some(76)),
                (Some(76), Some(74)),
            ] {
                let mut demux = record_output_test_demux(0, None, mask, RECORD_SC_TYPE_NONE, 0);
                attach_second_record_test_filter(&mut demux, 76, mask);
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        77,
                        1,
                        FilterOpenType::TsRecord,
                        None,
                    ))
                    .unwrap();
                demux
                    .configure_filter_runtime(
                        77,
                        FilterPipelineConfig {
                            tpid: Some(0x100),
                            raw: false,
                            record_index: Some(RecordIndexSettings {
                                ts_index_mask: mask,
                                sc_index_type: RECORD_SC_TYPE_NONE,
                                sc_index_mask: 0,
                            }),
                        },
                    )
                    .unwrap();
                demux.start_filter_runtime(77).unwrap();
                demux.attach_dvr_filter(75, 77).unwrap();
                demux
                    .set_filter_delay_hint(77, FilterDelayHint::DataSizeDelayBytes(376))
                    .unwrap();
                let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
                let _events =
                    feed_test_input(&mut demux, None, &record_output_test_ts(4, &pes, None));
                assert_ne!(demux.filter(77).unwrap().snapshot().queued_bytes, 0);
                if let Some(id) = closed {
                    demux.close_filter_producer_gate_for_test(id);
                }
                if let Some(id) = poisoned {
                    demux.poison_filter_producer_gate_for_test(id);
                }
                demux.stop_dvr_runtime(75).unwrap();
                let result = if remove {
                    demux.remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(75))
                } else {
                    demux.flush_dvr_runtime(75)
                };
                let error = result.unwrap_err();
                let primary_id = closed.into_iter().chain(poisoned).min().unwrap();
                assert_eq!(error.id, Some(primary_id));
                if closed == Some(primary_id) {
                    assert_eq!(error.kind, DemuxRuntimeErrorKind::QueueRuntimeFailure);
                } else {
                    assert!(matches!(
                        error.kind,
                        DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                    ));
                }
                if let Some(id) = poisoned {
                    let isolation = error.isolation_error().unwrap();
                    assert_eq!(isolation.id, Some(id));
                    assert!(matches!(
                        isolation.kind,
                        DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                    ));
                    assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                } else {
                    assert!(error.isolation_error().is_none());
                    assert_eq!(demux.state(), DemuxRuntimeState::Open);
                }
                assert_eq!(
                    demux.filter(77).unwrap().state(),
                    FilterRuntimeState::Started
                );
                assert_eq!(demux.filter(77).unwrap().snapshot().queued_bytes, 0);
            }
        }
    }

    #[test]
    fn record_continuation_retransmission_preserves_partial_pts_and_start_code() {
        let pes = video_sequence_pes(90_000);
        let mut next_pes = vec![0, 0, 1, 0xe0, 0, 9, 0x80, 0x80, 5];
        next_pes.extend_from_slice(&pts_field(45_000));
        next_pes.push(0x55);
        let next = exact_pes_ts(0x100, 5, true, false, &next_pes);
        // None = overflow、Some = 各filter/DVRの停止。別Rawは入力を消費し続ける。
        for (layers, stop) in [
            (0, None),
            (0, Some(74)),
            (0, Some(75)),
            (1, Some(72)),
            (2, Some(71)),
            (2, Some(72)),
            (3, Some(70)),
            (3, Some(71)),
            (3, Some(72)),
        ] {
            for playback in [None, Some(87)] {
                for split in [6, 10, 11, 13, 14, 16] {
                    for pcr in [false, true] {
                        for sc_mask in [0, 1 << 3] {
                            for replay in [false, true] {
                                let mut demux = record_index_demux_with_capacity(
                                    Some(FilterOpenType::TsRaw),
                                    DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                                    RECORD_SC_TYPE_SC,
                                    sc_mask,
                                    188,
                                );
                                for depth in 0..layers {
                                    connect_raw_source_for_stop_test(
                                        &mut demux,
                                        72 - depth,
                                        if depth == 0 { 74 } else { 73 - depth },
                                        0x100,
                                    );
                                }
                                if let Some(id) = playback {
                                    start_record_test_playback(&mut demux, id);
                                }
                                let first = exact_pes_ts(0x100, 3, true, false, &pes[..split]);
                                let mut tail = exact_pes_ts(0x100, 4, false, false, &pes[split..]);
                                let mut repeated = tail;
                                if pcr {
                                    tail[5] |= 0x10;
                                    tail[6..12].copy_from_slice(
                                        &pcr_payload_packet(0x100, 4, 90_000)[6..12],
                                    );
                                    repeated = tail;
                                    repeated[6..12].copy_from_slice(
                                        &pcr_payload_packet(0x100, 4, 90_009)[6..12],
                                    );
                                }
                                let mut events = feed_test_input(&mut demux, playback, &first);
                                if let Some(id) = stop {
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                        first
                                    );
                                    if id == 75 {
                                        demux.stop_dvr_runtime(id).unwrap();
                                    } else {
                                        demux.stop_filter_runtime(id).unwrap();
                                    }
                                }
                                let missed = feed_test_input(&mut demux, playback, &tail);
                                assert!(!missed.iter().any(|event| matches!(
                                    event,
                                    PipelineGeneratedEvent::RecordIndex { filter_id: 74, .. }
                                )));
                                if let Some(id) = stop {
                                    if id == 75 {
                                        demux.start_dvr_runtime(id).unwrap();
                                    } else {
                                        demux.start_filter_runtime(id).unwrap();
                                    }
                                    assert!(demux
                                        .read_record_dvr_queue_bytes_for_test(75)
                                        .unwrap()
                                        .is_empty());
                                } else {
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                        first
                                    );
                                }
                                if replay {
                                    events.extend(feed_test_input(&mut demux, playback, &repeated));
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                        repeated
                                    );
                                }
                                events.extend(feed_test_input(&mut demux, playback, &next));
                                assert_eq!(
                                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                    next
                                );
                                let starts: Vec<_> = events
                                    .iter()
                                    .filter_map(|event| match event {
                                        PipelineGeneratedEvent::RecordIndex {
                                            filter_id: 74,
                                            data,
                                        } if data.ts_index_mask
                                            == DEMUX_TS_INDEX_PAYLOAD_UNIT_START =>
                                        {
                                            Some((data.byte_number, data.pts))
                                        }
                                        _ => None,
                                    })
                                    .collect();
                                assert_eq!(starts, [
                                    (0, if replay || split >= 14 { 90_000 } else { -1 }),
                                    (if replay { 376 } else { 188 }, 45_000),
                                ], "layers={layers} stop={stop:?} playback={playback:?} split={split} pcr={pcr} replay={replay}");
                                let codes: Vec<_> = events
                                    .into_iter()
                                    .filter_map(|event| match event {
                                        PipelineGeneratedEvent::RecordIndex {
                                            filter_id: 74,
                                            data,
                                        } if data.sc_index_mask_bits == 1 << 3 => {
                                            Some((data.byte_number, data.pts))
                                        }
                                        _ => None,
                                    })
                                    .collect();
                                let expected = if replay && sc_mask != 0 {
                                    vec![(if split == 16 { 186 } else { 371 }, 90_000)]
                                } else {
                                    vec![]
                                };
                                assert_eq!(codes, expected, "layers={layers} stop={stop:?} playback={playback:?} split={split} pcr={pcr} replay={replay}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn missed_boundary_preserves_completed_record_hevc_code_with_or_without_pusi_index() {
        let mut short = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 1, 17, 0x8e];
        short.extend_from_slice(&[0x55; 15]);
        short.extend_from_slice(&[0, 0]);
        let mut first = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5];
        first.extend_from_slice(&pts_field(90_000));
        let first_prefix = first.len();
        let next = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        for (nal_header, sc_mask) in [(0x26, HEVC_SC_IDR_W_RADL), (0x28, HEVC_SC_IDR_N_LP)] {
            first.truncate(first_prefix);
            first.extend_from_slice(&[0, 0, 1, nal_header, 1]);
            let prefix = [
                exact_pes_ts(0x100, 0, true, false, &first),
                exact_pes_ts(0x100, 1, true, false, &short),
            ];
            for stop in [None, Some(72), Some(74), Some(75)] {
                for playback in [None, Some(87)] {
                    for ts_mask in [0, DEMUX_TS_INDEX_PAYLOAD_UNIT_START] {
                        for scrambling in [0, 2] {
                            for replay in [false, true] {
                                let mut demux = record_index_demux_with_capacity(
                                    Some(FilterOpenType::TsRaw),
                                    ts_mask,
                                    RECORD_SC_TYPE_SC_HEVC,
                                    sc_mask,
                                    376,
                                );
                                if stop == Some(72) {
                                    connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                                }
                                if let Some(id) = playback {
                                    start_record_test_playback(&mut demux, id);
                                }
                                let mut events = Vec::new();
                                for ts in prefix {
                                    events.extend(feed_test_input(&mut demux, playback, &ts));
                                }
                                let expected_prefix = prefix.concat();
                                if let Some(id) = stop {
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                        expected_prefix
                                    );
                                    if id == 75 {
                                        demux.stop_dvr_runtime(id).unwrap();
                                    } else {
                                        demux.stop_filter_runtime(id).unwrap();
                                    }
                                }
                                let mut third = exact_pes_ts(0x100, 2, true, false, &next);
                                third[3] |= scrambling << 6;
                                let missed = feed_test_input(&mut demux, playback, &third);
                                assert!(!missed.iter().any(|event| matches!(
                                    event,
                                    PipelineGeneratedEvent::RecordIndex { filter_id: 74, .. }
                                )));
                                if let Some(id) = stop {
                                    if id == 75 {
                                        demux.start_dvr_runtime(id).unwrap();
                                    } else {
                                        demux.start_filter_runtime(id).unwrap();
                                    }
                                    assert!(demux
                                        .read_record_dvr_queue_bytes_for_test(75)
                                        .unwrap()
                                        .is_empty());
                                } else {
                                    assert_eq!(
                                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                        expected_prefix
                                    );
                                }
                                let mut written = Vec::new();
                                if replay {
                                    events.extend(feed_test_input(&mut demux, playback, &third));
                                    written.extend_from_slice(&third);
                                }
                                let fourth = exact_pes_ts(0x100, 3, true, false, &next);
                                events.extend(feed_test_input(&mut demux, playback, &fourth));
                                written.extend_from_slice(&fourth);
                                let codes: Vec<_> = events
                                    .iter()
                                    .filter_map(|event| match event {
                                        PipelineGeneratedEvent::RecordIndex {
                                            filter_id: 74,
                                            data,
                                        } if data.sc_index_mask_bits == sc_mask => {
                                            Some((data.byte_number, data.pts))
                                        }
                                        _ => None,
                                    })
                                    .collect();
                                assert_eq!(codes, [(183,-1)], "stop={stop:?} playback={playback:?} sc_mask={sc_mask} ts_mask={ts_mask} scrambling={scrambling} replay={replay}");
                                let starts: Vec<_> = events
                                    .into_iter()
                                    .filter_map(|event| match event {
                                        PipelineGeneratedEvent::RecordIndex {
                                            filter_id: 74,
                                            data,
                                        } if data.ts_index_mask
                                            == DEMUX_TS_INDEX_PAYLOAD_UNIT_START =>
                                        {
                                            Some((data.byte_number, data.pts))
                                        }
                                        _ => None,
                                    })
                                    .collect();
                                let expected_starts = if ts_mask == 0 {
                                    vec![]
                                } else if replay {
                                    vec![(0, 90_000), (188, -1), (376, -1), (564, -1)]
                                } else {
                                    vec![(0, 90_000), (188, -1), (376, -1)]
                                };
                                assert_eq!(starts, expected_starts);
                                assert_eq!(
                                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                    written
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn retransmission_after_record_fmq_overflow_is_indexed_on_first_commit() {
        let mut demux = record_index_demux(
            None,
            DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            RECORD_SC_TYPE_NONE,
            0,
        );
        let origin = TsInputOrigin::frontend(1);
        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        let packet = |i| exact_pes_ts(0x100, (i & 0x0f) as u8, true, false, &pes);
        let capacity_packets = usize::try_from(demux.dvr(75).unwrap().buffer_size()).unwrap()
            / maleicacid_tuner_hal2_common::TS_PACKET_SIZE;
        let mut written = Vec::new();
        for i in 0..capacity_packets {
            let ts = packet(i);
            let _ = demux.push_ts_packet_from_origin(&ts, origin);
            written.extend_from_slice(&ts);
        }
        let missed = packet(capacity_packets);
        let report = demux.push_ts_packet_from_origin(&missed, origin);
        assert!(report.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            PipelineDiagnostic::RecordDvrMirrorOverflow { .. }
        )));
        assert!(!report.generated_events.iter().any(|event| matches!(
            event,
            PipelineGeneratedEvent::RecordIndex { filter_id: 74, .. }
        )));
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
            written
        );
        let report = demux.push_ts_packet_from_origin(&missed, origin);
        let indices: Vec<_> = report
            .generated_events
            .iter()
            .filter_map(|event| match event {
                PipelineGeneratedEvent::RecordIndex {
                    filter_id: 74,
                    data,
                } => Some((data.byte_number, data.ts_index_mask)),
                _ => None,
            })
            .collect();
        assert_eq!(
            indices,
            [(written.len() as i64, DEMUX_TS_INDEX_PAYLOAD_UNIT_START)]
        );
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
            missed
        );
    }

    #[test]
    fn optional_pes_markers_gate_shared_demux_and_record_index() {
        let payload = [
            0, 0, 1, 0xb3, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55,
        ];
        type MarkerCase = (u8, u8, &'static [u8], &'static [(usize, u8)], bool);
        let cases: &[MarkerCase] = &[
            (
                0xe0,
                0x20,
                &[0xc4, 0, 0x04, 0, 0x04, 1],
                &[(0, 4), (0, 0x40), (0, 0x80), (2, 4), (4, 4), (5, 1)],
                false,
            ),
            (0xe0, 0x20, &[0xc4, 0, 0x04, 0, 0x06, 0x57], &[], false),
            (0xe0, 0x20, &[0xc4, 0, 0x04, 0, 0x06, 0x59], &[], true),
            (
                0xe0,
                0x10,
                &[0x80, 0, 3],
                &[(0, 0x80), (2, 1), (2, 2)],
                false,
            ),
            (0xe0, 0x10, &[0x81, 0, 1], &[], false),
            (0xe0, 0x10, &[0x80, 1, 1], &[], false),
            (0xe0, 0, &[0xff; 32], &[(0, 1)], false),
            (0xe0, 0, &[0xff; 33], &[], true),
            (0xe0, 0x01, &[0x0f, 0x81, 0xff, 0xff], &[(3, 1)], false),
            (0xe0, 0x04, &[0x80], &[(0, 0x80)], false),
            (
                0xe0,
                0x08,
                &[0x57],
                &[(0, 1), (0, 2), (0, 4), (0, 7)],
                false,
            ),
            (0xe0, 0x08, &[0x21], &[(0, 1)], false),
            (0xe0, 0x08, &[0x81], &[(0, 1)], false),
            (0xe0, 0x08, &[0xbf], &[(0, 1)], false),
            (0xe0, 0x08, &[0xdf], &[(0, 1)], false),
            (0xe0, 0x08, &[0xff], &[(0, 1)], false),
            (0xe0, 0x08, &[0x10], &[], false),
            (0xe0, 0x08, &[0x70], &[], false),
            (0xfd, 0x09, &[0x21, 0x0f, 0x81, 0x10], &[(0, 1)], false),
            (0xfd, 0x09, &[0x81, 0x0f, 0x81, 0x1f], &[(0, 1)], false),
            (0xfd, 0x09, &[0x57, 0x0f, 0x81, 0x10], &[(0, 1)], false),
            (0xfd, 0x09, &[0xbf, 0x0f, 0x81, 0x1f], &[(0, 1)], false),
            (0xfd, 0x09, &[0x20, 0x0f, 0x81, 0x00], &[], false),
            (0xc0, 0x08, &[0x20], &[], false),
            (0xc0, 0x08, &[0x80], &[], false),
            (0xc0, 0x08, &[0x50], &[], false),
            (
                0xe0,
                0x01,
                &[0x2e, 0x80, 0x80],
                &[(1, 0x80), (2, 0x80)],
                false,
            ),
            (0xe0, 0x01, &[0x1e, 0x40, 0], &[(1, 0x40), (1, 0x80)], false),
            (
                0xe0,
                0x01,
                &[0x0f, 0x86, 0xfe, 0xf1, 0, 1, 0, 1],
                &[(1, 0x80), (2, 2), (3, 0x10), (3, 1), (5, 1), (7, 1)],
                false,
            ),
            (0xe0, 0x01, &[0x0f, 0x81, 0xff], &[(2, 2)], false),
            (0xfd, 0x01, &[0x0f, 0x81, 0x7f], &[(1, 0x80)], false),
            (0xe0, 0x01, &[0x0f, 0x81, 0x7f], &[], true),
            (0xe0, 0x01, &[0x4e, 0], &[], true),
            (
                0xe0,
                0x01,
                &[0x4e, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                &[],
                true,
            ),
            (
                0xe0,
                0x01,
                &[0x4e, 12, 0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0, 3],
                &[(5, 1), (6, 1), (8, 1), (10, 1), (11, 0x80), (13, 1)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[0x4e, 14, 0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 7, 0xf8],
                &[(5, 1), (6, 4), (8, 4), (10, 4), (11, 1), (14, 1), (15, 1)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 15, 0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 7, 0xf9, 0xff,
                ],
                &[(15, 1), (16, 1)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[0x0f, 0x87, 0xfe, 0xf1, 0, 1, 0, 1, 0xff],
                &[(8, 1)],
                false,
            ),
            (
                0xfd,
                0x01,
                &[0x0f, 0x86, 0xfe, 0xf1, 0, 1, 0, 1],
                &[(3, 1)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 26, 0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 7, 0xf8, 0, 0, 1, 0xbb, 0,
                    6, 0x80, 0, 3, 0, 0x20, 0x7f,
                ],
                &[
                    (1, 1),
                    (19, 1),
                    (21, 1),
                    (22, 0x80),
                    (24, 1),
                    (26, 0x20),
                    (27, 1),
                ],
                false,
            ),
            (
                0xe0,
                0x01,
                &[0x4e, 13, 0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 7],
                &[],
                true,
            ),
            (
                0xe0,
                0x01,
                &[0x4e, 11, 0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0],
                &[],
                true,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x8e, 0x0, 0x0, 0x3, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a,
                    0x5a, 0x5a, 0x5a, 0x5a,
                ],
                &[(3, 0x2)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[
                    0xce, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a, 0x5a,
                    0x5a, 0x5a, 0x0, 0x0, 0xe, 0x0, 0x0, 0x1, 0xba, 0x44, 0x0, 0x4, 0x0, 0x4, 0x1,
                    0x0, 0x0, 0x7, 0xf8,
                ],
                &[],
                false,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 0x1a, 0x0, 0x0, 0x1, 0xba, 0x44, 0x0, 0x4, 0x0, 0x4, 0x1, 0x0, 0x0, 0x7,
                    0xf8, 0x0, 0x0, 0x1, 0xbb, 0x0, 0x6, 0x80, 0x0, 0x3, 0x80, 0x30, 0x7f,
                ],
                &[(24, 0x2), (25, 0x4), (26, 0x1)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 0x1d, 0x0, 0x0, 0x1, 0xba, 0x44, 0x0, 0x4, 0x0, 0x4, 0x1, 0x0, 0x0, 0x7,
                    0xf8, 0x0, 0x0, 0x1, 0xbb, 0x0, 0x9, 0x80, 0x0, 0x3, 0x0, 0x20, 0x7f, 0xe0,
                    0xe0, 0x1,
                ],
                &[(28, 0x40), (29, 0x80), (29, 0x20)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 0x1d, 0x0, 0x0, 0x1, 0xba, 0x44, 0x0, 0x4, 0x0, 0x4, 0x1, 0x0, 0x0, 0x7,
                    0xf8, 0x0, 0x0, 0x1, 0xbb, 0x0, 0x9, 0x80, 0x0, 0x3, 0x0, 0x20, 0x7f, 0xc0,
                    0xc0, 0x1,
                ],
                &[(29, 0x20)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 0x20, 0x0, 0x0, 0x1, 0xba, 0x44, 0x0, 0x4, 0x0, 0x4, 0x1, 0x0, 0x0, 0x7,
                    0xf8, 0x0, 0x0, 0x1, 0xbb, 0x0, 0xc, 0x80, 0x0, 0x3, 0x0, 0x20, 0x7f, 0xb7,
                    0xc0, 0x10, 0xb6, 0xe0, 0x1,
                ],
                &[(29, 0x1), (30, 0x80), (31, 0x1), (32, 0x80)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 0x1b, 0x0, 0x0, 0x1, 0xba, 0x44, 0x0, 0x4, 0x0, 0x4, 0x1, 0x0, 0x0, 0x7,
                    0xf8, 0x0, 0x0, 0x1, 0xbb, 0x0, 0x7, 0x80, 0x0, 0x3, 0x0, 0x20, 0x7f, 0xe0,
                ],
                &[],
                true,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 0x1d, 0x0, 0x0, 0x1, 0xba, 0x44, 0x0, 0x4, 0x0, 0x4, 0x1, 0x0, 0x0, 0x7,
                    0xf8, 0x0, 0x0, 0x1, 0xbb, 0x0, 0x9, 0x80, 0x0, 0x3, 0x0, 0x20, 0x7f, 0xe0,
                    0x0, 0x1,
                ],
                &[],
                true,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 0x1d, 0x0, 0x0, 0x1, 0xba, 0x44, 0x0, 0x4, 0x0, 0x4, 0x1, 0x0, 0x0, 0x7,
                    0xf8, 0x0, 0x0, 0x1, 0xbb, 0x0, 0x9, 0x80, 0x0, 0x3, 0x0, 0x20, 0x7f, 0xb7,
                    0xc0, 0x1,
                ],
                &[],
                true,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 0x1b, 0x0, 0x0, 0x1, 0xba, 0x21, 0x0, 0x1, 0x0, 0x1, 0x80, 0x0, 0x3, 0x0,
                    0x0, 0x1, 0xbb, 0x0, 0x9, 0x80, 0x0, 0x3, 0x80, 0x30, 0xff, 0xe0, 0xe0, 0x1,
                ],
                &[(25, 0x80)],
                false,
            ),
            (
                0xe0,
                0x01,
                &[
                    0x4e, 0x18, 0x0, 0x0, 0x1, 0xba, 0x21, 0x0, 0x1, 0x0, 0x1, 0x80, 0x0, 0x3, 0x0,
                    0x0, 0x1, 0xbb, 0x0, 0x6, 0x80, 0x0, 0x1, 0x0, 0x20, 0xff,
                ],
                &[],
                true,
            ),
            (0xe0, 0x01, &[0x0f, 0x80], &[], true),
            (0xe0, 0x01, &[0x0f, 0x81, 0xfe], &[], true),
            // 宣言長の外にTREFがあっても補完しない。
            (0xe0, 0x01, &[0x0f, 0x81, 0xfe, 0xf1, 0, 1, 0, 1], &[], true),
            (0xe0, 0x01, &[0x0f, 0x85, 0xfe, 0xf1, 0, 1, 0], &[], true),
        ];
        for &(stream_id, flag, valid, mutations, malformed) in cases {
            for mutation in std::iter::once(None).chain(mutations.iter().copied().map(Some)) {
                let invalid = malformed || mutation.is_some();
                let mut optional = pts_field(90_000).to_vec();
                optional.extend_from_slice(valid);
                if let Some((byte, bit)) = mutation {
                    optional[5 + byte] ^= bit;
                }
                let mut pes = vec![
                    0,
                    0,
                    1,
                    stream_id,
                    0,
                    (3 + optional.len() + payload.len()) as u8,
                    0x80,
                    0x80 | flag,
                    optional.len() as u8,
                ];
                pes.extend_from_slice(&optional);
                pes.extend_from_slice(&payload);
                let splits = if flag & 0x08 != 0 {
                    std::iter::once(None)
                        .chain((1..pes.len()).map(Some))
                        .collect::<Vec<_>>()
                } else {
                    vec![None, Some(14), Some(pes.len() - 1)]
                };
                for split in splits {
                    for prior in [false, true] {
                        assert_shared_pes_validation(&pes, split, prior, invalid, true);
                    }
                }
            }
        }
    }

    #[test]
    fn pack_format_and_original_stuffing_agree_in_shared_pes_validation() {
        let mpeg1 = [0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0, 3];
        let mpeg2 = [0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 7, 0xf8];
        let mpeg1_with_system = [
            mpeg1.as_slice(),
            &[0, 0, 1, 0xbb, 0, 6, 0x80, 0, 3, 0, 0x20, 0xff],
        ]
        .concat();
        let mpeg2_with_system = [
            mpeg2.as_slice(),
            &[
                0, 0, 1, 0xbb, 0, 9, 0x80, 0, 3, 0, 0x21, 0x7f, 0xe0, 0xe0, 1,
            ],
        ]
        .concat();
        // Pack単独とsequence counter単独も有効。packのsystem header有無も区別する。
        for (pack, mpeg1_pack) in [
            (None, None),
            (Some(mpeg1.as_slice()), Some(true)),
            (Some(mpeg2.as_slice()), Some(false)),
            (Some(mpeg1_with_system.as_slice()), Some(true)),
            (Some(mpeg2_with_system.as_slice()), Some(false)),
        ] {
            for (sequence, mpeg1_original, malformed) in [
                (None, None, false),
                (Some(0x80), Some(false), false),
                (Some(0xa0), Some(false), false),
                (Some(0xa1), Some(false), true),
                (Some(0xc0), Some(true), false),
                (Some(0xd0), Some(true), false),
                (Some(0xd1), Some(true), true),
            ] {
                if pack.is_none() && sequence.is_none() {
                    continue;
                }
                let inconsistent = mpeg1_pack
                    .zip(mpeg1_original)
                    .is_some_and(|(pack, original)| pack != original);
                let pes = pes_with_pack_fields(0xe0, pack, sequence, None, None);
                assert_shared_pes_validation_all_splits(&pes, malformed || inconsistent);
            }
        }
    }

    #[test]
    fn non_pes_start_codes_do_not_complete_unbounded_video_pes() {
        let previous = [0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0x55];
        // ESの開始符号、PSのパックとシステムヘッダー、最初の有効なPES ID、映像の順に境界を検査する。
        for id in [0x00, 0xb3, 0xba, 0xbb, 0xbc, 0xe0] {
            let pes = [0, 0, 1, id, 0, 4, 0x80, 0, 0, 0x55];
            for split in std::iter::once(None).chain((1..pes.len()).map(Some)) {
                for prior in [false, true] {
                    let mut demux = record_index_demux(
                        Some(FilterOpenType::TsPes),
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_SC,
                        1 << 3,
                    );
                    let mut input = Vec::new();
                    if prior {
                        input.push(exact_pes_ts(0x100, 0, true, false, &previous));
                    }
                    let cc = u8::from(prior);
                    if let Some(at) = split {
                        input.push(exact_pes_ts(0x100, cc, true, false, &pes[..at]));
                        input.push(exact_pes_ts(0x100, cc + 1, false, false, &pes[at..]));
                    } else {
                        input.push(exact_pes_ts(0x100, cc, true, false, &pes));
                    }
                    let mut malformed = false;
                    for ts in &input {
                        let report =
                            demux.push_ts_packet_from_origin(ts, TsInputOrigin::frontend(1));
                        malformed |= report.diagnostics.iter().any(|diagnostic| {
                            matches!(
                                diagnostic,
                                PipelineDiagnostic::PesAssemblerDrop {
                                    filter_id: 73,
                                    reason: PesDropReason::MalformedPes(
                                        PesHeaderError::InvalidStreamId
                                    ) | PesDropReason::MalformedNextPes {
                                        cause: PesHeaderError::InvalidStreamId,
                                        ..
                                    },
                                    ..
                                }
                            )
                        });
                    }
                    let invalid = id < 0xbc;
                    let expected = if invalid {
                        Vec::new()
                    } else if prior {
                        [previous.as_slice(), pes.as_slice()].concat()
                    } else {
                        pes.to_vec()
                    };
                    assert_eq!(
                        malformed, invalid,
                        "id={id:x}, split={split:?}, prior={prior}"
                    );
                    assert_eq!(demux.read_filter_fmq_bytes_for_test(73).unwrap(), expected);
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        input.concat()
                    );
                }
            }
        }
    }

    #[test]
    fn record_only_pes_rejection_reports_pid_and_reason_once_without_losing_ts() {
        let valid = |pts| {
            let body = [0, 0, 1, 0xb3, 0x55];
            let mut pes = vec![0, 0, 1, 0xe0, 0, 14, 0x80, 0x88, 6];
            pes.extend_from_slice(&pts_field(pts));
            pes.push(0x21);
            pes.extend_from_slice(&body);
            pes
        };
        let before = valid(7);
        let after = valid(8);
        for (offset, mask, reason) in [
            (14, 1, PesHeaderError::OptionalFields),
            (11, 1, PesHeaderError::InvalidPts),
            (6, 0x80, PesHeaderError::FixedFlags),
        ] {
            let mut malformed = valid(7);
            malformed[offset] ^= mask;
            for split in std::iter::once(None).chain((1..malformed.len()).map(Some)) {
                for playback in [false, true] {
                    for sc_enabled in [false, true] {
                        let mut demux = record_index_demux(
                            None,
                            DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                            if sc_enabled {
                                RECORD_SC_TYPE_SC
                            } else {
                                RECORD_SC_TYPE_NONE
                            },
                            if sc_enabled { 1 << 3 } else { 0 },
                        );
                        if playback {
                            start_record_test_playback(&mut demux, 76);
                        }
                        let mut input = vec![exact_pes_ts(0x100, 0, true, false, &before)];
                        if let Some(split) = split {
                            input.push(exact_pes_ts(0x100, 1, true, false, &malformed[..split]));
                            input.push(exact_pes_ts(0x100, 2, false, false, &malformed[split..]));
                        } else {
                            input.push(exact_pes_ts(0x100, 1, true, false, &malformed));
                        }
                        // 棄却後の続きに開始符号があっても同じPESを再解析しない。
                        input.push(exact_pes_ts(
                            0x100,
                            input.len() as u8,
                            false,
                            false,
                            &[0, 0, 1, 0xb3, 0x55],
                        ));
                        input.push(exact_pes_ts(0x100, input.len() as u8, true, false, &after));
                        let mut starts = Vec::new();
                        let mut sc = Vec::new();
                        let mut errors = Vec::new();
                        for packet in &input {
                            let report = if playback {
                                demux
                                    .write_playback_dvr_queue_bytes_for_test(76, packet)
                                    .unwrap();
                                let mut reports = demux
                                    .consume_playback_dvr_queue_for_test(76)
                                    .unwrap()
                                    .packet_reports;
                                assert_eq!(reports.len(), 1);
                                reports.pop().unwrap()
                            } else {
                                demux.push_ts_packet_from_origin(packet, TsInputOrigin::frontend(1))
                            };
                            for diagnostic in report.diagnostics {
                                if let PipelineDiagnostic::RecordIndexPesHeaderRejected {
                                    pid,
                                    filter_id,
                                    reason,
                                } = diagnostic
                                {
                                    assert_eq!(pid.to_i32_for_aidl_boundary(), 0x100);
                                    assert_eq!(filter_id, 74);
                                    assert_eq!(
                                        diagnostic.pid_context().to_i32_for_aidl_boundary(),
                                        Some(0x100)
                                    );
                                    errors.push(reason);
                                }
                            }
                            for event in report.generated_events {
                                if let PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } = event
                                {
                                    if data.ts_index_mask == DEMUX_TS_INDEX_PAYLOAD_UNIT_START {
                                        starts.push(data.pts);
                                    } else if data.sc_index_mask_bits != 0 {
                                        sc.push(data.pts);
                                    }
                                }
                            }
                        }
                        assert_eq!(starts, [7, -1, 8]);
                        assert_eq!(errors, [reason], "split={split:?} playback={playback}");
                        assert_eq!(sc, if sc_enabled { vec![7, 8] } else { vec![] });
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                            input.concat()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn record_only_boundary_reports_prior_rejection_even_when_next_input_is_not_recorded() {
        for malformed in [false, true] {
            // 無界かつ空本文のみ許可するPES。次PUSIで空本文を確定した後に
            // private_dataの開始符号を検査する（それ以前には棄却理由が確定しない）。
            let mut optional = pts_field(7).to_vec();
            optional.push(0xbe);
            let mut private = [0x55; 16];
            if malformed {
                private[..3].copy_from_slice(&[0, 0, 1]);
            }
            optional.extend_from_slice(&private);
            optional.extend_from_slice(&[0x80, 0x80, 0x60, 0]);
            let mut pes = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x81, optional.len() as u8];
            pes.extend_from_slice(&optional);
            let first = exact_pes_ts(0x100, 0, true, false, &pes);
            let mut next = video_sequence_pes(8);
            // 今回の未commit payloadの異常は解析診断の対象にしない。
            next[6] = 0;
            let next = exact_pes_ts(0x100, 1, true, false, &next);
            let valid = exact_pes_ts(0x100, 2, true, false, &video_sequence_pes(9));
            for fault in 0..=2 {
                let mut demux = record_index_demux_with_capacity(
                    None,
                    DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                    RECORD_SC_TYPE_NONE,
                    0,
                    if fault == 1 { 188 } else { 8192 },
                );
                if fault == 2 {
                    connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                }
                let first_report =
                    demux.push_ts_packet_from_origin(&first, TsInputOrigin::frontend(1));
                assert!(!first_report.diagnostics.iter().any(|diagnostic| matches!(
                    diagnostic,
                    PipelineDiagnostic::RecordIndexPesHeaderRejected { .. }
                )));
                if fault == 2 {
                    demux.stop_filter_runtime(72).unwrap();
                }
                let next_report =
                    demux.push_ts_packet_from_origin(&next, TsInputOrigin::frontend(1));
                let reasons = next_report
                    .diagnostics
                    .iter()
                    .filter_map(|diagnostic| match diagnostic {
                        PipelineDiagnostic::RecordIndexPesHeaderRejected {
                            filter_id: 74,
                            pid,
                            reason,
                        } if pid.to_i32_for_aidl_boundary() == 0x100 => Some(*reason),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                let mut expected: Vec<_> = malformed
                    .then_some(PesHeaderError::OptionalFields)
                    .into_iter()
                    .collect();
                if fault == 0 {
                    expected.push(PesHeaderError::FixedFlags);
                }
                assert_eq!(reasons, expected, "malformed={malformed} fault={fault}");
                assert_eq!(
                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                    if fault == 0 {
                        [first, next].concat()
                    } else {
                        first.to_vec()
                    }
                );
                if fault == 2 {
                    demux.start_filter_runtime(72).unwrap();
                }
                let final_report =
                    demux.push_ts_packet_from_origin(&valid, TsInputOrigin::frontend(1));
                assert!(!final_report.diagnostics.iter().any(|diagnostic| matches!(
                    diagnostic,
                    PipelineDiagnostic::RecordIndexPesHeaderRejected { .. }
                )));
                assert_eq!(
                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                    valid
                );
            }
        }
    }

    #[test]
    fn record_only_short_declared_pes_length_reports_once_at_pusi() {
        for declared in [1u8, 2, 3] {
            for reached in [false, true] {
                for prior in [false, true] {
                    for playback in [false, true] {
                        for split in [false, true] {
                            let short = [0, 0, 1, 0xe0, 0, declared, 0x80, 0, 0];
                            let short = &short[..6 + usize::from(declared) - usize::from(!reached)];
                            let mut demux = record_index_demux(
                                None,
                                DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                                RECORD_SC_TYPE_NONE,
                                0,
                            );
                            if playback {
                                start_record_test_playback(&mut demux, 76);
                            }
                            let mut input = Vec::new();
                            if prior {
                                let mut before = video_sequence_pes(7);
                                before[4..6].fill(0);
                                input.push(exact_pes_ts(0x100, 0, true, false, &before));
                            }
                            let cc = u8::from(prior);
                            if split {
                                input.push(exact_pes_ts(0x100, cc, true, false, &short[..5]));
                                input.push(exact_pes_ts(0x100, cc + 1, false, false, &short[5..]));
                            } else {
                                input.push(exact_pes_ts(0x100, cc, true, false, short));
                            }
                            input.push(exact_pes_ts(
                                0x100,
                                input.len() as u8,
                                true,
                                false,
                                &video_sequence_pes(9),
                            ));
                            let mut reasons = Vec::new();
                            let mut pts = Vec::new();
                            for (i, packet) in input.iter().enumerate() {
                                let report = if playback {
                                    demux
                                        .write_playback_dvr_queue_bytes_for_test(76, packet)
                                        .unwrap();
                                    let mut reports = demux
                                        .consume_playback_dvr_queue_for_test(76)
                                        .unwrap()
                                        .packet_reports;
                                    assert_eq!(reports.len(), 1);
                                    reports.pop().unwrap()
                                } else {
                                    demux.push_ts_packet_from_origin(
                                        packet,
                                        TsInputOrigin::frontend(1),
                                    )
                                };
                                for diagnostic in report.diagnostics {
                                    if let PipelineDiagnostic::RecordIndexPesHeaderRejected {
                                        pid,
                                        filter_id,
                                        reason,
                                    } = diagnostic
                                    {
                                        assert_eq!(pid.to_i32_for_aidl_boundary(), 0x100);
                                        assert_eq!(filter_id, 74);
                                        assert_eq!(i, input.len() - 1);
                                        reasons.push(reason);
                                    }
                                }
                                pts.extend(report.generated_events.into_iter().filter_map(
                                    |event| match event {
                                        PipelineGeneratedEvent::RecordIndex {
                                            filter_id: 74,
                                            data,
                                        } if data.ts_index_mask
                                            == DEMUX_TS_INDEX_PAYLOAD_UNIT_START =>
                                        {
                                            Some(data.pts)
                                        }
                                        _ => None,
                                    },
                                ));
                            }
                            assert_eq!(
                                reasons,
                                if declared < 3 && reached {
                                    vec![PesHeaderError::PacketLength]
                                } else {
                                    vec![]
                                }
                            );
                            assert_eq!(pts, if prior { vec![7, -1, 9] } else { vec![-1, 9] });
                            assert_eq!(
                                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                input.concat()
                            );
                        }
                    }
                }
            }
        }
    }

    fn assert_shared_pes_validation_all_splits(pes: &[u8], invalid: bool) {
        for split in std::iter::once(None).chain((1..pes.len()).map(Some)) {
            for prior in [false, true] {
                assert_shared_pes_validation(pes, split, prior, invalid, true);
            }
        }
    }

    fn assert_shared_pes_validation(
        pes: &[u8],
        split: Option<usize>,
        prior: bool,
        invalid: bool,
        sequence_in_body: bool,
    ) {
        let origin = TsInputOrigin::frontend(1);
        let previous = [0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0x55];
        let mut demux = record_index_demux(
            Some(FilterOpenType::TsPes),
            DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            RECORD_SC_TYPE_SC,
            1 << 3,
        );
        let mut input = Vec::new();
        if prior {
            input.push(exact_pes_ts(0x100, 0, true, false, &previous));
        }
        let cc = u8::from(prior);
        if let Some(split_at) = split {
            input.push(exact_pes_ts(0x100, cc, true, false, &pes[..split_at]));
            input.push(exact_pes_ts(0x100, cc + 1, false, false, &pes[split_at..]));
        } else {
            input.push(exact_pes_ts(0x100, cc, true, false, pes));
        }
        let mut packets = Vec::new();
        let mut indices = Vec::new();
        let mut optional_error = false;
        let mut record_errors = 0;
        for ts in &input {
            let report = demux.push_ts_packet_from_origin(ts, origin);
            for event in report.generated_events {
                match event {
                    PipelineGeneratedEvent::PesPacketReady {
                        filter_id: 73,
                        packet,
                        ..
                    } => packets.push(packet.raw_bytes),
                    PipelineGeneratedEvent::RecordIndex {
                        filter_id: 74,
                        data,
                    } => indices.push(data),
                    _ => {}
                }
            }
            record_errors += report
                .diagnostics
                .iter()
                .filter(|diagnostic| {
                    matches!(
                        diagnostic,
                        PipelineDiagnostic::RecordIndexPesHeaderRejected {
                            filter_id: 74, reason: PesHeaderError::OptionalFields, pid,
                        } if pid.to_i32_for_aidl_boundary() == 0x100
                    )
                })
                .count();
            optional_error |= report.diagnostics.iter().any(|diagnostic| {
                matches!(
                    diagnostic,
                    PipelineDiagnostic::PesAssemblerDrop {
                        filter_id: 73,
                        reason: PesDropReason::MalformedPes(PesHeaderError::OptionalFields)
                            | PesDropReason::MalformedNextPes {
                                cause: PesHeaderError::OptionalFields,
                                ..
                            },
                        ..
                    }
                )
            });
        }
        let expected = if invalid {
            vec![]
        } else if prior {
            vec![previous.to_vec(), pes.to_vec()]
        } else {
            vec![pes.to_vec()]
        };
        assert_eq!(
            packets, expected,
            "PES={pes:?}, split={split:?}, prior={prior}"
        );
        assert_eq!(
            demux.read_filter_fmq_bytes_for_test(73).unwrap(),
            expected.concat()
        );
        assert_eq!(optional_error, invalid);
        assert_eq!(record_errors, usize::from(invalid));
        let starts: Vec<_> = indices
            .iter()
            .filter(|index| index.ts_index_mask == DEMUX_TS_INDEX_PAYLOAD_UNIT_START)
            .collect();
        assert_eq!(starts.len(), 1 + usize::from(prior));
        assert_eq!(
            starts.last().unwrap().pts,
            if invalid || pes[7] & 0x80 == 0 {
                -1
            } else {
                90_000
            }
        );
        let sequence: Vec<_> = indices
            .iter()
            .filter(|index| index.ts_index_mask == 0)
            .collect();
        assert_eq!(sequence.len(), usize::from(!invalid && sequence_in_body));
        if let Some(index) = sequence.first() {
            assert_eq!(index.pts, 90_000);
            assert_eq!(index.sc_index_mask_bits, 1 << 3);
            let logical = pes
                .windows(4)
                .rposition(|bytes| bytes == [0, 0, 1, 0xb3])
                .unwrap();
            let (packet, start, size) = match split {
                Some(split) if logical >= split => {
                    (usize::from(prior) + 1, split, pes.len() - split)
                }
                _ => (usize::from(prior), 0, split.unwrap_or(pes.len())),
            };
            assert_eq!(
                index.byte_number,
                (packet * 188 + 188 - size + logical - start) as i64
            );
        }
        // 録画は検証済みTSを保持し、不正なPESヘッダーから索引だけを作らない。
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
            input.concat()
        );
    }

    fn pes_with_pack_fields(
        stream_id: u8,
        pack: Option<&[u8]>,
        sequence: Option<u8>,
        p_std: Option<[u8; 2]>,
        stream_id_extension: Option<u8>,
    ) -> Vec<u8> {
        let mut optional = pts_field(90_000).to_vec();
        optional.push(
            0x0e | (u8::from(pack.is_some()) << 6)
                | (u8::from(sequence.is_some()) << 5)
                | (u8::from(p_std.is_some()) << 4)
                | u8::from(stream_id_extension.is_some()),
        );
        if let Some(pack) = pack {
            optional.push(pack.len() as u8);
            optional.extend_from_slice(pack);
        }
        if let Some(identifier_and_stuff) = sequence {
            optional.extend_from_slice(&[0x80, identifier_and_stuff]);
        }
        if let Some(p_std) = p_std {
            optional.extend_from_slice(&p_std);
        }
        if let Some(extension) = stream_id_extension {
            optional.extend_from_slice(&[0x81, extension]);
        }
        let body = [0, 0, 1, 0xb3, 0x55];
        let mut pes = vec![
            0,
            0,
            1,
            stream_id,
            0,
            (3 + optional.len() + body.len()) as u8,
            0x80,
            0x81,
            optional.len() as u8,
        ];
        pes.extend_from_slice(&optional);
        pes.extend_from_slice(&body);
        pes
    }

    fn system_header_pes(
        stream_id: u8,
        entries: &[&[u8]],
        sequence: bool,
        stream_id_extension: Option<u8>,
        p_std: Option<[u8; 2]>,
    ) -> Vec<u8> {
        let entries_len = entries.iter().map(|entry| entry.len()).sum::<usize>();
        let mut pack = vec![
            0,
            0,
            1,
            0xba,
            0x44,
            0,
            4,
            0,
            4,
            1,
            0,
            0,
            7,
            0xf8,
            0,
            0,
            1,
            0xbb,
            0,
            (6 + entries_len) as u8,
            0x80,
            0,
            3,
            u8::from(sequence) << 2,
            0x20 | u8::from(sequence),
            0x7f,
        ];
        for entry in entries {
            pack.extend_from_slice(entry);
        }
        pes_with_pack_fields(
            stream_id,
            Some(&pack),
            sequence.then_some(0x80),
            p_std,
            stream_id_extension,
        )
    }

    #[test]
    fn mpeg2_ps_system_header_requires_applicable_stream_bound() {
        let audio = [0xc1, 0xc0, 1];
        let video = [0xe1, 0xe0, 1];
        let all_audio = [0xb8, 0xc0, 1];
        let all_video = [0xb9, 0xe0, 1];
        let aux_video = [0xb7, 0xc0, 0x11, 0xb6, 0xe0, 1];
        let all_extended = [0xfd, 0xe0, 1];
        let private = [0xbd, 0xc0, 1];
        // 個別番号の一致までは要求しないが、該当し得る種別・一括指定は必要。
        for (stream_id, extension, candidates) in [
            (0xe0, None, [false, true, false, true, false, false, false]),
            (0xef, None, [false, true, false, true, false, false, false]),
            (0xc0, None, [true, false, true, false, false, false, false]),
            (0xdf, None, [true, false, true, false, false, false, false]),
            (
                0xfd,
                Some(0x10),
                [false, false, false, true, true, true, false],
            ),
            (
                0xfd,
                Some(0x1f),
                [false, false, false, true, true, true, false],
            ),
        ] {
            for (entry, applicable) in [
                audio.as_slice(),
                video.as_slice(),
                all_audio.as_slice(),
                all_video.as_slice(),
                aux_video.as_slice(),
                all_extended.as_slice(),
                private.as_slice(),
            ]
            .into_iter()
            .zip(candidates)
            .map(|(entry, applicable)| (Some(entry), applicable))
            .chain([(None, false)])
            {
                let entries: Vec<_> = entry.into_iter().collect();
                let pes = system_header_pes(stream_id, &entries, true, extension, None);
                assert_shared_pes_validation_all_splits(&pes, !applicable);
            }
        }

        // 先に異種の指定が現れても最後の適用可能な指定を認識する。
        // B9とFDが重複するのは当該streamが補助映像と既知の場合だけ。
        for (stream_id, extension, sequence, entries, invalid) in [
            (0xe0, None, true, [&audio, &video], false),
            (0xc0, None, true, [&audio, &video], false),
            (0xfd, Some(0x10), true, [&all_video, &all_extended], true),
            (0xe0, None, true, [&all_video, &all_extended], false),
            (0xfd, Some(0x10), false, [&all_video, &all_extended], false),
            (0xfd, Some(0x40), true, [&all_video, &all_extended], false),
        ] {
            for entries in [entries, [entries[1], entries[0]]] {
                let pes = system_header_pes(
                    stream_id,
                    &[entries[0].as_slice(), entries[1].as_slice()],
                    sequence,
                    extension,
                    None,
                );
                assert_shared_pes_validation_all_splits(&pes, invalid);
            }
        }

        // 原streamの明示がない場合、同一PESのsystem headerに候補を要求しない。
        for (stream_id, extension) in [
            (0xe0, None),
            (0xc0, None),
            (0xfd, Some(0x10)),
            (0xbd, None),
            (0xfd, Some(0x40)),
            (0xfd, None),
        ] {
            let pes = system_header_pes(stream_id, &[], false, extension, None);
            assert_shared_pes_validation_all_splits(&pes, false);
        }
    }

    #[test]
    fn mpeg2_ps_unknown_stream_payload_requires_system_header_candidate() {
        let private = [0xbd, 0xc0, 8];
        let extended = [0xb7, 0xc0, 0x40, 0xb6, 0xe0, 1];
        let other = [0xc1, 0xc0, 1];
        let mpeg1_empty_system = [
            &[0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0, 3][..],
            &[0, 0, 1, 0xbb, 0, 6, 0x80, 0, 3, 0, 0x20, 0xff],
        ]
        .concat();
        let mpeg2_pack = [0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 7, 0xf8];
        for (stream_id, extension) in [(0xbd, None), (0xfd, Some(0x40)), (0xfd, None)] {
            // 種別・ES番号を推定しない。任意のPES自身の上限欄なしでも指定が必要。
            let missing = system_header_pes(stream_id, &[], true, extension, None);
            assert_shared_pes_validation_all_splits(&missing, true);
            for entry in [private.as_slice(), extended.as_slice(), other.as_slice()] {
                let pes = system_header_pes(stream_id, &[entry], true, extension, None);
                assert_shared_pes_validation_all_splits(&pes, false);
            }

            // system headerなし、原形式不明、MPEG-1由来では従来の結果を維持する。
            for (pack, sequence) in [
                (None, None),
                (None, Some(0x80)),
                (Some(mpeg2_pack.as_slice()), Some(0x80)),
                (Some(mpeg1_empty_system.as_slice()), Some(0xc0)),
            ] {
                let pes = pes_with_pack_fields(stream_id, pack, sequence, None, extension);
                assert_shared_pes_validation_all_splits(&pes, false);
            }

            // 空PESはES本文の存在を示さない。宣言終端で空と確定した場合は
            // FMQとPTSを維持し、SC索引を生成しない。
            let mut empty = missing;
            let payload_offset = 9 + usize::from(empty[8]);
            empty.truncate(payload_offset);
            empty[4..6].copy_from_slice(&((payload_offset - 6) as u16).to_be_bytes());
            for split in std::iter::once(None).chain((1..empty.len()).map(Some)) {
                for prior in [false, true] {
                    assert_shared_pes_validation(&empty, split, prior, false, false);
                }
            }
        }
    }

    #[test]
    fn mpeg2_ps_unknown_stream_does_not_use_ancillary_bounds() {
        // §2.4.3.8の7種はTS F9に収容される。F9自体も表2-22注7によりTS専用。
        for ancillary_id in [0xbc, 0xbe, 0xbf, 0xf0, 0xf1, 0xf2, 0xff, 0xf9] {
            // 同じP-STD上限でも尺度違いで実byte数が異なる。
            for scale in [0xc0, 0xe0] {
                let ancillary = [ancillary_id, scale, 127];
                for (stream_id, extension) in [(0xbd, None), (0xfd, Some(0x40)), (0xfd, None)] {
                    for p_std in [None, Some([0x40, 8]), Some([0x60, 1])] {
                        let pes =
                            system_header_pes(stream_id, &[&ancillary], true, extension, p_std);
                        assert_shared_pes_validation_all_splits(&pes, true);
                        let unknown =
                            system_header_pes(stream_id, &[&ancillary], false, extension, p_std);
                        assert_shared_pes_validation_all_splits(&unknown, false);
                    }

                    // 通常の個別指定だけで1,024byte。補助的な指定は併記可能だが、
                    // そのサイズで直接ESの上限を救済してはならない。
                    let private = [0xbd, 0xc0, 8];
                    for entries in [
                        [private.as_slice(), ancillary.as_slice()],
                        [ancillary.as_slice(), private.as_slice()],
                    ] {
                        for (p_std, invalid) in [
                            (None, false),
                            (Some([0x40, 8]), false),
                            (Some([0x40, 9]), true),
                            (Some([0x60, 1]), false),
                            (Some([0x60, 2]), true),
                        ] {
                            let pes =
                                system_header_pes(stream_id, &entries, true, extension, p_std);
                            assert_shared_pes_validation_all_splits(&pes, invalid);
                        }
                    }
                }
            }
        }
        // F8はPES任意ヘッダーを持たないがH.222.1 type Eであり、7種に含まれない。
        // 候補の除外とPES任意ヘッダーの有無は別の規則。
        for (stream_id, extension) in [(0xbd, None), (0xfd, Some(0x40)), (0xfd, None)] {
            let pes = system_header_pes(
                stream_id,
                &[&[0xf8, 0xc0, 8]],
                true,
                extension,
                Some([0x60, 1]),
            );
            assert_shared_pes_validation_all_splits(&pes, false);
        }
    }

    #[test]
    fn mpeg2_ps_known_extended_stream_requires_same_kind_candidate() {
        let audio = [0xc0, 0xc0, 127];
        let video = [0xe0, 0xe0, 127];
        let all_video = [0xb9, 0xe0, 127];
        let private = [0xbd, 0xe0, 127];
        let aux = [0xb7, 0xc0, 0x10, 0xb6, 0xe0, 127];
        let reserved = [0xb7, 0xc0, 0x20, 0xb6, 0xe0, 127];
        let private_extension = [0xb7, 0xc0, 0x40, 0xb6, 0xe0, 127];
        // 表2-27のIPMP control/dataは別種、14496-17 textは14個の同種番号。
        for selector in 0x00..=0x0f {
            let same_selector = match selector {
                0x00 | 0x01 => selector,
                0x0f => 0x02,
                _ => selector + 1,
            };
            for p_std in [None, Some([0x40, 9])] {
                let pes = system_header_pes(0xfd, &[&audio], true, Some(selector), p_std);
                assert_shared_pes_validation_all_splits(&pes, true);
            }
            for (scale, size) in [(0xc0, 8), (0xe0, 1)] {
                let own = [0xb7, 0xc0, same_selector, 0xb6, scale, size];
                let all_extended = [0xfd, scale, size];
                for candidate in [own.as_slice(), all_extended.as_slice()] {
                    // §2.5.3.6の両尺度を許し、ESの個別番号は要求しない。
                    for (p_std, invalid) in [
                        (None, false),
                        (Some([0x40, 8]), false),
                        (Some([0x40, 9]), true),
                        (Some([0x60, 1]), false),
                        (Some([0x60, 2]), true),
                    ] {
                        let pes =
                            system_header_pes(0xfd, &[candidate], true, Some(selector), p_std);
                        assert_shared_pes_validation_all_splits(&pes, invalid);
                    }
                    // 検出した上限が前後の無関係な指定で救済されない。
                    for entries in [[candidate, audio.as_slice()], [audio.as_slice(), candidate]] {
                        let pes = system_header_pes(
                            0xfd,
                            &entries,
                            true,
                            Some(selector),
                            Some([0x40, 9]),
                        );
                        assert_shared_pes_validation_all_splits(&pes, true);
                    }
                }
            }
        }

        // 各既知種別の境界で異種の全候補と原PS未確定の対照を確認する。
        for selector in [0x00, 0x01, 0x02, 0x0f] {
            let other_ipmp = [0xb7, 0xc0, u8::from(selector == 0), 0xb6, 0xe0, 127];
            let other_text = [0xb7, 0xc0, 0x0f, 0xb6, 0xe0, 127];
            let candidates = [
                video.as_slice(),
                all_video.as_slice(),
                private.as_slice(),
                aux.as_slice(),
                reserved.as_slice(),
                private_extension.as_slice(),
                other_ipmp.as_slice(),
            ];
            for unrelated in candidates
                .into_iter()
                .chain((selector <= 1).then_some(other_text.as_slice()))
            {
                let pes =
                    system_header_pes(0xfd, &[unrelated], true, Some(selector), Some([0x60, 2]));
                assert_shared_pes_validation_all_splits(&pes, true);
                let unknown = system_header_pes(0xfd, &[unrelated], false, Some(selector), None);
                assert_shared_pes_validation_all_splits(&unknown, false);
            }

            // FD一括とB9の併記は補助映像にだけ重なるので、テキスト/IPMPでは有効。
            let all_extended = [0xfd, 0xc0, 8];
            let pes = system_header_pes(
                0xfd,
                &[&all_video, &all_extended],
                true,
                Some(selector),
                Some([0x60, 1]),
            );
            assert_shared_pes_validation_all_splits(&pes, false);
        }

        // 同じstream codingの複数指定から最大値を順序に依存せず選ぶ。
        let small_text = [0xb7, 0xc0, 0x03, 0xb6, 0xc0, 7];
        let large_text = [0xb7, 0xc0, 0x04, 0xb6, 0xe0, 1];
        for entries in [
            [small_text.as_slice(), large_text.as_slice()],
            [large_text.as_slice(), small_text.as_slice()],
        ] {
            for (p_std, invalid) in [([0x40, 8], false), ([0x40, 9], true)] {
                let pes = system_header_pes(0xfd, &entries, true, Some(0x02), Some(p_std));
                assert_shared_pes_validation_all_splits(&pes, invalid);
            }
        }
    }

    #[test]
    fn mpeg2_ps_known_direct_stream_requires_same_coding_candidate() {
        let audio = [0xc0, 0xc0, 127];
        let video = [0xe0, 0xe0, 127];
        let auxiliary = [0xb7, 0xc0, 0x10, 0xb6, 0xe0, 127];
        let text = [0xb7, 0xc0, 0x03, 0xb6, 0xe0, 127];
        let extended = [0xfd, 0xe0, 127];
        let private = [0xbd, 0xe0, 127];
        let type_e = [0xf8, 0xe0, 127];
        // 表2-22の非拡張の単一符号化種別。F8は任意PESヘッダーを持たない。
        for stream_id in [0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xfa, 0xfb, 0xfc] {
            let other_direct = [if stream_id == 0xfa { 0xfb } else { 0xfa }, 0xe0, 127];
            for unrelated in [
                audio.as_slice(),
                video.as_slice(),
                auxiliary.as_slice(),
                text.as_slice(),
                extended.as_slice(),
                private.as_slice(),
                type_e.as_slice(),
                other_direct.as_slice(),
            ] {
                for p_std in [None, Some([0x40, 9])] {
                    let pes = system_header_pes(stream_id, &[unrelated], true, None, p_std);
                    assert_shared_pes_validation_all_splits(&pes, true);
                }
            }

            for (scale, size) in [(0xc0, 8), (0xe0, 1)] {
                let same = [stream_id, scale, size];
                for (p_std, invalid) in [
                    (None, false),
                    (Some([0x40, 8]), false),
                    (Some([0x40, 9]), true),
                    (Some([0x60, 1]), false),
                    (Some([0x60, 2]), true),
                ] {
                    let pes = system_header_pes(stream_id, &[&same], true, None, p_std);
                    assert_shared_pes_validation_all_splits(&pes, invalid);
                }
                // 無関係な上限を併記しても同じ符号化種別の上限を救済しない。
                for unrelated in [audio.as_slice(), text.as_slice()] {
                    for entries in [[same.as_slice(), unrelated], [unrelated, same.as_slice()]] {
                        for (p_std, invalid) in [([0x40, 8], false), ([0x40, 9], true)] {
                            let pes =
                                system_header_pes(stream_id, &entries, true, None, Some(p_std));
                            assert_shared_pes_validation_all_splits(&pes, invalid);
                        }
                    }
                }
            }
            // 原形式不明では候補を推測しない。
            let unknown = system_header_pes(stream_id, &[&audio], false, None, Some([0x40, 9]));
            assert_shared_pes_validation_all_splits(&unknown, false);
        }

        // FD一括と非拡張の指定が併記されても互いの上限を流用しない。
        let direct = [0xfa, 0xe0, 127];
        let extension = [0xfd, 0xc0, 8];
        for entries in [
            [direct.as_slice(), extension.as_slice()],
            [extension.as_slice(), direct.as_slice()],
        ] {
            let pes = system_header_pes(0xfd, &entries, true, Some(0x02), Some([0x40, 9]));
            assert_shared_pes_validation_all_splits(&pes, true);
        }
    }

    #[test]
    fn mpeg2_ps_pes_buffer_scale_and_size_match_applicable_bounds() {
        let audio = [0xc1, 0xc0, 8];
        let video = [0xe1, 0xe0, 8];
        let all_audio = [0xb8, 0xc0, 8];
        let all_video = [0xb9, 0xe0, 8];
        let aux_video = [0xb7, 0xc0, 0x11, 0xb6, 0xe0, 8];
        let all_extended = [0xfd, 0xe0, 8];
        // 同じ種別の個別/一括指定、尺度逆および上限直前・一致・超過。
        for (stream_id, extension, scale, entry) in [
            (0xe0, None, 0x6000, video.as_slice()),
            (0xe0, None, 0x6000, all_video.as_slice()),
            (0xc0, None, 0x4000, audio.as_slice()),
            (0xc0, None, 0x4000, all_audio.as_slice()),
            (0xfd, Some(0x10), 0x6000, aux_video.as_slice()),
            (0xfd, Some(0x10), 0x6000, all_video.as_slice()),
            (0xfd, Some(0x10), 0x6000, all_extended.as_slice()),
        ] {
            for (field, invalid) in [
                (scale | 7, false),
                (scale | 8, false),
                (scale | 9, true),
                ((scale ^ 0x2000) | 1, true),
                (scale ^ 0x4000, true),
            ] {
                let pes = system_header_pes(
                    stream_id,
                    &[entry],
                    true,
                    extension,
                    Some((field as u16).to_be_bytes()),
                );
                assert_shared_pes_validation_all_splits(&pes, invalid);
            }
        }

        // FD一括は種別を限定しないため、両尺度の実byte数で比較する。
        // 指定の個数の大小だけでは一致判定が逆転する。
        for (bound, invalid) in [(63, true), (64, false), (65, false)] {
            let entry = [0xfd, 0xc0, bound];
            let pes = system_header_pes(0xfd, &[&entry], true, Some(0x10), Some([0x60, 8]));
            assert_shared_pes_validation_all_splits(&pes, invalid);
        }

        // ES番号の一致や順序を仮定せず、該当し得る最大値までを受理する。
        // 異種の大きな上限が該当種別を救済しないことも確認。
        let audio_small = [0xc2, 0xc0, 2];
        let video_small = [0xe2, 0xe0, 2];
        let aux_small = [0xb7, 0xc0, 0x12, 0xb6, 0xe0, 2];
        let other_large = [0xbd, 0xff, 0xff];
        for (stream_id, extension, scale, small, large) in [
            (0xc0, None, 0x4000, audio_small.as_slice(), audio.as_slice()),
            (0xe0, None, 0x6000, video_small.as_slice(), video.as_slice()),
            (
                0xfd,
                Some(0x10),
                0x6000,
                aux_small.as_slice(),
                aux_video.as_slice(),
            ),
        ] {
            for entries in [
                [small, large, other_large.as_slice()],
                [large, other_large.as_slice(), small],
            ] {
                for (size, invalid) in [(7, false), (8, false), (9, true)] {
                    let pes = system_header_pes(
                        stream_id,
                        &entries,
                        true,
                        extension,
                        Some(((scale | size) as u16).to_be_bytes()),
                    );
                    assert_shared_pes_validation_all_splits(&pes, invalid);
                }
            }
        }

        // 13bit全体を検査し、0byteの容量を本文ありで拒否する。
        for (bound, size, invalid) in [
            (0u16, 0u16, true),
            (0, 1, true),
            (0x200, 0x1ff, false),
            (0x200, 0x200, false),
            (0x200, 0x201, true),
            (0x1fff, 0x1fff, false),
        ] {
            let [high, low] = (0xe000 | bound).to_be_bytes();
            let entry = [0xb9, high, low];
            let pes = system_header_pes(
                0xe0,
                &[&entry],
                true,
                None,
                Some((0x6000 | size).to_be_bytes()),
            );
            assert_shared_pes_validation_all_splits(&pes, invalid);
        }
    }

    #[test]
    fn mpeg2_csps_audio_pes_buffer_respects_absolute_decoder_limit() {
        // §2.7.9のADTS例外まで含めた上限は8976 B。128 B単位なので70は許容、71は超過。
        // headerの宣言上限そのものは実際の入力バッファサイズではない。
        for stream_id in [0xc0, 0xdf] {
            for declared_stream_id in [0xb8, stream_id] {
                let entry = [declared_stream_id, 0xdf, 0xff];
                for csps in [false, true] {
                    for original_mpeg2 in [false, true] {
                        for packet_rate_restriction in [false, true] {
                            for (p_std, exceeds) in [
                                (None, false),
                                (Some([0x40, 70]), false),
                                (Some([0x40, 71]), true),
                                (Some([0x5f, 0xff]), true),
                            ] {
                                let mut pes = system_header_pes(
                                    stream_id,
                                    &[&entry],
                                    original_mpeg2,
                                    None,
                                    p_std,
                                );
                                let system = pes
                                    .windows(4)
                                    .position(|bytes| bytes == [0, 0, 1, 0xbb])
                                    .unwrap();
                                pes[system + 9] |= u8::from(csps);
                                pes[system + 11] |= u8::from(packet_rate_restriction) << 7;
                                assert_shared_pes_validation_all_splits(
                                    &pes,
                                    csps && original_mpeg2 && exceeds,
                                );
                            }
                        }
                    }
                }
            }
        }

        // CSPSでも種別を確定できないprivate streamやcodec依存の映像上限は推定しない。
        for (stream_id, entry, p_std) in [
            (0xbd, [0xbd, 0xdf, 0xff], [0x40, 71]),
            (0xe0, [0xe0, 0xff, 0xff], [0x60, 71]),
        ] {
            let mut pes = system_header_pes(stream_id, &[&entry], true, None, Some(p_std));
            let system = pes
                .windows(4)
                .position(|bytes| bytes == [0, 0, 1, 0xbb])
                .unwrap();
            pes[system + 9] |= 1;
            assert_shared_pes_validation_all_splits(&pes, false);
        }
    }

    #[test]
    fn mpeg2_ps_pes_buffer_controls_preserve_unknown_origin_and_optional_header() {
        let mpeg1 = [0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0, 3];
        let mpeg2 = [0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 7, 0xf8];
        let mpeg1_system = [
            mpeg1.as_slice(),
            &[
                0, 0, 1, 0xbb, 0, 9, 0x80, 0, 3, 0, 0x20, 0xff, 0xc0, 0xc0, 1,
            ],
        ]
        .concat();
        for (stream_id, extension, scale) in [
            (0xe0, None, 0x60),
            (0xc0, None, 0x40),
            (0xfd, Some(0x10), 0x60),
        ] {
            for (pack, sequence, known_mpeg2) in [
                (None, None, false),
                (None, Some(0x80), true),
                (Some(mpeg2.as_slice()), Some(0x80), true),
                (Some(mpeg2.as_slice()), None, false),
                (Some(mpeg1_system.as_slice()), Some(0xc0), false),
            ] {
                for (field, invalid) in [
                    (Some([scale, 9]), false),
                    (Some([scale ^ 0x20, 9]), known_mpeg2),
                    (Some([scale ^ 0x40, 9]), true),
                    (None, false),
                ] {
                    let pes = pes_with_pack_fields(stream_id, pack, sequence, field, extension);
                    assert_shared_pes_validation_all_splits(&pes, invalid);
                }
            }
            // system headerがあってもsequence counterなしでは原PSの明示がない。
            let pes = system_header_pes(stream_id, &[], false, extension, Some([scale ^ 0x20, 9]));
            assert_shared_pes_validation_all_splits(&pes, false);
        }

        // private/種別不明は原PS以外やsystem headerなしで尺度・上限を推定しない。
        for (stream_id, extension) in [(0xbd, None), (0xfd, Some(0x40)), (0xfd, None)] {
            for scale in [0x40, 0x60] {
                for (pack, sequence) in [
                    (None, None),
                    (None, Some(0x80)),
                    (Some(mpeg2.as_slice()), Some(0x80)),
                    (Some(mpeg1_system.as_slice()), Some(0xc0)),
                ] {
                    let pes = pes_with_pack_fields(
                        stream_id,
                        pack,
                        sequence,
                        Some([scale, 9]),
                        extension,
                    );
                    assert_shared_pes_validation_all_splits(&pes, false);
                }
                let pes = system_header_pes(stream_id, &[], false, extension, Some([scale, 9]));
                assert_shared_pes_validation_all_splits(&pes, false);
            }
        }
    }

    #[test]
    fn mpeg2_ps_unknown_stream_pes_buffer_requires_sufficient_candidate() {
        // private/種別不明の原ES番号とcodecは推定しない。どちらの尺度も許容する。
        let private_128 = [0xbd, 0xc0, 8];
        let private_1024 = [0xbd, 0xe0, 1];
        let extended_128 = [0xb7, 0xc0, 0x40, 0xb6, 0xc0, 8];
        let extended_1024 = [0xb7, 0xc0, 0x40, 0xb6, 0xe0, 1];
        let other_128 = [0xc0, 0xc0, 8];
        let other_1024 = [0xe0, 0xe0, 1];
        let aggregate = [0xfd, 0xc0, 8];
        for (stream_id, extension) in [(0xbd, None), (0xfd, Some(0x40)), (0xfd, None)] {
            for entry in [
                private_128.as_slice(),
                private_1024.as_slice(),
                extended_128.as_slice(),
                extended_1024.as_slice(),
                other_128.as_slice(),
                other_1024.as_slice(),
                aggregate.as_slice(),
            ] {
                for (field, invalid) in [
                    ([0x40, 7], false),
                    ([0x40, 8], false),
                    ([0x40, 9], true),
                    ([0x60, 0], true),
                    ([0x60, 1], false),
                    ([0x60, 2], true),
                    ([0x80, 1], true),
                ] {
                    let pes = system_header_pes(stream_id, &[entry], true, extension, Some(field));
                    assert_shared_pes_validation_all_splits(&pes, invalid);
                }
            }

            // 実byte数の最大を順序に依存せず選ぶ。128byte単位の個数が大きくても
            // 1024byte単位の指定が大きい場合、およびその逆を確認。
            let small_128 = [0xbd, 0xc0, 15];
            let large_1024 = [0xfd, 0xe0, 2];
            let large_128 = [0xbd, 0xc0, 17];
            for (entries, max_128) in [
                ([small_128.as_slice(), large_1024.as_slice()], 16),
                ([large_128.as_slice(), large_1024.as_slice()], 17),
            ] {
                for entries in [entries, [entries[1], entries[0]]] {
                    for (field, invalid) in [
                        ([0x40, max_128 - 1], false),
                        ([0x40, max_128], false),
                        ([0x40, max_128 + 1], true),
                        ([0x60, 2], false),
                        ([0x60, 3], true),
                    ] {
                        let pes =
                            system_header_pes(stream_id, &entries, true, extension, Some(field));
                        assert_shared_pes_validation_all_splits(&pes, invalid);
                    }
                }
            }

            // 任意欄がなくても本文には正の容量が可能な指定が必要。
            for (entries, field, invalid) in [
                (vec![], None, true),
                (vec![], Some([0x40, 0]), true),
                (vec![], Some([0x60, 1]), true),
                (vec![[0xbd, 0xc0, 0]], Some([0x40, 0]), true),
                (vec![[0xbd, 0xe0, 0]], Some([0x60, 0]), true),
                (vec![[0xbd, 0xc0, 0]], Some([0x40, 1]), true),
                (vec![[0xbd, 0xe0, 0]], Some([0x60, 1]), true),
            ] {
                let entries: Vec<_> = entries.iter().map(|entry| entry.as_slice()).collect();
                let pes = system_header_pes(stream_id, &entries, true, extension, field);
                assert_shared_pes_validation_all_splits(&pes, invalid);
            }
        }
    }

    fn assert_shared_pes_validation_with_empty_body(
        mut pes: Vec<u8>,
        invalid: bool,
        empty_invalid: bool,
    ) {
        assert_shared_pes_validation_all_splits(&pes, invalid);
        let payload_offset = 9 + usize::from(pes[8]);
        pes.truncate(payload_offset);
        pes[4..6].copy_from_slice(&((payload_offset - 6) as u16).to_be_bytes());
        for split in std::iter::once(None).chain((1..pes.len()).map(Some)) {
            for prior in [false, true] {
                assert_shared_pes_validation(&pes, split, prior, empty_invalid, false);
            }
        }
    }

    #[test]
    fn mpeg2_ps_unknown_candidates_respect_video_bound() {
        // 原ESが不明でも、video_bound=0の映像は空本文だけに使用できる。
        for (stream_id, extension) in [(0xbd, None), (0xfd, Some(0x40)), (0xfd, None)] {
            for video in [
                &[0xe0, 0xe0, 2][..],
                &[0xb9, 0xe0, 2],
                &[0xb7, 0xc0, 0x10, 0xb6, 0xe0, 2],
                &[0xb7, 0xc0, 0x1f, 0xb6, 0xe0, 2],
            ] {
                for p_std in [None, Some([0x40, 8])] {
                    let mut pes = system_header_pes(stream_id, &[video], true, extension, p_std);
                    pes[40] &= 0xe0;
                    assert_shared_pes_validation_with_empty_body(pes, true, false);
                }
                let pes = system_header_pes(stream_id, &[video], true, extension, Some([0x60, 1]));
                assert_shared_pes_validation_all_splits(&pes, false);

                for (other, p_std, invalid) in [
                    ([0xbd, 0xc0, 0], None, true),
                    ([0xbd, 0xc0, 4], None, false),
                    ([0xbd, 0xc0, 4], Some([0x40, 8]), true),
                    ([0xbd, 0xc0, 8], Some([0x40, 8]), false),
                ] {
                    for entries in [[video, other.as_slice()], [other.as_slice(), video]] {
                        let mut pes =
                            system_header_pes(stream_id, &entries, true, extension, p_std);
                        pes[40] &= 0xe0;
                        if invalid {
                            assert_shared_pes_validation_with_empty_body(pes, true, false);
                        } else {
                            assert_shared_pes_validation_all_splits(&pes, false);
                        }
                    }
                }
            }

            // FD一括指定は補助映像以外も覆う。原形式が明示されなければ制約を推定しない。
            let mut pes = system_header_pes(
                stream_id,
                &[&[0xfd, 0xc0, 80]],
                true,
                extension,
                Some([0x40, 71]),
            );
            pes[39] |= 1;
            pes[40] &= 0xe0;
            assert_shared_pes_validation_all_splits(&pes, false);
            let mut pes = system_header_pes(
                stream_id,
                &[&[0xb9, 0xe0, 10]],
                false,
                extension,
                Some([0x40, 71]),
            );
            pes[39] |= 1;
            pes[40] &= 0xe0;
            assert_shared_pes_validation_all_splits(&pes, false);
        }
    }

    #[test]
    fn mpeg2_ps_unknown_candidates_respect_csps_audio_capacity() {
        // 音声の宣言上限80自体は許容。実容量はCSPSの絶対上限以下でなければならない。
        for (stream_id, extension) in [(0xbd, None), (0xfd, Some(0x40)), (0xfd, None)] {
            for audio_id in [0xc0, 0xb8] {
                let audio = [audio_id, 0xc0, 80];
                for (csps, p_std, invalid) in [
                    (true, None, false),
                    (true, Some([0x40, 70]), false),
                    (true, Some([0x40, 71]), true),
                    (false, Some([0x40, 71]), false),
                ] {
                    let mut pes = system_header_pes(stream_id, &[&audio], true, extension, p_std);
                    pes[39] = (pes[39] & !1) | u8::from(csps);
                    if invalid {
                        // 音声しか候補がなければ、空本文でも明示された実容量が矛盾する。
                        assert_shared_pes_validation_with_empty_body(pes, true, true);
                    } else {
                        assert_shared_pes_validation_all_splits(&pes, false);
                    }
                }
                for (other, invalid) in [
                    ([0xbd, 0xc0, 70], true),
                    ([0xbd, 0xc0, 80], false),
                    ([0xfd, 0xc0, 80], false),
                ] {
                    for entries in [
                        [audio.as_slice(), other.as_slice()],
                        [other.as_slice(), audio.as_slice()],
                    ] {
                        let mut pes = system_header_pes(
                            stream_id,
                            &entries,
                            true,
                            extension,
                            Some([0x40, 71]),
                        );
                        pes[39] |= 1;
                        assert_shared_pes_validation_all_splits(&pes, invalid);
                    }
                }

                // 音声容量と映像の存在制約を同時に満たせる候補が必要。
                let video = [0xe0, 0xe0, 10];
                let ample = [0xbd, 0xc0, 80];
                for (entries, video_active, invalid) in [
                    (vec![audio.as_slice(), video.as_slice()], false, true),
                    (vec![audio.as_slice(), video.as_slice()], true, false),
                    (
                        vec![audio.as_slice(), video.as_slice(), ample.as_slice()],
                        false,
                        false,
                    ),
                ] {
                    let mut pes =
                        system_header_pes(stream_id, &entries, true, extension, Some([0x40, 71]));
                    pes[39] |= 1;
                    pes[40] = (pes[40] & 0xe0) | u8::from(video_active);
                    if invalid {
                        assert_shared_pes_validation_with_empty_body(pes, true, false);
                    } else {
                        assert_shared_pes_validation_all_splits(&pes, false);
                    }
                }
            }
        }
    }

    #[test]
    fn mpeg2_ps_zero_buffer_capacity_distinguishes_empty_and_nonempty_es() {
        let mpeg2 = [0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 7, 0xf8];
        let mpeg1 = [0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0, 3];
        // 音声、映像、補助映像、既知/不明の拡張とprivateの両尺度を照合する。
        for (stream_id, extension, scale, declared) in [
            (0xc0, None, 0x40, 0xb8),
            (0xe0, None, 0x60, 0xb9),
            (0xfd, Some(0x10), 0x60, 0xb9),
            (0xfd, Some(0x1f), 0x60, 0xfd),
            (0xfd, Some(0x02), 0x40, 0xfd),
            (0xfa, None, 0x40, 0xfa),
            (0xfd, Some(0x40), 0x40, 0xfd),
            (0xfd, Some(0x40), 0x60, 0xfd),
            (0xbd, None, 0x40, 0xbd),
            (0xbd, None, 0x60, 0xbd),
        ] {
            let check = |pes: Vec<u8>, invalid: bool| {
                assert_shared_pes_validation_all_splits(&pes, invalid);
                let mut empty = pes;
                let payload_offset = 9 + usize::from(empty[8]);
                empty.truncate(payload_offset);
                empty[4..6].copy_from_slice(&((payload_offset - 6) as u16).to_be_bytes());
                for split in std::iter::once(None).chain((1..empty.len()).map(Some)) {
                    for prior in [false, true] {
                        assert_shared_pes_validation(&empty, split, prior, false, false);
                    }
                }
            };
            // headerだけ、または原形式識別子だけでも同一PES内の入力容量は確定する。
            for (pack, sequence, known_mpeg2) in [
                (None, Some(0x80), true),
                (Some(mpeg2.as_slice()), Some(0x80), true),
                (Some(mpeg2.as_slice()), None, false),
                (None, None, false),
                (Some(mpeg1.as_slice()), Some(0xc0), false),
            ] {
                for size in [0, 1] {
                    check(
                        pes_with_pack_fields(
                            stream_id,
                            pack,
                            sequence,
                            Some([scale, size]),
                            extension,
                        ),
                        known_mpeg2 && size == 0,
                    );
                }
            }
            for sequence in [false, true] {
                for (bound, actual) in [
                    (0, None),
                    (0, Some(0)),
                    (1, None),
                    (1, Some(0)),
                    (1, Some(1)),
                ] {
                    let entry = [declared, scale | 0x80, bound];
                    check(
                        system_header_pes(
                            stream_id,
                            &[&entry],
                            sequence,
                            extension,
                            actual.map(|size| [scale, size]),
                        ),
                        sequence && (bound == 0 || actual == Some(0)),
                    );
                }
            }
        }
        // 同種の別ES番号に正の容量があれば、0の候補だけで本文を拒否しない。
        for (stream_id, scale, zero, positive) in
            [(0xc0, 0x40, 0xc1, 0xc2), (0xe0, 0x60, 0xe1, 0xe2)]
        {
            let zero = [zero, scale | 0x80, 0];
            let positive = [positive, scale | 0x80, 1];
            for entries in [
                [zero.as_slice(), positive.as_slice()],
                [positive.as_slice(), zero.as_slice()],
            ] {
                for field in [None, Some([scale, 1])] {
                    let pes = system_header_pes(stream_id, &entries, true, None, field);
                    assert_shared_pes_validation_all_splits(&pes, false);
                }
            }
        }
    }

    #[test]
    fn ancillary_outer_buffer_is_not_an_original_es_capacity() {
        let check = |mut pes: Vec<u8>, invalid: bool| {
            let payload_offset = 9 + usize::from(pes[8]);
            // §2.4.3.8: 元のpadding packetの先頭3byteのprefixだけを除く。
            pes[payload_offset..].copy_from_slice(&[0xbe, 0, 2, 0xff, 0xff]);
            for pts_present in [true, false] {
                if !pts_present {
                    pes.drain(9..14);
                    pes[7] &= !0x80;
                    pes[8] -= 5;
                    let packet_length = (pes.len() - 6) as u16;
                    pes[4..6].copy_from_slice(&packet_length.to_be_bytes());
                }
                for split in std::iter::once(None).chain((1..pes.len()).map(Some)) {
                    for prior in [false, true] {
                        assert_shared_pes_validation(&pes, split, prior, invalid, false);
                    }
                }
            }
        };
        // 原PSの音声・映像・privateの上限値・尺度にかかわらず外側の正しい構文を受理する。
        // 0、宣言値未満/一致/超過、13bit全体、任意欄なし、固定bit違反を確認する。
        for (stream_id, bound_scale) in [
            (0xc0, 0xc0),
            (0xe0, 0xe0),
            (0xbd, 0xc0),
            (0xbd, 0xe0),
            (0xbe, 0xc0),
            (0xbe, 0xe0),
        ] {
            for bound in [0, 32] {
                let entry = [stream_id, bound_scale, bound];
                for scale in [0x40, 0x60] {
                    for (field, invalid) in [
                        (None, false),
                        (Some([scale, 0]), false),
                        (Some([scale, 31]), false),
                        (Some([scale, 32]), false),
                        (Some([scale, 33]), false),
                        (Some([scale | 0x1f, 0xff]), false),
                        (Some([scale ^ 0x40, 33]), true),
                        (Some([scale ^ 0x80, 33]), true),
                    ] {
                        if field.is_none() && scale != 0x40 {
                            continue;
                        }
                        check(
                            system_header_pes(0xf9, &[&entry], true, None, field),
                            invalid,
                        );
                    }
                }
            }
        }
        for scale in [0xc0, 0xe0] {
            check(
                system_header_pes(0xf9, &[&[0xbe, scale, 127]], true, None, None),
                false,
            );
        }
        let audio = [0xc0, 0xc0, 32];
        let private = [0xbd, 0xe0, 1];
        for entries in [
            [audio.as_slice(), private.as_slice()],
            [private.as_slice(), audio.as_slice()],
        ] {
            for sequence in [false, true] {
                check(
                    system_header_pes(0xf9, &entries, sequence, None, Some([0x7f, 0xff])),
                    false,
                );
            }
        }
        // 同一PES内のsystem headerにES指定がない場合も、補助packet本文をESと見なさない。
        // pack自体または原形式識別子なし、MPEG-1由来でも同じ欄の構文検査を維持する。
        let mpeg1 = [0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0, 3];
        let mpeg2 = [0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 0, 0, 7, 0xf8];
        for scale in [0x40, 0x60] {
            for (field, invalid) in [
                (None, false),
                (Some([scale, 0]), false),
                (Some([scale | 0x1f, 0xff]), false),
                (Some([scale ^ 0x40, 33]), true),
            ] {
                if field.is_none() && scale != 0x40 {
                    continue;
                }
                check(system_header_pes(0xf9, &[], true, None, field), invalid);
                for (pack, sequence) in [
                    (None, None),
                    (None, Some(0x80)),
                    (Some(mpeg2.as_slice()), Some(0x80)),
                    (Some(mpeg2.as_slice()), None),
                    (Some(mpeg1.as_slice()), Some(0xc0)),
                ] {
                    check(
                        pes_with_pack_fields(0xf9, pack, sequence, field, None),
                        invalid,
                    );
                }
            }
        }
        // F9の意味検査を省略しても、pack/system headerやsequence counterの構文は検査する。
        let mut pes = system_header_pes(0xf9, &[&[0xc0, 0xc0, 32]], true, None, Some([0x40, 33]));
        for idx in [20, 36, 45] {
            let mut malformed = pes.clone();
            malformed[idx] ^= 0x80;
            check(malformed, true);
        }
        // MPEG-2 packとMPEG-1原形式の不一致。
        pes[46] ^= 0x40;
        check(pes, true);
    }

    #[test]
    fn mpeg2_ps_video_payload_requires_nonzero_video_bound() {
        let video = [0xe0, 0xe0, 8];
        let all_video = [0xb9, 0xe0, 8];
        let aux_video = [0xb7, 0xc0, 0x11, 0xb6, 0xe0, 8];
        let all_extended = [0xfd, 0xe0, 8];
        for (stream_id, extension, entry, sequence) in [
            (0xe0, None, all_video.as_slice(), true),
            (0xe0, None, video.as_slice(), true),
            (0xef, None, video.as_slice(), true),
            (0xfd, Some(0x10), all_video.as_slice(), true),
            (0xfd, Some(0x1f), aux_video.as_slice(), true),
            (0xfd, Some(0x10), all_extended.as_slice(), true),
            (0xe0, None, all_video.as_slice(), false),
            (0xfd, Some(0x10), all_extended.as_slice(), false),
        ] {
            for p_std in [None, Some([0x60, 8])] {
                for bound in [0, 1, 16, 17] {
                    let mut pes =
                        system_header_pes(stream_id, &[entry], sequence, extension, p_std);
                    // fixture: system_header()先頭30、video_boundはmarkerに続く下位5bit。
                    pes[40] = (pes[40] & 0xe0) | bound;
                    let invalid = bound > 16 || (sequence && bound == 0);
                    assert_shared_pes_validation_all_splits(&pes, invalid);
                }
            }
        }
        // video_bound=0は非映像/種別不明で有効。audio_boundもC0のcodec不明では0を拒まない。
        for (stream_id, extension, entry, p_std) in [
            (0xc0, None, [0xb8, 0xc0, 8], [0x40, 8]),
            (0xbd, None, [0xbd, 0xc0, 8], [0x40, 8]),
            (0xfd, Some(0x40), [0xfd, 0xc0, 8], [0x40, 8]),
        ] {
            let mut pes = system_header_pes(stream_id, &[&entry], true, extension, Some(p_std));
            pes[39] &= 0x03;
            pes[40] &= 0xe0;
            assert_shared_pes_validation_all_splits(&pes, false);
        }
        let mpeg1_system = [
            &[0, 0, 1, 0xba, 0x21, 0, 1, 0, 1, 0x80, 0, 3][..],
            &[
                0, 0, 1, 0xbb, 0, 9, 0x80, 0, 3, 0, 0x20, 0xff, 0xe0, 0xe0, 8,
            ],
        ]
        .concat();
        let pes =
            pes_with_pack_fields(0xe0, Some(&mpeg1_system), Some(0xc0), Some([0x60, 8]), None);
        assert_shared_pes_validation_all_splits(&pes, false);
    }

    #[test]
    fn mpeg2_ps_zero_video_bound_distinguishes_empty_and_nonempty_payload() {
        use crate::ts_core::{parse_pes_header_at_boundary, PesHeaderParseStatus};
        for (stream_id, extension) in [(0xe0, None), (0xfd, Some(0x10))] {
            // video_bound=0、宣言上限0、実容量0は共通の空本文判定を使う。
            for (bound, actual, zero_video_bound) in [
                (8, Some([0x60, 8]), true),
                (0, None, false),
                (8, Some([0x60, 0]), false),
            ] {
                let mut pes =
                    system_header_pes(stream_id, &[&[0xb9, 0xe0, bound]], true, extension, actual);
                if zero_video_bound {
                    pes[40] &= 0xe0;
                }
                let payload_offset = 9 + usize::from(pes[8]);
                // 宣言長から空が確定する有界PESはFMQ、PTSを維持し、SC索引は生成しない。
                let mut empty = pes[..payload_offset].to_vec();
                empty[4..6].copy_from_slice(&((payload_offset - 6) as u16).to_be_bytes());
                for split in std::iter::once(None).chain((1..empty.len()).map(Some)) {
                    for prior in [false, true] {
                        assert_shared_pes_validation(&empty, split, prior, false, false);
                    }
                }
                if stream_id == 0xe0 {
                    // 無界映像PESを同じ条件で試し、先頭本文byteが到着して初めて拒否する。
                    pes[4..6].fill(0);
                    let header = &pes[..payload_offset];
                    assert!(matches!(
                        parse_pes_header_at_boundary(header, false),
                        PesHeaderParseStatus::Incomplete
                    ));
                    assert!(matches!(
                        parse_pes_header_at_boundary(header, true),
                        PesHeaderParseStatus::Complete(_)
                    ));
                    assert!(matches!(
                        parse_pes_header_at_boundary(&pes[..payload_offset + 1], false),
                        PesHeaderParseStatus::Malformed(PesHeaderError::OptionalFields)
                    ));
                    assert_shared_pes_validation_all_splits(&pes, true);
                }
            }
        }
    }

    #[test]
    fn mpeg2_ps_empty_unbounded_pes_completes_at_next_start() {
        let mut empty = system_header_pes(0xe0, &[&[0xb9, 0xe0, 8]], true, None, Some([0x60, 8]));
        empty[40] &= 0xe0;
        empty[4..6].fill(0);
        empty.truncate(9 + usize::from(empty[8]));
        let next = video_sequence_pes(96_000);
        let origin = TsInputOrigin::frontend(1);
        for split in std::iter::once(None).chain((1..empty.len()).map(Some)) {
            let mut demux = record_index_demux(
                Some(FilterOpenType::TsPes),
                DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                RECORD_SC_TYPE_SC,
                1 << 3,
            );
            let mut input = if let Some(split) = split {
                vec![
                    exact_pes_ts(0x100, 0, true, false, &empty[..split]),
                    exact_pes_ts(0x100, 1, false, false, &empty[split..]),
                ]
            } else {
                vec![exact_pes_ts(0x100, 0, true, false, &empty)]
            };
            for ts in &input {
                let report = demux.push_ts_packet_from_origin(ts, origin);
                assert!(report.generated_events.iter().all(|event| !matches!(
                    event,
                    PipelineGeneratedEvent::PesPacketReady { .. }
                        | PipelineGeneratedEvent::RecordIndex { .. }
                )));
            }
            input.push(exact_pes_ts(0x100, input.len() as u8, true, false, &next));
            let report = demux.push_ts_packet_from_origin(input.last().unwrap(), origin);
            let mut pes_packets = Vec::new();
            let mut starts = Vec::new();
            let mut sequence = Vec::new();
            for event in report.generated_events {
                match event {
                    PipelineGeneratedEvent::PesPacketReady {
                        filter_id: 73,
                        packet,
                        ..
                    } => pes_packets.push(packet.raw_bytes),
                    PipelineGeneratedEvent::RecordIndex {
                        filter_id: 74,
                        data,
                    } => {
                        if data.ts_index_mask == DEMUX_TS_INDEX_PAYLOAD_UNIT_START {
                            starts.push((data.byte_number, data.pts));
                        } else if data.ts_index_mask == 0 {
                            sequence.push(data.pts);
                        }
                    }
                    _ => {}
                }
            }
            assert_eq!(pes_packets, [empty.clone(), next.clone()]);
            assert_eq!(
                demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                [empty.as_slice(), next.as_slice()].concat()
            );
            assert_eq!(
                starts,
                [(0, 90_000), (((input.len() - 1) * 188) as i64, 96_000)]
            );
            assert_eq!(sequence, [96_000]);
            assert_eq!(
                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                input.concat()
            );
        }
    }

    #[test]
    fn system_header_extended_video_bound_scale_matches_stream_type() {
        for (extension, video) in [(0x10, true), (0x1f, true), (0x40, false)] {
            for scale in [0xc0, 0xe0] {
                let entry = [0xb7, 0xc0, extension, 0xb6, scale, 1];
                let pes = system_header_pes(0xe0, &[&entry], false, None, None);
                assert_shared_pes_validation_all_splits(&pes, video && scale == 0xc0);
            }
        }
    }

    #[test]
    fn system_header_bounds_are_unique_in_shared_pes_validation() {
        let audio = [0xc0, 0xc0, 1];
        let other_audio = [0xc1, 0xc0, 1];
        let all_audio = [0xb8, 0xc0, 1];
        let video = [0xe0, 0xe0, 1];
        let other_video = [0xe1, 0xe0, 1];
        let all_video = [0xb9, 0xe0, 1];
        let extended = [0xb7, 0xc0, 0x10, 0xb6, 0xe0, 1];
        let other_extended = [0xb7, 0xc0, 0x11, 0xb6, 0xe0, 1];
        let all_extended = [0xfd, 0xe0, 1];
        let cases: &[(&[u8], &[u8], bool)] = &[
            (&audio, &audio, true),
            (&audio, &other_audio, false),
            (&video, &video, true),
            (&video, &other_video, false),
            (&audio, &all_audio, true),
            (&video, &all_video, true),
            (&extended, &extended, true),
            (&extended, &other_extended, false),
            (&extended, &all_extended, true),
            (&extended, &all_video, true),
            (&audio, &all_video, false),
            (&video, &all_audio, false),
            (&all_audio, &all_video, false),
            (&all_audio, &all_audio, true),
            (&all_video, &all_video, true),
            (&all_extended, &all_extended, true),
        ];
        for &(a, b, invalid) in cases {
            for (first, second) in std::iter::once((a, b)).chain((a != b).then_some((b, a))) {
                let pes = system_header_pes(0xe0, &[first, second], false, None, None);
                for split in [
                    None,
                    Some(14),
                    Some(9 + usize::from(pes[8])),
                    Some(pes.len() - 1),
                ] {
                    for prior in [false, true] {
                        assert_shared_pes_validation(&pes, split, prior, invalid, true);
                    }
                }
            }
        }
    }

    #[test]
    fn private_data_boundary_is_checked_without_removing_valid_body() {
        for (tail, body_prefix, invalid) in [
            ([0, 0], [1, 0x55], true),
            ([0x55, 0], [0, 1], true),
            ([0, 0], [0x55, 0], false),
            ([0x55, 0], [0, 0], false),
            ([0x55, 0x55], [0, 0], false),
        ] {
            let mut optional = pts_field(90_000).to_vec();
            optional.push(0x8e);
            optional.extend_from_slice(&[0x55; 14]);
            optional.extend_from_slice(&tail);
            let mut body = body_prefix.to_vec();
            if !invalid && body_prefix == [0, 0] {
                // 保留した本文先頭byteそのものが開始符号の位置となる。
                body.extend_from_slice(&[1, 0xb3, 0x55]);
            } else {
                body.extend_from_slice(&[0, 0, 1, 0xb3, 0x55]);
            }
            let mut pes = vec![
                0,
                0,
                1,
                0xe0,
                0,
                (3 + optional.len() + body.len()) as u8,
                0x80,
                0x81,
                optional.len() as u8,
            ];
            pes.extend_from_slice(&optional);
            pes.extend_from_slice(&body);
            for split in [
                None,
                Some(14),
                Some(9 + optional.len()),
                Some(10 + optional.len()),
            ] {
                for prior in [false, true] {
                    assert_shared_pes_validation(&pes, split, prior, invalid, true);
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum RawAncestorOperation {
        Flush,
        Remove,
        StopStart,
        StopFlushStart,
    }

    fn raw_ancestor_test_demux(
        kind: FilterOpenType,
        pid: i32,
        depth: i32,
        section_config: Option<crate::config::SectionRuntimeConfig>,
    ) -> DemuxRuntime {
        let mut demux = DemuxRuntime::new(1, 1);
        for id in [73, 74] {
            demux
                .register_filter(open_filter_runtime_with_queue(id, 1, kind, None))
                .unwrap();
            demux
                .configure_filter_runtime_with_full_config(
                    id,
                    FilterPipelineConfig {
                        tpid: Some(pid),
                        raw: false,
                        record_index: None,
                    },
                    None,
                    section_config.clone(),
                )
                .unwrap();
            demux.start_filter_runtime(id).unwrap();
        }
        for layer in 0..depth {
            connect_raw_source_for_stop_test(
                &mut demux,
                83 + layer,
                if layer == 0 { 73 } else { 82 + layer },
                pid,
            );
        }
        // 同一PIDでも別のRaw枝は境界の対象にならない。
        connect_raw_source_for_stop_test(&mut demux, 90, 74, pid);
        demux
    }

    fn apply_raw_ancestor_test_operation(
        demux: &mut DemuxRuntime,
        top: i32,
        operation: RawAncestorOperation,
    ) {
        match operation {
            RawAncestorOperation::Flush => demux.flush_filter_runtime(top).unwrap(),
            RawAncestorOperation::Remove => {
                demux.remove_filter(top).unwrap();
            }
            RawAncestorOperation::StopStart | RawAncestorOperation::StopFlushStart => {
                demux.stop_filter_runtime(top).unwrap();
                if operation == RawAncestorOperation::StopFlushStart {
                    demux.flush_filter_runtime(top).unwrap();
                }
                demux.start_filter_runtime(top).unwrap();
            }
        }
    }

    #[test]
    fn raw_ancestor_boundary_clears_pending_pes_and_fmq_only_in_affected_branch() {
        let a = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 1, 2, 3];
        let b = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 4, 5, 6];
        let c = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 7, 8, 9];
        let packet = |cc, pes: &[u8]| exact_pes_ts(0x100, cc, true, false, pes);
        let pending = packet(4, &a);
        let next = packet(5, &b);
        let last = packet(6, &c);
        for depth in 1..=3 {
            for operation in [
                RawAncestorOperation::Flush,
                RawAncestorOperation::Remove,
                RawAncestorOperation::StopStart,
            ] {
                for replay in [false, true] {
                    for playback in [None, Some(87)] {
                        let explicit_boundary = operation != RawAncestorOperation::StopStart;
                        let mut demux =
                            raw_ancestor_test_demux(FilterOpenType::TsPes, 0x100, depth, None);
                        for id in [73, 74] {
                            demux
                                .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(24))
                                .unwrap();
                        }
                        if let Some(id) = playback {
                            start_record_test_playback(&mut demux, id);
                        }
                        let feed = |demux: &mut DemuxRuntime, packet: &[u8; 188]| {
                            let mut delivered = [Vec::new(), Vec::new()];
                            for event in feed_test_input(demux, playback, packet) {
                                if let PipelineGeneratedEvent::PesPacketReady {
                                    filter_id,
                                    packet,
                                    ..
                                } = event
                                {
                                    delivered[usize::try_from(filter_id - 73).unwrap()]
                                        .push(packet.raw_bytes);
                                }
                            }
                            delivered
                        };
                        assert!(feed(&mut demux, &pending).iter().all(Vec::is_empty));
                        let top = 82 + depth;
                        apply_raw_ancestor_test_operation(&mut demux, top, operation);
                        for raw in 83..=top {
                            if demux.filter(raw).is_some() {
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(raw).unwrap(),
                                    if explicit_boundary {
                                        &[][..]
                                    } else {
                                        pending.as_slice()
                                    },
                                    "depth={depth} operation={operation:?} raw={raw}"
                                );
                            }
                        }
                        assert_eq!(demux.read_filter_fmq_bytes_for_test(90).unwrap(), pending);
                        if replay {
                            assert!(feed(&mut demux, &pending).iter().all(Vec::is_empty));
                        }
                        let ab = vec![a.to_vec(), b.to_vec()];
                        assert_eq!(
                            feed(&mut demux, &next),
                            [
                                if explicit_boundary && !replay {
                                    vec![]
                                } else {
                                    ab.clone()
                                },
                                ab
                            ],
                            "depth={depth} operation={operation:?} replay={replay}"
                        );
                        assert_eq!(
                            feed(&mut demux, &last),
                            [
                                if explicit_boundary && !replay {
                                    vec![b.to_vec(), c.to_vec()]
                                } else {
                                    vec![]
                                },
                                vec![]
                            ]
                        );
                        assert_eq!(
                            demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                            if explicit_boundary && !replay {
                                [b, c].concat()
                            } else {
                                [a, b, c].concat()
                            }
                        );
                        assert_eq!(
                            demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                            [a, b, c].concat()
                        );
                    }
                }
            }
        }
    }

    fn section_table_test_pat(version: u8, number: u8) -> Vec<u8> {
        let mut pat = vec![
            0,
            0xb0,
            13,
            0x12,
            0x34,
            0xc1 | (version << 1),
            number,
            1,
            0,
            1,
            0xe1,
            0,
        ];
        let crc = crate::sections::crc32_mpeg(&pat);
        pat.extend(crc.to_be_bytes());
        pat
    }

    fn section_table_test_config() -> crate::config::SectionRuntimeConfig {
        use crate::config::{SectionCondition, SectionConditionKind, SectionRuntimeConfig};
        SectionRuntimeConfig {
            check_crc: true,
            repeat: false,
            length_field_bits: 12,
            condition: SectionCondition {
                kind: SectionConditionKind::TableInfo,
                filter: vec![0],
                mask: vec![0xff],
                mode: vec![0],
                table_id: Some(0),
                version: None,
            },
        }
    }

    #[test]
    fn table_info_same_settings_preserves_target_changed_settings_and_flush_reset_it() {
        let v3_0 = section_table_test_pat(3, 0);
        let v3_1 = section_table_test_pat(3, 1);
        let v4_0 = section_table_test_pat(4, 0);
        let v4_1 = section_table_test_pat(4, 1);
        let packet =
            |cc, section: &[u8]| exact_pes_ts(0, cc, true, false, &[&[0], section].concat());
        #[derive(Clone, Copy, Debug)]
        enum Boundary {
            Same,
            Changed,
            Flush,
        }
        for boundary in [Boundary::Same, Boundary::Changed, Boundary::Flush] {
            let mut demux = DemuxRuntime::new(1, 1);
            let id = 74;
            demux
                .register_filter(open_filter_runtime_with_queue(
                    id,
                    1,
                    FilterOpenType::TsSection,
                    None,
                ))
                .unwrap();
            let configure = |demux: &mut DemuxRuntime, changed| {
                let mut section = section_table_test_config();
                if changed {
                    section.check_crc = false;
                }
                FilterConfigureTxn::new(id)
                    .configure_with_pes_stream_id(
                        demux,
                        PipelineOpenKind::Section,
                        FilterPipelineConfig {
                            tpid: Some(0),
                            raw: false,
                            record_index: None,
                        },
                        None,
                        Some(section),
                    )
                    .1
                    .unwrap()
            };
            configure(&mut demux, false);
            demux.start_filter_runtime(id).unwrap();
            feed_test_input(&mut demux, None, &packet(0, &v3_0));
            assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), v3_0);
            demux.stop_filter_runtime(id).unwrap();
            if matches!(boundary, Boundary::Flush) {
                demux.flush_filter_runtime(id).unwrap();
            }
            let changed = matches!(boundary, Boundary::Changed);
            assert_eq!(
                configure(&mut demux, changed),
                if changed {
                    FilterConfigureOutcome::Committed
                } else {
                    FilterConfigureOutcome::Noop
                }
            );
            demux.start_filter_runtime(id).unwrap();
            for (cc, section) in [(1, &v4_0), (2, &v4_1), (3, &v3_1)] {
                feed_test_input(&mut demux, None, &packet(cc, section));
                let same = matches!(boundary, Boundary::Same);
                let expected = if (same && cc == 3) || (!same && cc != 3) {
                    section.as_slice()
                } else {
                    &[]
                };
                assert_eq!(
                    demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                    expected,
                    "boundary={boundary:?} cc={cc}"
                );
            }
        }
    }

    #[test]
    fn rollback_retains_section_table_target_invalidation_independent_of_sibling_config() {
        let v3_0 = section_table_test_pat(3, 0);
        let v3_1 = section_table_test_pat(3, 1);
        let v4_0 = section_table_test_pat(4, 0);
        let v4_1 = section_table_test_pat(4, 1);
        let packet =
            |cc, section: &[u8]| exact_pes_ts(0, cc, true, false, &[&[0], section].concat());
        for depth in 0..=2 {
            for old in [None, Some(87)] {
                let other = if old.is_none() { Some(87) } else { None };
                for (switch, pid) in [(false, 0), (true, 0), (true, 1)] {
                    for completed in [false, true] {
                        for stopped in [false, true] {
                            for changed_pcr in [false, true] {
                                let mut demux = DemuxRuntime::new(1, 1);
                                demux
                                    .register_filter(open_filter_runtime_with_queue(
                                        74,
                                        1,
                                        FilterOpenType::TsSection,
                                        None,
                                    ))
                                    .unwrap();
                                demux
                                    .configure_filter_runtime_with_full_config(
                                        74,
                                        FilterPipelineConfig {
                                            tpid: Some(0),
                                            raw: false,
                                            record_index: None,
                                        },
                                        None,
                                        Some(section_table_test_config()),
                                    )
                                    .unwrap();
                                demux.start_filter_runtime(74).unwrap();
                                for layer in 0..depth {
                                    connect_raw_source_for_stop_test(
                                        &mut demux,
                                        83 + layer,
                                        if layer == 0 { 74 } else { 82 + layer },
                                        0,
                                    );
                                }
                                demux
                                    .register_filter(open_filter_runtime_with_queue(
                                        75,
                                        1,
                                        FilterOpenType::TsVideo,
                                        None,
                                    ))
                                    .unwrap();
                                // 停止Sectionの試験でもPlayback入力を消費する別の視聴Filter。
                                demux
                                    .configure_filter_runtime(
                                        75,
                                        FilterPipelineConfig {
                                            tpid: Some(0x100),
                                            raw: false,
                                            record_index: None,
                                        },
                                    )
                                    .unwrap();
                                demux.start_filter_runtime(75).unwrap();
                                start_record_test_playback(&mut demux, 87);
                                // 両originの対象PID・無関係PIDの空のCC状態を先に作る。
                                for origin in [old, other] {
                                    for p in [0, 1] {
                                        feed_test_input(
                                            &mut demux,
                                            origin,
                                            &pcr_packet(p, 0, 90_000),
                                        );
                                    }
                                }
                                feed_test_input(&mut demux, old, &packet(0, &v3_0));
                                assert_eq!(demux.read_filter_fmq_bytes_for_test(74).unwrap(), v3_0);
                                if completed {
                                    feed_test_input(&mut demux, old, &packet(1, &v3_1));
                                    assert_eq!(
                                        demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                                        v3_1
                                    );
                                }
                                let last_cc = u8::from(completed);
                                // 再送候補の失効を保存前に済ませ、保存後には組立/CC差が生じない条件を作る。
                                feed_test_input(&mut demux, old, &pcr_packet(0, last_cc, 90_000));
                                if stopped {
                                    demux.stop_filter_runtime(74).unwrap();
                                }
                                let before = demux.filter_snapshot(74).unwrap();
                                let old_video = demux.filter_snapshot(75).unwrap();
                                let prior = demux.pipeline().clone();
                                let token = demux
                                    .rollback_token_from_typed_request(
                                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                                    )
                                    .unwrap();
                                demux
                                    .configure_filter_av_stream_type(
                                        75,
                                        AvStreamTypeConfig {
                                            kind: AvStreamKind::Video,
                                            stream_type: 5,
                                        },
                                    )
                                    .unwrap();
                                feed_test_input(
                                    &mut demux,
                                    if switch { other } else { old },
                                    &pcr_packet(
                                        pid,
                                        last_cc,
                                        if changed_pcr { 180_000 } else { 90_000 },
                                    ),
                                );
                                let invalidated = switch && pid == 0 && !completed;
                                let live = demux.filter_snapshot(74).unwrap();
                                let current_video = demux.filter_snapshot(75).unwrap();
                                assert_ne!(old_video, current_video);
                                assert_eq!(live != before,invalidated,"depth={depth} old={old:?} switch={switch} pid={pid} completed={completed} stopped={stopped}");
                                if depth == 0 {
                                    assert!(demux
                                        .pipeline()
                                        .same_input_history_for_rollback(&prior));
                                }
                                let result = demux.restore_from_rollback_request(
                                    DemuxRuntimeRollbackRestoreRequest::new(token),
                                );
                                if depth != 0 && pid == 0 {
                                    // Rawの実配送が新たに確定しているため異なる設定への復元は不可。
                                    assert_eq!(
                                        result.unwrap_err().error().kind,
                                        DemuxRuntimeErrorKind::InvalidState
                                    );
                                } else {
                                    result.unwrap();
                                }
                                assert_eq!(demux.filter_snapshot(74).unwrap(), live);
                                assert_eq!(
                                    demux.filter_snapshot(75).unwrap(),
                                    if depth != 0 && pid == 0 {
                                        current_video
                                    } else {
                                        old_video
                                    }
                                );
                                if stopped {
                                    demux.start_filter_runtime(74).unwrap();
                                }
                                let mut cc = last_cc;
                                for (data, expect) in [
                                    (&v4_0, invalidated),
                                    (&v4_1, invalidated),
                                    (&v3_1, !completed && !invalidated),
                                ] {
                                    cc = (cc + 1) & 0xf;
                                    // 元のoriginで再開する。古いtargetならv4だけ拒否されるため検出できる。
                                    feed_test_input(&mut demux, old, &packet(cc, data));
                                    assert_eq!(demux.read_filter_fmq_bytes_for_test(74).unwrap(),if expect {data.as_slice()}else{&[][..]},"depth={depth} old={old:?} switch={switch} pid={pid} completed={completed} stopped={stopped} pcr={changed_pcr} cc={cc}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn raw_ancestor_boundary_resets_section_table_target_only_in_affected_branch() {
        let v3_0 = section_table_test_pat(3, 0);
        let v3_1 = section_table_test_pat(3, 1);
        let v4_0 = section_table_test_pat(4, 0);
        let v4_1 = section_table_test_pat(4, 1);
        let packet =
            |cc, section: &[u8]| exact_pes_ts(0, cc, true, false, &[&[0], section].concat());
        for depth in 1..=3 {
            for operation in [
                RawAncestorOperation::Flush,
                RawAncestorOperation::Remove,
                RawAncestorOperation::StopStart,
            ] {
                for playback in [None, Some(87)] {
                    let explicit_boundary = operation != RawAncestorOperation::StopStart;
                    let mut demux = raw_ancestor_test_demux(
                        FilterOpenType::TsSection,
                        0,
                        depth,
                        Some(section_table_test_config()),
                    );
                    if let Some(id) = playback {
                        start_record_test_playback(&mut demux, id);
                    }
                    feed_test_input(&mut demux, playback, &packet(4, &v3_0));
                    for id in [73, 74] {
                        assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), v3_0);
                    }
                    apply_raw_ancestor_test_operation(&mut demux, 82 + depth, operation);
                    for (cc, data, expected_affected, expected_other) in [
                        (5, &v4_0, explicit_boundary, false),
                        (6, &v4_1, explicit_boundary, false),
                        (7, &v3_1, !explicit_boundary, true),
                    ] {
                        feed_test_input(&mut demux, playback, &packet(cc, data));
                        assert_eq!(
                            demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                            if expected_affected {
                                data.as_slice()
                            } else {
                                &[][..]
                            },
                            "depth={depth} operation={operation:?} cc={cc}"
                        );
                        assert_eq!(
                            demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                            if expected_other {
                                data.as_slice()
                            } else {
                                &[][..]
                            }
                        );
                    }
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum PlaybackTableBoundary {
        Flush,
        StoppedFlush,
        RemoveReopen,
        InternalPlaybackOriginSwitch,
        InternalFrontendOriginSwitch,
        FrontendBind,
        StopStart,
        Reconfigure,
        InternalUnusedDvrFlush,
    }

    #[test]
    fn playback_origin_and_stream_boundaries_distinguish_section_oneshot_completion() {
        use crate::config::SectionConditionKind;
        use PlaybackTableBoundary::*;
        let v3_0 = section_table_test_pat(3, 0);
        let v3_1 = section_table_test_pat(3, 1);
        let v4_0 = section_table_test_pat(4, 0);
        let v4_1 = section_table_test_pat(4, 1);
        let packet =
            |cc, section: &[u8]| exact_pes_ts(0, cc, true, false, &[&[0], section].concat());
        let mut bits_config = section_table_test_config();
        bits_config.condition.kind = SectionConditionKind::SectionBits;
        bits_config.condition.table_id = None;
        for depth in 0..=3 {
            for operation in [
                Flush,
                StoppedFlush,
                RemoveReopen,
                InternalPlaybackOriginSwitch,
                InternalFrontendOriginSwitch,
                FrontendBind,
                StopStart,
                Reconfigure,
                InternalUnusedDvrFlush,
            ] {
                for (config, complete) in [
                    (section_table_test_config(), false),
                    (section_table_test_config(), true),
                    (bits_config.clone(), true),
                ] {
                    // origin単位の失効とDemux全体のstream boundaryを区別する。
                    let reset = matches!(operation, FrontendBind)
                        || (!complete
                            && matches!(
                                operation,
                                Flush
                                    | StoppedFlush
                                    | RemoveReopen
                                    | InternalPlaybackOriginSwitch
                                    | InternalFrontendOriginSwitch
                            ));
                    let table_info = config.condition.kind == SectionConditionKind::TableInfo;
                    let complete_table = complete && table_info;
                    let mut demux =
                        raw_ancestor_test_demux(FilterOpenType::TsSection, 0, depth, Some(config));
                    start_record_test_playback(&mut demux, 87);
                    feed_record_test_playback(&mut demux, 87, &packet(3, &v3_0));
                    for id in [73, 74] {
                        assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), v3_0);
                    }
                    if complete_table {
                        feed_record_test_playback(&mut demux, 87, &packet(4, &v3_1));
                        for id in [73, 74] {
                            assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), v3_1);
                        }
                    }
                    let mut next_dvr = Some(87);
                    match operation {
                        Flush => demux.flush_dvr_runtime(87).unwrap(),
                        StoppedFlush => {
                            demux.stop_dvr_runtime(87).unwrap();
                            demux.flush_dvr_runtime(87).unwrap();
                            demux.start_dvr_runtime(87).unwrap();
                        }
                        RemoveReopen => {
                            demux.remove_dvr(87).unwrap();
                            start_record_test_playback(&mut demux, 87);
                        }
                        // 公開openDvrのdemux別上限を超える、Demux内部のorigin分離試験。
                        InternalPlaybackOriginSwitch => {
                            demux.stop_dvr_runtime(87).unwrap();
                            start_record_test_playback(&mut demux, 88);
                            next_dvr = Some(88);
                        }
                        // 入力originだけを替える内部試験。公開Frontend接続では下の
                        // TuneStart stream boundaryも確定する。
                        InternalFrontendOriginSwitch => {
                            demux.stop_dvr_runtime(87).unwrap();
                            next_dvr = None;
                        }
                        FrontendBind => {
                            demux.stop_dvr_runtime(87).unwrap();
                            let before = demux.generation();
                            // 公開Frontend接続のDemuxFrontendSourceTxnと同じ型付き
                            // stream boundaryを確定してからFrontend入力を開始する。
                            let report = demux
                                .apply_stream_boundary_from_typed_request(
                                    DemuxStreamBoundaryRequest::new(
                                        PipelineBoundaryReason::TuneStart,
                                    ),
                                )
                                .unwrap();
                            assert_eq!(report.reason, PipelineBoundaryReason::TuneStart);
                            assert_eq!(report.next_generation, DemuxStreamGeneration(before + 1));
                            assert_eq!(demux.generation(), before + 1);
                            next_dvr = None;
                        }
                        StopStart => {
                            demux.stop_dvr_runtime(87).unwrap();
                            demux.start_dvr_runtime(87).unwrap();
                        }
                        Reconfigure => {
                            demux.stop_dvr_runtime(87).unwrap();
                            demux.configure_dvr_runtime(87).unwrap();
                            demux.start_dvr_runtime(87).unwrap();
                        }
                        // 公開上限を超える内部試験。未使用originの失効が現originに
                        // 波及しないことだけを検査する。
                        InternalUnusedDvrFlush => {
                            start_record_test_playback(&mut demux, 88);
                            demux.flush_dvr_runtime(88).unwrap();
                        }
                    }
                    let first_cc = if complete_table { 5 } else { 4 };
                    for (cc, data, deliver) in [
                        (first_cc, &v4_0, reset),
                        (first_cc + 1, &v4_1, reset && table_info),
                        (first_cc + 2, &v3_1, !reset && !complete),
                    ] {
                        feed_test_input(&mut demux, next_dvr, &packet(cc, data));
                        for id in [73, 74] {
                            assert_eq!(
                                demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                                if deliver { data.as_slice() } else { &[][..] },
                                "depth={depth} operation={operation:?} complete={complete} cc={cc} id={id}"
                            );
                        }
                    }
                    // 満了後もFilter自身をflushすれば次のtargetを取得できる。
                    if complete {
                        for id in [73, 74] {
                            demux.flush_filter_runtime(id).unwrap();
                        }
                        feed_test_input(&mut demux, next_dvr, &packet(first_cc + 3, &v4_0));
                        for id in [73, 74] {
                            assert_eq!(
                                demux.read_filter_fmq_bytes_for_test(id).unwrap(), v4_0,
                                "depth={depth} operation={operation:?} complete_table={complete_table} id={id}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn internal_previous_playback_boundary_preserves_current_table_target() {
        let v3_0 = section_table_test_pat(3, 0);
        let v3_1 = section_table_test_pat(3, 1);
        let v4_0 = section_table_test_pat(4, 0);
        let v4_1 = section_table_test_pat(4, 1);
        let packet =
            |cc, section: &[u8]| exact_pes_ts(0, cc, true, false, &[&[0], section].concat());
        for depth in 0..=3 {
            for remove in [false, true] {
                let mut demux = raw_ancestor_test_demux(
                    FilterOpenType::TsSection,
                    0,
                    depth,
                    Some(section_table_test_config()),
                );
                start_record_test_playback(&mut demux, 87);
                feed_record_test_playback(&mut demux, 87, &packet(3, &v4_0));
                for id in [73, 74] {
                    assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), v4_0);
                }
                demux.stop_dvr_runtime(87).unwrap();
                // 公開openDvrでは同一demuxに再生DVRを2個開けない。ここでは
                // Demux内部の旧originだけを失効し、現originを維持することを検査する。
                start_record_test_playback(&mut demux, 88);
                feed_record_test_playback(&mut demux, 88, &packet(4, &v3_0));
                for id in [73, 74] {
                    assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), v3_0);
                }
                if remove {
                    demux.remove_dvr(87).unwrap();
                } else {
                    demux.flush_dvr_runtime(87).unwrap();
                }
                feed_record_test_playback(&mut demux, 88, &packet(5, &v4_1));
                for id in [73, 74] {
                    assert!(demux.read_filter_fmq_bytes_for_test(id).unwrap().is_empty());
                }
                feed_record_test_playback(&mut demux, 88, &packet(6, &v3_1));
                for id in [73, 74] {
                    assert_eq!(
                        demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                        v3_1,
                        "depth={depth} remove={remove} id={id}"
                    );
                }
            }
        }
    }

    #[test]
    fn raw_ancestor_boundary_keeps_failed_leaf_isolated_without_failing_sibling() {
        for (kind, pid, bytes) in [
            (
                FilterOpenType::TsPes,
                0x100,
                vec![0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 1, 2, 3],
            ),
            (
                FilterOpenType::TsSection,
                0x14,
                vec![0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33],
            ),
        ] {
            let section_config = (kind == FilterOpenType::TsSection)
                .then(crate::config::SectionRuntimeConfig::match_all_repeat);
            for depth in 1..=3 {
                for operation in [RawAncestorOperation::Flush, RawAncestorOperation::Remove] {
                    let mut demux =
                        raw_ancestor_test_demux(kind, pid, depth, section_config.clone());
                    demux.stop_filter_runtime(74).unwrap();
                    demux.set_filter_source_non_null(74, 83).1.unwrap();
                    demux.start_filter_runtime(74).unwrap();
                    demux.quarantine_filter_runtime(73).unwrap();
                    assert_eq!(
                        demux.filter(73).unwrap().state(),
                        FilterRuntimeState::Failed
                    );
                    apply_raw_ancestor_test_operation(&mut demux, 82 + depth, operation);
                    assert_eq!(
                        demux.filter(73).unwrap().state(),
                        FilterRuntimeState::Failed
                    );
                    assert_eq!(
                        demux.filter(74).unwrap().state(),
                        FilterRuntimeState::Started
                    );
                    assert_eq!(demux.state(), DemuxRuntimeState::Open);
                    let payload = if kind == FilterOpenType::TsSection {
                        [&[0], bytes.as_slice()].concat()
                    } else {
                        bytes.clone()
                    };
                    feed_test_input(
                        &mut demux,
                        None,
                        &exact_pes_ts(pid as u16, 4, true, false, &payload),
                    );
                    assert_eq!(demux.read_filter_fmq_bytes_for_test(74).unwrap(), bytes);
                    assert!(demux.read_filter_fmq_bytes_for_test(73).unwrap().is_empty());
                }
            }
        }
    }

    #[test]
    fn raw_ancestor_flush_discards_undelivered_record_index() {
        for boundary in [None, Some(83), Some(84)] {
            let mut demux = record_index_demux(
                None,
                DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                RECORD_SC_TYPE_NONE,
                0,
            );
            connect_raw_source_for_stop_test(&mut demux, 84, 74, 0x100);
            connect_raw_source_for_stop_test(&mut demux, 83, 84, 0x100);
            let [first_packet, second_packet, ..] = delayed_record_index_packets();
            let packets = [first_packet, second_packet];
            let origin = TsInputOrigin::frontend(1);
            let first = demux.push_ts_packet_from_origin(&packets[0], origin);
            assert!(!first.generated_events.iter().any(|event| matches!(
                event,
                PipelineGeneratedEvent::RecordIndex { filter_id: 74, .. }
            )));
            if let Some(raw) = boundary {
                demux.flush_filter_runtime(raw).unwrap();
            }
            let second = demux.push_ts_packet_from_origin(&packets[1], origin);
            let indices: Vec<_> = second
                .generated_events
                .iter()
                .filter_map(|event| match event {
                    PipelineGeneratedEvent::RecordIndex {
                        filter_id: 74,
                        data,
                    } => Some((data.byte_number, data.pts)),
                    _ => None,
                })
                .collect();
            if boundary.is_none() {
                assert_eq!(indices, [(0, 90_000), (188, 96_006)]);
            } else {
                assert_eq!(indices, [(188, 96_006)]);
            }
            assert_eq!(
                demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                packets.concat()
            );
        }
    }

    #[test]
    fn raw_ancestor_boundary_preserves_live_sibling_after_record_is_already_drained() {
        use crate::runtime::demux::TEST_PENDING_FILTER_EVENT_CAPACITY;
        use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;
        let capacity = i64::try_from(TEST_PENDING_FILTER_EVENT_CAPACITY).unwrap();
        let delay_bytes = (TEST_PENDING_FILTER_EVENT_CAPACITY + 2) * TS_PACKET_SIZE;
        let mask = DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        for layers in 1..=3 {
            for playback in [None, Some(87)] {
                for boundary in [
                    RawAncestorOperation::Flush,
                    RawAncestorOperation::StopFlushStart,
                    RawAncestorOperation::Remove,
                ] {
                    // 上限ちょうど、1個超過で末端Recordだけ隔離、先にcloseした対照。
                    for (count, close_first) in [
                        (capacity, false),
                        (capacity + 1, false),
                        (capacity + 1, true),
                    ] {
                        let mut demux = record_output_test_demux(
                            layers,
                            playback,
                            mask,
                            RECORD_SC_TYPE_NONE,
                            0,
                        );
                        attach_second_record_test_filter(&mut demux, 76, mask);
                        demux.stop_filter_runtime(76).unwrap();
                        demux.set_filter_source_non_null(76, 72).1.unwrap();
                        demux.start_filter_runtime(76).unwrap();
                        demux
                            .set_filter_delay_hint(
                                74,
                                FilterDelayHint::DataSizeDelayBytes(delay_bytes),
                            )
                            .unwrap();
                        demux
                            .set_filter_delay_hint(76, FilterDelayHint::DataSizeDelayBytes(376))
                            .unwrap();
                        let top = 73 - layers;
                        let packet = |i| record_output_test_ts((i & 15) as u8, &pes, None);
                        let feed = |demux: &mut DemuxRuntime, i| {
                            let ts = packet(i);
                            let events = feed_test_input(demux, playback, &ts);
                            // 容量不足の別要因を除き、全Rawと共有DVRの実FMQを照合する。
                            for raw in top..=73 {
                                if demux.filter(raw).is_some() {
                                    assert_eq!(
                                        demux.read_filter_fmq_bytes_for_test(raw).unwrap(),
                                        ts
                                    );
                                }
                            }
                            assert_eq!(demux.read_record_dvr_queue_bytes_for_test(75).unwrap(), ts);
                            events
                                .into_iter()
                                .filter_map(|event| match event {
                                    PipelineGeneratedEvent::RecordIndex {
                                        filter_id: 76,
                                        data,
                                    } => Some(data.byte_number),
                                    _ => None,
                                })
                                .collect::<Vec<_>>()
                        };
                        let mut before = Vec::new();
                        for i in 0..count {
                            before.extend(feed(&mut demux, i));
                        }
                        assert_eq!(
                            before,
                            (0..(count / 2 * 2)).map(|i| i * 188).collect::<Vec<_>>()
                        );
                        let state = if count > capacity {
                            FilterRuntimeState::Failed
                        } else {
                            FilterRuntimeState::Started
                        };
                        assert_eq!(demux.filter(74).unwrap().state(), state);
                        assert_eq!(
                            demux.filter(76).unwrap().state(),
                            FilterRuntimeState::Started
                        );
                        assert_eq!(demux.state(), DemuxRuntimeState::Open);
                        if close_first {
                            demux.remove_filter(74).unwrap();
                        }
                        apply_raw_ancestor_test_operation(&mut demux, top, boundary);
                        assert_eq!(demux.state(), DemuxRuntimeState::Open);
                        if close_first {
                            assert!(demux.filter(74).is_none());
                        } else {
                            assert_eq!(demux.filter(74).unwrap().state(), state);
                        }
                        assert_eq!(
                            demux.filter(76).unwrap().state(),
                            FilterRuntimeState::Started
                        );
                        assert!(feed(&mut demux, count).is_empty());
                        assert_eq!(
                            feed(&mut demux, count + 1),
                            [count * 188, (count + 1) * 188]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn raw_ancestor_flush_discards_delivery_pending_record_index_and_delay_bytes() {
        for depth in [1, 2, 3] {
            for flush_ancestor in [false, true] {
                let mut demux = record_index_demux(
                    None,
                    DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                    RECORD_SC_TYPE_NONE,
                    0,
                );
                let mut child = 74;
                for raw in 83..83 + depth {
                    connect_raw_source_for_stop_test(&mut demux, raw, child, 0x100);
                    child = raw;
                }
                demux
                    .set_filter_delay_hint(74, FilterDelayHint::DataSizeDelayBytes(376))
                    .unwrap();
                let packets = delayed_record_index_packets();
                let origin = TsInputOrigin::frontend(1);
                let feed = |demux: &mut DemuxRuntime, packet: &[u8]| -> Vec<_> {
                    demux
                        .push_ts_packet_from_origin(packet, origin)
                        .generated_events
                        .into_iter()
                        .filter_map(|event| match event {
                            PipelineGeneratedEvent::RecordIndex {
                                filter_id: 74,
                                data,
                            } => Some((data.byte_number, data.pts)),
                            _ => None,
                        })
                        .collect()
                };
                assert!(feed(&mut demux, &packets[0]).is_empty());
                assert!(feed(&mut demux, &packets[1]).is_empty());
                if flush_ancestor {
                    demux.flush_filter_runtime(child).unwrap();
                }
                let third = feed(&mut demux, &packets[2]);
                let fourth = feed(&mut demux, &packets[3]);
                if flush_ancestor {
                    assert!(third.is_empty());
                    assert_eq!(fourth, [(376, 102_012), (564, 108_018)]);
                } else {
                    assert_eq!(third, [(0, 90_000), (188, 96_006), (376, 102_012)]);
                    assert!(fourth.is_empty());
                }
                assert_eq!(
                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                    packets.concat()
                );
            }
        }
    }

    #[test]
    fn committed_filter_flush_does_not_invalidate_later_record_notifications() {
        let packets = delayed_record_index_packets();
        for depth in [2, 3] {
            for playback in [None, Some(87)] {
                let new_demux = || {
                    record_output_test_demux(
                        depth,
                        playback,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_NONE,
                        0,
                    )
                };
                let mut demux = new_demux();
                let mut other = new_demux();
                let top = 73 - depth;
                demux
                    .set_filter_delay_hint(74, FilterDelayHint::DataSizeDelayBytes(376))
                    .unwrap();
                let before = demux.filter(top).unwrap().generation();
                // 正規flushを2回完了し、世代を連続して進める。
                for expected in [before + 1, before + 2] {
                    let (report, result) =
                        demux.execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(top));
                    result.unwrap();
                    assert_eq!(
                        report.outcome(),
                        Some(&FilterRuntimeOperationOutcome::Committed)
                    );
                    assert!(report.steps().contains(
                        &FilterRuntimeOperationStepOutcome::Succeeded(
                            FilterRuntimeOperationStep::SourceGenerationRefresh,
                        )
                    ));
                    assert_eq!(demux.filter(top).unwrap().generation(), expected);
                    assert_eq!(
                        demux.filter(top + 1).unwrap().snapshot().source,
                        FilterSource::SourceFilter {
                            source_filter_id: top,
                            source_filter_generation: expected,
                        }
                    );
                }

                let indexes = |events: Vec<PipelineGeneratedEvent>| -> Vec<_> {
                    events
                        .into_iter()
                        .filter_map(|event| match event {
                            PipelineGeneratedEvent::RecordIndex {
                                filter_id: 74,
                                data,
                            } => Some((data.byte_number, data.pts)),
                            _ => None,
                        })
                        .collect()
                };
                assert!(indexes(feed_test_input(&mut demux, playback, &packets[1])).is_empty());
                assert_eq!(demux.filter(74).unwrap().snapshot().queued_bytes, 188);
                // 同じID・初期世代の別Demuxでflushを完結しても現Demuxには作用しない。
                let (_, result) =
                    other.execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(top));
                result.unwrap();
                assert_eq!(demux.filter(top).unwrap().generation(), before + 2);
                assert_eq!(demux.filter(74).unwrap().snapshot().queued_bytes, 188);
                assert_eq!(
                    indexes(feed_test_input(&mut demux, playback, &packets[2])),
                    [(0, 96_006), (188, 102_012)]
                );
                assert_eq!(
                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                    packets[1..3].concat()
                );
            }
        }
    }

    #[test]
    fn stream_boundary_keeps_only_own_committed_scrambling_comparison() {
        let mask = DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED | DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED;
        for layers in [0, 2] {
            for (prior, next, expected) in [
                (0, 0, None),
                (0, 2, Some(DEMUX_TS_INDEX_CHANGE_TO_EVEN_SCRAMBLED)),
                (2, 0, Some(DEMUX_TS_INDEX_CHANGE_TO_NOT_SCRAMBLED)),
                (2, 2, None),
            ] {
                let new_demux =
                    || record_output_test_demux(layers, None, mask, RECORD_SC_TYPE_NONE, 0);
                let mut current = new_demux();
                let mut other = new_demux();
                let mut first = raw_ts_packet(0x100, 4, &[1, 2, 3]);
                first[3] |= prior << 6;
                let mut foreign_first = raw_ts_packet(0x100, 4, &[1, 2, 3]);
                foreign_first[3] |= (2 - prior) << 6;
                let _ = current.push_ts_packet_from_origin(&first, TsInputOrigin::frontend(1));
                let _ =
                    other.push_ts_packet_from_origin(&foreign_first, TsInputOrigin::frontend(1));
                let request = DemuxStreamBoundaryRequest::new(PipelineBoundaryReason::TuneStart);
                let generation = current.generation();
                let report = current
                    .apply_stream_boundary_from_typed_request(request)
                    .unwrap();
                assert_eq!(
                    report.next_generation,
                    DemuxStreamGeneration(generation + 1)
                );
                // 別Demuxでも同じIDの境界を確定するが、比較値はそれぞれの録画に由来する。
                other
                    .apply_stream_boundary_from_typed_request(DemuxStreamBoundaryRequest::new(
                        PipelineBoundaryReason::TuneStart,
                    ))
                    .unwrap();
                let mut next_packet = raw_ts_packet(0x100, 5, &[4, 5, 6]);
                next_packet[3] |= next << 6;
                let events: Vec<_> = current
                    .push_ts_packet_from_origin(&next_packet, TsInputOrigin::frontend(2))
                    .generated_events
                    .into_iter()
                    .filter_map(|event| match event {
                        PipelineGeneratedEvent::RecordIndex {
                            filter_id: 74,
                            data,
                        } => Some((data.byte_number, data.ts_index_mask)),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    events,
                    expected
                        .map(|mask| (188, mask))
                        .into_iter()
                        .collect::<Vec<_>>()
                );
                assert_eq!(
                    current.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                    [first, next_packet].concat()
                );
            }
        }
    }

    #[test]
    fn private_data_lookahead_ends_at_own_pes_boundary() {
        let origin = TsInputOrigin::frontend(1);
        let previous = [0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0x55];
        let next = video_sequence_pes(90_000);
        for (unbounded, interrupted) in [(false, false), (false, true), (true, false)] {
            for first_body in [&[][..], &[0][..]] {
                for prior in [false, true] {
                    let mut optional = pts_field(45_000).to_vec();
                    optional.push(0x8e);
                    optional.extend_from_slice(&[0x55; 15]);
                    optional.push(0);
                    let length = if unbounded {
                        0
                    } else {
                        (3 + optional.len() + first_body.len() + usize::from(interrupted) * 4) as u8
                    };
                    let mut short =
                        vec![0, 0, 1, 0xe0, 0, length, 0x80, 0x81, optional.len() as u8];
                    short.extend_from_slice(&optional);
                    short.extend_from_slice(first_body);
                    let mut demux = record_index_demux(
                        Some(FilterOpenType::TsPes),
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_SC,
                        1 << 3,
                    );
                    let mut input = Vec::new();
                    if prior {
                        input.push(exact_pes_ts(0x100, 0, true, false, &previous));
                    }
                    let cc = u8::from(prior);
                    input.push(exact_pes_ts(0x100, cc, true, false, &short));
                    input.push(exact_pes_ts(0x100, cc + 1, true, false, &next));
                    let mut packets = Vec::new();
                    let mut starts = Vec::new();
                    let mut sequence = Vec::new();
                    let mut interrupted_count = 0;
                    for ts in &input {
                        let report = demux.push_ts_packet_from_origin(ts, origin);
                        interrupted_count += report
                            .diagnostics
                            .iter()
                            .filter(|diagnostic| {
                                matches!(diagnostic, PipelineDiagnostic::PesAssemblerDrop {
                                filter_id: 73,
                                reason: PesDropReason::InterruptedPes {
                                    discarded_pts_90khz: Some(45_000), discarded_payload,
                                }, ..
                            } if *discarded_payload != first_body.is_empty())
                            })
                            .count();
                        for event in report.generated_events {
                            match event {
                                PipelineGeneratedEvent::PesPacketReady {
                                    filter_id: 73,
                                    packet,
                                    ..
                                } => packets.push(packet.raw_bytes),
                                PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } if data.ts_index_mask == DEMUX_TS_INDEX_PAYLOAD_UNIT_START => {
                                    starts.push(data.pts)
                                }
                                PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } if data.sc_index_mask_bits == 1 << 3 => sequence.push(data),
                                _ => {}
                            }
                        }
                    }
                    let mut expected = Vec::new();
                    if prior {
                        expected.push(previous.to_vec());
                    }
                    if !interrupted {
                        expected.push(short);
                    }
                    expected.push(next.clone());
                    assert_eq!(interrupted_count, usize::from(interrupted));
                    assert_eq!(
                        packets, expected,
                        "unbounded={unbounded}, first_body={first_body:?}, prior={prior}"
                    );
                    assert_eq!(
                        demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                        expected.concat()
                    );
                    assert_eq!(
                        starts,
                        if prior {
                            vec![-1, 45_000, 90_000]
                        } else {
                            vec![45_000, 90_000]
                        }
                    );
                    assert_eq!(sequence.len(), 1);
                    assert_eq!(sequence[0].pts, 90_000);
                    if interrupted {
                        assert_eq!(
                            sequence[0].byte_number,
                            ((input.len() - 1) * 188 + 183) as i64
                        );
                    }
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        input.concat()
                    );
                }
            }
        }
    }

    #[test]
    fn clear_pes_index_survives_scrambled_next_start() {
        let origin = TsInputOrigin::frontend(1);
        let next = video_sequence_pes(90_000);
        for unbounded in [false, true] {
            for last_private_byte in [0, 0x55] {
                for scrambling in [0, 2, 3] {
                    let mut optional = pts_field(45_000).to_vec();
                    optional.push(0x8e);
                    optional.extend_from_slice(&[0x55; 15]);
                    optional.push(last_private_byte);
                    let length = if unbounded {
                        0
                    } else {
                        (3 + optional.len() + 1) as u8
                    };
                    let mut short =
                        vec![0, 0, 1, 0xe0, 0, length, 0x80, 0x81, optional.len() as u8];
                    short.extend_from_slice(&optional);
                    short.push(0);
                    let first = exact_pes_ts(0x100, 0, true, false, &short);
                    let mut second = exact_pes_ts(0x100, 1, true, false, &next);
                    second[3] |= scrambling << 6;
                    let input = [first, second];
                    let mut demux = record_index_demux(
                        None,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_SC,
                        1 << 3,
                    );
                    let mut starts = Vec::new();
                    let mut sequences = Vec::new();
                    for ts in &input {
                        for event in demux
                            .push_ts_packet_from_origin(ts, origin)
                            .generated_events
                        {
                            if let PipelineGeneratedEvent::RecordIndex {
                                filter_id: 74,
                                data,
                            } = event
                            {
                                if data.ts_index_mask == DEMUX_TS_INDEX_PAYLOAD_UNIT_START {
                                    starts.push((data.byte_number, data.pts));
                                } else if data.sc_index_mask_bits == 1 << 3 {
                                    sequences.push(data.pts);
                                }
                            }
                        }
                    }
                    assert_eq!(
                        starts,
                        vec![
                            (0, 45_000),
                            (188, if scrambling == 0 { 90_000 } else { -1 })
                        ]
                    );
                    assert_eq!(
                        sequences,
                        if scrambling == 0 {
                            vec![90_000]
                        } else {
                            vec![]
                        }
                    );
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        input.concat()
                    );
                }
            }
        }
    }

    #[test]
    fn completed_clear_video_index_is_emitted_before_next_pes() {
        let origin = TsInputOrigin::frontend(1);
        let mut first = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5];
        first.extend_from_slice(&pts_field(90_000));
        first.extend_from_slice(&[0, 0, 1, 0x26, 1]);
        for bounded in [false, true] {
            for stream_id in [0xe0, 0xe1] {
                for scrambling in [0, 2, 3] {
                    let mut short = vec![
                        0,
                        0,
                        1,
                        0xe0,
                        0,
                        if bounded { 21 } else { 0 },
                        0x80,
                        1,
                        17,
                        0x8e,
                    ];
                    short.extend_from_slice(&[0x55; 15]);
                    short.extend_from_slice(&[0, 0]);
                    let next = [0, 0, 1, stream_id, 0, 4, 0x80, 0, 0, 0x55];
                    let mut third = exact_pes_ts(0x100, 2, true, false, &next);
                    third[3] |= scrambling << 6;
                    let input = [
                        exact_pes_ts(0x100, 0, true, false, &first),
                        exact_pes_ts(0x100, 1, true, false, &short),
                        third,
                    ];
                    let mut demux = record_index_demux(
                        None,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_SC_HEVC,
                        HEVC_SC_IDR_W_RADL,
                    );
                    let mut indexes = Vec::new();
                    for ts in &input {
                        for event in demux
                            .push_ts_packet_from_origin(ts, origin)
                            .generated_events
                        {
                            if let PipelineGeneratedEvent::RecordIndex {
                                filter_id: 74,
                                data,
                            } = event
                            {
                                if data.sc_index_mask_bits == HEVC_SC_IDR_W_RADL {
                                    indexes.push((data.byte_number, data.pts));
                                }
                            }
                        }
                    }
                    assert_eq!(indexes, vec![(183, -1)]);
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        input.concat()
                    );
                }
            }
        }
    }

    #[test]
    fn continuation_bytes_only_complete_the_pending_section() {
        let origin = TsInputOrigin::frontend(1);
        let old = [0x70, 0x70, 5, 0xe8, 1, 0x10, 0x20, 0x30];
        let unannounced = [0x70, 0x70, 5, 0xe8, 2, 0x11, 0x22, 0x33];
        let new = [0x70, 0x70, 5, 0xe8, 3, 0x12, 0x23, 0x34];
        for raw in [false, true] {
            for pusi in [false, true] {
                for split in [1, 2, 5] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    let id = 73;
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            id,
                            1,
                            FilterOpenType::TsSection,
                            None,
                        ))
                        .unwrap();
                    demux
                        .configure_filter_runtime(
                            id,
                            FilterPipelineConfig {
                                tpid: Some(0x14),
                                raw,
                                record_index: None,
                            },
                        )
                        .unwrap();
                    demux.start_filter_runtime(id).unwrap();
                    let first = [&[0], &old[..split]].concat();
                    let _ = demux.push_ts_packet_from_origin(
                        &exact_pes_ts(0x14, 0, true, false, &first),
                        origin,
                    );
                    let continuation = [&old[split..], unannounced.as_slice()].concat();
                    let payload = if pusi {
                        [
                            &[continuation.len() as u8],
                            continuation.as_slice(),
                            new.as_slice(),
                        ]
                        .concat()
                    } else {
                        continuation
                    };
                    let report = demux.push_ts_packet_from_origin(
                        &exact_pes_ts(0x14, 1, pusi, false, &payload),
                        origin,
                    );
                    let completed: Vec<_> = report
                        .generated_events
                        .iter()
                        .filter_map(|event| match event {
                            PipelineGeneratedEvent::SectionPayloadReady {
                                filter_id,
                                bytes,
                                ..
                            } if *filter_id == id => Some(bytes.as_slice()),
                            _ => None,
                        })
                        .collect();
                    let expected = if pusi {
                        vec![old.as_slice(), new.as_slice()]
                    } else {
                        vec![old.as_slice()]
                    };
                    assert_eq!(completed, expected);
                    assert_eq!(
                        demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                        expected.concat()
                    );
                }
            }
        }
    }

    #[test]
    fn record_pusi_index_uses_pts_from_non_av_pes_headers() {
        let origin = TsInputOrigin::frontend(1);
        // H.222.0表2-22の既存判定から抜けていた割当済みstream_id。
        for stream_id in [0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf9, 0xfa, 0xfb, 0xfc] {
            for split in [false, true] {
                for invalid in [false, true] {
                    let mut demux = record_index_demux(
                        None,
                        DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                        RECORD_SC_TYPE_NONE,
                        0,
                    );

                    let mut pes = vec![0, 0, 1, stream_id, 0, 9, 0x80, 0x80, 5];
                    pes.extend_from_slice(&pts_field(90_000));
                    if invalid {
                        pes[11] &= !1;
                    }
                    pes.push(0x55);
                    let input = if split {
                        vec![
                            exact_pes_ts(0x100, 0, true, false, &pes[..10]),
                            exact_pes_ts(0x100, 1, false, false, &pes[10..]),
                        ]
                    } else {
                        vec![exact_pes_ts(0x100, 0, true, false, &pes)]
                    };
                    let mut indices = Vec::new();
                    for (packet_index, packet) in input.iter().enumerate() {
                        let report = demux.push_ts_packet_from_origin(packet, origin);
                        let events: Vec<_> = report
                            .generated_events
                            .into_iter()
                            .filter_map(|event| match event {
                                PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } => Some(data),
                                _ => None,
                            })
                            .collect();
                        if split && packet_index == 0 {
                            assert!(events.is_empty());
                        }
                        indices.extend(events);
                    }
                    assert_eq!(indices.len(), 1);
                    assert_eq!(indices[0].byte_number, 0);
                    assert_eq!(indices[0].ts_index_mask, DEMUX_TS_INDEX_PAYLOAD_UNIT_START);
                    assert_eq!(
                        indices[0].pts,
                        if invalid { -1 } else { 90_000 },
                        "stream_id={stream_id:#x}, split={split}, invalid={invalid}"
                    );
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                        input.concat()
                    );
                }
            }
        }
    }

    #[test]
    fn invalid_adaptation_length_is_not_committed_to_record_or_raw_output() {
        let origin = TsInputOrigin::frontend(1);
        let mut demux = record_index_demux(
            Some(FilterOpenType::TsRaw),
            DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            RECORD_SC_TYPE_NONE,
            0,
        );
        let packet = |afc: u8, len: u8, cc: u8| {
            let mut p = raw_ts_packet(0x100, cc, &[0x55]);
            p[1] &= !0x40;
            p[3] = (afc << 4) | cc;
            p[4] = len;
            p[5] = 0;
            p
        };
        for (afc, len) in [(3, 183), (2, 182), (2, 0), (3, 184), (2, 184)] {
            let report = demux.push_ts_packet_from_origin(&packet(afc, len, 0), origin);
            assert_eq!(report.accepted_packets, 0);
            assert_eq!(report.malformed_packets, 1);
        }
        let valid = [packet(2, 183, 0), packet(3, 0, 0), packet(3, 182, 1)];
        for p in &valid {
            assert_eq!(
                demux.push_ts_packet_from_origin(p, origin).accepted_packets,
                1
            );
        }
        let next = raw_ts_packet(0x100, 2, &[0x44]);
        let report = demux.push_ts_packet_from_origin(&next, origin);
        assert!(report.generated_events.iter().any(|event| matches!(event,PipelineGeneratedEvent::RecordIndex{filter_id:74,data} if data.byte_number== (valid.len()*next.len()) as i64)));
        let expected = [valid[0], valid[1], valid[2], next].concat();
        assert_eq!(demux.read_filter_fmq_bytes_for_test(73).unwrap(), expected);
        assert_eq!(
            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
            expected
        );
    }

    // 既存の直結試験に、同じ下流filterをRaw経由で接続する条件を追加する。
    fn connect_raw_source_for_stop_test(
        demux: &mut DemuxRuntime,
        source: i32,
        sink: i32,
        pid: i32,
    ) {
        demux
            .register_filter(open_filter_runtime_with_queue(
                source,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        assert_eq!(
            demux
                .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                    source,
                    FilterConfig {
                        open_type: FilterOpenType::TsRaw,
                        tpid: pid,
                        kind: FilterConfigKind::TsRaw,
                    },
                ))
                .1
                .unwrap(),
            FilterConfigureOutcome::Committed
        );
        demux.stop_filter_runtime(sink).unwrap();
        demux.set_filter_source_non_null(sink, source).1.unwrap();
        demux.start_filter_runtime(source).unwrap();
        demux.start_filter_runtime(sink).unwrap();
    }

    fn start_wildcard_pes_filter_for_test(demux: &mut DemuxRuntime, id: i32, pid: i32) {
        demux
            .register_filter(open_filter_runtime_with_queue(
                id,
                1,
                FilterOpenType::TsPes,
                None,
            ))
            .unwrap();
        assert_eq!(
            demux
                .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                    id,
                    FilterConfig {
                        open_type: FilterOpenType::TsPes,
                        tpid: pid,
                        kind: FilterConfigKind::TsPes(PesSettings {
                            stream_id: PES_STREAM_ID_WILDCARD,
                            raw: false
                        }),
                    },
                ))
                .1
                .unwrap(),
            FilterConfigureOutcome::Committed
        );
        demux
            .start_filter_runtime_from_typed_request(FilterRuntimeOperationRequest::new(id))
            .unwrap();
    }

    #[test]
    fn raw_output_candidate_preserved_until_matching_input_skipped_or_raw_closed() {
        for close_sink in [false, true] {
            for playback in [None, Some(87)] {
                for collision in [false, true] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    let pid = 0x100;
                    if let Some(id) = playback {
                        start_record_test_playback(&mut demux, id);
                    }
                    let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];

                    start_wildcard_pes_filter_for_test(&mut demux, 73, pid);
                    connect_raw_source_for_stop_test(&mut demux, 72, 73, pid);
                    let output = TsInputOrigin::SourceFilter {
                        source_filter_id: 72,
                        source_filter_generation: demux.filter(72).unwrap().generation(),
                    };
                    demux.stop_filter_runtime(73).unwrap();
                    let first = exact_pes_ts(pid as u16, 0, true, false, &pes);
                    feed_test_input(&mut demux, playback, &first);
                    let origin = demux.pipeline().raw_output_upstream_origin(output).unwrap();
                    match playback {
                        Some(id) => assert!(
                            matches!(origin, TsInputOrigin::PlaybackDvr { dvr_id, .. } if dvr_id == id)
                        ),
                        None => assert_eq!(origin, TsInputOrigin::frontend(1)),
                    }
                    let sink = if close_sink {
                        demux
                            .remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(
                                73,
                            ))
                            .unwrap();
                        start_wildcard_pes_filter_for_test(&mut demux, 76, pid);
                        demux.stop_filter_runtime(76).unwrap();
                        76
                    } else {
                        demux
                            .disconnect_filter_source_from_typed_request(
                                FilterSourceDisconnectRequest::new(73),
                            )
                            .1
                            .unwrap();
                        73
                    };
                    // 別PIDでは対象枝の観測を省いていない。
                    feed_test_input(
                        &mut demux,
                        playback,
                        &exact_pes_ts(0x101, 1, true, false, &pes),
                    );
                    assert_eq!(
                        demux.pipeline().raw_output_upstream_origin(output),
                        Some(origin)
                    );
                    demux
                        .set_filter_source_non_null_from_typed_request(
                            FilterSourceConnectRequest::new(sink, 72),
                        )
                        .1
                        .unwrap();
                    demux.start_filter_runtime(sink).unwrap();
                    if collision {
                        // 同じCCでも本文が異なる入力は再送ではない。履歴消失による誤配送を検出する。
                        let mut different = pes;
                        different[9] = 0x54;
                        feed_test_input(
                            &mut demux,
                            playback,
                            &exact_pes_ts(pid as u16, 0, true, false, &different),
                        );
                        assert!(demux
                            .read_filter_fmq_bytes_for_test(sink)
                            .unwrap()
                            .is_empty());
                    } else {
                        // 旧TSを受理していない再接続先だけが合法な再送を初回配送に使う。
                        feed_test_input(&mut demux, playback, &first);
                        assert_eq!(demux.read_filter_fmq_bytes_for_test(sink).unwrap(), pes);
                    }
                    demux.stop_filter_runtime(sink).unwrap();
                    demux
                        .disconnect_filter_source_from_typed_request(
                            FilterSourceDisconnectRequest::new(sink),
                        )
                        .1
                        .unwrap();
                    assert_eq!(
                        demux.pipeline().raw_output_upstream_origin(output),
                        Some(origin)
                    );
                    demux
                        .remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(72))
                        .unwrap();
                    // 最後の子を外した後に入力を観測しないままcloseしても履歴を残さない。
                    assert_eq!(demux.pipeline().raw_output_upstream_origin(output), None);
                }
            }
        }
    }

    #[test]
    fn raw_output_history_released_on_committed_reconfigure_without_children() {
        for close_sink in [false, true] {
            for stopped_sink in [false, true] {
                for playback in [None, Some(87)] {
                    let mut demux = DemuxRuntime::new(1, 1);
                    if let Some(id) = playback {
                        start_record_test_playback(&mut demux, id);
                    }
                    let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
                    let mut pid = 0x100;
                    let config = |tpid| {
                        FilterRuntimeConfigureRequest::new(
                            72,
                            FilterConfig {
                                open_type: FilterOpenType::TsRaw,
                                tpid,
                                kind: FilterConfigKind::TsRaw,
                            },
                        )
                    };
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            72,
                            1,
                            FilterOpenType::TsRaw,
                            None,
                        ))
                        .unwrap();
                    assert_eq!(
                        demux
                            .configure_filter_runtime_with_typed_request(config(pid))
                            .1
                            .unwrap(),
                        FilterConfigureOutcome::Committed
                    );
                    let mut retired = Vec::new();
                    let mut residual_at_commit = 0;
                    for i in 0..64 {
                        let sink = 100 + i;
                        start_wildcard_pes_filter_for_test(&mut demux, sink, pid);
                        demux.stop_filter_runtime(sink).unwrap();
                        demux.set_filter_source_non_null(sink, 72).1.unwrap();
                        demux.start_filter_runtime(72).unwrap();
                        if !stopped_sink {
                            demux.start_filter_runtime(sink).unwrap();
                        }
                        let old_generation = demux.filter(72).unwrap().generation();
                        let output = TsInputOrigin::SourceFilter {
                            source_filter_id: 72,
                            source_filter_generation: old_generation,
                        };
                        feed_test_input(
                            &mut demux,
                            playback,
                            &exact_pes_ts(pid as u16, ((i / 2) % 16) as u8, true, false, &pes),
                        );
                        let origin = demux.pipeline().raw_output_upstream_origin(output).unwrap();
                        match playback {
                            Some(id) => assert!(
                                matches!(origin, TsInputOrigin::PlaybackDvr { dvr_id, .. } if dvr_id == id)
                            ),
                            None => assert_eq!(origin, TsInputOrigin::frontend(1)),
                        }
                        if !stopped_sink {
                            demux.stop_filter_runtime(sink).unwrap();
                        }
                        if !close_sink {
                            demux
                                .disconnect_filter_source_from_typed_request(
                                    FilterSourceDisconnectRequest::new(sink),
                                )
                                .1
                                .unwrap();
                        } else {
                            demux
                                .remove_filter_from_typed_request(
                                    FilterRuntimeOperationRequest::new(sink),
                                )
                                .unwrap();
                        }
                        assert_eq!(
                            demux.pipeline().raw_output_upstream_origin(output),
                            Some(origin)
                        );
                        // Startedでのreconfigureは拒否され、観測済みの出力履歴を維持する。
                        let next_pid = if pid == 0x100 { 0x101 } else { 0x100 };
                        assert!(demux
                            .configure_filter_runtime_with_typed_request(config(next_pid))
                            .1
                            .is_err());
                        demux.stop_filter_runtime(72).unwrap();
                        assert_eq!(
                            demux
                                .configure_filter_runtime_with_typed_request(config(pid))
                                .1
                                .unwrap(),
                            FilterConfigureOutcome::Noop
                        );
                        assert_eq!(
                            demux.pipeline().raw_output_upstream_origin(output),
                            Some(origin)
                        );
                        assert_eq!(
                            demux
                                .configure_filter_runtime_with_typed_request(config(next_pid))
                                .1
                                .unwrap(),
                            FilterConfigureOutcome::Committed
                        );
                        assert_ne!(demux.filter(72).unwrap().generation(), old_generation);
                        residual_at_commit += usize::from(
                            demux
                                .pipeline()
                                .raw_output_upstream_origin(output)
                                .is_some(),
                        );
                        retired.push(output);
                        if !close_sink {
                            demux
                                .remove_filter_from_typed_request(
                                    FilterRuntimeOperationRequest::new(sink),
                                )
                                .unwrap();
                        }
                        pid = next_pid;
                    }
                    if let Some(id) = playback {
                        demux.flush_dvr_runtime(id).unwrap();
                    }
                    demux
                        .remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(72))
                        .unwrap();
                    let residual = retired
                        .iter()
                        .filter(|&&output| {
                            demux
                                .pipeline()
                                .raw_output_upstream_origin(output)
                                .is_some()
                        })
                        .count();
                    assert_eq!((residual_at_commit, residual), (0, 0));
                }
            }
        }
    }

    #[test]
    fn raw_output_skipped_without_consumer_does_not_compare_previous_cc_wrap() {
        let pid = 0x100;
        let complete = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        let split = [0, 0, 1, 0xe0, 0, 5, 0x80, 0, 0, 0x55, 0x66];
        for stop_target in [72, 73] {
            // 0: 接続維持、1: null切断/再接続、2: close/新規接続。
            for relation in 0..=2 {
                for playback in [None, Some(87)] {
                    for split_pes in [false, true] {
                        for sibling in [false, true] {
                            let mut demux = DemuxRuntime::new(1, 1);

                            start_wildcard_pes_filter_for_test(&mut demux, 73, pid);
                            start_wildcard_pes_filter_for_test(&mut demux, 74, pid);
                            connect_raw_source_for_stop_test(&mut demux, 72, 73, pid);
                            if sibling {
                                start_wildcard_pes_filter_for_test(&mut demux, 75, pid);
                                demux.stop_filter_runtime(75).unwrap();
                                demux
                                    .set_filter_source_non_null_from_typed_request(
                                        FilterSourceConnectRequest::new(75, 72),
                                    )
                                    .1
                                    .unwrap();
                                demux.start_filter_runtime(75).unwrap();
                            }
                            if let Some(id) = playback {
                                start_record_test_playback(&mut demux, id);
                            }
                            let feed = |demux: &mut DemuxRuntime, packet: &[u8; 188]| {
                                feed_test_input(demux, playback, packet)
                            };
                            demux.stop_filter_runtime(stop_target).unwrap();
                            let mut old_complete = complete;
                            old_complete[9] = 0x44;
                            let old_payload = if split_pes {
                                &split[..10]
                            } else {
                                &old_complete[..]
                            };
                            feed(
                                &mut demux,
                                &exact_pes_ts(pid as u16, 0, true, false, old_payload),
                            );
                            // 別枝は最初の入力も正常配送を継続する。
                            let old_expected = if split_pes {
                                &[][..]
                            } else {
                                &old_complete[..]
                            };
                            assert_eq!(
                                demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                                old_expected
                            );
                            if sibling {
                                let expected = if stop_target == 72 {
                                    &[][..]
                                } else {
                                    old_expected
                                };
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(75).unwrap(),
                                    expected
                                );
                            }
                            if stop_target == 72 {
                                demux.start_filter_runtime(72).unwrap();
                                demux.stop_filter_runtime(73).unwrap();
                            }
                            let sink = match relation {
                                1 => {
                                    demux
                                        .disconnect_filter_source_from_typed_request(
                                            FilterSourceDisconnectRequest::new(73),
                                        )
                                        .1
                                        .unwrap();
                                    73
                                }
                                2 => {
                                    demux
                                        .remove_filter_from_typed_request(
                                            FilterRuntimeOperationRequest::new(73),
                                        )
                                        .unwrap();
                                    76
                                }
                                _ => 73,
                            };
                            for cc in 1..=15 {
                                feed(
                                    &mut demux,
                                    &exact_pes_ts(pid as u16, cc, true, false, &complete),
                                );
                            }
                            assert_eq!(
                                demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                                complete.repeat(15)
                            );
                            if sibling {
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(75).unwrap(),
                                    complete.repeat(15)
                                );
                            }
                            if relation == 2 {
                                start_wildcard_pes_filter_for_test(&mut demux, sink, pid);
                                demux.stop_filter_runtime(sink).unwrap();
                            }
                            if relation != 0 {
                                demux
                                    .set_filter_source_non_null_from_typed_request(
                                        FilterSourceConnectRequest::new(sink, 72),
                                    )
                                    .1
                                    .unwrap();
                            }
                            demux.start_filter_runtime(sink).unwrap();
                            let first_payload = if split_pes {
                                &split[..10]
                            } else {
                                &complete[..]
                            };
                            let first = exact_pes_ts(pid as u16, 0, true, false, first_payload);
                            feed(&mut demux, &first);
                            feed(&mut demux, &first); // 一度だけ合法な再送。
                            if split_pes {
                                feed(
                                    &mut demux,
                                    &exact_pes_ts(pid as u16, 1, false, false, &split[10..]),
                                );
                            }
                            let expected = if split_pes { &split[..] } else { &complete[..] };
                            for id in [sink, 74].into_iter().chain(sibling.then_some(75)) {
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                                    expected,
                                    "stop={stop_target} relation={relation} playback={playback:?} split={split_pes} sibling={sibling} id={id}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn retransmission_reaches_only_assemblers_that_missed_original_input() {
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, pid, expected) in [
            (FilterOpenType::TsSection, 0x14, tdt.as_slice()),
            (FilterOpenType::TsPes, 0x100, pes.as_slice()),
        ] {
            for (raw_layers, stop_target, same_origin_sibling) in [
                (0, None, false),
                (0, Some(73), false),
                (1, None, false),
                (1, Some(72), false),
                (1, Some(73), false),
                (1, Some(73), true),
                (1, Some(72), true),
                (2, None, false),
                (2, Some(71), false),
                (2, Some(72), false),
                (2, Some(73), true),
                (3, None, false),
                (3, Some(70), false),
                (3, Some(71), false),
                (3, Some(72), false),
                (3, Some(73), true),
            ] {
                for playback in [false, true] {
                    for (split, updated_pcr) in [false, true].into_iter().flat_map(|split| {
                        [false, true].map(move |updated_pcr| (split, updated_pcr))
                    }) {
                        let mut demux = started_filter_pair_for_input_test(kind, pid);
                        if raw_layers > 0 {
                            for depth in 0..raw_layers {
                                connect_raw_source_for_stop_test(
                                    &mut demux,
                                    72 - depth,
                                    73 - depth,
                                    pid,
                                );
                            }
                            if same_origin_sibling {
                                demux.stop_filter_runtime(74).unwrap();
                                demux.set_filter_source_non_null(74, 72).1.unwrap();
                                demux.start_filter_runtime(74).unwrap();
                                // 別枝も入力消費を継続する。
                                demux
                                    .register_filter(open_filter_runtime_with_queue(
                                        69,
                                        1,
                                        FilterOpenType::TsRaw,
                                        None,
                                    ))
                                    .unwrap();
                                demux
                                    .configure_filter_runtime(
                                        69,
                                        FilterPipelineConfig {
                                            tpid: Some(pid),
                                            raw: true,
                                            record_index: None,
                                        },
                                    )
                                    .unwrap();
                                demux.start_filter_runtime(69).unwrap();
                            }
                        }
                        let feed = |demux: &mut DemuxRuntime, packet: &[u8; 188]| {
                            feed_test_input(demux, playback.then_some(87), packet)
                        };
                        if playback {
                            start_record_test_playback(&mut demux, 87);
                        }
                        if let Some(id) = stop_target {
                            demux.stop_filter_runtime(id).unwrap();
                        }
                        let middle = if split { 6 } else { expected.len() };
                        let first_payload = if kind == FilterOpenType::TsSection {
                            [&[0], &expected[..middle]].concat()
                        } else {
                            expected[..middle].to_vec()
                        };
                        let mut first = exact_pes_ts(pid as u16, 4, true, false, &first_payload);
                        if updated_pcr {
                            first[5] |= 0x10;
                            first[6..12].copy_from_slice(&pcr_packet(pid as u16, 4, 90_000)[6..12]);
                        }
                        let original_events = feed(&mut demux, &first);
                        if let Some(id) = stop_target {
                            demux.start_filter_runtime(id).unwrap();
                        }
                        let mut repeated = first;
                        if updated_pcr {
                            repeated[6..12]
                                .copy_from_slice(&pcr_packet(pid as u16, 4, 90_100)[6..12]);
                        }
                        let repeated_events = feed(&mut demux, &repeated);
                        if !split && same_origin_sibling && stop_target == Some(73) {
                            let generations = |events: &[PipelineGeneratedEvent]| {
                                events
                                    .iter()
                                    .filter_map(|event| match event {
                                        PipelineGeneratedEvent::SectionPayloadReady {
                                            filter_id,
                                            generation,
                                            ..
                                        }
                                        | PipelineGeneratedEvent::PesPacketReady {
                                            filter_id,
                                            generation,
                                            ..
                                        } => Some((*filter_id, *generation)),
                                        _ => None,
                                    })
                                    .collect::<Vec<_>>()
                            };
                            let original = generations(&original_events);
                            let repeated = generations(&repeated_events);
                            assert_eq!(original.len(), 1);
                            assert_eq!(original[0].0, 74);
                            assert_eq!(repeated, [(73, original[0].1)]);
                        }
                        if split {
                            let tail =
                                exact_pes_ts(pid as u16, 5, false, false, &expected[middle..]);
                            feed(&mut demux, &tail);
                        }
                        for id in [73, 74] {
                            assert_eq!(
                                demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                                expected,
                                "kind={kind:?} layers={raw_layers} pcr={updated_pcr} stop={stop_target:?} sibling={same_origin_sibling} playback={playback} split={split} id={id}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn audio_filter_flush_suppresses_only_previously_received_retransmission() {
        let id = 73;
        let pid = 0x101;
        let frame = adts_aac_lc_frame_48khz(4);
        let payload = [frame.as_slice(), frame.as_slice()].concat();
        for layers in 0..=2 {
            for playback_id in [None, Some(87)] {
                for stopped_flush in [false, true] {
                    for original_missed in [false, true] {
                        for updated_pcr in [false, true] {
                            let mut demux = started_audio_filter_runtime(id, pid);
                            demux
                                .register_filter(open_filter_runtime_with_queue(
                                    70,
                                    1,
                                    FilterOpenType::TsRaw,
                                    None,
                                ))
                                .unwrap();
                            demux
                                .configure_filter_runtime(
                                    70,
                                    FilterPipelineConfig {
                                        tpid: Some(pid),
                                        raw: true,
                                        record_index: None,
                                    },
                                )
                                .unwrap();
                            demux.start_filter_runtime(70).unwrap();
                            for depth in 0..layers {
                                connect_raw_source_for_stop_test(
                                    &mut demux,
                                    72 - depth,
                                    73 - depth,
                                    pid,
                                );
                            }
                            if let Some(dvr) = playback_id {
                                start_record_test_playback(&mut demux, dvr);
                            }
                            let packet = |cc, pcr, pts| {
                                let mut ts = exact_pes_ts(
                                    pid as u16,
                                    cc,
                                    true,
                                    false,
                                    &bounded_audio_pes(&payload, Some(pts)),
                                );
                                if updated_pcr {
                                    ts[5] |= 0x10;
                                    ts[6..12]
                                        .copy_from_slice(&pcr_packet(pid as u16, cc, pcr)[6..12]);
                                }
                                ts
                            };
                            let timestamps = |events: Vec<PipelineGeneratedEvent>| {
                                events
                                    .into_iter()
                                    .filter_map(|event| match event {
                                        PipelineGeneratedEvent::AvMedia {
                                            filter_id,
                                            descriptor,
                                        } if filter_id == id => descriptor.metadata.pts_90khz,
                                        _ => None,
                                    })
                                    .collect::<Vec<_>>()
                            };
                            if original_missed {
                                demux.stop_filter_runtime(id).unwrap();
                            }
                            let first = timestamps(feed_test_input(
                                &mut demux,
                                playback_id,
                                &packet(4, 90_000, 90_000),
                            ));
                            assert_eq!(
                                first,
                                if original_missed {
                                    vec![]
                                } else {
                                    vec![90_000, 91_920]
                                }
                            );
                            if stopped_flush && !original_missed {
                                demux.stop_filter_runtime(id).unwrap();
                            }
                            if !stopped_flush && original_missed {
                                demux.start_filter_runtime(id).unwrap();
                            }
                            demux.flush_filter_runtime(id).unwrap();
                            if stopped_flush {
                                demux.start_filter_runtime(id).unwrap();
                            }
                            let repeated = timestamps(feed_test_input(
                                &mut demux,
                                playback_id,
                                &packet(4, 90_100, 90_000),
                            ));
                            assert_eq!(repeated, if original_missed {vec![90_000,91_920]} else {vec![]}, "layers={layers} playback={playback_id:?} stopped_flush={stopped_flush} missed={original_missed} pcr={updated_pcr}");
                            let unanchored = exact_pes_ts(
                                pid as u16,
                                5,
                                true,
                                false,
                                &bounded_audio_pes(&frame, None),
                            );
                            let following =
                                timestamps(feed_test_input(&mut demux, playback_id, &unanchored));
                            assert_eq!(
                                following,
                                if original_missed {
                                    vec![93_840]
                                } else {
                                    vec![]
                                }
                            );
                            let next = timestamps(feed_test_input(
                                &mut demux,
                                playback_id,
                                &packet(6, 180_000, 180_000),
                            ));
                            assert_eq!(next, [180_000, 181_920]);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn configure_source_mutations_isolate_once_even_at_last_downstream_relation_generation() {
        let raw_config = FilterConfig {
            open_type: FilterOpenType::TsRaw,
            tpid: 0x100,
            kind: FilterConfigKind::TsRaw,
        };
        for operation in 0..3 {
            for generation in [None, Some(u64::MAX - 1), Some(u64::MAX)] {
                for close_gate in [false, true] {
                    if !close_gate && generation == Some(u64::MAX) {
                        continue;
                    }
                    let mut demux = DemuxRuntime::new(1, 1);
                    let (upstream, source, sink) = (73, 74, 75);
                    for id in [upstream, source] {
                        demux
                            .register_filter(open_filter_runtime_with_queue(
                                id,
                                1,
                                FilterOpenType::TsRaw,
                                None,
                            ))
                            .unwrap();
                        if operation != 0 || id == upstream {
                            demux
                                .configure_filter_runtime_with_typed_request(
                                    FilterRuntimeConfigureRequest::new(id, raw_config.clone()),
                                )
                                .1
                                .unwrap();
                        }
                    }
                    if operation == 2 {
                        demux
                            .set_filter_source_non_null(source, upstream)
                            .1
                            .unwrap();
                    }
                    start_wildcard_pes_filter_for_test(&mut demux, sink, 0x100);
                    demux.stop_filter_runtime(sink).unwrap();
                    demux.set_filter_source_non_null(sink, source).1.unwrap();
                    if let Some(generation) = generation {
                        let mut snapshot = demux.filter_snapshot(sink).unwrap();
                        snapshot.source_relation_generation = generation;
                        demux.filter_mut(sink).unwrap().restore(snapshot);
                    }
                    let before = demux.filter_snapshot(sink).unwrap();
                    if close_gate {
                        demux.close_filter_producer_gate_for_test(source);
                    }
                    let result = match operation {
                        0 => demux
                            .configure_filter_runtime_with_typed_request(
                                FilterRuntimeConfigureRequest::new(source, raw_config.clone()),
                            )
                            .1
                            .map(|_| ()),
                        1 => demux
                            .set_filter_source_non_null(source, upstream)
                            .1
                            .map(|_| ()),
                        _ => demux.disconnect_filter_source(source).1.map(|_| ()),
                    };
                    if !close_gate {
                        result.unwrap();
                        assert_eq!(demux.state(), DemuxRuntimeState::Open);
                        assert_eq!(
                            demux.filter_snapshot(sink).unwrap().state,
                            FilterRuntimeState::Stopped
                        );
                        continue;
                    }
                    let error = result.unwrap_err();
                    assert_eq!(
                        error.primary_error(),
                        DemuxRuntimeError::queue_runtime_failure(source)
                    );
                    assert_eq!(
                        demux.filter_snapshot(source).unwrap().state,
                        FilterRuntimeState::Failed
                    );
                    let after = demux.filter_snapshot(sink).unwrap();
                    if generation == Some(u64::MAX) {
                        assert_eq!(
                            error.isolation_error().unwrap().primary_error(),
                            DemuxRuntimeError::generation_exhausted(Some(sink))
                        );
                        assert_eq!(after.state, FilterRuntimeState::Failed);
                        assert_eq!(after.source_relation_generation, u64::MAX);
                    } else {
                        assert_eq!(error.isolation_error(), None);
                        assert_eq!(after.state, FilterRuntimeState::Stopped);
                        assert_eq!(
                            after.source_relation_generation,
                            before.source_relation_generation + 1
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn failed_source_refresh_isolates_downstream_chain_once() {
        for configure in [false, true] {
            for broken in [75, 77, 79] {
                for fault in 0..3 {
                    for last_generation in [false, true] {
                        let mut demux = DemuxRuntime::new(1, 1);
                        let source = 74;
                        let raw = FilterConfig {
                            open_type: FilterOpenType::TsRaw,
                            tpid: 0x100,
                            kind: FilterConfigKind::TsRaw,
                        };
                        for id in [source, 75, 77, 79] {
                            demux
                                .register_filter(open_filter_runtime_with_queue(
                                    id,
                                    1,
                                    FilterOpenType::TsRaw,
                                    None,
                                ))
                                .unwrap();
                            if !configure || id != source {
                                demux
                                    .configure_filter_runtime_with_typed_request(
                                        FilterRuntimeConfigureRequest::new(id, raw.clone()),
                                    )
                                    .1
                                    .unwrap();
                                demux.start_filter_runtime(id).unwrap();
                                demux.stop_filter_runtime(id).unwrap();
                            }
                        }
                        for branch in [75, 77, 79] {
                            let leaf = branch + 1;
                            start_wildcard_pes_filter_for_test(&mut demux, leaf, 0x100);
                            demux.stop_filter_runtime(leaf).unwrap();
                            demux.set_filter_source_non_null(branch, source).1.unwrap();
                            demux.set_filter_source_non_null(leaf, branch).1.unwrap();
                            for id in [branch, leaf] {
                                let mut snapshot = demux.filter_snapshot(id).unwrap();
                                snapshot.source_relation_generation = if id == broken && fault == 0
                                {
                                    u64::MAX
                                } else if last_generation {
                                    u64::MAX - 1
                                } else {
                                    2
                                };
                                demux.filter_mut(id).unwrap().restore(snapshot);
                            }
                        }
                        match fault {
                            1 => demux.close_filter_producer_gate_for_test(broken),
                            2 => demux.poison_filter_producer_gate_for_test(broken),
                            _ => {}
                        }
                        let result = if configure {
                            demux
                                .configure_filter_runtime_with_typed_request(
                                    FilterRuntimeConfigureRequest::new(source, raw.clone()),
                                )
                                .1
                                .map(|_| ())
                        } else {
                            demux
                                .execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(
                                    source,
                                ))
                                .1
                        };
                        let error = result.unwrap_err();
                        assert_eq!(error.id, Some(broken));
                        assert!(match fault {
                            0 => error.kind == DemuxRuntimeErrorKind::GenerationExhausted,
                            1 => error.kind == DemuxRuntimeErrorKind::QueueRuntimeFailure,
                            _ => matches!(
                                error.kind,
                                DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                            ),
                        });
                        let secondary = error.isolation_error().unwrap();
                        assert_eq!(secondary.id, Some(broken));
                        assert!(match fault {
                            0 => secondary.kind == DemuxRuntimeErrorKind::GenerationExhausted,
                            1 => secondary.kind == DemuxRuntimeErrorKind::QueueRuntimeFailure,
                            _ => matches!(
                                secondary.kind,
                                DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                            ),
                        });
                        assert_eq!(
                            demux.filter_snapshot(source).unwrap().state,
                            FilterRuntimeState::Failed
                        );
                        let initial = if last_generation { u64::MAX - 1 } else { 2 };
                        for branch in [75, 77, 79] {
                            let snapshot = demux.filter_snapshot(branch).unwrap();
                            let leaf = demux.filter_snapshot(branch + 1).unwrap();
                            if branch == broken {
                                assert_eq!(snapshot.state, FilterRuntimeState::Failed);
                                assert_eq!(leaf.source_relation_generation, initial + 1);
                            } else {
                                assert_eq!(snapshot.state, FilterRuntimeState::Stopped);
                                assert_eq!(snapshot.source_relation_generation, initial + 1);
                                assert_eq!(leaf.source_relation_generation, initial);
                            }
                            assert_eq!(leaf.state, FilterRuntimeState::Stopped);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn raw_boundary_isolates_deep_failure_only_once_for_every_operation() {
        for operation in 0..5 {
            for broken in [75, 76, 79] {
                for fault in 0..3 {
                    for last_generation in [false, true] {
                        let mut demux = DemuxRuntime::new(1, 1);
                        let (upstream, root) = (73, 74);
                        let raw = FilterConfig {
                            open_type: FilterOpenType::TsRaw,
                            tpid: 0x100,
                            kind: FilterConfigKind::TsRaw,
                        };
                        for id in upstream..=80 {
                            demux
                                .register_filter(open_filter_runtime_with_queue(
                                    id,
                                    1,
                                    FilterOpenType::TsRaw,
                                    None,
                                ))
                                .unwrap();
                            if operation != 0 || id != root {
                                demux
                                    .configure_filter_runtime_with_typed_request(
                                        FilterRuntimeConfigureRequest::new(id, raw.clone()),
                                    )
                                    .1
                                    .unwrap();
                                demux.start_filter_runtime(id).unwrap();
                                demux.stop_filter_runtime(id).unwrap();
                            }
                            if id > root || (id == root && operation == 3) {
                                demux.set_filter_source_non_null(id, id - 1).1.unwrap();
                            }
                        }
                        let child = broken + 1;
                        let initial = if last_generation { u64::MAX - 1 } else { 2 };
                        let mut snapshot = demux.filter_snapshot(child).unwrap();
                        snapshot.source_relation_generation = initial;
                        demux.filter_mut(child).unwrap().restore(snapshot);
                        if fault == 2 {
                            let mut snapshot = demux.filter_snapshot(broken).unwrap();
                            snapshot.source_relation_generation = u64::MAX;
                            demux.filter_mut(broken).unwrap().restore(snapshot);
                        }
                        if fault == 1 {
                            demux.poison_filter_producer_gate_for_test(broken);
                        } else {
                            demux.close_filter_producer_gate_for_test(broken);
                        }
                        let result = match operation {
                            0 => demux
                                .configure_filter_runtime_with_typed_request(
                                    FilterRuntimeConfigureRequest::new(root, raw.clone()),
                                )
                                .1
                                .map(|_| ()),
                            1 => {
                                demux
                                    .execute_filter_queue_cleanup(
                                        FilterRuntimeOperationRequest::new(root),
                                    )
                                    .1
                            }
                            2 => demux
                                .set_filter_source_non_null(root, upstream)
                                .1
                                .map(|_| ()),
                            3 => demux.disconnect_filter_source(root).1,
                            _ => demux.remove_filter(root).map(|_| ()),
                        };
                        let error = result.unwrap_err();
                        assert_eq!(
                            error.id,
                            Some(broken),
                            "operation={operation} fault={fault} broken={broken}"
                        );
                        assert_eq!(
                            demux.filter_snapshot(broken).unwrap().state,
                            FilterRuntimeState::Failed
                        );
                        let child = demux.filter_snapshot(child).unwrap();
                        assert_eq!(
                            child.state,
                            FilterRuntimeState::Stopped,
                            "operation={operation} fault={fault} broken={broken}"
                        );
                        assert_eq!(
                            child.source_relation_generation,
                            initial + 1,
                            "operation={operation} fault={fault} broken={broken}"
                        );
                        let generation_primary =
                            fault == 2 && broken == 75 && (operation <= 1 || operation == 4);
                        assert!(if fault == 1 {
                            matches!(
                                error.kind,
                                DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                            )
                        } else if generation_primary {
                            error.kind == DemuxRuntimeErrorKind::GenerationExhausted
                        } else {
                            error.kind == DemuxRuntimeErrorKind::QueueRuntimeFailure
                        });
                        // 上流refreshの直下で失敗すると隔離中の再取得も実際に失敗する。
                        // 深い枝の閉鎖は既に局所隔離成功なので、二次失敗を作らない。
                        if fault == 1 || (broken == 75 && operation <= 1) {
                            let isolation = error.isolation_error().unwrap();
                            assert_eq!(isolation.id, Some(broken));
                            assert!(if fault == 1 {
                                matches!(
                                    isolation.kind,
                                    DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                                )
                            } else {
                                isolation.kind == error.kind
                            });
                        } else {
                            assert_eq!(error.isolation_error(), None);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn raw_boundary_preserves_first_primary_and_later_actual_isolation_failure() {
        let mut demux = DemuxRuntime::new(1, 1);
        let raw = FilterConfig {
            open_type: FilterOpenType::TsRaw,
            tpid: 0x100,
            kind: FilterConfigKind::TsRaw,
        };
        for id in 74..=78 {
            demux
                .register_filter(open_filter_runtime_with_queue(
                    id,
                    1,
                    FilterOpenType::TsRaw,
                    None,
                ))
                .unwrap();
            demux
                .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                    id,
                    raw.clone(),
                ))
                .1
                .unwrap();
        }
        for (source, sink) in [(74, 75), (75, 76), (74, 77), (77, 78)] {
            demux.set_filter_source_non_null(sink, source).1.unwrap();
        }
        // Raw走査は77の枝を先に処理する。主因の閉鎖は隔離可能でも、後続の汚染は失敗として残す。
        demux.close_filter_producer_gate_for_test(78);
        demux.poison_filter_producer_gate_for_test(76);
        let error = demux
            .execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(74))
            .1
            .unwrap_err();
        assert_eq!(
            error.primary_error(),
            DemuxRuntimeError::queue_runtime_failure(78)
        );
        let cleanup = error.isolation_error().unwrap();
        assert_eq!(cleanup.id, Some(76));
        assert!(matches!(
            cleanup.kind,
            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
        ));
    }

    #[test]
    fn flush_distinguishes_source_generation_preparation_and_refresh() {
        for exhaustion_in_prepare in [false, true] {
            let mut demux = DemuxRuntime::new(1, 1);
            let (source, sink) = (74, 75);
            start_wildcard_pes_filter_for_test(&mut demux, sink, 0x100);
            if exhaustion_in_prepare {
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        source,
                        u64::MAX,
                        FilterOpenType::TsRaw,
                        Some(FilterPipelineConfig {
                            tpid: Some(0x100),
                            raw: true,
                            record_index: None,
                        }),
                    ))
                    .unwrap();
                demux.stop_filter_runtime(sink).unwrap();
                demux.set_filter_source_non_null(sink, source).1.unwrap();
            } else {
                connect_raw_source_for_stop_test(&mut demux, source, sink, 0x100);
                demux.stop_filter_runtime(sink).unwrap();
                demux.stop_filter_runtime(source).unwrap();
                let mut snapshot = demux.filter_snapshot(sink).unwrap();
                snapshot.source_relation_generation = u64::MAX;
                demux.filter_mut(sink).unwrap().restore(snapshot);
            }
            let (report, result) =
                demux.execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(source));
            let error = result.unwrap_err();
            let failed_step = if exhaustion_in_prepare {
                FilterRuntimeOperationStep::SourceGenerationPrepare
            } else {
                FilterRuntimeOperationStep::SourceGenerationRefresh
            };
            assert_eq!(
                error.id,
                Some(if exhaustion_in_prepare { source } else { sink })
            );
            assert_eq!(error.kind, DemuxRuntimeErrorKind::GenerationExhausted);
            assert_eq!(
                report.outcome(),
                Some(FilterRuntimeOperationOutcome::Isolated {
                    failed_step,
                    cleanup_error: error.isolation_error().cloned(),
                })
                .as_ref()
            );
            assert_eq!(
                report.steps().last(),
                Some(&FilterRuntimeOperationStepOutcome::Failed {
                    step: failed_step,
                    error: error.kind
                })
            );
            if exhaustion_in_prepare {
                assert_eq!(
                    report.steps(),
                    [
                        FilterRuntimeOperationStepOutcome::Succeeded(
                            FilterRuntimeOperationStep::ValidateState
                        ),
                        FilterRuntimeOperationStepOutcome::Failed {
                            step: failed_step,
                            error: error.kind
                        },
                    ]
                );
            } else {
                assert!(report
                    .steps()
                    .contains(&FilterRuntimeOperationStepOutcome::Succeeded(
                        FilterRuntimeOperationStep::ProducerDrainCommit
                    )));
                assert!(report
                    .steps()
                    .contains(&FilterRuntimeOperationStepOutcome::Succeeded(
                        FilterRuntimeOperationStep::SourceGenerationPrepare
                    )));
            }
        }
    }

    #[test]
    fn flush_reports_actual_isolation_failure_at_downstream_filter() {
        for fault in 0..4 {
            let mut demux = DemuxRuntime::new(1, 1);
            let (source, sink) = (74, 75);
            start_wildcard_pes_filter_for_test(&mut demux, sink, 0x100);
            connect_raw_source_for_stop_test(&mut demux, source, sink, 0x100);
            demux.stop_filter_runtime(sink).unwrap();
            demux.stop_filter_runtime(source).unwrap();
            if fault == 3 {
                demux.poison_filter_producer_gate_for_test(source);
            } else if fault != 0 {
                demux.close_filter_producer_gate_for_test(source);
            }
            if fault == 2 {
                demux.poison_filter_producer_gate_for_test(sink);
            }
            let (report, result) =
                demux.execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(source));
            if fault == 0 {
                assert_eq!(result, Ok(()));
                assert_eq!(
                    report.outcome(),
                    Some(&FilterRuntimeOperationOutcome::Committed)
                );
                assert_eq!(demux.state(), DemuxRuntimeState::Open);
                continue;
            }
            let error = result.unwrap_err();
            if fault == 3 {
                assert_eq!(error.id, Some(source));
                assert!(matches!(
                    error.kind,
                    DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                ));
            } else {
                assert_eq!(
                    error.primary_error(),
                    DemuxRuntimeError::queue_runtime_failure(source)
                );
            }
            let Some(FilterRuntimeOperationOutcome::Isolated {
                failed_step: FilterRuntimeOperationStep::ProducerDrainPrepare,
                cleanup_error,
            }) = report.outcome()
            else {
                panic!("実際の隔離結果を報告すること")
            };
            assert_eq!(
                report.steps(),
                [
                    FilterRuntimeOperationStepOutcome::Succeeded(
                        FilterRuntimeOperationStep::ValidateState
                    ),
                    FilterRuntimeOperationStepOutcome::Succeeded(
                        FilterRuntimeOperationStep::SourceGenerationPrepare
                    ),
                    FilterRuntimeOperationStepOutcome::Failed {
                        step: FilterRuntimeOperationStep::ProducerDrainPrepare,
                        error: error.kind
                    },
                ]
            );
            assert_eq!(cleanup_error.as_ref(), error.isolation_error());
            if fault == 1 {
                assert!(cleanup_error.is_none());
                assert_eq!(demux.state(), DemuxRuntimeState::Open);
            } else {
                let cleanup = cleanup_error.as_ref().unwrap();
                assert_eq!(cleanup.id, Some(if fault == 3 { source } else { sink }));
                assert!(matches!(
                    cleanup.kind,
                    DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                ));
                assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                assert_eq!(
                    demux.filter_snapshot(sink).unwrap().state,
                    if fault == 3 {
                        FilterRuntimeState::Stopped
                    } else {
                        FilterRuntimeState::Failed
                    }
                );
            }
            assert_eq!(
                demux.filter_snapshot(source).unwrap().state,
                FilterRuntimeState::Failed
            );
        }
    }

    #[test]
    fn same_settings_reconfigure_reports_only_actual_quarantine_cleanup_failure() {
        let config = FilterConfig {
            open_type: FilterOpenType::TsRaw,
            tpid: 0x100,
            kind: FilterConfigKind::TsRaw,
        };
        for fault in 0..4 {
            let mut demux = DemuxRuntime::new(1, 1);
            let id = 74;
            demux
                .register_filter(open_filter_runtime_with_queue(
                    id,
                    1,
                    config.open_type,
                    None,
                ))
                .unwrap();
            let request = || FilterRuntimeConfigureRequest::new(id, config.clone());
            demux
                .configure_filter_runtime_with_typed_request(request())
                .1
                .unwrap();
            demux.start_filter_runtime(id).unwrap();
            let sink_id = 75;
            if fault == 3 {
                start_wildcard_pes_filter_for_test(&mut demux, sink_id, config.tpid);
                demux.stop_filter_runtime(sink_id).unwrap();
                demux.set_filter_source_non_null(sink_id, id).1.unwrap();
            }
            demux.stop_filter_runtime(id).unwrap();
            let before = demux.filter_snapshot(id).unwrap();
            match fault {
                1 => demux.close_filter_producer_gate_for_test(id),
                2 => demux.poison_filter_producer_gate_for_test(id),
                3 => {
                    demux.close_filter_producer_gate_for_test(id);
                    demux.poison_filter_producer_gate_for_test(sink_id);
                }
                _ => {}
            }
            let (report, result) = demux.configure_filter_runtime_with_typed_request(request());
            let after = demux.filter_snapshot(id).unwrap();
            assert_eq!(after.generation, before.generation);
            assert_eq!(after.pipeline_config, before.pipeline_config);
            let mut steps = vec![
                FilterConfigureStep::ValidateState,
                FilterConfigureStep::ValidateSettings,
                FilterConfigureStep::ValidateCallbackDelivery,
            ];
            if fault == 0 {
                steps.push(FilterConfigureStep::Commit);
                assert_eq!(result, Ok(FilterConfigureOutcome::Noop));
                assert_eq!(report.outcome(), Some(&FilterConfigureOutcome::Noop));
                assert_eq!(after.state, FilterRuntimeState::Stopped);
                assert_eq!(demux.state(), DemuxRuntimeState::Open);
            } else {
                steps.push(FilterConfigureStep::QuarantineAfterValidationFailure);
                let primary = result.unwrap_err();
                let Some(FilterConfigureOutcome::QuarantinedBeforeCommit {
                    failed_step: FilterConfigureStep::ValidateCallbackDelivery,
                    cleanup_error,
                }) = report.outcome()
                else {
                    panic!("事前検査の失敗と隔離結果を報告すること");
                };
                assert_eq!(after.state, FilterRuntimeState::Failed);
                assert_eq!(after.next_start_id, before.next_start_id);
                if fault == 1 {
                    assert_eq!(primary.kind, DemuxRuntimeErrorKind::QueueRuntimeFailure);
                    assert!(cleanup_error.is_none());
                    assert_eq!(demux.state(), DemuxRuntimeState::Open);
                } else {
                    if fault == 2 {
                        assert!(matches!(
                            primary.kind,
                            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                        ));
                    } else {
                        assert_eq!(primary.kind, DemuxRuntimeErrorKind::QueueRuntimeFailure);
                        assert_eq!(
                            demux.filter_snapshot(sink_id).unwrap().state,
                            FilterRuntimeState::Failed
                        );
                    }
                    let cleanup = cleanup_error.as_ref().unwrap();
                    assert_eq!(cleanup.id, Some(if fault == 2 { id } else { sink_id }));
                    assert!(matches!(
                        cleanup.kind,
                        DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                    ));
                    assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                }
            }
            assert_eq!(report.steps(), steps);
        }
    }

    #[test]
    fn same_settings_public_reconfigure_preserves_input_receipt_and_prepares_start_id() {
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, pid, expected) in [
            (FilterOpenType::TsSection, 0x14, tdt.as_slice()),
            (FilterOpenType::TsPes, 0x100, pes.as_slice()),
            (FilterOpenType::TsRecord, 0x100, pes.as_slice()),
        ] {
            let mask = DEMUX_TS_INDEX_FIRST_PACKET | DEMUX_TS_INDEX_PAYLOAD_UNIT_START;
            let config = FilterConfig {
                open_type: kind,
                tpid: pid,
                kind: match kind {
                    FilterOpenType::TsSection => FilterConfigKind::TsSection {
                        check_crc: false,
                        repeat: true,
                        raw: false,
                        length_field_bits: 12,
                        condition: crate::config::SectionRuntimeConfig::match_all_repeat()
                            .condition,
                    },
                    FilterOpenType::TsPes => FilterConfigKind::TsPes(PesSettings {
                        stream_id: PES_STREAM_ID_WILDCARD,
                        raw: false,
                    }),
                    FilterOpenType::TsRecord => FilterConfigKind::TsRecord(RecordIndexSettings {
                        ts_index_mask: mask,
                        sc_index_type: RECORD_SC_TYPE_NONE,
                        sc_index_mask: 0,
                    }),
                    // この試験のkindは直上のSection/PES/Recordの3種類に限定される。
                    _ => unreachable!(),
                },
            };
            for layers in 0..=3 {
                for playback in [None, Some(87)] {
                    for updated_pcr in [false, true] {
                        for missed in [false, true] {
                            let record = kind == FilterOpenType::TsRecord;
                            let id = if record { 74 } else { 73 };
                            let mut demux = if record {
                                record_index_demux(
                                    Some(FilterOpenType::TsRaw),
                                    mask,
                                    RECORD_SC_TYPE_NONE,
                                    0,
                                )
                            } else {
                                let mut demux = DemuxRuntime::new(1, 1);
                                for filter_id in [73, 74] {
                                    demux
                                        .register_filter(open_filter_runtime_with_queue(
                                            filter_id, 1, kind, None,
                                        ))
                                        .unwrap();
                                    demux
                                        .configure_filter_runtime_with_typed_request(
                                            FilterRuntimeConfigureRequest::new(
                                                filter_id,
                                                config.clone(),
                                            ),
                                        )
                                        .1
                                        .unwrap();
                                    demux.start_filter_runtime(filter_id).unwrap();
                                }
                                demux
                            };
                            for depth in 0..layers {
                                connect_raw_source_for_stop_test(
                                    &mut demux,
                                    72 - depth,
                                    if depth == 0 { id } else { 73 - depth },
                                    pid,
                                );
                            }
                            if let Some(dvr_id) = playback {
                                start_record_test_playback(&mut demux, dvr_id);
                            }
                            let payload = if kind == FilterOpenType::TsSection {
                                [&[0], expected].concat()
                            } else {
                                expected.to_vec()
                            };
                            let packet = |cc, pcr| {
                                let mut ts = exact_pes_ts(pid as u16, cc, true, false, &payload);
                                if updated_pcr {
                                    ts[5] |= 0x10;
                                    ts[6..12]
                                        .copy_from_slice(&pcr_packet(pid as u16, cc, pcr)[6..12]);
                                }
                                ts
                            };
                            if missed {
                                demux.stop_filter_runtime(id).unwrap();
                            }
                            let original = packet(4, 90_000);
                            let mut events = feed_test_input(&mut demux, playback, &original);
                            if record {
                                assert_eq!(
                                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                    if missed { &[][..] } else { original.as_slice() }
                                );
                            } else {
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                                    expected
                                );
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                                    if missed { &[] } else { expected }
                                );
                            }
                            if !missed {
                                demux.stop_filter_runtime(id).unwrap();
                            }
                            let (_, configured) = demux
                                .configure_filter_runtime_with_typed_request(
                                    FilterRuntimeConfigureRequest::new(id, config.clone()),
                                );
                            configured.unwrap();
                            let start_id = demux.pending_filter_start_id(id).unwrap().unwrap();
                            assert!(start_id > 0);
                            demux.start_filter_runtime(id).unwrap();
                            assert!(demux.commit_pending_filter_start_id(id, start_id).unwrap());
                            let duplicate = packet(4, 90_100);
                            events.extend(feed_test_input(&mut demux, playback, &duplicate));
                            if !record {
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                                    if missed { expected } else { &[] }
                                );
                                assert!(demux
                                    .read_filter_fmq_bytes_for_test(74)
                                    .unwrap()
                                    .is_empty());
                            }
                            let next = packet(5, 100_000);
                            events.extend(feed_test_input(&mut demux, playback, &next));
                            if record {
                                let indices: Vec<_> = events
                                    .into_iter()
                                    .filter_map(|event| match event {
                                        PipelineGeneratedEvent::RecordIndex {
                                            filter_id: 74,
                                            data,
                                        } => Some((data.byte_number, data.ts_index_mask)),
                                        _ => None,
                                    })
                                    .collect();
                                assert_eq!(
                                    indices,
                                    vec![
                                        (0, mask),
                                        (
                                            if missed { 188 } else { 376 },
                                            DEMUX_TS_INDEX_PAYLOAD_UNIT_START
                                        )
                                    ]
                                );
                                assert_eq!(
                                    demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                                    [duplicate, next].concat()
                                );
                            } else {
                                for filter_id in [73, 74] {
                                    assert_eq!(
                                        demux.read_filter_fmq_bytes_for_test(filter_id).unwrap(),
                                        expected
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn started_filter_pair_for_input_test(kind: FilterOpenType, pid: i32) -> DemuxRuntime {
        let mut demux = DemuxRuntime::new(1, 1);
        for id in [73, 74] {
            demux
                .register_filter(open_filter_runtime_with_queue(id, 1, kind, None))
                .unwrap();
            demux
                .configure_filter_runtime(
                    id,
                    FilterPipelineConfig {
                        tpid: Some(pid),
                        raw: false,
                        record_index: None,
                    },
                )
                .unwrap();
            demux.start_filter_runtime(id).unwrap();
        }
        demux
    }

    #[test]
    fn section_filter_flush_discards_partial_section_only_for_target() {
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        for flush in [false, true] {
            let mut demux = started_filter_pair_for_input_test(FilterOpenType::TsSection, 0x14);
            let first = exact_pes_ts(0x14, 4, true, false, &[&[0], &tdt[..5]].concat());
            feed_test_input(&mut demux, None, &first);
            for id in [73, 74] {
                assert!(demux.read_filter_fmq_bytes_for_test(id).unwrap().is_empty());
            }
            if flush {
                demux.flush_filter_runtime(73).unwrap();
            }
            let continuation = exact_pes_ts(0x14, 5, false, false, &tdt[5..]);
            feed_test_input(&mut demux, None, &continuation);
            assert_eq!(
                demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                if flush { &[][..] } else { tdt.as_slice() }
            );
            assert_eq!(demux.read_filter_fmq_bytes_for_test(74).unwrap(), tdt);
            let next = exact_pes_ts(0x14, 6, true, false, &[&[0], tdt.as_slice()].concat());
            feed_test_input(&mut demux, None, &next);
            for id in [73, 74] {
                assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), tdt);
            }
        }
    }

    #[test]
    fn filter_flush_preserves_input_receipt_but_not_assembly() {
        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, pid, expected) in [
            (FilterOpenType::TsSection, 0x14, tdt.as_slice()),
            (FilterOpenType::TsPes, 0x100, pes.as_slice()),
        ] {
            for (raw, same_origin_sibling) in [(false, false), (true, false), (true, true)] {
                for playback_id in [None, Some(87)] {
                    for stopped_flush in [false, true] {
                        for original_missed in [false, true] {
                            for updated_pcr in [false, true] {
                                let mut demux = started_filter_pair_for_input_test(kind, pid);
                                if raw {
                                    connect_raw_source_for_stop_test(&mut demux, 72, 73, pid);
                                    if same_origin_sibling {
                                        demux.stop_filter_runtime(74).unwrap();
                                        demux.set_filter_source_non_null(74, 72).1.unwrap();
                                        demux.start_filter_runtime(74).unwrap();
                                    }
                                }
                                if let Some(id) = playback_id {
                                    start_record_test_playback(&mut demux, id);
                                }
                                let payload = if kind == FilterOpenType::TsSection {
                                    [&[0], expected].concat()
                                } else {
                                    expected.to_vec()
                                };
                                let packet = |cc, pcr| {
                                    let mut ts =
                                        exact_pes_ts(pid as u16, cc, true, false, &payload);
                                    if updated_pcr {
                                        ts[5] |= 0x10;
                                        ts[6..12].copy_from_slice(
                                            &pcr_packet(pid as u16, cc, pcr)[6..12],
                                        );
                                    }
                                    ts
                                };
                                if original_missed {
                                    demux.stop_filter_runtime(73).unwrap();
                                }
                                feed_test_input(&mut demux, playback_id, &packet(4, 90_000));
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                                    expected
                                );
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                                    if original_missed { &[] } else { expected }
                                );
                                if stopped_flush && !original_missed {
                                    demux.stop_filter_runtime(73).unwrap();
                                }
                                if !stopped_flush && original_missed {
                                    demux.start_filter_runtime(73).unwrap();
                                }
                                demux.flush_filter_runtime(73).unwrap();
                                if stopped_flush {
                                    demux.start_filter_runtime(73).unwrap();
                                }
                                feed_test_input(&mut demux, playback_id, &packet(4, 90_100));
                                assert!(demux
                                    .read_filter_fmq_bytes_for_test(74)
                                    .unwrap()
                                    .is_empty());
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                                    if original_missed {expected}else{&[]},
                                    "kind={kind:?} raw={raw} sibling={same_origin_sibling} playback={playback_id:?} stopped_flush={stopped_flush} missed={original_missed} pcr={updated_pcr}"
                                );
                                feed_test_input(&mut demux, playback_id, &packet(5, 100_000));
                                for id in [73, 74] {
                                    assert_eq!(
                                        demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                                        expected
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn stopped_assembler_recovers_retransmitted_continuation_or_discards_actual_gap() {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        enum Recovery {
            SameRetransmission,
            PcrUpdateRetransmission,
            ActualGap,
            AdaptationOnly,
        }

        let tdt = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        let pes = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        for (kind, pid, expected) in [
            (FilterOpenType::TsSection, 0x14, tdt.as_slice()),
            (FilterOpenType::TsPes, 0x100, pes.as_slice()),
        ] {
            for layers in 0..=3 {
                for stop_target in std::iter::once(73).chain((0..layers).map(|depth| 72 - depth)) {
                    for playback_id in [None, Some(87)] {
                        for split in [2, 6] {
                            for recovery in [
                                Recovery::SameRetransmission,
                                Recovery::PcrUpdateRetransmission,
                                Recovery::ActualGap,
                                Recovery::AdaptationOnly,
                            ] {
                                let mut demux = started_filter_pair_for_input_test(kind, pid);
                                for depth in 0..layers {
                                    connect_raw_source_for_stop_test(
                                        &mut demux,
                                        72 - depth,
                                        73 - depth,
                                        pid,
                                    );
                                }
                                if let Some(id) = playback_id {
                                    start_record_test_playback(&mut demux, id);
                                }
                                let payload = |bytes: &[u8]| {
                                    if kind == FilterOpenType::TsSection {
                                        [&[0], bytes].concat()
                                    } else {
                                        bytes.to_vec()
                                    }
                                };
                                let first = exact_pes_ts(
                                    pid as u16,
                                    3,
                                    true,
                                    false,
                                    &payload(&expected[..split]),
                                );
                                feed_test_input(&mut demux, playback_id, &first);
                                demux.stop_filter_runtime(stop_target).unwrap();
                                let mut tail =
                                    exact_pes_ts(pid as u16, 4, false, false, &expected[split..]);
                                if recovery == Recovery::PcrUpdateRetransmission {
                                    tail[5] |= 0x10;
                                    tail[6..12]
                                        .copy_from_slice(&pcr_packet(pid as u16, 4, 90_000)[6..12]);
                                }
                                feed_test_input(&mut demux, playback_id, &tail);
                                demux.start_filter_runtime(stop_target).unwrap();
                                match recovery {
                                    Recovery::SameRetransmission => {}
                                    Recovery::PcrUpdateRetransmission => tail[6..12]
                                        .copy_from_slice(&pcr_packet(pid as u16, 4, 90_100)[6..12]),
                                    Recovery::ActualGap => tail[3] = (tail[3] & 0xf0) | 5,
                                    Recovery::AdaptationOnly => {
                                        feed_test_input(
                                            &mut demux,
                                            playback_id,
                                            &pcr_packet(pid as u16, 4, 90_000),
                                        );
                                    }
                                }
                                feed_test_input(&mut demux, playback_id, &tail);
                                assert_eq!(
                                    demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                                    expected
                                );
                                assert_eq!(demux.read_filter_fmq_bytes_for_test(73).unwrap(), if matches!(recovery, Recovery::SameRetransmission | Recovery::PcrUpdateRetransmission) { expected } else { &[] }, "kind={kind:?} layers={layers} stop={stop_target} playback={playback_id:?} split={split} recovery={recovery:?}");
                                let next_cc = if recovery == Recovery::ActualGap {
                                    6
                                } else {
                                    5
                                };
                                let next = exact_pes_ts(
                                    pid as u16,
                                    next_cc,
                                    true,
                                    false,
                                    &payload(expected),
                                );
                                feed_test_input(&mut demux, playback_id, &next);
                                for id in [73, 74] {
                                    assert_eq!(
                                        demux.read_filter_fmq_bytes_for_test(id).unwrap(),
                                        expected
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[derive(Clone, Copy)]
    enum StoppedInputExpected {
        Empty,
        A,
        B,
    }

    impl StoppedInputExpected {
        fn bytes<'a>(self, a: &'a [u8], b: &'a [u8]) -> &'a [u8] {
            match self {
                Self::Empty => &[],
                Self::A => a,
                Self::B => b,
            }
        }
    }

    struct StoppedInputCase {
        missed: u8,
        stopped: StoppedInputExpected,
        continuous_at_resume: StoppedInputExpected,
        continuous_b_count: usize,
    }

    // 送信パケットをつくる分岐とは独立した、停止側/連続側の期待値。
    const STOPPED_INPUT_CASES: [StoppedInputCase; 4] = [
        StoppedInputCase {
            missed: 0,
            stopped: StoppedInputExpected::A,
            continuous_at_resume: StoppedInputExpected::A,
            continuous_b_count: 0,
        },
        StoppedInputCase {
            missed: 2,
            stopped: StoppedInputExpected::Empty,
            continuous_at_resume: StoppedInputExpected::B,
            continuous_b_count: 1,
        },
        StoppedInputCase {
            missed: 15,
            stopped: StoppedInputExpected::B,
            continuous_at_resume: StoppedInputExpected::B,
            continuous_b_count: 15,
        },
        StoppedInputCase {
            missed: 16,
            stopped: StoppedInputExpected::Empty,
            continuous_at_resume: StoppedInputExpected::B,
            continuous_b_count: 15,
        },
    ];

    fn stopped_input_cases(raw: bool) -> impl Iterator<Item = &'static StoppedInputCase> {
        STOPPED_INPUT_CASES.iter().filter(move |case| {
            if raw {
                // Raw経由ではCCが一周する停止と新規PUSIへの復帰を確認する。
                case.missed != 2
            } else {
                case.missed <= 2
            }
        })
    }

    #[test]
    fn stopped_section_filter_discards_only_missed_input() {
        let origin = TsInputOrigin::frontend(1);
        let a = [0x70, 0x70, 5, 0xe8, 0x01, 0x10, 0x20, 0x30];
        let b = [0x70, 0x70, 5, 0xe8, 0x02, 0x11, 0x22, 0x33];
        for (raw_stop, case) in [None, Some(73), Some(72)]
            .into_iter()
            .flat_map(|stop| stopped_input_cases(stop.is_some()).map(move |case| (stop, case)))
        {
            let missed = case.missed;
            let mut demux = started_filter_pair_for_input_test(FilterOpenType::TsSection, 0x14);
            if raw_stop.is_some() {
                connect_raw_source_for_stop_test(&mut demux, 72, 73, 0x14);
            }
            let prefix_a = [&[0], &a[..5]].concat();
            let _ = demux
                .push_ts_packet_from_origin(&exact_pes_ts(0x14, 0, true, false, &prefix_a), origin);
            demux.stop_filter_runtime(raw_stop.unwrap_or(73)).unwrap();
            let _ = demux
                .push_ts_packet_from_origin(&exact_pes_ts(0x15, 0, true, false, &prefix_a), origin);
            let complete = [&[0], b.as_slice()].concat();
            let resume_at_start = missed == 15;
            if missed != 0 {
                let _ = demux.push_ts_packet_from_origin(
                    &exact_pes_ts(0x14, 1, false, false, &a[5..]),
                    origin,
                );
                for cc in 2..=missed {
                    let last_partial = cc == missed && !resume_at_start;
                    let prefix_b = [&[0], &b[..5]].concat();
                    let bytes = if last_partial { &prefix_b } else { &complete };
                    let _ = demux.push_ts_packet_from_origin(
                        &exact_pes_ts(0x14, cc & 0x0f, true, false, bytes),
                        origin,
                    );
                }
            }
            demux.start_filter_runtime(raw_stop.unwrap_or(73)).unwrap();
            let resume_cc = (missed + 1) & 0x0f;
            let report = demux.push_ts_packet_from_origin(
                &exact_pes_ts(
                    0x14,
                    resume_cc,
                    resume_at_start,
                    false,
                    if missed == 0 {
                        &a[5..]
                    } else if resume_at_start {
                        &complete
                    } else {
                        &b[5..]
                    },
                ),
                origin,
            );
            let delivered = |id| {
                report
                    .generated_events
                    .iter()
                    .find_map(|event| match event {
                        PipelineGeneratedEvent::SectionPayloadReady {
                            filter_id, bytes, ..
                        } if *filter_id == id => Some(bytes.as_slice()),
                        _ => None,
                    })
            };
            assert_eq!(delivered(74), Some(case.continuous_at_resume.bytes(&a, &b)));
            let expected_stopped = case.stopped.bytes(&a, &b);
            assert_eq!(
                delivered(73),
                (!expected_stopped.is_empty()).then_some(expected_stopped)
            );
            assert_eq!(
                demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                expected_stopped
            );
            let expected_continuous = [a.to_vec(), b.repeat(case.continuous_b_count)].concat();
            assert_eq!(
                demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                expected_continuous
            );
            let report = demux.push_ts_packet_from_origin(
                &exact_pes_ts(0x14, (resume_cc + 1) & 0x0f, true, false, &complete),
                origin,
            );
            assert!(report.generated_events.iter().any(|event| matches!(event, PipelineGeneratedEvent::SectionPayloadReady {filter_id:73, bytes, ..} if bytes == &b)));
        }
    }

    #[test]
    fn record_index_gap_is_fenced_for_stopped_filter_or_dvr() {
        let origin = TsInputOrigin::frontend(1);
        for (stop_dvr, raw_stop, separate_dvr) in [
            (false, None, false),
            (true, None, true),
            (false, Some(73), true),
            (false, Some(72), true),
            (false, Some(73), false),
            (false, Some(72), false),
        ] {
            for misses in [false, true] {
                let mut demux = DemuxRuntime::new(1, 1);
                for id in [73, 74] {
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            id,
                            1,
                            FilterOpenType::TsRecord,
                            None,
                        ))
                        .unwrap();
                    demux
                        .configure_filter_runtime(
                            id,
                            FilterPipelineConfig {
                                tpid: Some(0x100),
                                raw: false,
                                record_index: Some(RecordIndexSettings {
                                    ts_index_mask: 0,
                                    sc_index_type: RECORD_SC_TYPE_SC,
                                    sc_index_mask: 1 << 3,
                                }),
                            },
                        )
                        .unwrap();
                    demux.start_filter_runtime(id).unwrap();
                }
                if raw_stop.is_some() {
                    connect_raw_source_for_stop_test(&mut demux, 72, 73, 0x100);
                }
                let missed = if !misses {
                    0
                } else if raw_stop.is_some() {
                    16
                } else {
                    1
                };
                let capacity = if separate_dvr {
                    8192
                } else {
                    (i32::from(missed) + 2) * 188
                };
                for id in if separate_dvr { vec![75, 76] } else { vec![75] } {
                    demux
                        .register_dvr(DemuxRuntime::open_dvr_runtime(
                            id,
                            1,
                            DvrKind::Record,
                            capacity,
                            true,
                        ))
                        .unwrap();
                    demux.configure_dvr_runtime(id).unwrap();
                    demux.start_dvr_runtime(id).unwrap();
                }
                demux.attach_dvr_filter(75, 73).unwrap();
                demux
                    .attach_dvr_filter(if separate_dvr { 76 } else { 75 }, 74)
                    .unwrap();
                let prefix = exact_pes_ts(0x100, 0, false, false, &[0, 0]);
                let _ = demux.push_ts_packet_from_origin(&prefix, origin);
                if stop_dvr {
                    demux.stop_dvr_runtime(75).unwrap();
                } else {
                    demux.stop_filter_runtime(raw_stop.unwrap_or(73)).unwrap();
                }
                let _ = demux.push_ts_packet_from_origin(
                    &exact_pes_ts(0x101, 0, false, false, &[0x55]),
                    origin,
                );
                // Raw経由ではCCが一周し、再開時のCC比較だけでは欠落を検出できない条件にする。
                let mut middle = Vec::new();
                for cc in 1..=missed {
                    let bytes: &[u8] = if cc == missed { &[0x55, 0, 0] } else { &[0x55] };
                    let packet = exact_pes_ts(0x100, cc & 0x0f, false, false, bytes);
                    middle.push(packet);
                    let _ = demux.push_ts_packet_from_origin(&packet, origin);
                }
                if stop_dvr {
                    demux.start_dvr_runtime(75).unwrap();
                } else {
                    demux.start_filter_runtime(raw_stop.unwrap_or(73)).unwrap();
                }
                let resume_cc = (missed + 1) & 0x0f;
                let suffix = exact_pes_ts(0x100, resume_cc, false, false, &[1, 0xb3]);
                let report = demux.push_ts_packet_from_origin(&suffix, origin);
                assert!(!report.diagnostics.iter().any(|diagnostic| matches!(
                    diagnostic,
                    PipelineDiagnostic::RecordDvrMirrorOverflow { .. }
                )));
                let index = |id| {
                    report
                        .generated_events
                        .iter()
                        .find_map(|event| match event {
                            PipelineGeneratedEvent::RecordIndex { filter_id, data }
                                if *filter_id == id && data.sc_index_mask_bits == 1 << 3 =>
                            {
                                Some(data.byte_number)
                            }
                            _ => None,
                        })
                };
                assert_eq!(index(73), if misses { None } else { Some(186) });
                assert_eq!(index(74), Some(i64::from(missed) * 188 + 186));
                let continuous = [vec![prefix], middle, vec![suffix]].concat().concat();
                let own = if separate_dvr {
                    [prefix, suffix].concat()
                } else {
                    continuous.clone()
                };
                assert_eq!(demux.read_record_dvr_queue_bytes_for_test(75).unwrap(), own);
                if separate_dvr {
                    assert_eq!(
                        demux.read_record_dvr_queue_bytes_for_test(76).unwrap(),
                        continuous
                    );
                }
                let complete = exact_pes_ts(
                    0x100,
                    (resume_cc + 1) & 0x0f,
                    false,
                    false,
                    &[0, 0, 1, 0xb3],
                );
                let report = demux.push_ts_packet_from_origin(&complete, origin);
                assert!(report.generated_events.iter().any(|event| matches!(event, PipelineGeneratedEvent::RecordIndex {filter_id:73,data} if data.sc_index_mask_bits==1<<3 && data.byte_number==560)));
                assert!(report.generated_events.iter().any(|event| matches!(event, PipelineGeneratedEvent::RecordIndex {filter_id:74,data} if data.sc_index_mask_bits==1<<3 && data.byte_number==i64::from(missed)*188+560)));
            }
        }
    }

    #[test]
    fn record_adaptation_only_gap_is_independent_of_unrelated_active_filter() {
        let origin = TsInputOrigin::frontend(1);
        for raw in [false, true] {
            for sibling in [false, true] {
                for stop_dvr in [false, true] {
                    for transport_error in [false, true] {
                        let mut demux = record_index_demux(
                            None,
                            DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                            RECORD_SC_TYPE_SC,
                            1 << 3,
                        );
                        if raw {
                            connect_raw_source_for_stop_test(&mut demux, 72, 74, 0x100);
                        }
                        if sibling {
                            demux
                                .register_filter(open_filter_runtime_with_queue(
                                    76,
                                    1,
                                    FilterOpenType::TsRecord,
                                    None,
                                ))
                                .unwrap();
                            demux
                                .configure_filter_runtime(
                                    76,
                                    FilterPipelineConfig {
                                        tpid: Some(0x100),
                                        raw: false,
                                        record_index: None,
                                    },
                                )
                                .unwrap();
                            if raw {
                                demux.set_filter_source_non_null(76, 72).1.unwrap();
                            }
                            demux.start_filter_runtime(76).unwrap();
                        }
                        let pes = video_sequence_pes(90_000);
                        let split = 16;
                        let first = exact_pes_ts(0x100, 0, true, false, &pes[..split]);
                        let last = exact_pes_ts(0x100, 1, false, false, &pes[split..]);
                        let _ = demux.push_ts_packet_from_origin(&first, origin);
                        if stop_dvr {
                            demux.stop_dvr_runtime(75).unwrap();
                        } else {
                            demux.stop_filter_runtime(74).unwrap();
                        }
                        let mut timing = pcr_packet(0x100, 0, 90_000);
                        if transport_error {
                            timing[1] |= 0x80;
                        }
                        let _ = demux.push_ts_packet_from_origin(&timing, origin);
                        if stop_dvr {
                            demux.start_dvr_runtime(75).unwrap();
                        } else {
                            demux.start_filter_runtime(74).unwrap();
                        }
                        let report = demux.push_ts_packet_from_origin(&last, origin);
                        let index = report
                            .generated_events
                            .iter()
                            .find_map(|event| match event {
                                PipelineGeneratedEvent::RecordIndex {
                                    filter_id: 74,
                                    data,
                                } if data.sc_index_mask_bits == 1 << 3 => {
                                    Some((data.byte_number, data.pts))
                                }
                                _ => None,
                            });
                        assert_eq!(index, (!transport_error).then_some((186, 90_000)),
                            "raw={raw}, sibling={sibling}, stop_dvr={stop_dvr}, transport_error={transport_error}");
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(75).unwrap(),
                            [first, last].concat()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn stopped_pes_filter_only_discards_assembly_when_input_is_missed() {
        let origin = TsInputOrigin::frontend(1);
        let a = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xa1, 0xa2, 0xa3];
        let b = [0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 0xb1, 0xb2, 0xb3];
        for (raw_stop, sibling, case) in [
            (None, false),
            (Some(73), false),
            (Some(72), false),
            (Some(71), false),
            (Some(73), true),
        ]
        .into_iter()
        .flat_map(|(stop, sibling)| {
            stopped_input_cases(stop.is_some()).map(move |case| (stop, sibling, case))
        }) {
            let missed = case.missed;
            let mut demux = started_filter_pair_for_input_test(FilterOpenType::TsPes, 0x100);
            if raw_stop.is_some() {
                connect_raw_source_for_stop_test(&mut demux, 72, 73, 0x100);
                if raw_stop == Some(71) {
                    connect_raw_source_for_stop_test(&mut demux, 71, 72, 0x100);
                }
                if sibling {
                    demux.stop_filter_runtime(74).unwrap();
                    demux.set_filter_source_non_null(74, 72).1.unwrap();
                    demux.start_filter_runtime(74).unwrap();
                }
            }
            let first = exact_pes_ts(0x100, 0, true, false, &a[..10]);
            let _ = demux.push_ts_packet_from_origin(&first, origin);
            demux.stop_filter_runtime(raw_stop.unwrap_or(73)).unwrap();
            // 無関係PIDと再送は取りこぼしではない。
            let _ =
                demux.push_ts_packet_from_origin(&exact_pes_ts(0x101, 0, true, false, &a), origin);
            let _ = demux.push_ts_packet_from_origin(&first, origin);
            let resume_at_start = missed == 15;
            if missed != 0 {
                let _ = demux.push_ts_packet_from_origin(
                    &exact_pes_ts(0x100, 1, false, false, &a[10..]),
                    origin,
                );
                for cc in 2..=missed {
                    let last_partial = cc == missed && !resume_at_start;
                    let bytes = if last_partial { &b[..10] } else { b.as_slice() };
                    let _ = demux.push_ts_packet_from_origin(
                        &exact_pes_ts(0x100, cc & 0x0f, true, false, bytes),
                        origin,
                    );
                }
            }
            demux.start_filter_runtime(raw_stop.unwrap_or(73)).unwrap();
            let resume_cc = (missed + 1) & 0x0f;
            let report = demux.push_ts_packet_from_origin(
                &exact_pes_ts(
                    0x100,
                    resume_cc,
                    resume_at_start,
                    false,
                    if missed == 0 {
                        &a[10..]
                    } else if resume_at_start {
                        b.as_slice()
                    } else {
                        &b[10..]
                    },
                ),
                origin,
            );
            let delivered = |id| {
                report
                    .generated_events
                    .iter()
                    .find_map(|event| match event {
                        PipelineGeneratedEvent::PesPacketReady {
                            filter_id, packet, ..
                        } if *filter_id == id => Some(packet.raw_bytes.as_slice()),
                        _ => None,
                    })
            };
            assert_eq!(delivered(74), Some(case.continuous_at_resume.bytes(&a, &b)));
            let expected_stopped = case.stopped.bytes(&a, &b);
            assert_eq!(
                delivered(73),
                (!expected_stopped.is_empty()).then_some(expected_stopped)
            );
            assert_eq!(
                demux.read_filter_fmq_bytes_for_test(73).unwrap(),
                expected_stopped
            );
            let expected_continuous = [a.to_vec(), b.repeat(case.continuous_b_count)].concat();
            assert_eq!(
                demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                expected_continuous
            );
            let recovery = demux.push_ts_packet_from_origin(
                &exact_pes_ts(0x100, (resume_cc + 1) & 0x0f, true, false, &b),
                origin,
            );
            assert!(recovery.generated_events.iter().any(|event| matches!(event, PipelineGeneratedEvent::PesPacketReady{filter_id:73,packet,..} if packet.raw_bytes==b)));
        }
    }

    #[test]
    fn retransmitted_discontinuity_packet_is_not_delivered_twice() {
        let origin = TsInputOrigin::frontend(1);
        let a = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xaa];
        let b = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0xbb];
        for discontinuity in [false, true] {
            let mut demux = retransmission_demux();
            let first = exact_pes_ts(0x100, 5, true, discontinuity, &a);
            let count = |report: &PipelineReport| {
                report
                    .generated_events
                    .iter()
                    .filter(|event| {
                        matches!(
                            event,
                            PipelineGeneratedEvent::PesPacketReady { filter_id: 73, .. }
                        )
                    })
                    .count()
            };
            assert_eq!(count(&demux.push_ts_packet_from_origin(&first, origin)), 1);
            assert_eq!(count(&demux.push_ts_packet_from_origin(&first, origin)), 0);
            assert_eq!(
                demux.read_filter_fmq_bytes_for_test(74).unwrap(),
                [first, first].concat()
            );
            assert_eq!(
                demux.read_record_dvr_queue_bytes_for_test(76).unwrap(),
                [first, first].concat()
            );
            assert_eq!(demux.read_filter_fmq_bytes_for_test(73).unwrap(), a);
            let different = exact_pes_ts(0x100, 5, true, discontinuity, &b);
            assert_eq!(
                count(&demux.push_ts_packet_from_origin(&different, origin)),
                usize::from(discontinuity)
            );
        }
    }

    #[test]
    fn interrupted_audio_payload_invalidates_timestamp_but_header_only_does_not() {
        let origin = TsInputOrigin::frontend(1);
        let frame = adts_aac_lc_frame_48khz(4);
        let two = [frame.as_slice(), frame.as_slice()].concat();
        for has_payload in [false, true] {
            let mut demux = started_audio_filter_runtime(39, 0x101);
            let anchor = demux.push_ts_packet_from_origin(
                &exact_pes_ts(
                    0x101,
                    0,
                    true,
                    false,
                    &bounded_audio_pes(&two, Some(90_000)),
                ),
                origin,
            );
            assert_eq!(av_descriptors(&anchor, 39).len(), 2);
            let incomplete = bounded_audio_pes(&two, Some(93_840));
            let partial_len = if has_payload { 14 + frame.len() } else { 14 };
            let _ = demux.push_ts_packet_from_origin(
                &exact_pes_ts(0x101, 1, true, false, &incomplete[..partial_len]),
                origin,
            );
            let next = demux.push_ts_packet_from_origin(
                &exact_pes_ts(0x101, 2, true, false, &bounded_audio_pes(&two, None)),
                origin,
            );
            assert_eq!(
                av_descriptors(&next, 39).len(),
                if has_payload { 0 } else { 2 }
            );
            if !has_payload {
                assert_eq!(
                    av_metadata(&next, 39).and_then(|m| m.pts_90khz),
                    Some(93_840)
                );
            }
            let recovered = demux.push_ts_packet_from_origin(
                &exact_pes_ts(
                    0x101,
                    3,
                    true,
                    false,
                    &bounded_audio_pes(&two, Some(180_000)),
                ),
                origin,
            );
            assert_eq!(
                av_metadata(&recovered, 39).and_then(|m| m.pts_90khz),
                Some(180_000)
            );
        }
    }

    #[test]
    fn filter_stop_start_preserves_partial_pes_state_until_flush() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                73,
                1,
                &OpenFilterRequest {
                    open_type: FilterOpenType::TsPes,
                    buffer_size: 4096,
                    callback_present: true,
                },
                Some(FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                }),
            ))
            .unwrap();
        demux.create_filter_queue(73).unwrap();
        demux.start_filter_runtime(73).unwrap();
        let origin = TsInputOrigin::frontend(1);
        let pes = [0, 0, 1, 0xe0, 0, 4, 0x80, 0, 0, 0x55];
        let _ = demux
            .push_ts_packet_from_origin(&exact_pes_ts(0x100, 0, true, false, &pes[..5]), origin);
        demux.stop_filter_runtime(73).unwrap();
        demux.start_filter_runtime(73).unwrap();
        let _ = demux
            .push_ts_packet_from_origin(&exact_pes_ts(0x100, 1, false, false, &pes[5..]), origin);
        assert_eq!(demux.read_filter_fmq_bytes_for_test(73).unwrap(), pes);

        let _ = demux
            .push_ts_packet_from_origin(&exact_pes_ts(0x100, 2, true, false, &pes[..5]), origin);
        demux.flush_filter_runtime(73).unwrap();
        let tail = demux
            .push_ts_packet_from_origin(&exact_pes_ts(0x100, 3, false, false, &pes[5..]), origin);
        assert!(!tail.generated_events.iter().any(|event| matches!(
            event,
            PipelineGeneratedEvent::PesPacketReady { filter_id: 73, .. }
        )));
        assert!(demux.read_filter_fmq_bytes_for_test(73).unwrap().is_empty());
        let _ =
            demux.push_ts_packet_from_origin(&exact_pes_ts(0x100, 4, true, false, &pes), origin);
        assert_eq!(demux.read_filter_fmq_bytes_for_test(73).unwrap(), pes);
    }

    #[test]
    fn explicit_pes_stream_id_drops_other_stream_ids_before_delivery() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                23,
                1,
                FilterOpenType::TsPes,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime_with_pes_stream_id(
                23,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
                Some(0xe1),
            )
            .unwrap();
        demux.start_filter_runtime(23).unwrap();

        let e0_pes = pes_start_packet(
            0x0100,
            0,
            &[0x00, 0x00, 0x01, 0xe0, 0x00, 0x04, 0x80, 0x00, 0x00, 0xde],
        );
        let report = demux.push_ts_packet_from_origin(&e0_pes, TsInputOrigin::frontend(1));

        assert!(!report.generated_events.iter().any(|event| matches!(
            event,
            packet_pipeline::PipelineGeneratedEvent::PesPacketReady { filter_id: 23, .. }
        )));
        assert!(demux
            .snapshot_filter_queue_bytes_for_test(23)
            .unwrap()
            .is_empty());

        let e1_pes = pes_start_packet(
            0x0100,
            1,
            &[0x00, 0x00, 0x01, 0xe1, 0x00, 0x04, 0x80, 0x00, 0x00, 0xad],
        );
        let report = demux.push_ts_packet_from_origin(&e1_pes, TsInputOrigin::frontend(1));
        assert!(report.generated_events.iter().any(|event| matches!(
            event,
            packet_pipeline::PipelineGeneratedEvent::PesPacketReady {
                filter_id: 23,
                packet,
                ..
            } if packet.stream_id == 0xe1
        )));
        assert!(!demux
            .snapshot_filter_queue_bytes_for_test(23)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn remove_filter_clears_queue_and_partial_parser_state() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                23,
                1,
                FilterOpenType::TsPes,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                23,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(23).unwrap();

        let partial_pes = pes_start_packet(0x0100, 0, &[0x00, 0x00, 0x01, 0xe0, 0x00]);
        let report = demux.push_ts_packet_from_origin(&partial_pes, TsInputOrigin::frontend(1));
        assert_eq!(report.accepted_packets, 1);
        assert!(demux.pipeline().pes_assemblers.contains_key(&(
            TsInputOrigin::frontend(1),
            packet_pid(0x0100),
            23
        )));
        assert!(demux.queue_exists(23));

        let removed = demux.remove_filter(23).unwrap();

        assert_eq!(removed.state, FilterRuntimeState::Started);
        assert!(demux.filter(23).is_none());
        assert!(!demux.queue_exists(23));
        assert!(!demux.pipeline().pes_assemblers.contains_key(&(
            TsInputOrigin::frontend(1),
            packet_pid(0x0100),
            23
        )));
    }

    #[test]
    fn generation_overflow_marks_filter_failed() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(DemuxRuntime::open_filter_runtime(
                30,
                u64::MAX,
                PipelineOpenKind::Raw,
                None,
            ))
            .unwrap();
        let result = demux.configure_filter_runtime(
            30,
            FilterPipelineConfig {
                tpid: Some(100),
                raw: false,
                record_index: None,
            },
        );
        assert!(result.is_err());
        assert_eq!(
            demux.filter(30).unwrap().state(),
            FilterRuntimeState::Failed
        );
        assert_eq!(demux.state(), DemuxRuntimeState::Open);
    }

    #[test]
    fn generation_overflow_marks_dvr_failed() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr(DemuxRuntime::open_record_dvr_runtime(31, u64::MAX))
            .unwrap();
        let result = demux.configure_dvr_runtime(31);
        assert!(result.is_err());
        assert_eq!(demux.dvr(31).unwrap().state(), DvrRuntimeState::Failed);
        assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
    }

    #[test]
    fn filter_configure_txn_does_not_rollback_generation_overflow() {
        for poisoned in [false, true] {
            let mut demux = DemuxRuntime::new(1, 1);
            demux
                .register_filter(DemuxRuntime::open_filter_runtime(
                    32,
                    u64::MAX,
                    PipelineOpenKind::Raw,
                    None,
                ))
                .unwrap();
            if poisoned {
                demux.poison_filter_producer_gate_for_test(32);
            }
            let (txn, result) = FilterConfigureTxn::new(32).configure(
                &mut demux,
                PipelineOpenKind::Raw,
                FilterPipelineConfig {
                    tpid: Some(100),
                    raw: false,
                    record_index: None,
                },
            );
            let error = result.unwrap_err();
            assert_eq!(
                error.primary_error(),
                DemuxRuntimeError::generation_exhausted(Some(32))
            );
            let Some(FilterConfigureOutcome::Quarantined {
                failed_step: FilterConfigureStep::ApplySoftDemuxConfig,
                cleanup_error,
            }) = txn.outcome()
            else {
                panic!("実際の隔離結果を報告すること");
            };
            assert_eq!(cleanup_error.as_ref(), error.isolation_error());
            if poisoned {
                let cleanup = cleanup_error.unwrap();
                assert_eq!(cleanup.id, Some(32));
                assert!(matches!(
                    cleanup.kind,
                    DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                ));
                assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
            } else {
                assert_eq!(cleanup_error, None);
                assert_eq!(demux.state(), DemuxRuntimeState::Open);
            }
            assert_eq!(
                demux.filter(32).unwrap().state(),
                FilterRuntimeState::Failed
            );
        }
    }

    #[test]
    fn dvr_rollback_preserves_committed_record_status_delivery() {
        for extra_child in [false, true] {
            for overflow in [false, true] {
                for scenario in 0..4 {
                    let status_before_restore = scenario & 1 != 0;
                    let delivery_before_save = scenario & 2 != 0;
                    let mut demux = DemuxRuntime::new(1, 1);
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            36,
                            1,
                            FilterOpenType::TsRecord,
                            None,
                        ))
                        .unwrap();
                    demux
                        .configure_filter_runtime(
                            36,
                            FilterPipelineConfig {
                                tpid: Some(0x0100),
                                raw: false,
                                record_index: None,
                            },
                        )
                        .unwrap();
                    demux.start_filter_runtime(36).unwrap();
                    demux
                        .register_dvr(DemuxRuntime::open_dvr_runtime(
                            37,
                            1,
                            DvrKind::Record,
                            if overflow { 1 } else { 188 },
                            true,
                        ))
                        .unwrap();
                    demux.configure_dvr_runtime(37).unwrap();
                    demux.dvr_mut(37).unwrap().configure_settings(
                        0b1001,
                        0,
                        188,
                        DvrDataFormat::Ts,
                        188,
                    );
                    demux.attach_dvr_filter(37, 36).unwrap();
                    demux.start_dvr_runtime(37).unwrap();
                    let packet = raw_ts_packet(0x0100, 0, &[1, 2, 3, 4]);
                    if delivery_before_save {
                        let _ =
                            demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                    }
                    let token = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    if extra_child {
                        demux
                            .register_dvr_from_typed_request(DvrRuntimeRegistrationRequest::new(
                                38,
                                DvrKind::Record,
                                188,
                                false,
                            ))
                            .unwrap();
                    }
                    if !delivery_before_save {
                        let _ =
                            demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                    }
                    let expected = Some(if overflow {
                        DvrStatusEvent::RecordOverflow
                    } else {
                        DvrStatusEvent::RecordDataReady
                    });
                    if status_before_restore {
                        assert_eq!(demux.dvr_status_event(37).unwrap(), expected);
                    }
                    let live = demux.dvr_snapshot(37).unwrap();
                    demux
                        .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                            token,
                        ))
                        .unwrap();
                    assert_eq!(demux.dvr_snapshot(37).unwrap(), live);
                    if !status_before_restore {
                        assert_eq!(demux.dvr_status_event(37).unwrap(), expected);
                    }
                    assert_eq!(demux.dvr_status_event(37).unwrap(), None);
                    if !overflow {
                        assert_eq!(
                            demux.read_record_dvr_queue_bytes_for_test(37).unwrap(),
                            packet.to_vec()
                        );
                    }
                    assert!(demux.dvr_snapshot(38).is_err());
                }
            }
        }
    }

    #[test]
    fn dvr_rollback_preserves_playback_read_and_notification_history() {
        for extra_child in [false, true] {
            for malformed in [false, true] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_filter(open_filter_runtime_with_queue(
                        36,
                        1,
                        FilterOpenType::TsRaw,
                        None,
                    ))
                    .unwrap();
                demux
                    .configure_filter_runtime(
                        36,
                        FilterPipelineConfig {
                            tpid: Some(0x100),
                            raw: true,
                            record_index: None,
                        },
                    )
                    .unwrap();
                demux.start_filter_runtime(36).unwrap();
                demux
                    .register_dvr(DemuxRuntime::open_dvr_runtime(
                        37,
                        1,
                        DvrKind::Playback,
                        188,
                        true,
                    ))
                    .unwrap();
                demux.configure_dvr_runtime(37).unwrap();
                demux.dvr_mut(37).unwrap().configure_settings(
                    0b1111,
                    47,
                    141,
                    DvrDataFormat::Ts,
                    188,
                );
                demux.start_dvr_runtime(37).unwrap();
                assert_eq!(
                    demux.dvr_status_event(37).unwrap(),
                    Some(DvrStatusEvent::PlaybackSpaceAlmostEmpty)
                );
                let mut packet = raw_ts_packet(0x100, 0, &[1, 2, 3, 4]);
                if malformed {
                    packet[3] = 0;
                }
                demux
                    .write_playback_dvr_queue_bytes_for_test(37, &packet)
                    .unwrap();
                assert_eq!(
                    demux.dvr_status_event(37).unwrap(),
                    Some(DvrStatusEvent::PlaybackSpaceFull)
                );
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                if extra_child {
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            38,
                            1,
                            FilterOpenType::TsRaw,
                            None,
                        ))
                        .unwrap();
                }
                // 予約のみのabortはFMQの読み取り位置も診断値も変化させない。
                let txn = demux.begin_playback_queue_read(37, 188).unwrap().unwrap();
                demux.abort_playback_queue_read(txn).unwrap();
                let txn = demux.begin_playback_queue_read(37, 188).unwrap().unwrap();
                let mut read = [0u8; 188];
                assert_eq!(demux.read_playback_queue(&txn, &mut read).unwrap(), 188);
                assert_eq!(read, packet);
                let origin = demux.commit_playback_queue_read(txn).unwrap();
                match ValidatedTsPacket::validate(&read) {
                    Ok(validated) => {
                        let _ = demux.inject_playback_packet(&validated, origin);
                    }
                    Err(reason) => {
                        let _ = demux.note_malformed_playback_packet(reason);
                    }
                }
                let stats = demux
                    .note_playback_consume_result(
                        37,
                        usize::from(!malformed),
                        usize::from(malformed),
                        0,
                    )
                    .unwrap();
                assert_eq!(stats.injected_bytes, if malformed { 0 } else { 188 });
                assert_eq!(stats.dropped_bytes, if malformed { 188 } else { 0 });
                assert_eq!(
                    demux.dvr_status_event(37).unwrap(),
                    Some(DvrStatusEvent::PlaybackSpaceAlmostEmpty)
                );
                let live = demux.dvr_snapshot(37).unwrap();
                demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token))
                    .unwrap();
                let expected = if malformed {
                    Vec::new()
                } else {
                    packet.to_vec()
                };
                assert_eq!(
                    demux.snapshot_filter_queue_bytes_for_test(36).unwrap(),
                    expected
                );
                assert_eq!(demux.read_filter_fmq_bytes_for_test(36).unwrap(), expected);
                assert!(demux.read_filter_fmq_bytes_for_test(36).unwrap().is_empty());
                assert_eq!(demux.dvr_snapshot(37).unwrap(), live);
                assert_eq!(demux.dvr_status_event(37).unwrap(), None);
                assert!(demux.begin_playback_queue_read(37, 188).unwrap().is_none());
                assert!(demux.filter(38).is_none());
            }
        }
    }

    #[test]
    fn dvr_rollback_reconciles_only_compatible_watermark_policy() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            for observed in [false, true] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_dvr(DemuxRuntime::open_dvr_runtime(37, 1, kind, 188, true))
                    .unwrap();
                demux.configure_dvr_runtime(37).unwrap();
                demux.dvr_mut(37).unwrap().configure_settings(
                    0b1111,
                    47,
                    141,
                    DvrDataFormat::Ts,
                    188,
                );
                assert!(demux.dvr_status_event(37).unwrap().is_some());
                let saved = demux.dvr_snapshot(37).unwrap();
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                demux.configure_dvr_runtime(37).unwrap();
                demux.dvr_mut(37).unwrap().configure_settings(
                    0b1111,
                    48,
                    140,
                    DvrDataFormat::Ts,
                    188,
                );
                if observed {
                    assert!(demux.dvr_status_event(37).unwrap().is_some());
                }
                let live = demux.dvr_snapshot(37).unwrap();
                let restore = demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token));
                if observed {
                    assert_eq!(
                        restore.unwrap_err().error().kind,
                        DemuxRuntimeErrorKind::InvalidState
                    );
                    assert_eq!(demux.dvr_snapshot(37).unwrap(), live);
                } else {
                    restore.unwrap();
                    assert_eq!(demux.dvr_snapshot(37).unwrap(), saved);
                }
                assert_eq!(demux.dvr_status_event(37).unwrap(), None);
            }
        }
    }

    #[test]
    fn dvr_rollback_retains_watermark_observations_across_repeated_configure() {
        use DvrStatusEvent::*;
        let cases = [
            (DvrKind::Record, RecordLowWater, 1, 0),
            (DvrKind::Record, RecordHighWater, 1, 188),
            (DvrKind::Playback, PlaybackSpaceEmpty, 0, 0),
            (DvrKind::Playback, PlaybackSpaceAlmostEmpty, 1, 0),
            (DvrKind::Playback, PlaybackSpaceAlmostFull, 1, 188),
            (DvrKind::Playback, PlaybackSpaceFull, 1, 376),
        ];
        for (kind, expected, low, bytes) in cases {
            for scenario in 0..7 {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_dvr(DemuxRuntime::open_dvr_runtime(37, 1, kind, 376, true))
                    .unwrap();
                demux.configure_dvr_runtime(37).unwrap();
                let mask = if scenario == 6 { 0 } else { 0b1111 };
                if kind == DvrKind::Record && bytes > 0 {
                    demux
                        .register_filter(open_filter_runtime_with_queue(
                            36,
                            1,
                            FilterOpenType::TsRecord,
                            None,
                        ))
                        .unwrap();
                    demux
                        .configure_filter_runtime(
                            36,
                            FilterPipelineConfig {
                                tpid: Some(0x100),
                                raw: false,
                                record_index: None,
                            },
                        )
                        .unwrap();
                    demux.start_filter_runtime(36).unwrap();
                    demux.attach_dvr_filter(37, 36).unwrap();
                    demux.start_dvr_runtime(37).unwrap();
                    let _ = demux.push_ts_packet_from_origin(
                        &raw_ts_packet(0x100, 0, &[1, 2, 3, 4]),
                        TsInputOrigin::frontend(1),
                    );
                    // Watermark試験の前に、独立のRecord DataReadyを消費する。
                    demux.dvr_mut(37).unwrap().configure_settings(
                        0b1111,
                        low,
                        100,
                        DvrDataFormat::Ts,
                        188,
                    );
                    assert_eq!(demux.dvr_status_event(37).unwrap(), Some(RecordDataReady));
                } else if kind == DvrKind::Playback {
                    demux.start_dvr_runtime(37).unwrap();
                    if bytes > 0 {
                        assert_eq!(
                            demux
                                .write_playback_dvr_queue_bytes_for_test(37, &vec![0x47; bytes])
                                .unwrap(),
                            bytes
                        );
                    }
                }
                demux.dvr_mut(37).unwrap().configure_settings(
                    mask,
                    low,
                    100,
                    DvrDataFormat::Ts,
                    188,
                );
                if scenario == 1 {
                    assert_eq!(demux.dvr_status_event(37).unwrap(), Some(expected));
                }
                let saved = demux.dvr_snapshot(37).unwrap();
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                if [2, 3, 6].contains(&scenario) {
                    assert_eq!(
                        demux.dvr_status_event(37).unwrap(),
                        (mask != 0).then_some(expected)
                    );
                    assert_eq!(
                        demux.dvr_snapshot(37).unwrap().last_watermark_status,
                        Some(expected)
                    );
                }
                demux.stop_dvr_runtime(37).unwrap();
                demux.configure_dvr_runtime(37).unwrap();
                let new_mask = if scenario == 5 { 0 } else { mask };
                let new_high = if scenario == 3 || scenario == 5 {
                    100
                } else {
                    101
                };
                demux.dvr_mut(37).unwrap().configure_settings(
                    new_mask,
                    low,
                    new_high,
                    DvrDataFormat::Ts,
                    188,
                );
                if [4, 5].contains(&scenario) {
                    assert_eq!(
                        demux.dvr_status_event(37).unwrap(),
                        (new_mask != 0).then_some(expected)
                    );
                    assert_eq!(
                        demux.dvr_snapshot(37).unwrap().last_watermark_status,
                        Some(expected)
                    );
                }
                // 設定再適用は現行のlast_watermark_statusを消去するが、復元票の受付事実は消せない。
                demux.configure_dvr_runtime(37).unwrap();
                demux.dvr_mut(37).unwrap().configure_settings(
                    new_mask,
                    low,
                    new_high,
                    DvrDataFormat::Ts,
                    188,
                );
                let live = demux.dvr_snapshot(37).unwrap();
                assert_eq!(live.last_watermark_status, None);
                let restore = demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token));
                if [4, 5].contains(&scenario) {
                    assert_eq!(
                        restore.unwrap_err().error().kind,
                        DemuxRuntimeErrorKind::InvalidState,
                        "kind={kind:?}, expected={expected:?}, scenario={scenario}"
                    );
                    assert_eq!(demux.dvr_snapshot(37).unwrap(), live);
                    assert_eq!(
                        demux.dvr_status_event(37).unwrap(),
                        (new_mask != 0).then_some(expected)
                    );
                } else {
                    restore.unwrap();
                    let mut wanted = saved;
                    if [2, 3, 6].contains(&scenario) {
                        wanted.last_watermark_status = Some(expected);
                    }
                    assert_eq!(
                        demux.dvr_snapshot(37).unwrap(),
                        wanted,
                        "kind={kind:?}, expected={expected:?}, scenario={scenario}"
                    );
                    assert_eq!(
                        demux.dvr_status_event(37).unwrap(),
                        (scenario == 0 && mask != 0).then_some(expected)
                    );
                }
                assert_eq!(demux.dvr_status_event(37).unwrap(), None);
            }
        }
    }

    #[test]
    fn dvr_rollback_retains_masked_record_status_consumption() {
        for overflow in [false, true] {
            for saved_enabled in [false, true] {
                for current_enabled in [false, true] {
                    for scenario in 0..3 {
                        let mut demux = DemuxRuntime::new(1, 1);
                        demux
                            .register_filter(open_filter_runtime_with_queue(
                                36,
                                1,
                                FilterOpenType::TsRecord,
                                None,
                            ))
                            .unwrap();
                        demux
                            .configure_filter_runtime(
                                36,
                                FilterPipelineConfig {
                                    tpid: Some(0x100),
                                    raw: false,
                                    record_index: None,
                                },
                            )
                            .unwrap();
                        demux.start_filter_runtime(36).unwrap();
                        demux
                            .register_dvr(DemuxRuntime::open_dvr_runtime(
                                37,
                                1,
                                DvrKind::Record,
                                if overflow { 1 } else { 188 },
                                true,
                            ))
                            .unwrap();
                        demux.configure_dvr_runtime(37).unwrap();
                        let bit = if overflow { 0b1000 } else { 0b0001 };
                        let saved_mask = if saved_enabled { bit } else { 0 };
                        let current_mask = if current_enabled { bit } else { 0 };
                        let event = if overflow {
                            DvrStatusEvent::RecordOverflow
                        } else {
                            DvrStatusEvent::RecordDataReady
                        };
                        demux.dvr_mut(37).unwrap().configure_settings(
                            saved_mask,
                            0,
                            188,
                            DvrDataFormat::Ts,
                            188,
                        );
                        demux.attach_dvr_filter(37, 36).unwrap();
                        demux.start_dvr_runtime(37).unwrap();
                        let packet = raw_ts_packet(0x100, 0, &[1, 2, 3, 4]);
                        if scenario != 1 {
                            let _ = demux
                                .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                        }
                        let token = demux
                            .rollback_token_from_typed_request(
                                DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                            )
                            .unwrap();
                        if scenario == 0 {
                            assert_eq!(
                                demux.dvr_status_event(37).unwrap(),
                                saved_enabled.then_some(event)
                            );
                        }
                        if scenario == 1 {
                            let _ = demux
                                .push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));
                        }
                        demux.stop_dvr_runtime(37).unwrap();
                        demux.configure_dvr_runtime(37).unwrap();
                        demux.dvr_mut(37).unwrap().configure_settings(
                            current_mask,
                            0,
                            188,
                            DvrDataFormat::Ts,
                            188,
                        );
                        if scenario == 1 {
                            assert_eq!(
                                demux.dvr_status_event(37).unwrap(),
                                current_enabled.then_some(event)
                            );
                        }
                        demux.configure_dvr_runtime(37).unwrap();
                        demux.dvr_mut(37).unwrap().configure_settings(
                            current_mask,
                            0,
                            188,
                            DvrDataFormat::Ts,
                            188,
                        );
                        let live = demux.dvr_snapshot(37).unwrap();
                        let restore = demux.restore_from_rollback_request(
                            DemuxRuntimeRollbackRestoreRequest::new(token),
                        );
                        if scenario == 1 && saved_enabled != current_enabled {
                            assert_eq!(restore.unwrap_err().error().kind, DemuxRuntimeErrorKind::InvalidState,
                                "overflow={overflow}, saved={saved_enabled}, current={current_enabled}");
                            assert_eq!(demux.dvr_snapshot(37).unwrap(), live);
                        } else {
                            restore.unwrap();
                            let restored = demux.dvr_snapshot(37).unwrap();
                            assert_eq!(restored.status_mask, saved_mask);
                            assert_eq!(
                                restored.pending_overflow || restored.pending_data_ready,
                                scenario == 2
                            );
                            assert_eq!(
                                demux.dvr_status_event(37).unwrap(),
                                (scenario == 2 && saved_enabled).then_some(event)
                            );
                        }
                        assert_eq!(demux.dvr_status_event(37).unwrap(), None);
                        if !overflow {
                            assert_eq!(
                                demux.read_record_dvr_queue_bytes_for_test(37).unwrap(),
                                packet.to_vec()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dvr_rollback_rejects_closed_removed_replaced_and_committed_epoch() {
        let id = 33;
        for kind in [DvrKind::Record, DvrKind::Playback] {
            // Demux隔離、削除、同じ数値IDの再登録、削除なしの同ID置換、
            // flush確定、新しい作用なしの対照をそれぞれ独立に検査する。
            for scenario in 0..6 {
                let mut demux = DemuxRuntime::new(1, 1);
                let register_and_stop = |demux: &mut DemuxRuntime| {
                    demux
                        .register_dvr_from_typed_request(DvrRuntimeRegistrationRequest::new(
                            id, kind, 4096, false,
                        ))
                        .unwrap();
                    demux
                        .configure_dvr_runtime_with_typed_request(DvrRuntimeConfigureRequest::new(
                            id,
                            0,
                            0,
                            0,
                            DvrDataFormat::Ts,
                            188,
                        ))
                        .1
                        .unwrap();
                    demux
                        .start_dvr_runtime_from_typed_request(DvrRuntimeOperationRequest::new(id))
                        .unwrap();
                    demux
                        .stop_dvr_runtime_from_typed_request(DvrRuntimeOperationRequest::new(id))
                        .unwrap();
                };
                register_and_stop(&mut demux);
                let initial = demux.dvr_snapshot(id).unwrap();
                assert_eq!(initial.state, DvrRuntimeState::Stopped);
                let token = demux
                    .rollback_token_from_typed_request(
                        DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                    )
                    .unwrap();
                match scenario {
                    0 => demux
                        .quarantine_runtime_from_typed_request(DemuxRuntimeQuarantineRequest::new())
                        .unwrap(),
                    1 | 2 => {
                        demux
                            .remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(id))
                            .unwrap();
                        if scenario == 2 {
                            register_and_stop(&mut demux);
                        }
                    }
                    3 => register_and_stop(&mut demux),
                    4 => {
                        let report = demux
                            .execute_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(id))
                            .unwrap();
                        assert!(report.runtime_state_result.is_ok());
                        assert!(report.record_index_reset.is_ok());
                        let snapshot = demux.dvr_snapshot(id).unwrap();
                        if kind == DvrKind::Playback {
                            assert_eq!(snapshot.generation, initial.generation + 1);
                        } else {
                            assert_eq!(snapshot.generation, initial.generation);
                        }
                    }
                    _ => {}
                }
                let state_before = demux.state();
                let dvr_before = demux.dvr_snapshot(id);
                let restore = demux
                    .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(token));
                if scenario == 5 {
                    restore.unwrap();
                } else {
                    assert_eq!(
                        restore.unwrap_err().error().kind,
                        DemuxRuntimeErrorKind::InvalidState,
                        "kind={kind:?} scenario={scenario}",
                    );
                }
                assert_eq!(demux.state(), state_before);
                assert_eq!(demux.dvr_snapshot(id), dvr_before);
                if scenario >= 2 {
                    let report = demux
                        .execute_dvr_queue_cleanup(DvrRuntimeOperationRequest::new(id))
                        .unwrap();
                    assert!(report.runtime_state_result.is_ok());
                    assert!(report.record_index_reset.is_ok());
                }
            }
        }
    }

    #[test]
    fn dvr_rollback_keeps_uncommitted_configuration_and_empty_new_child_removal() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            for reconfigure in [false, true] {
                for remove_before_restore in [false, true] {
                    let id = 33;
                    let mut demux = DemuxRuntime::new(1, 1);
                    let register = |demux: &mut DemuxRuntime, id| {
                        demux
                            .register_dvr_from_typed_request(DvrRuntimeRegistrationRequest::new(
                                id, kind, 4096, false,
                            ))
                            .unwrap();
                    };
                    register(&mut demux, id);
                    let configure = |demux: &mut DemuxRuntime| {
                        demux
                            .configure_dvr_runtime_with_typed_request(
                                DvrRuntimeConfigureRequest::new(
                                    id,
                                    0,
                                    0,
                                    0,
                                    DvrDataFormat::Ts,
                                    188,
                                ),
                            )
                            .1
                            .unwrap();
                    };
                    if reconfigure {
                        configure(&mut demux);
                        demux
                            .start_dvr_runtime_from_typed_request(DvrRuntimeOperationRequest::new(
                                id,
                            ))
                            .unwrap();
                        demux
                            .stop_dvr_runtime_from_typed_request(DvrRuntimeOperationRequest::new(
                                id,
                            ))
                            .unwrap();
                    }
                    let saved = demux.dvr_snapshot(id).unwrap();
                    let token = demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                        )
                        .unwrap();
                    configure(&mut demux);
                    assert_ne!(demux.dvr_snapshot(id).unwrap().generation, saved.generation);
                    // 新規の空DVRはrollback対象であり、その除去が保存済みDVRの寿命を変えない。
                    register(&mut demux, id + 1);
                    if remove_before_restore {
                        demux
                            .remove_dvr_from_typed_request(DvrRuntimeOperationRequest::new(id + 1))
                            .unwrap();
                    }
                    demux
                        .restore_from_rollback_request(DemuxRuntimeRollbackRestoreRequest::new(
                            token,
                        ))
                        .unwrap();
                    assert_eq!(demux.dvr_snapshot(id).unwrap(), saved);
                    assert!(demux.dvr_snapshot(id + 1).is_err());
                }
            }
        }
    }

    #[test]
    fn frontend_replacement_queue_preflight_reads_dvr_epoch_without_snapshot() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            for poisoned in [false, true] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_dvr(DemuxRuntime::open_dvr_runtime(33, 1, kind, 4096, true))
                    .unwrap();
                let before = demux.dvr_snapshot(33).unwrap();
                if poisoned {
                    demux.poison_dvr_epoch_for_test(33);
                }
                for _ in 0..2 {
                    let result = demux.validate_frontend_replacement_queue_state();
                    if poisoned {
                        let error = result.unwrap_err();
                        assert_eq!(error.id, Some(33));
                        assert!(matches!(
                            error.kind,
                            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                        ));
                    } else {
                        result.unwrap();
                    }
                    assert_eq!(demux.dvr_snapshot(33).unwrap(), before);
                    assert_eq!(demux.generation(), 1);
                    assert_eq!(demux.rollback_snapshot_count_for_test(), 0);
                }
            }
        }
    }

    #[test]
    fn dvr_configure_reports_actual_commit_rejection_and_generation_isolation() {
        for kind in [DvrKind::Record, DvrKind::Playback] {
            for (generation, poison, isolation_fault) in [
                (1, false, false),
                (1, true, false),
                (u64::MAX, false, false),
                (u64::MAX, false, true),
            ] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_dvr(DemuxRuntime::open_dvr_runtime(
                        33, generation, kind, 4096, true,
                    ))
                    .unwrap();
                let before = demux.dvr_snapshot(33).unwrap();
                if poison {
                    demux.poison_dvr_epoch_for_test(33);
                }
                if isolation_fault {
                    demux
                        .register_dvr(DemuxRuntime::open_dvr_runtime(
                            34,
                            1,
                            DvrKind::Record,
                            4096,
                            true,
                        ))
                        .unwrap();
                    demux.poison_dvr_epoch_for_test(34);
                }
                let (report, result) = demux.configure_dvr_runtime_with_typed_request(
                    DvrRuntimeConfigureRequest::new(33, 1, 188, 376, DvrDataFormat::Ts, 188),
                );
                let mut steps = vec![
                    DvrConfigureStep::ValidateState,
                    DvrConfigureStep::ApplySoftDemuxConfig,
                ];
                let expected = if generation == u64::MAX {
                    let error = result.unwrap_err();
                    assert_eq!(error.kind, DemuxRuntimeErrorKind::GenerationExhausted);
                    assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
                    assert_eq!(demux.dvr(33).unwrap().state(), DvrRuntimeState::Failed);
                    steps.push(DvrConfigureStep::QuarantineOnGenerationExhausted);
                    if isolation_fault {
                        let cleanup = error.isolation_error().unwrap();
                        assert_eq!(cleanup.id, Some(34));
                        assert!(matches!(
                            cleanup.kind,
                            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(
                                QueueRuntimeError {
                                    kind: QueueRuntimeErrorKind::EpochLockPoisoned(_),
                                    ..
                                }
                            )
                        ));
                    } else {
                        assert!(error.isolation_error().is_none());
                    }
                    DvrConfigureOutcome::QuarantinedOnGenerationExhausted {
                        cleanup_error: error.isolation_error().cloned(),
                    }
                } else if poison {
                    assert!(result.is_err());
                    assert_eq!(demux.dvr_snapshot(33).unwrap(), before);
                    assert_eq!(demux.state(), DemuxRuntimeState::Open);
                    DvrConfigureOutcome::Failed {
                        failed_step: DvrConfigureStep::ApplySoftDemuxConfig,
                    }
                } else {
                    assert_eq!(result.unwrap(), DvrConfigureOutcome::Committed);
                    let after = demux.dvr_snapshot(33).unwrap();
                    assert_eq!(after.generation, generation + 1);
                    assert_eq!(
                        (
                            after.status_mask,
                            after.low_threshold_bytes,
                            after.high_threshold_bytes,
                            after.packet_size
                        ),
                        (1, 188, 376, Some(188))
                    );
                    steps.push(DvrConfigureStep::Commit);
                    DvrConfigureOutcome::Committed
                };
                assert_eq!(report.steps(), steps);
                assert_eq!(report.outcome(), &expected);
            }
        }
    }

    #[test]
    fn generation_boundary_overflow_quarantines_demux() {
        let mut demux = DemuxRuntime::new(1, u64::MAX);
        let result = demux.apply_stream_boundary(PipelineBoundaryReason::TuneStart);
        assert!(result.is_err());
        assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
    }

    #[test]
    fn section_generation_overflow_marks_target_filter_failed() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                35,
                1,
                FilterOpenType::TsSection,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                35,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(35).unwrap();
        demux
            .register_filter(open_filter_runtime_with_queue(
                36,
                1,
                FilterOpenType::TsRaw,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                36,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(36).unwrap();
        let pid = packet_pid(0x0100);
        demux
            .pipeline_mut()
            .section_assembler_generations
            .insert((TsInputOrigin::frontend(1), pid), u64::MAX);

        let packet = raw_ts_packet(0x0100, 0, &[0x00, 0x00, 0x01, 0x02]);
        let report = demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));

        assert!(report.diagnostics.contains(
            &packet_pipeline::PipelineDiagnostic::SectionGenerationOverflow {
                pid,
                filter_ids: vec![35],
            }
        ));
        assert!(!report
            .delivery_actions
            .contains(&packet_pipeline::PipelineDeliveryAction::SectionPayload { filter_id: 35 }));
        assert_eq!(
            demux.filter(35).unwrap().state(),
            FilterRuntimeState::Failed
        );
        assert_eq!(
            demux.filter(36).unwrap().state(),
            FilterRuntimeState::Started
        );
    }

    #[test]
    fn pes_generation_overflow_marks_target_filter_failed_without_av_delivery() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(open_filter_runtime_with_queue(
                37,
                1,
                FilterOpenType::TsVideo,
                None,
            ))
            .unwrap();
        demux
            .configure_filter_runtime(
                37,
                FilterPipelineConfig {
                    tpid: Some(0x0100),
                    raw: false,
                    record_index: None,
                },
            )
            .unwrap();
        demux.start_filter_runtime(37).unwrap();
        let pid = packet_pid(0x0100);
        demux
            .pipeline_mut()
            .pes_assembler_generations
            .insert((TsInputOrigin::frontend(1), pid), u64::MAX);

        let packet = pes_start_packet(0x0100, 0, &[0x00, 0x00, 0x01, 0xe0, 0x00]);
        let report = demux.push_ts_packet_from_origin(&packet, TsInputOrigin::frontend(1));

        assert!(report.diagnostics.contains(
            &packet_pipeline::PipelineDiagnostic::PesGenerationOverflow {
                pid,
                filter_ids: vec![37],
            }
        ));
        assert!(!report
            .delivery_actions
            .contains(&packet_pipeline::PipelineDeliveryAction::AvPayload { filter_id: 37 }));
        assert_eq!(
            demux.filter(37).unwrap().state(),
            FilterRuntimeState::Failed
        );
    }

    #[test]
    fn generation_boundary_resets_pipeline_and_bumps_generation() {
        let mut demux = DemuxRuntime::new(1, 7);
        let report = demux
            .apply_stream_boundary(PipelineBoundaryReason::TuneStart)
            .unwrap();
        assert_eq!(report.next_generation, DemuxStreamGeneration(8));
        assert_eq!(demux.generation(), 8);
    }
}
