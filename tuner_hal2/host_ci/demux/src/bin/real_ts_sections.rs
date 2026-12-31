//! 実TSを製品demuxへ注入するホスト試験専用実行器。
use maleicacid_tuner_hal2_common::TsPacketCompletionBuffer;
use maleicacid_tuner_hal2_demux::{
    AvFileIdentity, AvHandleReleaseDescriptor, AvHandleReleaseOutcome, AvMediaEventDescriptor,
    AvSettings, AvStreamKind, AvStreamTypeConfig, DemuxRuntime, FilterAvHandleReleaseRequest,
    FilterAvStreamTypeRuntimeRequest, FilterCallbackEvent, FilterConfig, FilterConfigKind,
    FilterOpenType, FilterRuntimeConfigureRequest, FilterRuntimeOperationRequest,
    FilterRuntimeRegistrationRequest, OpenFilterRequest, PipelineDiagnostic,
    PipelineGeneratedEvent, SectionCondition, SectionConditionKind, TsInputOrigin,
    ValidatedPacketIngressRequest, ValidatedTsPacket,
};
use maleicacid_tuner_hal2_fmq::{host_ci_queue_snapshots, host_ci_reset_queue_registry};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::os::fd::{FromRawFd, IntoRawFd};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::atomic::{AtomicBool, Ordering};

static HEVC_CAPTURE: AtomicBool = AtomicBool::new(false);

extern "C" {
    fn memfd_create(name: *const std::ffi::c_char, flags: u32) -> i32;
}

// HEVC結合試験だけ、機器メモリ確保をホストのmemfdへ置換する。
#[no_mangle]
extern "C" fn tuner_dmabuf_heap_alloc_system(len: usize) -> i32 {
    if !HEVC_CAPTURE.load(Ordering::Relaxed) {
        return -1;
    }
    // SAFETY: NUL終端された静的文字列を値渡しし、新規fdまたは負値を受け取る。
    let fd = unsafe { memfd_create(b"maleicacid_hevc_fixture\0".as_ptr().cast(), 0) };
    if fd < 0 {
        return -1;
    }
    // SAFETY: 新規fdの所有権をFileに一度だけ移す。失敗時もFileが解放する。
    let file = unsafe { File::from_raw_fd(fd) };
    if file.set_len(len as u64).is_err() {
        return -1;
    }
    file.into_raw_fd()
}

fn checked<T, E: std::fmt::Debug>(result: Result<T, E>) -> Result<T, String> {
    result.map_err(|error| format!("{error:?}"))
}

struct Capture {
    runtime: DemuxRuntime,
    filters: Vec<(i32, i32)>,
    payloads: Vec<Vec<u8>>,
    output: Vec<u8>,
    packets: u32,
    sections: u32,
    video_filter: Option<i32>,
    video_output: Vec<u8>,
    video_frames: u32,
}

impl Capture {
    fn open(&mut self, pid: i32, table_id: u8) -> Result<(), String> {
        let id = checked(i32::try_from(self.filters.len() + 1))?;
        let request = OpenFilterRequest {
            open_type: FilterOpenType::TsSection,
            buffer_size: 65536,
            callback_present: true,
        };
        checked(self.runtime.register_filter_from_typed_request(
            FilterRuntimeRegistrationRequest::new(id, &request, 1024),
        ))?;
        self.filters.push((id, pid));
        self.payloads.push(Vec::new());
        let config = FilterConfig {
            open_type: FilterOpenType::TsSection,
            tpid: pid,
            kind: FilterConfigKind::TsSection {
                check_crc: true,
                repeat: true,
                raw: false,
                length_field_bits: 12,
                condition: SectionCondition {
                    kind: SectionConditionKind::SectionBits,
                    filter: vec![table_id],
                    mask: vec![255],
                    mode: vec![0],
                    table_id: None,
                    version: None,
                },
            },
        };
        checked(
            self.runtime
                .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                    id, config,
                ))
                .1,
        )?;
        checked(
            self.runtime
                .start_filter_runtime_from_typed_request(FilterRuntimeOperationRequest::new(id)),
        )
    }

    fn open_hevc(&mut self) -> Result<(), String> {
        let id = checked(i32::try_from(self.filters.len() + 1))?;
        let request = OpenFilterRequest {
            open_type: FilterOpenType::TsVideo,
            buffer_size: 65536,
            callback_present: true,
        };
        checked(self.runtime.register_filter_from_typed_request(
            FilterRuntimeRegistrationRequest::new(id, &request, 1024),
        ))?;
        self.video_filter = Some(id);
        let config = FilterConfig {
            open_type: FilterOpenType::TsVideo,
            tpid: 0x100,
            kind: FilterConfigKind::TsAv(AvSettings {
                is_passthrough: false,
                is_secure_memory: false,
            }),
        };
        checked(
            self.runtime
                .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                    id, config,
                ))
                .1,
        )?;
        checked(
            self.runtime
                .configure_filter_av_stream_type_from_typed_request(
                    FilterAvStreamTypeRuntimeRequest::new(
                        id,
                        AvStreamTypeConfig {
                            kind: AvStreamKind::Video,
                            stream_type: 6,
                        },
                    ),
                ),
        )?;
        let handle = checked(
            self.runtime
                .export_filter_av_shared_handle_from_typed_request(
                    FilterRuntimeOperationRequest::new(id),
                ),
        )?;
        if handle.file.is_some() || handle.size_bytes != 0 {
            return Err("unexpected shared AV backing".into());
        }
        checked(
            self.runtime
                .start_filter_runtime_from_typed_request(FilterRuntimeOperationRequest::new(id)),
        )
    }

    fn record_video(
        &mut self,
        filter_id: i32,
        descriptor: &AvMediaEventDescriptor,
    ) -> Result<(), String> {
        if self.video_filter != Some(filter_id) || !descriptor.metadata.is_pts_present {
            return Err("unexpected video event".into());
        }
        let pts = descriptor.metadata.pts_90khz.ok_or("missing PTS")?;
        let file = descriptor
            .event_local_file
            .as_ref()
            .ok_or("missing AV backing")?;
        let metadata = checked(file.metadata())?;
        let offset = checked(u32::try_from(descriptor.offset))?;
        let length = checked(u32::try_from(descriptor.data_length))?;
        if length == 0 || u64::from(offset) + u64::from(length) > metadata.len() {
            return Err("invalid video range".into());
        }
        let mut bytes = vec![0; descriptor.data_length];
        checked(file.read_exact_at(&mut bytes, u64::from(offset)))?;
        let data_id = descriptor.data_id;
        let identity = AvFileIdentity::new(metadata.dev(), metadata.ino(), metadata.size());
        let handle_result = checked(self.runtime.release_filter_av_handle_from_typed_request(
            FilterAvHandleReleaseRequest::new(
                filter_id,
                AvHandleReleaseDescriptor::File(identity),
                0,
            ),
        ))?;
        let data_result = checked(self.runtime.release_filter_av_handle_from_typed_request(
            FilterAvHandleReleaseRequest::new(
                filter_id,
                AvHandleReleaseDescriptor::Empty,
                data_id.0,
            ),
        ))?;
        if handle_result != (AvHandleReleaseOutcome::EventLocalHandleReleased { data_id })
            || data_result != (AvHandleReleaseOutcome::AllocationReleased { data_id })
        {
            return Err(format!(
                "video release failed: handle={handle_result:?}, allocation={data_result:?}"
            ));
        }
        self.video_output
            .extend_from_slice(&self.video_frames.to_be_bytes());
        self.video_output
            .extend_from_slice(&data_id.0.to_be_bytes());
        self.video_output.extend_from_slice(&pts.to_be_bytes());
        self.video_output.extend_from_slice(&offset.to_be_bytes());
        self.video_output.extend_from_slice(&length.to_be_bytes());
        self.video_output.extend_from_slice(&bytes);
        self.video_frames += 1;
        if self.video_output.len() > 1024 * 1024 {
            return Err("video output limit".into());
        }
        Ok(())
    }

    fn packet(&mut self, packet: &[u8]) -> Result<(), String> {
        let validated = checked(ValidatedTsPacket::validate(packet))?;
        let mut report = self.runtime.push_validated_ts_packet_from_typed_request(
            ValidatedPacketIngressRequest::new(&validated, TsInputOrigin::frontend(1)),
        );
        for diagnostic in report.observations().diagnostics {
            if !matches!(
                diagnostic,
                PipelineDiagnostic::NoPayloadAssemblySuppressed { .. }
            ) {
                return Err(format!("packet {}: {diagnostic:?}", self.packets));
            }
        }
        if *report.observations().malformed_packets != 0
            || *report.observations().dropped_packets != 0
        {
            return Err(format!("packet {}: rejected", self.packets));
        }
        self.packets += 1;
        let orders = report.take_callback_orders();
        let mut expected = report
            .observations()
            .generated_events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    PipelineGeneratedEvent::SectionPayloadReady { .. }
                        | PipelineGeneratedEvent::AvMedia { .. }
                        | PipelineGeneratedEvent::FilterStatus { .. }
                )
            });
        for order in orders {
            let id = order.filter_id();
            let admission = checked(self.runtime.filter_callback_admission(&order))?
                .ok_or("callback admission missing")?;
            let mut permit = checked(admission.acquire())?.ok_or("callback permit missing")?;
            if !checked(
                self.runtime
                    .begin_callback_delivery_call(id, &mut permit, &[&order]),
            )? {
                return Err("callback delivery refused".into());
            }
            checked(self.runtime.commit_callback_delivery(id, permit))?;
            match (order.event(), expected.next()) {
                (
                    FilterCallbackEvent::Section {
                        data_length,
                        table_id,
                        version,
                        section_num,
                    },
                    Some(PipelineGeneratedEvent::SectionPayloadReady {
                        filter_id,
                        pid,
                        raw: false,
                        bytes,
                        ..
                    }),
                ) if id == *filter_id && *data_length == bytes.len() => {
                    let header = maleicacid_tuner_hal2_demux::parse_section_header(bytes, 12)
                        .ok_or("配送対象のsection headerが不正です")?;
                    if (*table_id, *version, *section_num)
                        != (
                            i32::from(header.table_id),
                            i32::from(header.version.unwrap_or(0)),
                            i32::from(header.section_number.unwrap_or(0)),
                        )
                    {
                        return Err("section通知のheaderが一致しません".into());
                    }
                    let index = self
                        .filters
                        .iter()
                        .position(|&(registered_id, expected_pid)| {
                            registered_id == id && expected_pid == pid.to_i32_for_aidl_boundary()
                        })
                        .ok_or("unknown filter")?;
                    self.payloads[index].extend_from_slice(bytes);
                    self.output.extend_from_slice(&self.sections.to_be_bytes());
                    self.output.extend_from_slice(&self.packets.to_be_bytes());
                    self.output
                        .extend_from_slice(&pid.to_i32_for_aidl_boundary().to_be_bytes());
                    self.output
                        .extend_from_slice(&checked(u32::try_from(*data_length))?.to_be_bytes());
                    self.output.extend_from_slice(bytes);
                    self.sections += 1;
                    if self.output.len() > 1024 * 1024 {
                        return Err("output limit".into());
                    }
                }
                (
                    FilterCallbackEvent::Media(descriptor),
                    Some(PipelineGeneratedEvent::AvMedia {
                        filter_id,
                        descriptor: observed,
                    }),
                ) if id == *filter_id && descriptor == observed => {
                    self.record_video(id, descriptor)?
                }
                (
                    FilterCallbackEvent::Status(status),
                    Some(PipelineGeneratedEvent::FilterStatus {
                        filter_id,
                        status: observed,
                    }),
                ) if id == *filter_id && status == observed => {}
                _ => {
                    return Err(
                        "配送票と観測結果の種類・Filter ID・順序または内容が一致しません".into(),
                    )
                }
            }
        }
        if expected.next().is_some() {
            return Err("観測済みeventの配送票が欠落しています".into());
        }
        Ok(())
    }

    fn read(&mut self, input: &str) -> Result<usize, String> {
        let mut file = checked(File::open(input))?;
        let mut completion = TsPacketCompletionBuffer::default();
        let mut buffer = [0_u8; 4093];
        loop {
            let count = checked(file.read(&mut buffer))?;
            if count == 0 {
                break;
            }
            let drain = completion.push(&buffer[..count]);
            if drain.malformed_bytes != 0 {
                return Err("malformed input".into());
            }
            for packet in drain.packets {
                self.packet(&packet)?;
            }
        }
        let drain = completion.drain_for_boundary();
        for packet in drain.packets {
            self.packet(&packet)?;
        }
        if host_ci_queue_snapshots() != self.payloads {
            return Err("queue/event mismatch".into());
        }
        Ok(drain.malformed_bytes)
    }

    fn close(&mut self) -> Vec<String> {
        let mut failures = Vec::new();
        for id in self
            .video_filter
            .into_iter()
            .chain(self.filters.iter().rev().map(|&(id, _)| id))
        {
            if let Err(error) = self
                .runtime
                .stop_filter_runtime_with_typed_request(FilterRuntimeOperationRequest::new(id))
                .1
            {
                failures.push(format!("stop {id}: {error:?}"));
            }
            if let Err(error) = self
                .runtime
                .remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(id))
            {
                failures.push(format!("remove {id}: {error:?}"));
            }
        }
        if !host_ci_queue_snapshots().is_empty() {
            failures.push("retained queue".into());
        }
        failures
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let input = args.next().ok_or("input path required")?;
    let output = args.next().ok_or("output path required")?;
    host_ci_reset_queue_registry();
    let mut capture = Capture {
        runtime: DemuxRuntime::new(1, 1),
        filters: Vec::new(),
        payloads: Vec::new(),
        output: Vec::new(),
        packets: 0,
        sections: 0,
        video_filter: None,
        video_output: Vec::new(),
        video_frames: 0,
    };
    let mut video_path = None;
    let primary = (|| {
        for pair in args {
            if let Some(path) = pair.strip_prefix("--hevc-output=") {
                if video_path.replace(path.to_owned()).is_some() {
                    return Err("duplicate video output".into());
                }
                continue;
            }
            let (pid, table) = pair.split_once(':').ok_or("PID:table required")?;
            capture.open(checked(pid.parse())?, checked(table.parse())?)?;
        }
        if capture.filters.is_empty() {
            return Err("filters required".into());
        }
        if video_path.is_some() {
            HEVC_CAPTURE.store(true, Ordering::Relaxed);
            capture.open_hevc()?;
        }
        capture.read(&input)
    })();
    let cleanup = capture.close();
    if !cleanup.is_empty() {
        return Err(format!("primary={primary:?}, cleanup={cleanup:?}"));
    }
    let tail = primary?;
    // 終了報告はキュー照合と全フィルターの停止・解放に成功した後だけ出力する。
    for value in [
        u32::MAX,
        capture.packets,
        checked(u32::try_from(tail))?,
        capture.sections,
        checked(u32::try_from(capture.filters.len()))?,
    ] {
        capture.output.extend_from_slice(&value.to_be_bytes());
    }
    let mut writer = BufWriter::new(checked(File::create(output))?);
    checked(writer.write_all(&capture.output))?;
    checked(writer.flush())?;
    if let Some(path) = video_path {
        capture
            .video_output
            .extend_from_slice(&u32::MAX.to_be_bytes());
        capture
            .video_output
            .extend_from_slice(&capture.video_frames.to_be_bytes());
        checked(std::fs::write(path, &capture.video_output))?;
    }
    eprintln!(
        "packets={}, sections={}, trailing_bytes={}, queues_verified_and_released={}",
        capture.packets,
        capture.sections,
        tail,
        capture.filters.len()
    );
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
