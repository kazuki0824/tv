use maleicacid_tuner_hal2_demux::{
    DemuxRuntime, DvrFilterLinkRequest, DvrKind, DvrRuntimeConfigureRequest,
    DvrRuntimeOperationRequest, DvrRuntimeRegistrationRequest, FilterConfig, FilterConfigKind,
    FilterDelayHint, FilterDelayHintRuntimeRequest, FilterOpenType, FilterRuntimeConfigureRequest,
    FilterRuntimeOperationRequest, FilterRuntimeRegistrationRequest, OpenFilterRequest,
    PipelineGeneratedEvent, QueueDescriptorQueryError, RecordIndexSettings, TsInputOrigin,
    TsRecordEventData, ValidatedPacketIngressRequest, ValidatedTsPacket, AVC_SC_I_SLICE,
    DEMUX_TS_INDEX_PAYLOAD_UNIT_START, DEMUX_TS_INDEX_PRIORITY, HEVC_SC_SPS, RECORD_SC_TYPE_NONE,
    RECORD_SC_TYPE_SC, RECORD_SC_TYPE_SC_AVC, RECORD_SC_TYPE_SC_HEVC, RECORD_SC_TYPE_SC_VVC,
};
use maleicacid_tuner_hal2_fmq::{host_ci_queue_snapshots, host_ci_reset_queue_registry};

static QUEUE_REGISTRY_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[no_mangle]
pub extern "C" fn tuner_dmabuf_heap_alloc_system(_len: usize) -> i32 {
    -1
}

fn record_packet(pid: u16, continuity_counter: u8) -> [u8; 188] {
    let mut packet = [0xffu8; 188];
    packet[0] = 0x47;
    packet[1] = 0x40 | (((pid >> 8) as u8) & 0x1f);
    packet[2] = pid as u8;
    packet[3] = 0x10 | (continuity_counter & 0x0f);
    packet
}

fn configured_record_demux() -> DemuxRuntime {
    record_demux(RecordIndexSettings {
        ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
        sc_index_type: RECORD_SC_TYPE_NONE,
        sc_index_mask: 0,
    })
}

fn record_demux(settings: RecordIndexSettings) -> DemuxRuntime {
    host_ci_reset_queue_registry();
    let mut demux = DemuxRuntime::new(1, 1);
    let request = OpenFilterRequest {
        open_type: FilterOpenType::TsRecord,
        buffer_size: 4096,
        callback_present: true,
    };
    demux
        .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(1, &request, 64))
        .expect("record filter open must create its owned Filter FMQ");
    let (_, configured) =
        demux.configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
            1,
            FilterConfig {
                open_type: FilterOpenType::TsRecord,
                tpid: 0x0100,
                kind: FilterConfigKind::TsRecord(settings),
            },
        ));
    configured.expect("record filter configure must succeed");
    demux
        .start_filter_runtime_from_typed_request(FilterRuntimeOperationRequest::new(1))
        .expect("record filter start must succeed");

    demux
        .register_dvr_from_typed_request(DvrRuntimeRegistrationRequest::new(
            2,
            DvrKind::Record,
            8192,
            true,
        ))
        .expect("record DVR open must succeed");
    let (_, configured) =
        demux.configure_dvr_runtime_with_typed_request(DvrRuntimeConfigureRequest::new(2));
    configured.expect("record DVR configure must succeed");
    let prepared = demux
        .prepare_attach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(2, 1))
        .expect("record DVR attach prepare must succeed");
    demux
        .commit_prepared_dvr_filter_relation(prepared)
        .expect("record DVR attach commit must succeed");
    demux
        .start_dvr_runtime_from_typed_request(DvrRuntimeOperationRequest::new(2))
        .expect("record DVR start must succeed");
    demux
}

#[test]
fn record_filter_exports_standard_filter_fmq_descriptor() {
    let _queue_registry_test_guard = QUEUE_REGISTRY_TEST_LOCK
        .lock()
        .expect("host FMQ試験registryのロックが汚染されていません");
    assert!(FilterOpenType::TsRecord.has_filter_fmq());
    assert!(!FilterOpenType::TsRecord.uses_filter_fmq_for_payload());

    let demux = configured_record_demux();
    let descriptor = demux
        .filter_queue_descriptor_export_plan(1)
        .and_then(|plan| {
            plan.export_descriptor()
                .map_err(QueueDescriptorQueryError::Runtime)
        })
        .expect("record filter getQueueDesc path must export a valid descriptor");
    let (grantors, fds, _ints, quantum, _flags) = descriptor.into_parts();
    assert!(!grantors.is_empty());
    assert!(!fds.is_empty());
    assert!(quantum > 0);
}

#[test]
fn record_payload_stays_on_dvr_fmq_and_byte_number_follows_dvr_commits() {
    let _queue_registry_test_guard = QUEUE_REGISTRY_TEST_LOCK
        .lock()
        .expect("host FMQ試験registryのロックが汚染されていません");
    let mut demux = configured_record_demux();
    let first = record_packet(0x0100, 0);
    let first_validated = ValidatedTsPacket::validate(&first).expect("first packet must be valid");
    let first_report = demux.push_validated_ts_packet_from_typed_request(
        ValidatedPacketIngressRequest::new(&first_validated, TsInputOrigin::frontend(1)),
    );
    assert!(first_report.generated_events.iter().any(|event| matches!(
        event,
        PipelineGeneratedEvent::RecordIndex { filter_id: 1, data }
            if data.byte_number == 0
    )));
    assert!(first_report.generated_events.iter().all(|event| !matches!(
        event,
        PipelineGeneratedEvent::FilterStatus { filter_id: 1, .. }
    )));

    let second = record_packet(0x0100, 1);
    let second_validated =
        ValidatedTsPacket::validate(&second).expect("second packet must be valid");
    let second_report = demux.push_validated_ts_packet_from_typed_request(
        ValidatedPacketIngressRequest::new(&second_validated, TsInputOrigin::frontend(1)),
    );
    assert!(second_report.generated_events.iter().any(|event| matches!(
        event,
        PipelineGeneratedEvent::RecordIndex { filter_id: 1, data }
            if data.byte_number == 188
    )));
    assert!(second_report.generated_events.iter().all(|event| !matches!(
        event,
        PipelineGeneratedEvent::FilterStatus { filter_id: 1, .. }
    )));

    let queues = host_ci_queue_snapshots();
    assert_eq!(
        queues.len(),
        2,
        "record filter and record DVR must each own one queue"
    );
    assert!(
        queues[0].is_empty(),
        "record payload must not enter the Filter FMQ"
    );
    assert_eq!(
        queues[1],
        [first.to_vec(), second.to_vec()].concat(),
        "record payload must be committed to the Record DVR FMQ"
    );
}

fn record_events(demux: &mut DemuxRuntime, packet: &[u8; 188]) -> Vec<TsRecordEventData> {
    let validated = ValidatedTsPacket::validate(packet).unwrap();
    demux
        .push_validated_ts_packet_from_typed_request(ValidatedPacketIngressRequest::new(
            &validated,
            TsInputOrigin::frontend(1),
        ))
        .generated_events
        .into_iter()
        .filter_map(|event| match event {
            PipelineGeneratedEvent::RecordIndex { filter_id: 1, data } => Some(data),
            _ => None,
        })
        .collect()
}

fn payload_packet(cc: u8, pusi: bool, payload: &[u8]) -> [u8; 188] {
    assert!(!payload.is_empty() && payload.len() <= 184);
    let mut packet = record_packet(0x0100, cc);
    packet[1] = 0x21 | if pusi { 0x40 } else { 0 };
    if payload.len() < 184 {
        let adaptation_length = 183 - payload.len();
        packet[3] |= 0x20;
        packet[4] = adaptation_length as u8;
        if adaptation_length > 0 {
            packet[5] = 0;
        }
    }
    packet[188 - payload.len()..].copy_from_slice(payload);
    packet
}

#[test]
fn recording_dispatches_each_index_once_and_delay_starts_with_first_index() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for delay in [0, 376] {
        let mut demux = configured_record_demux();
        demux
            .set_filter_delay_hint_from_typed_request(FilterDelayHintRuntimeRequest::new(
                1,
                FilterDelayHint::DataSizeDelayBytes(delay),
            ))
            .unwrap();
        demux
            .set_filter_delay_hint_from_typed_request(FilterDelayHintRuntimeRequest::new(
                1,
                FilterDelayHint::TimeDelayMs(if delay == 0 { 0 } else { 60_000 }),
            ))
            .unwrap();
        let packets = [
            payload_packet(0, false, &[0xff; 184]),
            payload_packet(1, true, &[0xff; 184]),
            payload_packet(2, true, &[0xff; 184]),
        ];
        let mut offsets = Vec::new();
        let mut pending = Vec::new();
        for packet in &packets {
            offsets.push(
                record_events(&mut demux, packet)
                    .into_iter()
                    .map(|event| event.byte_number)
                    .collect::<Vec<_>>(),
            );
            let snapshot = demux.filter_snapshot(1).unwrap();
            pending.push(snapshot.queued_bytes);
            assert_eq!(
                snapshot.delivery_not_before.is_some(),
                delay != 0 && snapshot.queued_bytes > 0
            );
        }
        if delay == 0 {
            assert_eq!(offsets, [vec![], vec![188], vec![376]]);
            assert_eq!(pending, [0, 0, 0]);
        } else {
            assert_eq!(offsets, [vec![], vec![], vec![188, 376]]);
            assert_eq!(pending, [0, 188, 0]);
        }
        assert_eq!(host_ci_queue_snapshots()[1], packets.concat());
    }
}

fn video_pes(packet_length: u16, pts: Option<u8>) -> Vec<u8> {
    let [hi, lo] = packet_length.to_be_bytes();
    let mut header = vec![0, 0, 1, 0xe0, hi, lo, 0x80, 0, 0];
    if let Some(pts) = pts {
        header[7] = 0x80;
        header[8] = 5;
        header.extend([0x21, 0, 1, 0, 1 | (pts << 1)]);
    }
    header
}

#[test]
fn recording_uses_actual_output_positions_and_pes_header_without_waiting_for_body() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for packet_length in [0, 178, 362] {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            sc_index_type: RECORD_SC_TYPE_SC,
            sc_index_mask: 8,
        });
        let mut first = video_pes(packet_length, Some(7));
        let sc_offset = first.len() + 4;
        first.extend([0, 0, 1, 0xb3]);
        first.resize(184, 0xff);
        let packet = payload_packet(0, true, &first);
        let indexes = record_events(&mut demux, &packet);
        assert_eq!(
            indexes
                .iter()
                .map(|event| (
                    event.byte_number,
                    event.ts_index_mask,
                    event.sc_index_mask_bits,
                    event.pts
                ))
                .collect::<Vec<_>>(),
            [(0, 2, 0, 7), (sc_offset as i64, 0, 8, 7)]
        );
        if packet_length == 362 {
            // 完結した長いPESの途中はPUSIなし。次PESの開始は同じ検出位置で扱う。
            let second = payload_packet(1, false, &[0xff; 184]);
            assert!(record_events(&mut demux, &second).is_empty());
        }
    }
}

#[test]
fn recording_does_not_treat_continuation_bytes_or_malformed_pes_as_header() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for previous in [false, true] {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: DEMUX_TS_INDEX_PRIORITY,
            sc_index_type: RECORD_SC_TYPE_SC,
            sc_index_mask: 8,
        });
        let mut cc = 0;
        if previous {
            let mut first = video_pes(362, Some(7));
            first[3] = 0xbd; // private_stream_1, valid length spans both TS packets.
            first.resize(184, 0xff);
            let indexes = record_events(&mut demux, &payload_packet(cc, true, &first));
            assert_eq!(indexes[0].pts, 7);
            cc += 1;
            let mut body = video_pes(362, Some(9));
            body[3] = 0xbd;
            body.resize(184, 0xff);
            let indexes = record_events(&mut demux, &payload_packet(cc, false, &body));
            assert_eq!(indexes[0].pts, -1);
            cc += 1;
        }
        let mut malformed = vec![0, 0, 1, 0xe0, 0, 178, 0, 0, 0, 0, 0, 1, 0xb3];
        malformed.resize(184, 0xff);
        let indexes = record_events(&mut demux, &payload_packet(cc, true, &malformed));
        assert_eq!(indexes.len(), 1);
        assert_eq!(indexes[0].sc_index_mask_bits, 0);
        assert_eq!(indexes[0].pts, -1);
        let mut next = video_pes(0, Some(9));
        next.resize(184, 0xff);
        let indexes = record_events(&mut demux, &payload_packet(cc + 1, true, &next));
        assert_eq!(indexes[0].pts, 9);
    }
}

#[test]
fn recording_sc_classification_is_invariant_to_ts_payload_split() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for (codec, wanted, start_code) in [
        (RECORD_SC_TYPE_SC, 1, &[0, 0, 1, 0, 0, 8][..]),
        (
            RECORD_SC_TYPE_SC_AVC,
            AVC_SC_I_SLICE,
            &[0, 0, 1, 0x65, 0x33][..],
        ),
        (RECORD_SC_TYPE_SC_HEVC, HEVC_SC_SPS, &[0, 0, 1, 0x42, 1][..]),
    ] {
        for split in 0..=start_code.len() {
            let mut demux = record_demux(RecordIndexSettings {
                ts_index_mask: 0,
                sc_index_type: codec,
                sc_index_mask: wanted,
            });
            let mut first = video_pes(0, None);
            first.resize(184 - split, 0xff);
            first.extend_from_slice(&start_code[..split]);
            let second = &start_code[split..];
            let mut indexes = record_events(&mut demux, &payload_packet(0, true, &first));
            if !second.is_empty() {
                indexes.extend(record_events(&mut demux, &payload_packet(1, false, second)));
            }
            let expected_offset = if split == 0 {
                376 - start_code.len()
            } else {
                188 - split
            };
            assert_eq!(
                indexes
                    .iter()
                    .map(|event| (event.byte_number, event.sc_index_mask_bits))
                    .collect::<Vec<_>>(),
                [(expected_offset as i64, wanted)],
                "codec={codec} split={split}"
            );
        }
    }
}

#[test]
fn recording_vvc_and_avc_index_codes_follow_codec_syntax() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for (nal_type, mask) in [(7, 1), (8, 2), (9, 4), (10, 8)] {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: 0,
            sc_index_type: RECORD_SC_TYPE_SC_VVC,
            sc_index_mask: mask,
        });
        let payload = [0, 0, 1, 0, (nal_type << 3) | 1];
        let indexes = record_events(&mut demux, &payload_packet(0, true, &payload));
        assert_eq!(indexes.len(), 1);
        assert_eq!(indexes[0].sc_index_mask_bits, mask);
    }
    for (nal, expected) in [
        ([0x43, 0x33, 0x80], false),
        ([0x44, 0x33, 0x80], false),
        ([0x41, 0x8d, 0x80], false),
        ([0x42, 0x33, 0x80], true),
        ([0x41, 0x33, 0x80], true),
    ] {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: 0,
            sc_index_type: RECORD_SC_TYPE_SC_AVC,
            sc_index_mask: AVC_SC_I_SLICE,
        });
        let payload = [0, 0, 1, nal[0], nal[1], nal[2]];
        let indexes = record_events(&mut demux, &payload_packet(0, true, &payload));
        assert_eq!(indexes.len(), usize::from(expected));
        if expected {
            assert_eq!(indexes[0].first_mb_in_slice, 5);
        }
    }
}

#[test]
fn recording_sc_only_uses_pes_start_offsets_with_or_without_previous_pes() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for previous in [false, true] {
        for length in [0, 178, 362] {
            let mut demux = record_demux(RecordIndexSettings {
                ts_index_mask: 0,
                sc_index_type: RECORD_SC_TYPE_SC,
                sc_index_mask: 8,
            });
            let mut cc = 0;
            if previous {
                let mut earlier = video_pes(178, None);
                earlier.resize(184, 0xff);
                assert!(record_events(&mut demux, &payload_packet(cc, true, &earlier)).is_empty());
                cc += 1;
            }
            let mut payload = video_pes(length, None);
            payload.extend([0, 0, 1, 0xb3]);
            payload.resize(184, 0xff);
            let indexes = record_events(&mut demux, &payload_packet(cc, true, &payload));
            assert_eq!(indexes.len(), 1);
            assert_eq!(indexes[0].byte_number, i64::from(cc) * 188 + 13);
            if length == 362 {
                cc += 1;
                assert!(
                    record_events(&mut demux, &payload_packet(cc, false, &[0xff; 184])).is_empty()
                );
            }
            cc += 1;
            let mut second = video_pes(178, None);
            second.extend([0xff; 7]);
            second.extend([0, 0, 1, 0xb3]);
            second.resize(184, 0xff);
            let indexes = record_events(&mut demux, &payload_packet(cc, true, &second));
            assert_eq!(indexes.len(), 1);
            assert_eq!(indexes[0].byte_number, i64::from(cc) * 188 + 20);
        }
    }
}

#[test]
fn recording_ts_only_reports_pts_as_soon_as_valid_pes_header_is_complete() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for packet_length in [0, 178, 362] {
        let mut demux = configured_record_demux();
        let mut payload = video_pes(packet_length, Some(7));
        payload.resize(184, 0xff);
        let indexes = record_events(&mut demux, &payload_packet(0, true, &payload));
        assert_eq!(indexes.len(), 1);
        assert_eq!((indexes[0].byte_number, indexes[0].pts), (0, 7));
        if packet_length == 362 {
            assert!(record_events(&mut demux, &payload_packet(1, false, &[0xff; 184])).is_empty());
        }
    }
}

#[test]
fn recording_multiple_start_codes_keep_each_physical_location() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    let mut demux = record_demux(RecordIndexSettings {
        ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
        sc_index_type: RECORD_SC_TYPE_SC,
        sc_index_mask: 8,
    });
    let mut payload = video_pes(0, None);
    payload.extend([0, 0, 1, 0xb3, 0xff, 0, 0, 1, 0xb3]);
    payload.resize(184, 0xff);
    let packet = payload_packet(0, true, &payload);
    let indexes = record_events(&mut demux, &packet);
    assert_eq!(
        indexes
            .iter()
            .map(|event| (
                event.byte_number,
                event.ts_index_mask,
                event.sc_index_mask_bits
            ))
            .collect::<Vec<_>>(),
        [(0, 2, 0), (13, 0, 8), (18, 0, 8)],
    );
    assert_eq!(host_ci_queue_snapshots()[1], packet);
}

#[test]
fn recording_retains_only_same_pes_timestamp_for_split_code() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for split in 1..6 {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            sc_index_type: RECORD_SC_TYPE_SC,
            sc_index_mask: 1,
        });
        let code = [0, 0, 1, 0, 0, 8];
        let mut first = video_pes(0, Some(7));
        first.resize(184 - split, 0xff);
        first.extend_from_slice(&code[..split]);
        assert_eq!(
            record_events(&mut demux, &payload_packet(0, true, &first))[0].pts,
            7
        );
        let indexes = record_events(&mut demux, &payload_packet(1, false, &code[split..]));
        assert_eq!(indexes.len(), 1);
        assert_eq!(
            (indexes[0].byte_number, indexes[0].pts),
            ((188 - split) as i64, 7)
        );
        // 同じPESでも先頭ヘッダーと無関係な後続開始符号にPTSを流用しない。
        let indexes = record_events(&mut demux, &payload_packet(2, false, &code));
        assert_eq!(indexes.len(), 1);
        assert_eq!(indexes[0].pts, -1);
        // 新しいPESでは独立して時刻を取得する。
        let mut next = video_pes(0, Some(9));
        next.extend_from_slice(&code);
        let indexes = record_events(&mut demux, &payload_packet(3, true, &next));
        assert_eq!(indexes.len(), 2);
        assert!(indexes.iter().all(|index| index.pts == 9));
    }
}

#[test]
fn recording_distinguishes_split_raw_prefix_from_new_pusi() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for pusi in [false, true] {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: 0,
            sc_index_type: RECORD_SC_TYPE_SC,
            sc_index_mask: 8,
        });
        assert!(record_events(&mut demux, &payload_packet(0, true, &[0, 0])).is_empty());
        let indexes = record_events(&mut demux, &payload_packet(1, pusi, &[1, 0xb3]));
        if pusi {
            assert!(indexes.is_empty());
        } else {
            assert_eq!(indexes.len(), 1);
            assert_eq!(indexes[0].byte_number, 186);
        }
        let indexes = record_events(&mut demux, &payload_packet(2, true, &[0, 0, 1, 0xb3]));
        assert_eq!(indexes.len(), 1);
        assert_eq!(indexes[0].byte_number, 560);
    }
}
