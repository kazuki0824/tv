use maleicacid_tuner_hal2_demux::{
    DemuxRuntime, DvrFilterLinkRequest, DvrKind, DvrRuntimeConfigureRequest,
    DvrRuntimeOperationRequest, DvrRuntimeRegistrationRequest, FilterConfig, FilterConfigKind,
    FilterDelayHint, FilterDelayHintRuntimeRequest, FilterOpenType, FilterRuntimeConfigureRequest,
    FilterRuntimeOperationRequest, FilterRuntimeRegistrationRequest, FilterRuntimeState,
    OpenFilterRequest, PipelineGeneratedEvent, QueueDescriptorQueryError, RecordIndexSettings,
    TsInputOrigin, TsRecordEventData, ValidatedPacketIngressRequest, ValidatedTsPacket,
    AVC_SC_I_SLICE, DEMUX_TS_INDEX_PAYLOAD_UNIT_START, DEMUX_TS_INDEX_PRIORITY, HEVC_SC_IDR_W_RADL,
    HEVC_SC_SPS, RECORD_SC_TYPE_NONE, RECORD_SC_TYPE_SC, RECORD_SC_TYPE_SC_AVC,
    RECORD_SC_TYPE_SC_HEVC, RECORD_SC_TYPE_SC_VVC, VVC_SC_IDR_W_RADL,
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
    demux
        .attach_dvr_filter_from_typed_request(DvrFilterLinkRequest::new(2, 1))
        .expect("record DVR attach must succeed");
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
    assert!(first_report
        .observations()
        .generated_events
        .iter()
        .any(|event| matches!(
            event,
            PipelineGeneratedEvent::RecordIndex { filter_id: 1, data }
                if data.byte_number == 0
        )));
    assert!(first_report
        .observations()
        .generated_events
        .iter()
        .all(|event| !matches!(
            event,
            PipelineGeneratedEvent::FilterStatus { filter_id: 1, .. }
        )));

    let second = record_packet(0x0100, 1);
    let second_validated =
        ValidatedTsPacket::validate(&second).expect("second packet must be valid");
    let second_report = demux.push_validated_ts_packet_from_typed_request(
        ValidatedPacketIngressRequest::new(&second_validated, TsInputOrigin::frontend(1)),
    );
    assert!(second_report
        .observations()
        .generated_events
        .iter()
        .any(|event| matches!(
            event,
            PipelineGeneratedEvent::RecordIndex { filter_id: 1, data }
                if data.byte_number == 188
        )));
    assert!(second_report
        .observations()
        .generated_events
        .iter()
        .all(|event| !matches!(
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
    let mut report = demux.push_validated_ts_packet_from_typed_request(
        ValidatedPacketIngressRequest::new(&validated, TsInputOrigin::frontend(1)),
    );
    let indexes = report
        .observations()
        .generated_events
        .iter()
        .filter_map(|event| match event {
            PipelineGeneratedEvent::RecordIndex { filter_id: 1, data } => Some(*data),
            _ => None,
        })
        .collect();
    for order in report.take_callback_orders() {
        let id = order.filter_id();
        let mut permit = demux
            .filter_callback_admission(&order)
            .unwrap()
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        assert!(demux
            .begin_callback_delivery_call(id, &mut permit, &[&order])
            .unwrap());
        demux.commit_callback_delivery(id, permit).unwrap();
    }
    indexes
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

fn video_pes(packet_length: u16, pts: Option<u64>) -> Vec<u8> {
    let [hi, lo] = packet_length.to_be_bytes();
    let mut header = vec![0, 0, 1, 0xe0, hi, lo, 0x80, 0, 0];
    if let Some(pts) = pts {
        header[7] = 0x80;
        header[8] = 5;
        header.extend([
            0x21 | (((pts >> 30) as u8 & 7) << 1),
            (pts >> 22) as u8,
            1 | (((pts >> 15) as u8 & 0x7f) << 1),
            (pts >> 7) as u8,
            1 | ((pts as u8 & 0x7f) << 1),
        ]);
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

// 32×48黒画像をlibx264で符号化し、任意SEIだけを除いたAUD/SPS/PPS/IDR。
// 独立単slice画像とmacroblock rowごとの3slice画像をデコーダで確認した。
const AVC_AU_PREFIX: [u8; 39] = [
    0x00, 0x00, 0x00, 0x01, 0x09, 0x10, 0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xc0, 0x0a, 0xdc, 0x9e,
    0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xca, 0x3c, 0x48, 0x9e, 0x00,
    0x00, 0x00, 0x01, 0x68, 0xce, 0x0f, 0xc8,
];
const AVC_SINGLE_SLICE: [u8; 18] = [
    0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x3a, 0x26, 0x28, 0x00, 0x09, 0x02, 0xc9, 0xd7, 0x5d,
    0x75, 0xe0,
];
const AVC_THREE_SLICES: [u8; 42] = [
    0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x3a, 0x26, 0x28, 0x00, 0x09, 0x02, 0xc9, 0xe0, 0x00, 0x00,
    0x01, 0x65, 0x62, 0x21, 0x0e, 0x89, 0x8a, 0x00, 0x02, 0x40, 0xb2, 0x78, 0x00, 0x00, 0x01, 0x65,
    0x28, 0x88, 0x43, 0xa2, 0x62, 0x80, 0x00, 0x90, 0x2c, 0x9e,
];

fn finish_record_delay(demux: &mut DemuxRuntime) -> Vec<TsRecordEventData> {
    demux
        .set_filter_delay_hint_from_typed_request(FilterDelayHintRuntimeRequest::new(
            1,
            FilterDelayHint::DataSizeDelayBytes(0),
        ))
        .unwrap();
    demux
        .set_filter_delay_hint_from_typed_request(FilterDelayHintRuntimeRequest::new(
            1,
            FilterDelayHint::TimeDelayMs(1),
        ))
        .unwrap();
    if let Some(deadline) = demux.next_filter_delivery_deadline() {
        std::thread::sleep(
            deadline.saturating_duration_since(std::time::Instant::now())
                + std::time::Duration::from_millis(1),
        );
    }
    let mut report = demux.take_ready_filter_callback_report().unwrap();
    let indexes: Vec<_> = report
        .generated_events()
        .iter()
        .filter_map(|event| match event {
            PipelineGeneratedEvent::RecordIndex { filter_id: 1, data } => Some(*data),
            _ => None,
        })
        .collect();
    let orders = report.take_callback_orders();
    let callback_indexes: Vec<_> = orders
        .iter()
        .filter_map(|order| match order.event() {
            maleicacid_tuner_hal2_demux::FilterCallbackEvent::RecordIndex(data)
                if order.filter_id() == 1 =>
            {
                Some(*data)
            }
            _ => None,
        })
        .collect();
    assert_eq!(indexes, callback_indexes);
    for order in &orders {
        let mut permit = demux
            .filter_callback_admission(order)
            .unwrap()
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        assert!(demux
            .begin_callback_delivery_call(order.filter_id(), &mut permit, &[order])
            .unwrap());
        demux
            .commit_callback_delivery(order.filter_id(), permit)
            .unwrap();
    }
    indexes
}

#[test]
fn recording_delay_capacity_counts_packet_batches_not_slice_count() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for threshold in [3008, 3196, 0] {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
            sc_index_type: RECORD_SC_TYPE_SC_AVC,
            sc_index_mask: AVC_SC_I_SLICE,
        });
        demux
            .set_filter_delay_hint_from_typed_request(FilterDelayHintRuntimeRequest::new(
                1,
                FilterDelayHint::DataSizeDelayBytes(threshold),
            ))
            .unwrap();
        demux
            .set_filter_delay_hint_from_typed_request(FilterDelayHintRuntimeRequest::new(
                1,
                FilterDelayHint::TimeDelayMs(60_000),
            ))
            .unwrap();
        let mut payload = video_pes(0, None);
        payload.extend(AVC_AU_PREFIX);
        payload.extend(AVC_THREE_SLICES);
        let mut recorded = Vec::new();
        let mut observed = Vec::new();
        let mut expected = Vec::new();
        for cc in 0..18 {
            let packet = payload_packet(cc, true, &payload);
            let events = record_events(&mut demux, &packet);
            let expected_batch = if threshold != 0 && (usize::from(cc) + 1) * 188 == threshold {
                (usize::from(cc) + 1) * 4
            } else {
                0
            };
            assert_eq!(
                events.len(),
                expected_batch,
                "threshold={threshold} cc={cc}"
            );
            observed.extend(events.into_iter().map(|index| index.byte_number));
            let base = i64::from(cc) * 188;
            expected.extend([base, base + 146, base + 160, base + 174]);
            recorded.extend_from_slice(&packet);
            assert_eq!(
                demux.filter_snapshot(1).unwrap().state,
                FilterRuntimeState::Started
            );
        }
        observed.extend(
            finish_record_delay(&mut demux)
                .into_iter()
                .map(|index| index.byte_number),
        );
        assert_eq!(observed, expected);
        let mut report = demux.take_ready_filter_callback_report().unwrap();
        assert!(report.generated_events().is_empty());
        assert!(report.take_callback_orders().is_empty());
        assert_eq!(host_ci_queue_snapshots()[1], recorded);
        assert_eq!(recorded.len(), 3384);
    }
}

#[test]
fn recording_split_pts_header_retains_original_pusi_index_position() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for priority in [false, true] {
        for split in [9, 12, 14, 17] {
            let mut demux = record_demux(RecordIndexSettings {
                ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START
                    | if priority { DEMUX_TS_INDEX_PRIORITY } else { 0 },
                sc_index_type: RECORD_SC_TYPE_NONE,
                sc_index_mask: 0,
            });
            let mut payload = video_pes(0, Some(7));
            payload.extend([0xff; 20]);
            let first = payload_packet(0, true, &payload[..split]);
            let second = payload_packet(1, false, &payload[split..]);
            let mut observed = record_events(&mut demux, &first);
            assert_eq!(observed.len(), usize::from(split >= 14));
            observed.extend(record_events(&mut demux, &second));
            let expected = if priority {
                vec![(0, 7), (188, -1)]
            } else {
                vec![(0, 7)]
            };
            assert_eq!(
                observed
                    .iter()
                    .map(|event| (event.byte_number, event.pts))
                    .collect::<Vec<_>>(),
                expected,
                "split={split}"
            );
            assert_eq!(host_ci_queue_snapshots()[1], [first, second].concat());
        }
    }
}

#[test]
fn recording_incomplete_pts_header_is_invalidated_before_new_pusi_or_gap() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for cc in [1, 2] {
        let mut demux = configured_record_demux();
        let first = payload_packet(0, true, &video_pes(0, Some(7))[..9]);
        assert!(record_events(&mut demux, &first).is_empty());
        let second = payload_packet(cc, true, &video_pes(0, Some(9)));
        let indexes = record_events(&mut demux, &second);
        assert_eq!(
            indexes
                .iter()
                .map(|index| (index.byte_number, index.pts))
                .collect::<Vec<_>>(),
            [(0, -1), (188, 9)]
        );
        assert_eq!(host_ci_queue_snapshots()[1], [first, second].concat());
    }
}

#[test]
fn recording_avc_two_real_access_units_use_pts_of_first_image_only() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    let au = [AVC_AU_PREFIX.as_slice(), AVC_SINGLE_SLICE.as_slice()].concat();
    assert_eq!(au.len(), 57);
    for split in [false, true] {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: 0,
            sc_index_type: RECORD_SC_TYPE_SC_AVC,
            sc_index_mask: AVC_SC_I_SLICE,
        });
        let mut first = video_pes(0, Some(7));
        first.extend_from_slice(&au);
        let mut observed;
        if split {
            let first = payload_packet(0, true, &first);
            let second = payload_packet(1, false, &au);
            observed = record_events(&mut demux, &first);
            observed.extend(record_events(&mut demux, &second));
            assert_eq!(host_ci_queue_snapshots()[1], [first, second].concat());
            assert_eq!(
                observed
                    .iter()
                    .map(|index| index.byte_number)
                    .collect::<Vec<_>>(),
                [170, 358]
            );
        } else {
            first.extend_from_slice(&au);
            let packet = payload_packet(0, true, &first);
            observed = record_events(&mut demux, &packet);
            assert_eq!(host_ci_queue_snapshots()[1], packet);
            assert_eq!(
                observed
                    .iter()
                    .map(|index| index.byte_number)
                    .collect::<Vec<_>>(),
                [113, 170]
            );
        }
        assert_eq!(
            observed.iter().map(|index| index.pts).collect::<Vec<_>>(),
            [7, -1]
        );
    }
}

#[test]
fn recording_avc_pts_survives_every_access_unit_split() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    let au = [AVC_AU_PREFIX.as_slice(), AVC_SINGLE_SLICE.as_slice()].concat();
    assert_eq!(au.len(), 57);
    for split in 0..=au.len() {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: 0,
            sc_index_type: RECORD_SC_TYPE_SC_AVC,
            sc_index_mask: AVC_SC_I_SLICE,
        });
        let mut payload = video_pes(0, Some(7));
        assert_eq!(payload.len(), 14);
        payload.extend_from_slice(&au[..split]);
        let first = payload_packet(0, true, &payload);
        let mut observed = record_events(&mut demux, &first);
        let mut recorded = first.to_vec();
        if split < au.len() {
            let second = payload_packet(1, false, &au[split..]);
            observed.extend(record_events(&mut demux, &second));
            recorded.extend_from_slice(&second);
        }
        let idr_start = AVC_AU_PREFIX.len();
        let expected_offset = if split <= idr_start {
            2 * 188 - (au.len() - idr_start)
        } else {
            188 - split + idr_start
        };
        assert_eq!(
            observed
                .iter()
                .map(|index| (index.byte_number, index.pts))
                .collect::<Vec<_>>(),
            [(expected_offset as i64, 7)],
            "split={split}"
        );
        let mut report = demux.take_ready_filter_callback_report().unwrap();
        assert!(report.generated_events().is_empty());
        assert!(report.take_callback_orders().is_empty());
        assert_eq!(host_ci_queue_snapshots()[1], recorded, "split={split}");
    }
}

// FFmpeg mpeg2video (-g 1 -bf 0), 32×32黒画像25fpsのI picture。
// sequence extension / GOP / picture extension / 2 slicesを含み、4画像を復号確認した。
const MPEG2_I_FRAME: [u8; 75] = [
    0, 0, 1, 0xb3, 2, 0, 0x20, 0x13, 0xff, 0xff, 0xe0, 0x18, 0, 0, 1, 0xb5, 0x14, 0x8a, 0, 1, 0, 0,
    0, 0, 1, 0xb8, 0, 8, 0, 0x40, 0, 0, 1, 0, 0, 0x0f, 0xff, 0xf8, 0, 0, 1, 0xb5, 0x8f, 0xff, 0xf3,
    0x41, 0x80, 0, 0, 1, 1, 0x13, 0xf8, 0x7d, 0x29, 0x48, 0x8b, 0x94, 0xa5, 0x22, 0x20, 0, 0, 1, 2,
    0x13, 0xf8, 0x7d, 0x29, 0x48, 0x8b, 0x94, 0xa5, 0x22, 0x20,
];

#[test]
fn recording_mpeg2_pts_uses_picture_start_across_pes_boundaries() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    let mut es = Vec::new();
    for frame in 0..4 {
        let mut data = MPEG2_I_FRAME;
        // GOP time_codeのpicture countを進める。
        data[28] = frame / 2;
        data[29] = 0x40 | ((frame & 1) << 7);
        es.extend(data);
    }
    let frame_len = MPEG2_I_FRAME.len();
    let picture_start = 30;
    // 2枚目のsequence/GOPを前PESへ移動する全条件、および1枚目のpicture startを
    // PES境界で分割する条件。PTSはpicture startの先頭があるPESに置く。
    for split in
        (frame_len..=frame_len + picture_start).chain(picture_start + 1..=picture_start + 5)
    {
        for bounded in [false, true] {
            let mut demux = record_demux(RecordIndexSettings {
                ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                sc_index_type: RECORD_SC_TYPE_SC,
                sc_index_mask: 1 | 8,
            });
            let bounds = [0, split, frame_len * 2, frame_len * 3, es.len()];
            let pts = [129_600, 133_200, 136_800, 140_400];
            let mut observed = Vec::new();
            let mut recorded = Vec::new();
            for (cc, range) in bounds.windows(2).enumerate() {
                let body = &es[range[0]..range[1]];
                let mut pes = video_pes(
                    if bounded { (8 + body.len()) as u16 } else { 0 },
                    Some(pts[cc]),
                );
                pes.extend_from_slice(body);
                let packet = payload_packet(cc as u8, true, &pes);
                observed.extend(record_events(&mut demux, &packet));
                recorded.extend(packet);
            }
            // 各picture startのES位置を、その先頭バイトがある録画TSの物理位置へ独立に写す。
            let image_offset = |frame: usize, start: usize| {
                let absolute = frame * frame_len + start;
                let packet = bounds
                    .windows(2)
                    .position(|range| (range[0]..range[1]).contains(&absolute))
                    .unwrap();
                ((packet + 1) * 188 - (bounds[packet + 1] - absolute)) as i64
            };
            assert_eq!(
                observed
                    .iter()
                    .filter(|event| event.sc_index_mask_bits == 1)
                    .map(|event| (event.byte_number, event.pts))
                    .collect::<Vec<_>>(),
                (0..4)
                    .map(|frame| (image_offset(frame, picture_start), pts[frame] as i64))
                    .collect::<Vec<_>>(),
                "split={split}, bounded={bounded}"
            );
            assert_eq!(
                observed
                    .iter()
                    .filter(|event| event.sc_index_mask_bits == 8)
                    .map(|event| event.byte_number)
                    .collect::<Vec<_>>(),
                (0..4)
                    .map(|frame| image_offset(frame, 0))
                    .collect::<Vec<_>>(),
                "sequence index split={split}, bounded={bounded}"
            );
            assert_eq!(
                observed
                    .iter()
                    .filter(|event| event.ts_index_mask != 0)
                    .map(|event| event.pts)
                    .collect::<Vec<_>>(),
                pts.map(|value| value as i64)
            );
            assert_eq!(host_ci_queue_snapshots()[1], recorded);
        }
    }
}

#[test]
fn recording_avc_pts_and_prefix_survive_same_video_pes_boundaries() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    let au = [AVC_AU_PREFIX.as_slice(), AVC_SINGLE_SLICE.as_slice()].concat();
    for split in 1..au.len() {
        for bounded in [false, true] {
            for boundary in [0, 1, 2, 3] {
                // 0:連続 1:CC欠落 2:不正ヘッダー 3:異stream_id
                let mut demux = record_demux(RecordIndexSettings {
                    ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
                    sc_index_type: RECORD_SC_TYPE_SC_AVC,
                    sc_index_mask: AVC_SC_I_SLICE,
                });
                let mut first = video_pes(if bounded { (8 + split) as u16 } else { 0 }, Some(7));
                first.extend_from_slice(&au[..split]);
                let first = payload_packet(0, true, &first);
                let mut second = video_pes(
                    if bounded {
                        (8 + 2 * au.len() - split) as u16
                    } else {
                        0
                    },
                    Some(9),
                );
                second.extend_from_slice(&au[split..]);
                second.extend_from_slice(&au);
                if boundary == 2 {
                    second[9] &= !1;
                } else if boundary == 3 {
                    second[3] = 0xe1;
                }
                let second = payload_packet(if boundary == 1 { 2 } else { 1 }, true, &second);
                let mut observed = record_events(&mut demux, &first);
                observed.extend(record_events(&mut demux, &second));
                let idr_start = AVC_AU_PREFIX.len();
                if boundary == 0 {
                    let expected_first = if split <= idr_start {
                        2 * 188 - (2 * au.len() - idr_start)
                    } else {
                        188 - split + idr_start
                    };
                    assert_eq!(
                        observed
                            .iter()
                            .filter(|event| event.sc_index_mask_bits != 0)
                            .map(|event| (event.byte_number, event.pts))
                            .collect::<Vec<_>>(),
                        [
                            (expected_first as i64, 7),
                            ((2 * 188 - AVC_SINGLE_SLICE.len()) as i64, 9)
                        ],
                        "split={split}, bounded={bounded}"
                    );
                    assert_eq!(
                        observed
                            .iter()
                            .filter(|event| event.ts_index_mask != 0)
                            .map(|event| event.pts)
                            .collect::<Vec<_>>(),
                        [7, 9]
                    );
                } else if split > idr_start && split <= idr_start + 5 {
                    // 未分類の前PES開始符号は不連続・不正・異streamへ持ち越さない。
                    assert!(
                        !observed
                            .iter()
                            .any(|event| event.sc_index_mask_bits != 0 && event.byte_number < 188),
                        "boundary={boundary}, split={split}"
                    );
                }
                assert_eq!(host_ci_queue_snapshots()[1], [first, second].concat());
            }
        }
    }
}

#[test]
fn recording_new_pts_does_not_label_prior_au_without_pts() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    let au = [AVC_AU_PREFIX.as_slice(), AVC_SINGLE_SLICE.as_slice()].concat();
    for split in 1..au.len() {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: 0,
            sc_index_type: RECORD_SC_TYPE_SC_AVC,
            sc_index_mask: AVC_SC_I_SLICE,
        });
        let mut first = video_pes(0, Some(7));
        first.extend_from_slice(&au);
        first.extend_from_slice(&au[..split]);
        let first = payload_packet(0, true, &first);
        let mut second = video_pes(0, Some(9));
        second.extend_from_slice(&au[split..]);
        second.extend_from_slice(&au);
        let second = payload_packet(1, true, &second);
        let mut observed = record_events(&mut demux, &first);
        observed.extend(record_events(&mut demux, &second));
        assert_eq!(
            observed.iter().map(|event| event.pts).collect::<Vec<_>>(),
            [7, -1, 9],
            "split={split}"
        );
        assert_eq!(host_ci_queue_snapshots()[1], [first, second].concat());
    }
}

#[test]
fn recording_pts_anchor_is_consumed_even_if_earlier_picture_is_not_requested() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for (codec, mask, first, second) in [
        (
            RECORD_SC_TYPE_SC,
            1,
            &[0, 0, 1, 0, 0, 16][..],
            &[0, 0, 1, 0, 0, 8][..],
        ),
        (
            RECORD_SC_TYPE_SC_AVC,
            AVC_SC_I_SLICE,
            &[0, 0, 1, 9, 0x10, 0, 0, 1, 0x41, 0xc0][..],
            &[0, 0, 1, 9, 0x10, 0, 0, 1, 0x65, 0xb0][..],
        ),
        (
            RECORD_SC_TYPE_SC_HEVC,
            HEVC_SC_IDR_W_RADL,
            &[0, 0, 1, 0x02, 1, 0x80][..],
            &[0, 0, 1, 0x26, 1, 0x80][..],
        ),
        (
            RECORD_SC_TYPE_SC_VVC,
            VVC_SC_IDR_W_RADL,
            &[0, 0, 1, 0, 153, 0x80, 0, 0, 1, 0, 1, 0x40][..],
            &[0, 0, 1, 0, 153, 0x80, 0, 0, 1, 0, 57, 0x40][..],
        ),
    ] {
        for include_first in [false, true] {
            let mut demux = record_demux(RecordIndexSettings {
                ts_index_mask: 0,
                sc_index_type: codec,
                sc_index_mask: mask,
            });
            let mut payload = video_pes(0, Some(7));
            payload.extend_from_slice(if include_first { first } else { second });
            payload.extend_from_slice(second);
            let indexes = record_events(&mut demux, &payload_packet(0, true, &payload));
            let expected = if include_first { vec![-1] } else { vec![7, -1] };
            assert_eq!(
                indexes.iter().map(|event| event.pts).collect::<Vec<_>>(),
                expected,
                "codec={codec}"
            );
        }
    }
}

#[test]
fn recording_pts_is_not_attached_to_continuing_slices_before_proven_au_start() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for (codec, mask, continuation, picture) in [
        (
            RECORD_SC_TYPE_SC_AVC,
            AVC_SC_I_SLICE,
            &[0, 0, 1, 0x65, 0x33][..],
            &[0, 0, 1, 9, 0x10, 0, 0, 1, 0x65, 0xb0][..],
        ),
        (
            RECORD_SC_TYPE_SC_HEVC,
            HEVC_SC_IDR_W_RADL,
            &[0, 0, 1, 0x26, 1, 0x40][..],
            &[0, 0, 1, 0x26, 1, 0x80][..],
        ),
        (
            RECORD_SC_TYPE_SC_VVC,
            VVC_SC_IDR_W_RADL,
            // slice内PHのflagだけでは独立画像と確定できない。
            &[0, 0, 1, 0, 57, 0x80][..],
            &[0, 0, 1, 0, 153, 0x80, 0, 0, 1, 0, 57, 0x40][..],
        ),
    ] {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: 0,
            sc_index_type: codec,
            sc_index_mask: mask,
        });
        let mut payload = video_pes(0, Some(7));
        payload.extend_from_slice(continuation);
        payload.extend_from_slice(picture);
        payload.extend_from_slice(picture);
        let indexes = record_events(&mut demux, &payload_packet(0, true, &payload));
        assert_eq!(
            indexes.iter().map(|event| event.pts).collect::<Vec<_>>(),
            [-1, 7, -1],
            "codec={codec}"
        );
    }
}

#[test]
fn recording_avc_without_delimiter_keeps_explicit_pts_at_pusi_and_marks_unproven_slice() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    let mut demux = record_demux(RecordIndexSettings {
        ts_index_mask: DEMUX_TS_INDEX_PAYLOAD_UNIT_START,
        sc_index_type: RECORD_SC_TYPE_SC_AVC,
        sc_index_mask: AVC_SC_I_SLICE,
    });
    // AUDなしでもSPS/PPSを受信した画像は根拠のある先頭slice。
    let mut first = video_pes(0, Some(7));
    first.extend_from_slice(&AVC_AU_PREFIX[6..]);
    first.extend(AVC_SINGLE_SLICE);
    let indexes = record_events(&mut demux, &payload_packet(0, true, &first));
    assert_eq!(
        indexes.iter().map(|index| index.pts).collect::<Vec<_>>(),
        [7, 7]
    );

    // 同じSPS/PPSで独立復号できる次のIDR画像。AUD/SPS/PPSの再送を省いた場合、
    // first_mb=0だけではH.264のpicture boundaryの全条件を検証できない。
    // PUSIに明示された時刻は維持し、SC索引の時刻だけを無効とする。
    let mut second = video_pes(0, Some(9));
    second.extend([
        0, 0, 1, 0x65, 0x88, 0x82, 0x02, 0x28, 0x98, 0xa0, 0, 0x27, 0xbf, 0x27, 0x5d, 0x75, 0xd7,
        0x80,
    ]);
    second.extend(AVC_AU_PREFIX);
    second.extend(AVC_SINGLE_SLICE);
    let indexes = record_events(&mut demux, &payload_packet(1, true, &second));
    assert_eq!(
        indexes
            .iter()
            .map(|index| (index.byte_number, index.pts))
            .collect::<Vec<_>>(),
        [(188, 9), (301, -1), (358, -1)]
    );
}

#[test]
fn recording_avc_pts_preserves_real_continuing_slices_until_next_picture() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    let mut demux = record_demux(RecordIndexSettings {
        ts_index_mask: 0,
        sc_index_type: RECORD_SC_TYPE_SC_AVC,
        sc_index_mask: AVC_SC_I_SLICE,
    });
    let mut first = video_pes(0, Some(7));
    first.extend(AVC_AU_PREFIX);
    first.extend_from_slice(&AVC_THREE_SLICES[..14]);
    let first = payload_packet(0, true, &first);
    let indexes = record_events(&mut demux, &first);
    assert_eq!(
        indexes
            .iter()
            .map(|index| (index.byte_number, index.pts))
            .collect::<Vec<_>>(),
        [(174, 7)]
    );

    let mut second = video_pes(0, Some(9));
    second.extend_from_slice(&AVC_THREE_SLICES[14..]);
    second.extend(AVC_AU_PREFIX);
    second.extend(AVC_SINGLE_SLICE);
    let second = payload_packet(1, true, &second);
    let indexes = record_events(&mut demux, &second);
    assert_eq!(
        indexes
            .iter()
            .map(|index| (index.byte_number, index.pts))
            .collect::<Vec<_>>(),
        [(291, -1), (305, -1), (358, 9)]
    );
    assert_eq!(host_ci_queue_snapshots()[1], [first, second].concat());
}

#[test]
fn recording_avc_unproven_start_discards_pts_even_without_a_requested_index() {
    let _guard = QUEUE_REGISTRY_TEST_LOCK.lock().unwrap();
    for first in [
        &[0, 0, 1, 0x41, 0xc0][..], // first_mb=0の要求mask外P slice
        &[0, 0, 1, 0x65, 0x00][..], // 分類不能で継続と断定できないVCL
    ] {
        let mut demux = record_demux(RecordIndexSettings {
            ts_index_mask: 0,
            sc_index_type: RECORD_SC_TYPE_SC_AVC,
            sc_index_mask: AVC_SC_I_SLICE,
        });
        let mut payload = video_pes(0, Some(7));
        payload.extend_from_slice(first);
        let first = payload_packet(0, true, &payload);
        assert!(record_events(&mut demux, &first).is_empty());
        let second = payload_packet(
            1,
            false,
            &[AVC_AU_PREFIX.as_slice(), AVC_SINGLE_SLICE.as_slice()].concat(),
        );
        let indexes = record_events(&mut demux, &second);
        assert_eq!(
            indexes
                .iter()
                .map(|index| (index.byte_number, index.pts))
                .collect::<Vec<_>>(),
            [(358, -1)]
        );
        assert_eq!(host_ci_queue_snapshots()[1], [first, second].concat());
    }
}
