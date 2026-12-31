// 実TSから生成したAV eventを検査する。DMA-BUFのOS境界だけをhost fileで置換する。
use maleicacid_tuner_hal2_demux::{
    AvSettings, AvStreamKind, AvStreamTypeConfig, DemuxRuntime, FilterAvStreamTypeRuntimeRequest,
    FilterCallbackEvent, FilterConfig, FilterConfigKind, FilterOpenType,
    FilterRuntimeConfigureRequest, FilterRuntimeOperationRequest, FilterRuntimeRegistrationRequest,
    OpenFilterRequest, PesSettings, PipelineGeneratedEvent, TsInputOrigin,
    ValidatedPacketIngressRequest, ValidatedTsPacket,
};
use std::os::fd::IntoRawFd;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicUsize, Ordering};

#[no_mangle]
pub extern "C" fn tuner_dmabuf_heap_alloc_system(len: usize) -> i32 {
    static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "large-av-{}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed),
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .expect("host allocation");
    std::fs::remove_file(path).unwrap();
    file.set_len(len as u64).unwrap();
    file.into_raw_fd()
}

#[test]
#[ignore = "CIで生成したAVC TSをLARGE_AV_TSへ指定する"]
fn encoded_large_access_unit_reaches_media_event() {
    let bytes = std::fs::read(std::env::var("LARGE_AV_TS").unwrap()).unwrap();
    let mut demux = DemuxRuntime::new(1, 1);
    let request = OpenFilterRequest {
        open_type: FilterOpenType::TsVideo,
        buffer_size: 4096,
        callback_present: true,
    };
    demux
        .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(1, &request, 64))
        .unwrap();
    let (_, result) =
        demux.configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
            1,
            FilterConfig {
                open_type: FilterOpenType::TsVideo,
                tpid: 0x281,
                kind: FilterConfigKind::TsAv(AvSettings {
                    is_passthrough: false,
                    is_secure_memory: false,
                }),
            },
        ));
    result.unwrap();
    demux
        .configure_filter_av_stream_type_from_typed_request(FilterAvStreamTypeRuntimeRequest::new(
            1,
            AvStreamTypeConfig {
                kind: AvStreamKind::Video,
                stream_type: 5,
            },
        ))
        .unwrap();
    demux
        .start_filter_runtime_from_typed_request(FilterRuntimeOperationRequest::new(1))
        .unwrap();
    let pes_request = OpenFilterRequest {
        open_type: FilterOpenType::TsPes,
        buffer_size: 4096,
        callback_present: true,
    };
    demux
        .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
            2,
            &pes_request,
            64,
        ))
        .unwrap();
    let (_, result) =
        demux.configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
            2,
            FilterConfig {
                open_type: FilterOpenType::TsPes,
                tpid: 0x281,
                kind: FilterConfigKind::TsPes(PesSettings {
                    stream_id: 0xffff,
                    raw: false,
                }),
            },
        ));
    result.unwrap();
    demux
        .start_filter_runtime_from_typed_request(FilterRuntimeOperationRequest::new(2))
        .unwrap();
    let mut large = 0;
    let mut completed = 0;
    for bytes in bytes.chunks_exact(188) {
        let packet = ValidatedTsPacket::validate(bytes).unwrap();
        let mut report = demux.push_validated_ts_packet_from_typed_request(
            ValidatedPacketIngressRequest::new(&packet, TsInputOrigin::frontend(1)),
        );
        let orders = report.take_callback_orders();
        let mut expected_media =
            report
                .observations()
                .generated_events
                .iter()
                .filter_map(|event| {
                    if let PipelineGeneratedEvent::AvMedia {
                        filter_id,
                        descriptor,
                    } = event
                    {
                        Some((*filter_id, descriptor))
                    } else {
                        None
                    }
                });
        for order in orders {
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
            if let FilterCallbackEvent::Media(descriptor) = order.event() {
                assert_eq!(id, 1);
                assert_eq!(expected_media.next(), Some((id, descriptor)));
                completed += 1;
                if descriptor.data_length > 1024 * 1024 {
                    assert_eq!(descriptor.offset, 0);
                    assert!(descriptor.metadata.pts_90khz.is_some());
                    let mut payload = vec![0; descriptor.data_length];
                    descriptor
                        .event_local_file
                        .as_ref()
                        .unwrap()
                        .read_exact_at(&mut payload, 0)
                        .unwrap();
                    let output = std::env::var("LARGE_AV_ES").unwrap();
                    let pts = descriptor.metadata.pts_90khz.unwrap();
                    println!("delivered AU bytes={} pts90k={pts}", payload.len());
                    std::fs::write(format!("{output}.pts"), pts.to_string()).unwrap();
                    std::fs::write(output, payload).unwrap();
                    large += 1;
                }
            }
        }
        assert!(
            expected_media.next().is_none(),
            "観測済みのAV eventの配送票が欠落しています"
        );
    }
    // 60 frameの末尾は次PES/次AUDが未到着のため2 frameを保留する。
    // 中途の大きなPESで、併設TsPesの破棄が先行AVを失効させてはならない。
    assert_eq!(completed, 58);
    assert!(
        large > 0,
        "1 MiB超の符号化AUが実producerとallocatorを通ること"
    );
}
