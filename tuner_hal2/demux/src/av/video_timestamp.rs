use super::avc_timing::{start_codes, AvcTiming};
use super::AvMediaEventMetadata;
use crate::ts_core::PesPacket;
use crate::TsInputOrigin;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoTimestampFailure {
    MissingAnchor,
    ExplicitDtsMismatch,
    MissingParameterSet,
    MalformedAvc,
    UnsupportedAnnexBPadding,
    AllocationFailed,
    OriginChange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VideoTimestampError {
    pub reason: VideoTimestampFailure,
    pub au_pts_90khz: Option<u64>,
}

impl From<VideoTimestampFailure> for VideoTimestampError {
    fn from(reason: VideoTimestampFailure) -> Self {
        Self {
            reason,
            au_pts_90khz: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct VideoMediaFrame {
    pub payload: Vec<u8>,
    pub metadata: AvMediaEventMetadata,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PesAnchor {
    offset: usize,
    metadata: AvMediaEventMetadata,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct VideoTimestampAssociation {
    bytes: Vec<u8>,
    scan_offset: usize,
    pending_aud: Option<usize>,
    #[cfg(test)]
    scanned_input_bytes: usize,
    anchors: Vec<PesAnchor>,
    origin: Option<TsInputOrigin>,
    timing: AvcTiming,
    context: Option<AvMediaEventMetadata>,
}

impl VideoTimestampAssociation {
    #[cfg(test)]
    pub(crate) fn buffered_payload_for_test(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn reset_if_origin(&mut self, origin: TsInputOrigin) {
        if self.origin == Some(origin) {
            self.reset();
        }
    }

    pub(crate) fn extract_avc(
        &mut self,
        packet: PesPacket,
        origin: TsInputOrigin,
    ) -> Result<Vec<VideoMediaFrame>, VideoTimestampError> {
        let result = self.extract_inner(packet, origin);
        if result.is_err() {
            self.reset();
        }
        result
    }

    fn extract_inner(
        &mut self,
        packet: PesPacket,
        origin: TsInputOrigin,
    ) -> Result<Vec<VideoMediaFrame>, VideoTimestampError> {
        if self.origin.is_some_and(|old| old != origin) {
            return Err(VideoTimestampFailure::OriginChange.into());
        }
        self.origin = Some(origin);
        if packet.payload.is_empty() {
            return Ok(Vec::new());
        }
        // AVには汎用PES filterの固定予算を適用せず、実割当失敗を上位へ返す。
        self.bytes
            .try_reserve(packet.payload.len())
            .map_err(|_| VideoTimestampFailure::AllocationFailed)?;
        self.anchors
            .try_reserve(1)
            .map_err(|_| VideoTimestampFailure::AllocationFailed)?;
        self.anchors.push(PesAnchor {
            offset: self.bytes.len(),
            metadata: AvMediaEventMetadata::from_pes(
                packet.stream_id,
                packet.pts_90khz,
                packet.dts_90khz,
                packet.is_pes_private_data,
            ),
        });
        self.bytes.extend_from_slice(&packet.payload);
        #[cfg(test)]
        {
            self.scanned_input_bytes += self.bytes.len() - self.scan_offset;
        }
        let mut frames = Vec::new();
        {
            let boundaries = start_codes(&self.bytes, self.scan_offset)
                .filter(|(_, header)| self.bytes[*header] & 31 == 9)
                .map(|(start, _)| start);
            for end in boundaries {
                let Some(start) = self.pending_aud.replace(end) else {
                    continue;
                };
                // PESの明示時刻はそのPES内で開始する最初のAUへ一度だけ対応させる。
                let anchor_count = self
                    .anchors
                    .iter()
                    .take_while(|anchor| anchor.offset <= start)
                    .count();
                let metadata = if anchor_count != 0 {
                    let anchor = self.anchors[anchor_count - 1].metadata;
                    self.anchors.drain(..anchor_count);
                    self.context = Some(anchor);
                    anchor
                } else {
                    let context = self.context.ok_or(VideoTimestampFailure::MissingAnchor)?;
                    AvMediaEventMetadata::from_pes(
                        context.stream_id,
                        None,
                        None,
                        context.is_pes_private_data,
                    )
                };
                let timestamp = self
                    .timing
                    .timestamp(
                        &self.bytes[start..end],
                        metadata.pts_90khz,
                        metadata.dts_90khz,
                    )
                    .map_err(|reason| VideoTimestampError {
                        reason,
                        au_pts_90khz: metadata.pts_90khz,
                    })?;
                let mut payload = Vec::new();
                payload
                    .try_reserve_exact(end - start)
                    .map_err(|_| VideoTimestampFailure::AllocationFailed)?;
                payload.extend_from_slice(&self.bytes[start..end]);
                frames
                    .try_reserve(1)
                    .map_err(|_| VideoTimestampFailure::AllocationFailed)?;
                frames.push(VideoMediaFrame {
                    payload,
                    metadata: AvMediaEventMetadata::from_pes_with_authoritative_pts(
                        metadata.stream_id,
                        metadata.pts_90khz,
                        timestamp.pts,
                        metadata.dts_90khz,
                        metadata.is_pes_private_data,
                    ),
                });
            }
        }
        // 未確定の3 byte開始prefixだけを次回も調べる。4 byte prefixの先行0は
        // start_codesが同じbuffer内の直前byteを参照して位置へ含める。
        self.scan_offset = self.bytes.len().saturating_sub(3);
        // 同期前は4 byte prefix候補だけ、同期後は先頭AUDから未確定AUを残す。
        let consumed = self
            .pending_aud
            .unwrap_or_else(|| self.scan_offset.saturating_sub(1));
        if consumed != 0 {
            self.bytes.drain(..consumed);
            // 残した先頭位置のPES時刻を保持し、それ以前の時刻は次のAUへ届かない。
            let earlier_anchors = self
                .anchors
                .partition_point(|anchor| anchor.offset <= consumed);
            self.anchors.drain(..earlier_anchors.saturating_sub(1));
            self.scan_offset = self.scan_offset.saturating_sub(consumed);
            self.pending_aud = self.pending_aud.map(|offset| offset - consumed);
            for anchor in &mut self.anchors {
                anchor.offset = anchor.offset.saturating_sub(consumed);
            }
        }
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigInputPid;
    use crate::packet_pipeline::PacketPid;
    use crate::ts_core::PesAssembler;

    fn packet(payload: Vec<u8>, pts: Option<u64>) -> PesPacket {
        PesPacket {
            pid: PacketPid::from_config_pid(ConfigInputPid::validate_tpid(0x281).unwrap()),
            stream_id: 0xe0,
            pts_90khz: pts,
            dts_90khz: None,
            is_pes_private_data: false,
            data_alignment_indicator: false,
            raw_bytes: Vec::new(),
            payload,
        }
    }

    #[test]
    fn fragmented_large_aus_scan_each_input_byte_a_bounded_number_of_times() {
        use crate::av::avc_timing::tests::au;
        for filler_size in [4096, 65536, 2 * 1024 * 1024] {
            let mut first = au(true, true, 60, 0, 1001, 30000);
            first.extend_from_slice(&[0, 0, 0, 1, 12]);
            first.extend(std::iter::repeat(0xff).take(filler_size));
            first.push(0x80);
            let second = au(false, false, 2, 0, 1001, 30000);
            let mut input = first.clone();
            input.extend_from_slice(&second);
            input.extend_from_slice(&[0, 0, 0, 1, 9, 0x10]);
            for chunk_size in [1, 16, 184, 4096] {
                // 1 byte分割は短いAUで全prefix境界を検査する。
                if chunk_size == 1 && filler_size != 4096 {
                    continue;
                }
                let mut video = VideoTimestampAssociation::default();
                let origin = TsInputOrigin::frontend(1);
                let mut frames = Vec::new();
                let mut packets = 0;
                for (index, chunk) in input.chunks(chunk_size).enumerate() {
                    frames.extend(
                        video
                            .extract_avc(
                                packet(chunk.to_vec(), (index == 0).then_some(90000)),
                                origin,
                            )
                            .unwrap(),
                    );
                    packets += 1;
                }
                assert_eq!(frames.len(), 2);
                assert_eq!(frames[0].payload, first);
                assert_eq!(frames[0].metadata.pts_90khz, Some(90000));
                assert_eq!(frames[1].payload, second);
                assert_eq!(frames[1].metadata.pts_90khz, Some(96006));
                assert!(video.scanned_input_bytes <= input.len() + 3 * packets);
                assert_eq!(video.bytes, [0, 0, 0, 1, 9, 0x10]);
                assert_eq!(video.pending_aud, Some(0));
            }
        }
    }

    #[test]
    fn many_nals_preserve_au_and_malformed_input_resets_timing() {
        use crate::av::avc_timing::tests::au;
        let mut first = au(true, true, 60, 0, 1001, 30000);
        for _ in 0..16384 {
            first.extend_from_slice(&[0, 0, 1, 12, 0xff, 0x80]);
        }
        let second = au(false, false, 2, 0, 1001, 30000);
        let origin = TsInputOrigin::frontend(1);
        let mut video = VideoTimestampAssociation::default();
        let mut payload = first.clone();
        payload.extend_from_slice(&second);
        let frames = video
            .extract_avc(packet(payload, Some(90000)), origin)
            .unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].payload, first);
        assert_eq!(frames[0].metadata.pts_90khz, Some(90000));

        let mut malformed = first.clone();
        malformed.extend_from_slice(&[0, 0, 1, 0x8c, 0x80]);
        malformed.extend_from_slice(&second);
        assert_eq!(
            video.extract_avc(packet(malformed, Some(180000)), origin),
            Err(super::VideoTimestampError {
                reason: VideoTimestampFailure::MalformedAvc,
                au_pts_90khz: Some(180000)
            })
        );
        let mut unanchored = second.clone();
        unanchored.extend_from_slice(&second);
        assert_eq!(
            video.extract_avc(packet(unanchored, None), origin),
            Err(super::VideoTimestampError {
                reason: VideoTimestampFailure::MissingParameterSet,
                au_pts_90khz: None
            })
        );
        let mut recovery = first.clone();
        recovery.extend_from_slice(&second);
        let frames = video
            .extract_avc(packet(recovery, Some(270000)), origin)
            .unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].payload, first);
        assert_eq!(frames[0].metadata.pts_90khz, Some(270000));
    }

    #[test]
    fn split_start_code_and_continuation_pts_apply_only_to_first_new_au() {
        use crate::av::avc_timing::tests::au;
        let first = au(true, true, 60, 0, 1001, 30000);
        let second = au(false, false, 2, 0, 1001, 30000);
        let third = au(false, false, 4, 0, 1001, 30000);
        let mut video = VideoTimestampAssociation::default();
        let origin = TsInputOrigin::frontend(1);
        assert!(video
            .extract_avc(
                packet(first[..first.len() - 2].to_vec(), Some(90000)),
                origin
            )
            .unwrap()
            .is_empty());
        let mut continuation = first[first.len() - 2..].to_vec();
        continuation.extend_from_slice(&second);
        continuation.extend_from_slice(&third[..2]);
        let output = video
            .extract_avc(packet(continuation, Some(96006)), origin)
            .unwrap();
        assert_eq!(output.len(), 1);
        assert_eq!(output[0].payload, first);
        assert_eq!(output[0].metadata.pts_90khz, Some(90000));
        let output = video
            .extract_avc(packet(third[2..].to_vec(), None), origin)
            .unwrap();
        assert_eq!(output.len(), 1);
        assert_eq!(output[0].payload, second);
        assert_eq!(output[0].metadata.pts_90khz, Some(96006));
        assert!(output[0].metadata.is_pts_present);
        video.reset();
        let mut no_config = third.clone();
        no_config.extend(third);
        assert!(video
            .extract_avc(packet(no_config, Some(42)), origin)
            .is_err());
    }

    #[test]
    fn drops_unsynchronized_prefix_without_losing_split_aud_anchor() {
        use crate::av::avc_timing::tests::au;
        let first = au(true, true, 60, 0, 1001, 30000);
        let second = au(false, false, 2, 0, 1001, 30000);
        for split in 1..=4 {
            let mut video = VideoTimestampAssociation::default();
            let origin = TsInputOrigin::frontend(1);
            for index in 0..256 {
                let output = video
                    .extract_avc(packet(vec![0xff; 188], Some(index)), origin)
                    .unwrap();
                assert!(output.is_empty());
                assert_eq!(video.bytes, [0xff; 4]);
                assert_eq!(video.anchors.len(), 1);
            }
            assert!(video
                .extract_avc(packet(first[..split].to_vec(), Some(90000)), origin)
                .unwrap()
                .is_empty());
            let mut continuation = first[split..].to_vec();
            continuation.extend_from_slice(&second);
            let output = video
                .extract_avc(packet(continuation, Some(96006)), origin)
                .unwrap();
            assert_eq!(output.len(), 1);
            assert_eq!(output[0].payload, first);
            assert_eq!(output[0].metadata.pts_90khz, Some(90000));
        }
    }

    #[test]
    fn incomplete_au_report_uses_its_pts_and_distinguishes_reference_and_syntax() {
        let origin = TsInputOrigin::frontend(1);
        let next = vec![0, 0, 1, 9, 0x10, 0, 0, 1, 0x65, 0xe0];
        for (nal, pts, reason) in [
            (
                0x65,
                Some(90_000),
                VideoTimestampFailure::MissingParameterSet,
            ),
            (0xe5, Some(90_000), VideoTimestampFailure::MalformedAvc),
            (0x65, None, VideoTimestampFailure::MissingParameterSet),
        ] {
            let mut video = VideoTimestampAssociation::default();
            let first = vec![0, 0, 1, 9, 0x10, 0, 0, 1, nal, 0xe0];
            assert!(video
                .extract_avc(packet(first, pts), origin)
                .unwrap()
                .is_empty());
            let failure = video
                .extract_avc(packet(next.clone(), Some(1234)), origin)
                .unwrap_err();
            assert_eq!(failure.reason, reason);
            assert_eq!(failure.au_pts_90khz, pts);
        }
    }

    #[test]
    #[ignore = "放送captureをAVC_CAPTURE_PATHで明示して実行する"]
    fn captured_transport_frames_have_individual_timestamps() {
        let path = std::env::var("AVC_CAPTURE_PATH").expect("capture path");
        let capture = std::fs::read(path).unwrap();
        let pid = PacketPid::from_config_pid(ConfigInputPid::validate_tpid(0x281).unwrap());
        let mut pes = PesAssembler::default();
        let mut video = VideoTimestampAssociation::default();
        let mut frames = Vec::new();
        let mut failures = 0;
        for packet in capture.chunks_exact(188) {
            assert_eq!(packet[0], 0x47);
            if (u16::from(packet[1] & 31) << 8 | u16::from(packet[2])) != 0x281 {
                continue;
            }
            if packet[3] & 0x10 == 0 {
                continue;
            }
            let offset = if packet[3] & 0x20 != 0 {
                5 + usize::from(packet[4])
            } else {
                4
            };
            for packet in pes.push(pid, packet[1] & 0x40 != 0, &packet[offset..]) {
                match video.extract_avc(packet, TsInputOrigin::frontend(1)) {
                    Ok(output) => frames.extend(output),
                    Err(failure) => {
                        assert!(frames.is_empty(), "同期後のAVC拒否: {failure:?}");
                        assert_eq!(failure.reason, VideoTimestampFailure::MissingParameterSet);
                        assert_eq!(failure.au_pts_90khz, Some(2929240955));
                        failures += 1;
                    }
                }
            }
        }
        eprintln!("frames={} failures={}", frames.len(), failures);
        // 最終AUDから先は次のAUDが未着のため出力しない。
        assert_eq!(frames.len(), 119);
        assert_eq!(failures, 1);
        assert_eq!(video.pending_aud, Some(0));
        assert!(frames.iter().any(|frame| !frame.metadata.is_pts_present));
        for frame in &frames {
            assert_eq!(
                start_codes(&frame.payload, 0)
                    .filter(|(_, h)| frame.payload[*h] & 31 == 9)
                    .count(),
                1
            );
        }
        // 添付captureのbitstream timingが規定する間隔。実装へ固定fpsは持ち込まない。
        for pair in frames.windows(2) {
            assert_eq!(
                (pair[1].metadata.pts_90khz.unwrap() + (1 << 33)
                    - pair[0].metadata.pts_90khz.unwrap())
                    % (1 << 33),
                6006
            );
        }
    }
}
