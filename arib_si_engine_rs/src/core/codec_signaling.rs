use crate::codec_probe_dto::{
    AacFramePresentationDto, AacFrontPairDto, AacProbeStatusDto, AdtsConfigurationDto,
};
use serde::Serialize;

/// PMT ES記述子から取得した放送事実。復号器の対応可否は含まない。
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodecDescriptorFacts {
    pub avc: Option<AvcSignaling>,
    pub mpeg4_audio_profile_and_level: Option<u8>,
    pub audio_extension: Option<Mpeg4AudioExtension>,
    pub malformed: bool,
    pub raw_descriptors_hex: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvcSignaling {
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mpeg4AudioExtension {
    pub profile_level_indications: Vec<u8>,
    pub audio_specific_config_hex: Option<String>,
    pub header: Option<AudioSpecificConfigHeader>,
}

/// ASC共通先頭部だけの解釈。codec固有config全体の検証済み状態ではない。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSpecificConfigHeader {
    pub audio_object_type: u8,
    pub sampling_frequency: u32,
    pub channel_configuration: u8,
    pub extension_sampling_frequency: Option<u32>,
    pub core_audio_object_type: Option<u8>,
    pub channel_count: Option<u8>,
}

fn hex(bytes: &[u8]) -> String {
    crate::ca_descriptor::hex_prefix(bytes, bytes.len())
}

impl CodecDescriptorFacts {
    pub fn observe(&mut self, tag: u8, body: &[u8]) {
        if !matches!(tag, 0x28 | 0x1c | 0x2e) {
            return;
        }
        self.raw_descriptors_hex
            .push_str(&hex(&[tag, body.len() as u8]));
        self.raw_descriptors_hex.push_str(&hex(body));
        let valid = match tag {
            0x28 if body.len() == 4 && body[1] & 3 == 0 && body[3] & 0x1f == 0x1f => install(
                &mut self.avc,
                AvcSignaling {
                    profile_idc: body[0],
                    constraint_flags: body[1],
                    level_idc: body[2],
                },
            ),
            0x1c if body.len() == 1 => install(&mut self.mpeg4_audio_profile_and_level, body[0]),
            0x2e => parse_audio_extension(body)
                .is_some_and(|value| install(&mut self.audio_extension, value)),
            _ => false,
        };
        self.malformed |= !valid;
    }

    pub fn is_resolved(&self) -> bool {
        !self.malformed
            && (self.mpeg4_audio_profile_and_level != Some(0xff) || self.audio_extension.is_some())
            && !matches!(self.audio_candidates(), (Some(left), Some(right))
                if (left == "MPEG-4-ALS") != (right == "MPEG-4-ALS"))
    }

    pub fn audio_codec(&self) -> Option<&'static str> {
        if !self.is_resolved() {
            return None;
        }
        let (base, extension) = self.audio_candidates();
        [base, extension]
            .into_iter()
            .flatten()
            .max_by_key(|codec| audio_codec_rank(codec))
    }

    fn audio_candidates(&self) -> (Option<&'static str>, Option<&'static str>) {
        let extension_codec = self.audio_extension.as_ref().and_then(|extension| {
            if extension
                .profile_level_indications
                .iter()
                .any(|value| matches!(value, 0x3c | 0x5a..=0x5c))
            {
                Some("MPEG-4-ALS")
            } else {
                let profile = extension
                    .profile_level_indications
                    .iter()
                    .filter_map(|value| match value {
                        0x28..=0x2b | 0x50..=0x51 => Some("AAC-LC"),
                        0x2c..=0x2f | 0x52..=0x53 => Some("HE-AAC"),
                        0x30..=0x33 | 0x54..=0x55 => Some("HE-AAC-v2"),
                        _ => None,
                    })
                    .max_by_key(|codec| audio_codec_rank(codec));
                let asc = extension
                    .header
                    .and_then(|header| match header.audio_object_type {
                        // 共通先頭部だけでは後続の暗黙SBR/PS拡張が無いと断定しない。
                        2 => Some("AAC"),
                        5 => Some("HE-AAC"),
                        29 => Some("HE-AAC-v2"),
                        36 => Some("MPEG-4-ALS"),
                        _ => None,
                    });
                [profile, asc]
                    .into_iter()
                    .flatten()
                    .max_by_key(|codec| audio_codec_rank(codec))
            }
        });
        let descriptor_codec = match self.mpeg4_audio_profile_and_level {
            Some(0x50..=0x55) => Some("AAC-LC"),
            Some(0x58..=0x5d) => Some("HE-AAC"),
            Some(0x60..=0x65) => Some("HE-AAC-v2"),
            Some(0x98) => Some("MPEG-4-ALS"),
            _ => None,
        };
        (descriptor_codec, extension_codec)
    }

    pub fn profile_level(&self) -> Option<String> {
        let mut facts = Vec::new();
        if let Some(avc) = self.avc {
            facts.push(format!(
                "AVC profile_idc={} constraint_flags={} level_idc={}",
                avc.profile_idc, avc.constraint_flags, avc.level_idc
            ));
        }
        if let Some(value) = self.mpeg4_audio_profile_and_level {
            facts.push(format!("MPEG4_audio_profile_and_level={value}"));
        }
        if let Some(extension) = &self.audio_extension {
            facts.push(format!(
                "audioProfileLevelIndication={:?}",
                extension.profile_level_indications
            ));
        }
        (!facts.is_empty()).then(|| facts.join(";"))
    }
}

fn audio_codec_rank(codec: &str) -> u8 {
    match codec {
        "AAC" => 0,
        "AAC-LC" => 1,
        "HE-AAC" => 2,
        "HE-AAC-v2" => 3,
        _ => 4,
    }
}

fn install<T: Eq>(slot: &mut Option<T>, value: T) -> bool {
    match slot {
        Some(current) => *current == value,
        None => {
            *slot = Some(value);
            true
        }
    }
}

fn parse_audio_extension(body: &[u8]) -> Option<Mpeg4AudioExtension> {
    let flags = *body.first()?;
    if flags & 0x70 != 0x70 {
        return None;
    }
    let end = 1 + usize::from(flags & 0x0f);
    let profiles = body.get(1..end)?.to_vec();
    let asc = if flags & 0x80 != 0 {
        let size = usize::from(*body.get(end)?);
        if size == 0 || end + 1 + size != body.len() {
            return None;
        }
        Some(body.get(end + 1..)?)
    } else {
        if end != body.len() {
            return None;
        }
        None
    };
    let header = match asc {
        Some(bytes) => Some(parse_asc_header(bytes)?),
        None => None,
    };
    let als_profile = profiles
        .iter()
        .any(|value| matches!(value, 0x3c | 0x5a..=0x5c));
    let aac_profile = profiles
        .iter()
        .any(|value| matches!(value, 0x28..=0x33 | 0x50..=0x55));
    if (als_profile && (aac_profile || header.is_some_and(|header| header.audio_object_type != 36)))
        || (aac_profile && header.is_some_and(|header| header.audio_object_type == 36))
    {
        return None;
    }
    Some(Mpeg4AudioExtension {
        profile_level_indications: profiles,
        audio_specific_config_hex: asc.map(hex),
        header,
    })
}

fn parse_asc_header(bytes: &[u8]) -> Option<AudioSpecificConfigHeader> {
    let mut bits = AudioConfigBits { bytes, offset: 0 };
    let mut header = read_asc_header(&mut bits)?;
    let core_type = header
        .core_audio_object_type
        .unwrap_or(header.audio_object_type);
    header.channel_count = if core_type == 2 && header.channel_configuration == 0 {
        read_asc_program_config(&mut bits, &header)
            .filter(|config| config.element_heights.is_some())
            .map(|config| config.channel_count)
    } else if matches!(core_type, 2 | 5 | 29) {
        channel_count_for_configuration(header.channel_configuration)
    } else {
        None
    };
    Some(header)
}

fn read_asc_header(bits: &mut AudioConfigBits<'_>) -> Option<AudioSpecificConfigHeader> {
    let audio_object_type = bits.object_type()?;
    let sampling_frequency = bits.frequency()?;
    let channel_configuration = bits.read(4)? as u8;
    let (extension_sampling_frequency, core_audio_object_type) =
        if matches!(audio_object_type, 5 | 29) {
            (Some(bits.frequency()?), Some(bits.object_type()?))
        } else {
            (None, None)
        };
    Some(AudioSpecificConfigHeader {
        audio_object_type,
        sampling_frequency,
        channel_configuration,
        extension_sampling_frequency,
        core_audio_object_type,
        channel_count: None,
    })
}

fn audio_frequency(index: u8) -> Option<u32> {
    const VALUES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    VALUES.get(usize::from(index)).copied()
}

fn channel_count_for_configuration(configuration: u8) -> Option<u8> {
    match configuration {
        1..=6 => Some(configuration),
        7 | 12 | 14 => Some(8),
        11 => Some(7),
        13 => Some(24),
        _ => None,
    }
}

struct ProgramConfig<'a> {
    element_tags: [u16; 4],
    arib_element_order: Option<[(u8, u8); 2]>,
    front_pair: Option<[u8; 2]>,
    object_type: u8,
    frequency_index: u8,
    channel_count: u8,
    fields_start: usize,
    fields_end: usize,
    channel_element_counts: [u8; 4],
    channel_element_start: usize,
    mixdown_start: usize,
    comment_range: std::ops::Range<usize>,
    element_heights: Option<ProgramElementHeights<'a>>,
}

impl ProgramConfig<'_> {
    fn is_horizontal(&self) -> bool {
        self.element_heights
            .as_ref()
            .is_some_and(|heights| heights.values().all(|height| height == 0))
    }
}

/// ARIBで用いるPCE。ESとASCの双方が同じ構文処理を使う。
fn parse_program_config<'a>(bits: &mut AudioConfigBits<'a>) -> Option<ProgramConfig<'a>> {
    let mut duplicate_tag = false;
    read_program_config(bits, false, false, &mut duplicate_tag)
}

fn read_program_config<'a>(
    bits: &mut AudioConfigBits<'a>,
    allow_truncated_comment: bool,
    allow_mixdown: bool,
    duplicate_tag: &mut bool,
) -> Option<ProgramConfig<'a>> {
    let fields_start = bits.offset;
    bits.read(4)?;
    let object_type = bits.read(2)? as u8 + 1;
    let frequency_index = bits.read(4)? as u8;
    audio_frequency(frequency_index)?;
    let front = bits.read(4)?;
    let side = bits.read(4)?;
    let back = bits.read(4)?;
    let lfe = bits.read(2)?;
    let associated = bits.read(3)?;
    let coupling = bits.read(4)?;
    if coupling != 0 && !allow_mixdown {
        return None;
    }
    let mixdown_start = bits.offset;
    let mono_mixdown = bits.read(1)? != 0;
    if mono_mixdown {
        if !allow_mixdown {
            return None;
        }
        bits.read(4)?;
    }
    let stereo_mixdown = bits.read(1)? != 0;
    if stereo_mixdown {
        if !allow_mixdown {
            return None;
        }
        bits.read(4)?;
    }
    if bits.read(1)? != 0 {
        bits.read(3)?;
    }
    let channel_element_start = bits.offset;
    let mut channel_count = 0u8;
    let mut element_tags = [0u16; 4];
    let mut first_elements = [(0, 0); 2];
    for index in 0..front + side + back {
        let pair = bits.read(1)? as usize;
        let tag = bits.read_unique_element_tag(&mut element_tags[pair], duplicate_tag)?;
        if let Some(slot) = first_elements.get_mut(index as usize) {
            *slot = (pair as u8, tag);
        }
        channel_count += if pair == 1 { 2 } else { 1 };
    }
    for _ in 0..lfe {
        bits.read_unique_element_tag(&mut element_tags[3], duplicate_tag)?;
        channel_count += 1;
    }
    for _ in 0..associated {
        bits.read(4)?;
    }
    for _ in 0..coupling {
        bits.read(1)?;
        bits.read_unique_element_tag(&mut element_tags[2], duplicate_tag)?;
    }
    if channel_count == 0 {
        return None;
    }
    let fields_end = bits.offset;
    bits.offset = bits.offset.checked_add(7)? / 8 * 8;
    let comment_start = bits.offset / 8;
    let comment_count = bits.read(8)? as usize;
    let comment_end = comment_start.checked_add(1 + comment_count)?;
    let comment = bits.bytes.get(comment_start + 1..comment_end);
    if comment.is_none() && !allow_truncated_comment {
        return None;
    }
    bits.offset = comment_end * 8;
    let front_pair = (front == 2 && side + back + lfe == 0 && element_tags[0].count_ones() == 2)
        .then(|| first_elements.map(|(_, tag)| tag));
    // channel_configuration=0では、主副の前方2 SCEまたは前方CPE→後方要素を照合できる。
    let arib_element_order = (front_pair.is_some()
        || (front == 1 && side == 0 && back == 1 && lfe == 0 && first_elements[0].0 == 1))
        .then_some(first_elements);
    Some(ProgramConfig {
        element_tags,
        arib_element_order,
        front_pair,
        object_type,
        frequency_index,
        channel_count,
        fields_start,
        fields_end,
        channel_element_counts: [front as u8, side as u8, back as u8, lfe as u8],
        channel_element_start,
        mixdown_start,
        comment_range: comment_start..comment_end,
        element_heights: comment
            .and_then(|bytes| pce_element_heights(bytes, (front + side + back) as usize)),
    })
}

struct ProgramElementHeights<'a> {
    bytes: &'a [u8],
    element_count: usize,
}

impl ProgramElementHeights<'_> {
    fn values(&self) -> impl Iterator<Item = u8> + '_ {
        (0..self.element_count).map(|index| {
            let byte = self.bytes.get(index / 4).copied().unwrap_or(0);
            (byte >> (6 - 2 * (index % 4))) & 3
        })
    }
}

// AOSP FDK CProgramConfig_ReadHeightExt: PCEコメントの先頭にある高さ情報を照合する。
fn pce_element_heights(comment: &[u8], element_count: usize) -> Option<ProgramElementHeights<'_>> {
    const HEIGHT_SYNC: u8 = 0xac;
    if comment.len() < 3 || comment[0] != HEIGHT_SYNC {
        return Some(ProgramElementHeights {
            bytes: &[],
            element_count,
        });
    }
    let crc_index = 1 + (2 * element_count).div_ceil(8);
    let extension = comment.get(..crc_index)?;
    // FDKと同じCRC-8 (poly=0x07, init=0xff)。同期値と配置後のbyte alignmentも含む。
    let crc = extension.iter().fold(0xffu8, |mut crc, byte| {
        crc ^= byte;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 0x80 == 0 { 0 } else { 0x07 };
        }
        crc
    });
    if comment.get(crc_index) != Some(&crc) {
        return None;
    }
    let heights = ProgramElementHeights {
        bytes: &extension[1..],
        element_count,
    };
    let valid = heights.values().all(|height| height < 3);
    valid.then_some(heights)
}

#[derive(Debug)]
pub enum AacConfigurationProbe {
    Pending,
    Invalid { reason: &'static str },
    Disproved { reason: &'static str },
    UnsupportedFrame { reason: &'static str },
    Ready { configuration: AacAdtsConfiguration },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AacAdtsConfiguration {
    pub audio_object_type: u8,
    pub sampling_frequency: u32,
    pub extension_sampling_frequency: Option<u32>,
    pub channel_configuration: u8,
    pub channel_count: u8,
    pub audio_specific_config_hex: String,
}

/// 完全AUを再構成しない有限の構成probe。PCEがないframeは宣言長で送る。
#[cfg(test)]
fn probe_adts_configuration(
    bytes: &[u8],
    supplied_asc: Option<&[u8]>,
    infer_missing_pce_layout: bool,
) -> AacConfigurationProbe {
    probe_adts_configuration_with_observed_layout(
        bytes,
        supplied_asc,
        infer_missing_pce_layout,
        None,
        false,
    )
}

/// 同じ完全フレームについて確認済みのADTS規格フィールドと音声配置。
#[derive(Clone, Copy)]
pub struct AacProbeObservation {
    pub configuration: AdtsConfigurationDto,
    pub element_order: Option<u16>,
    pub verified_program_config: bool,
}

/// observationは同じ完全フレームについて確認済みのADTS規格フィールドと要素順。
pub fn probe_adts_configuration_with_observed_layout(
    bytes: &[u8],
    supplied_asc: Option<&[u8]>,
    infer_missing_pce_layout: bool,
    observation: Option<AacProbeObservation>,
    complete_frame_only: bool,
) -> AacConfigurationProbe {
    let mut cursor = 0usize;
    while let Some(header) = bytes.get(cursor..).and_then(|tail| tail.get(..7)) {
        let Some(header) = aac_elements::read_adts_header(header) else {
            if complete_frame_only {
                return AacConfigurationProbe::Pending;
            }
            cursor += 1;
            continue;
        };
        let verified_pce = observation.is_some_and(|observed| {
            observed.verified_program_config
                && cursor == 0
                && header.length == bytes.len()
                && observed.configuration == header.configuration
        });
        let inspect_complete = complete_frame_only
            && supplied_asc.is_none()
            && observation.is_none()
            && header.length > header.payload
            && bytes.len() >= cursor + header.length;
        let mut inspected = inspect_complete.then(|| {
            aac_elements::inspect_lc_frame(&bytes[cursor..cursor + header.length], &header)
        });
        if inspected.as_ref().is_some_and(|(_, mismatch, _)| *mismatch) {
            return AacConfigurationProbe::Disproved {
                reason: "PCEの宣言と実際の音声要素が矛盾します",
            };
        }
        let structural_disproof = if let Some((_, _, disproved)) = inspected.as_ref() {
            *disproved
        } else {
            complete_frame_only
                && supplied_asc.is_none()
                && observation.is_none()
                && bytes.len() > cursor + header.payload
                && aac_elements::disproves_partial_lc_frame(&bytes[cursor..], &header)
        };
        if structural_disproof {
            return AacConfigurationProbe::Disproved {
                reason: "受信済み音声要素の終端がADTS宣言長と矛盾します",
            };
        }
        // PMTの明示ASCがADTSヘッダと矛盾する場合は、PCEの破損で隠さず拒否する。
        let supplied_config = if let Some(asc) = supplied_asc {
            let Some(parsed) = parse_asc_header(asc) else {
                return AacConfigurationProbe::Invalid {
                    reason: "AudioSpecificConfigが不正です",
                };
            };
            if !matches!(parsed.audio_object_type, 2 | 5 | 29)
                || parsed
                    .core_audio_object_type
                    .unwrap_or(parsed.audio_object_type)
                    != 2
                || parsed.sampling_frequency != header.sampling_frequency
                || parsed.channel_configuration != header.configuration.channel_configuration as u8
            {
                return AacConfigurationProbe::Invalid {
                    reason: "AudioSpecificConfigとADTSが不一致です",
                };
            }
            let Some(channel_count) = parsed.channel_count else {
                return AacConfigurationProbe::Invalid {
                    reason: "AudioSpecificConfigのPCEまたはchannel構成が不正です",
                };
            };
            Some(AacAdtsConfiguration {
                audio_object_type: parsed.audio_object_type,
                sampling_frequency: header.sampling_frequency,
                extension_sampling_frequency: parsed.extension_sampling_frequency,
                channel_configuration: header.configuration.channel_configuration as u8,
                channel_count,
                audio_specific_config_hex: hex(asc),
            })
        } else {
            None
        };
        if header.configuration.channel_configuration == 0
            && header.starts_with_program_config(&bytes[cursor..])
        {
            let payload = &bytes[cursor + header.payload..];
            let mut pce_header = AudioConfigBits {
                bytes: payload,
                offset: 3,
            };
            let _ = pce_header.read(4);
            let pce_object_type = pce_header.read(2).map(|value| value as u8 + 1);
            let pce_frequency_index = pce_header.read(4).map(|value| value as u8);
            if pce_object_type.is_some_and(|value| value != header.configuration.profile as u8 + 1)
                || pce_frequency_index.is_some_and(|value| {
                    audio_frequency(value).is_none()
                        || value != header.configuration.sampling_frequency_index as u8
                })
            {
                return AacConfigurationProbe::Disproved {
                    reason: "PCEのprofileまたは周波数がADTSと不一致です",
                };
            }
            let mut bits = AudioConfigBits {
                bytes: payload,
                offset: 3,
            };
            let mut duplicate_tag = false;
            let pce = read_program_config(&mut bits, true, true, &mut duplicate_tag);
            if duplicate_tag {
                return AacConfigurationProbe::Disproved {
                    reason: "PCEの同種音声要素タグが重複しています",
                };
            }
            if let Some(pce) = pce {
                let end = header.payload + pce.comment_range.end;
                if end >= header.length {
                    return AacConfigurationProbe::Disproved {
                        reason: "PCEコメントの後に音声要素の領域がありません",
                    };
                }
                if end + 1 == header.length
                    && bytes.get(cursor + end).is_some_and(|byte| byte >> 5 != 7)
                {
                    return AacConfigurationProbe::Disproved {
                        reason: "PCEコメント後の音声要素が不完全です",
                    };
                }
                if aac_elements::disproves_tail_after_pce(
                    &bytes[cursor..],
                    &header,
                    pce.comment_range.end,
                ) {
                    return AacConfigurationProbe::Disproved {
                        reason: "PCEコメント後の補助要素または終端がADTS宣言長と矛盾します",
                    };
                }
            }
        }
        if complete_frame_only
            && (header.length != bytes.len()
                || header.length == header.payload
                // 先頭PCEを検出した複数ブロックは、構成変更の兆候として下の未対応判定へ渡す。
                || ((header.raw_data_blocks != 0 || header.configuration.channel_configuration == 0)
                    && !header.starts_with_program_config(bytes)))
        {
            return AacConfigurationProbe::Pending;
        }
        let header_size = header.payload;
        let object_type = header.configuration.profile as u8 + 1;
        let frequency_index = header.configuration.sampling_frequency_index as u8;
        let frequency = header.sampling_frequency;
        let configuration = header.configuration.channel_configuration as u8;
        if object_type != 2 {
            return AacConfigurationProbe::Invalid {
                reason: "ADTSのobject typeが未対応です",
            };
        }
        if header.raw_data_blocks != 0 {
            return if supplied_config.is_some() {
                AacConfigurationProbe::UnsupportedFrame {
                    reason: "明示ASCと一致しますが複数raw data blockの起動フレームは未対応です",
                }
            } else {
                AacConfigurationProbe::Invalid {
                    reason: "ADTSのraw data block数が未対応です",
                }
            };
        }
        let frame_end = cursor + header.length;
        if cursor + header_size > bytes.len() {
            return AacConfigurationProbe::Pending;
        }
        if let Some(configuration) = supplied_config {
            if !verified_pce && header.starts_with_program_config(&bytes[cursor..]) {
                if let Some(frame) = bytes.get(cursor..frame_end) {
                    let (_, mismatch, disproved) = aac_elements::inspect_lc_frame(frame, &header);
                    if mismatch || disproved {
                        return AacConfigurationProbe::Disproved {
                            reason: "PCEの宣言またはADTSの宣言長と実際の音声要素が矛盾します",
                        };
                    }
                }
            }
            return AacConfigurationProbe::Ready { configuration };
        }
        let prefix = [
            (object_type << 3) | (frequency_index >> 1),
            ((frequency_index & 1) << 7) | (configuration << 3),
        ];
        let fixed_channels = channel_count_for_configuration(configuration);
        let (channel_count, config_bytes) = if let Some(count) = fixed_channels {
            (count, prefix.to_vec())
        } else {
            let payload = &bytes[cursor + header_size..frame_end.min(bytes.len())];
            let mut bits = AudioConfigBits {
                bytes: payload,
                offset: 0,
            };
            if bits.read(3) != Some(5) {
                if frame_end > bytes.len() {
                    return AacConfigurationProbe::Pending;
                }
                let first_elements = infer_missing_pce_layout
                    .then(|| elements_without_pce(bytes, cursor, &header, observation))
                    .flatten();
                if let Some(first_elements) = first_elements {
                    // STD-B32 5.2.3(2): 2 SCEは両方前方、CPE→SCE/CPEは前方と後方。
                    let (front, back) = if first_elements[0].0 == 0 {
                        (2, 0)
                    } else {
                        (1, 1)
                    };
                    let elements = first_elements.map(|(kind, tag)| (kind << 4) | tag);
                    let channel_count = 2 + first_elements[0].0 + first_elements[1].0;
                    let mut config = prefix.to_vec();
                    let mut index = 0;
                    for (value, width) in [
                        (0, 4),
                        (1, 2),
                        (frequency_index, 4),
                        (front, 4),
                        (0, 4),
                        (back, 4),
                        (0, 2),
                        (0, 3),
                        (0, 4),
                        (0, 3),
                        (elements[0], 5),
                        (elements[1], 5),
                    ] {
                        for bit in (0..width).rev() {
                            if index % 8 == 0 {
                                config.push(0);
                            }
                            config[2 + index / 8] |= ((value >> bit) & 1) << (7 - index % 8);
                            index += 1;
                        }
                    }
                    config.push(0);
                    return AacConfigurationProbe::Ready {
                        configuration: AacAdtsConfiguration {
                            audio_object_type: object_type,
                            sampling_frequency: frequency,
                            extension_sampling_frequency: None,
                            channel_configuration: 0,
                            channel_count,
                            audio_specific_config_hex: hex(&config),
                        },
                    };
                }
                cursor = frame_end;
                continue;
            }
            let Some(pce) = parse_program_config(&mut bits) else {
                return if frame_end > bytes.len() {
                    AacConfigurationProbe::Pending
                } else {
                    AacConfigurationProbe::Invalid {
                        reason: "ADTSのPCEが不正です",
                    }
                };
            };
            if pce.object_type != object_type || pce.frequency_index != frequency_index {
                return AacConfigurationProbe::Invalid {
                    reason: "PCEのprofileまたは周波数がADTSと不一致です",
                };
            }
            if pce.element_heights.is_none() {
                if complete_frame_only {
                    return AacConfigurationProbe::Invalid {
                        reason: "PCEの高さ拡張が不正です",
                    };
                }
                cursor = frame_end;
                continue;
            }
            let checked = if verified_pce {
                Some(true)
            } else if let Some(frame) = bytes.get(cursor..frame_end) {
                let (parsed, program_mismatch, disproved) = inspected
                    .take()
                    .unwrap_or_else(|| aac_elements::inspect_lc_frame(frame, &header));
                if program_mismatch || disproved {
                    if !complete_frame_only && frame_end < bytes.len() {
                        cursor = frame_end;
                        continue;
                    }
                    return AacConfigurationProbe::Disproved {
                        reason: "PCEの宣言またはADTSの宣言長と実際の音声要素が矛盾します",
                    };
                }
                parsed.map(|parsed| {
                    parsed.program_config_matches
                        && (!complete_frame_only
                            || header.configuration.mpeg_id == 0
                            || parsed.supported_arib_layout)
                })
            } else {
                None
            };
            if complete_frame_only && checked != Some(true) {
                return AacConfigurationProbe::Invalid {
                    reason: "PCEとADTSの音声要素を照合できません",
                };
            }
            let mut config = prefix.to_vec();
            let mut output_bit = 16usize;
            append_config_bits(
                &mut config,
                &mut output_bit,
                payload,
                pce.fields_start..pce.fields_end,
            );
            // ASC基準のbyte alignment後、元のcomment長とbytesを保つ。
            config.extend_from_slice(&payload[pce.comment_range]);
            (pce.channel_count, config)
        };
        return AacConfigurationProbe::Ready {
            configuration: AacAdtsConfiguration {
                audio_object_type: object_type,
                sampling_frequency: frequency,
                extension_sampling_frequency: None,
                channel_configuration: configuration,
                channel_count,
                audio_specific_config_hex: hex(&config_bytes),
            },
        };
    }
    AacConfigurationProbe::Pending
}

fn elements_without_pce(
    bytes: &[u8],
    cursor: usize,
    header: &aac_elements::AdtsHeader,
    observation: Option<AacProbeObservation>,
) -> Option<[(u8, u8); 2]> {
    let frame_end = cursor + header.length;
    if cursor == 0 && frame_end == bytes.len() {
        if let Some(order) = observation
            .filter(|observed| observed.configuration == header.configuration)
            .and_then(|observed| observed.element_order)
        {
            return Some(unpack_element_order(order));
        }
    }
    let frame = aac_elements::parse_frame_with_header(&bytes[cursor..frame_end], header)?;
    frame
        .program_config
        .is_none()
        .then_some(frame.first_elements)
}

fn unpack_element_order(order: u16) -> [(u8, u8); 2] {
    order
        .to_be_bytes()
        .map(|element| (element >> 4, element & 15))
}

#[path = "codec_signaling/aac_elements.rs"]
mod aac_elements;
#[path = "codec_signaling/aac_tables.rs"]
mod aac_tables;

use crate::codec_probe_dto::AacConfigurationMatchDto;
use aac_elements::AacPresentation;

#[derive(PartialEq, Eq)]
struct AacGaSettings {
    short_frame: bool,
    core_coder_delay: Option<u16>,
}

fn read_aac_ga_config<'a>(
    bits: &mut AudioConfigBits<'a>,
    header: &AudioSpecificConfigHeader,
) -> Option<(AacGaSettings, Option<ProgramConfig<'a>>)> {
    if header
        .core_audio_object_type
        .unwrap_or(header.audio_object_type)
        != 2
    {
        return None;
    }
    let short_frame = bits.read(1)? != 0;
    let core_coder_delay = if bits.read(1)? != 0 {
        Some(bits.read(14)? as u16)
    } else {
        None
    };
    let has_extension = bits.read(1)? != 0;
    let program = if header.channel_configuration == 0 {
        let config = parse_program_config(bits)?;
        if config.object_type != 2
            || audio_frequency(config.frequency_index)? != header.sampling_frequency
        {
            return None;
        }
        Some(config)
    } else {
        channel_count_for_configuration(header.channel_configuration)?;
        None
    };
    // LCの空のGA拡張は設定を追加しない。extensionFlag3はPCEの後にある。
    if has_extension && bits.read(1)? != 0 {
        return None;
    }
    Some((
        AacGaSettings {
            short_frame,
            core_coder_delay,
        },
        program,
    ))
}

fn read_asc_program_config<'a>(
    bits: &mut AudioConfigBits<'a>,
    header: &AudioSpecificConfigHeader,
) -> Option<ProgramConfig<'a>> {
    if header.channel_configuration != 0 {
        return None;
    }
    read_aac_ga_config(bits, header)?.1
}

fn lc_asc_program_config(asc: &[u8]) -> Option<ProgramConfig<'_>> {
    let mut bits = AudioConfigBits {
        bytes: asc,
        offset: 0,
    };
    let header = read_asc_header(&mut bits)?;
    if header.audio_object_type != 2 {
        return None;
    }
    let config = read_asc_program_config(&mut bits, &header)?;
    match semantic_asc_tail(asc, bits.offset)? {
        AacSyncExtension::Absent
        | AacSyncExtension::Signaled {
            frequency: None,
            ps: None,
        } => Some(config),
        AacSyncExtension::Signaled { .. } => None,
    }
}

fn core_asc_program_config(asc: &[u8]) -> Option<ProgramConfig<'_>> {
    let mut bits = AudioConfigBits {
        bytes: asc,
        offset: 0,
    };
    let header = read_asc_header(&mut bits)?;
    read_asc_program_config(&mut bits, &header)
}

fn same_program_channel_elements(
    first: &ProgramConfig<'_>,
    a: &[u8],
    second: &ProgramConfig<'_>,
    b: &[u8],
) -> bool {
    if first.channel_element_counts != second.channel_element_counts {
        return false;
    }
    let [front, side, back, lfe] = first.channel_element_counts.map(usize::from);
    let element_bits = 5 * (front + side + back) + 4 * lfe;
    equal_config_bits(
        a,
        first.channel_element_start..first.channel_element_start + element_bits,
        b,
        second.channel_element_start..second.channel_element_start + element_bits,
    )
}

fn equal_config_bits(
    first: &[u8],
    a: std::ops::Range<usize>,
    second: &[u8],
    b: std::ops::Range<usize>,
) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut left = AudioConfigBits {
        bytes: first,
        offset: a.start,
    };
    let mut right = AudioConfigBits {
        bytes: second,
        offset: b.start,
    };
    a.into_iter().all(|_| left.read(1) == right.read(1))
}

pub fn configured_front_pair(asc: &[u8]) -> Option<AacFrontPairDto> {
    let config = lc_asc_program_config(asc)?;
    if !config.is_horizontal() {
        return None;
    }
    Some(AacFrontPairDto::new(
        config.frequency_index,
        config.front_pair?,
    ))
}

/// PCE非再送時も、完全なraw data blockの周波数と要素の配置が既存ASCに一致することを確認する。
pub fn check_inherited_aac_configuration(frame: &[u8], asc: &[u8]) -> AacConfigurationMatchDto {
    let Some(header) = complete_adts_lc_header(frame, frame.len()) else {
        return AacConfigurationMatchDto::Unknown;
    };
    let (parsed, mismatch, disproved) = aac_elements::inspect_lc_frame(frame, &header);
    if mismatch || disproved {
        return AacConfigurationMatchDto::Corrupt;
    }
    if adts_lc_header_mismatches_asc(header.configuration, asc) {
        return AacConfigurationMatchDto::Mismatch;
    }
    parsed
        .and_then(|parsed| matches_parsed_aac_configuration(frame, asc, &header, parsed))
        .into()
}

fn matches_parsed_aac_configuration(
    frame: &[u8],
    asc: &[u8],
    header: &aac_elements::AdtsHeader,
    parsed: aac_elements::ParsedAacFrame<'_>,
) -> Option<bool> {
    let adts = header.configuration;
    if !parsed.program_config_matches {
        return None;
    }
    if adts.channel_configuration != 0 {
        return matches_aac_layout(
            adts.sampling_frequency_index as u8,
            adts.channel_configuration as u8,
            None,
            asc,
        );
    }
    let config = core_asc_program_config(asc)?;
    if let Some(program) = parsed.program_config {
        let payload = frame.get(header.payload..)?;
        return same_program_layout(&program, payload, &config, asc);
    }
    if config.element_tags != parsed.element_tags {
        return Some(false);
    }
    match config.arib_element_order {
        Some(order) => Some(order == parsed.first_elements),
        None if adts.mpeg_id == 0 && config.element_heights.is_some() => Some(true),
        None => None,
    }
}

/// 完全なAAC-LCフレームの周波数・構成番号の確定した不一致を返す。
pub fn has_adts_lc_header_mismatch(prefix: &[u8], frame_length: usize, asc: &[u8]) -> bool {
    complete_adts_lc_header(prefix, frame_length)
        .is_some_and(|header| adts_lc_header_mismatches_asc(header.configuration, asc))
}

fn adts_lc_header_mismatches_asc(adts: AdtsConfigurationDto, asc: &[u8]) -> bool {
    matches_aac_layout(
        adts.sampling_frequency_index as u8,
        adts.channel_configuration as u8,
        None,
        asc,
    ) == Some(false)
}

/// 完全に構文確認済みのPCEなしADTSを、最終的に採用したASCと照合する。
pub fn matches_observed_aac_configuration(
    frequency_index: u8,
    channel_configuration: u8,
    element_order: Option<u16>,
    asc: &[u8],
) -> Option<bool> {
    matches_aac_layout(
        frequency_index,
        channel_configuration,
        element_order.map(unpack_element_order),
        asc,
    )
}

fn matches_aac_layout(
    frequency_index: u8,
    channel_configuration: u8,
    elements: Option<[(u8, u8); 2]>,
    asc: &[u8],
) -> Option<bool> {
    let mut bits = AudioConfigBits {
        bytes: asc,
        offset: 0,
    };
    let header = read_asc_header(&mut bits)?;
    if header
        .core_audio_object_type
        .unwrap_or(header.audio_object_type)
        != 2
    {
        return None;
    }
    if channel_configuration != header.channel_configuration
        || audio_frequency(frequency_index)? != header.sampling_frequency
    {
        return Some(false);
    }
    let (settings, program) = read_aac_ga_config(&mut bits, &header)?;
    let Some(config) = program else {
        // ADTSの固定配置ヘッダは短いフレームやコアデコーダ遅延を確認できない。
        return (!settings.short_frame && settings.core_coder_delay.is_none()).then_some(true);
    };
    let elements = elements?;
    let mut tags = [0u16; 4];
    for (kind, tag) in elements {
        let mask = config.element_tags.get(usize::from(kind))?;
        let bit = 1 << tag;
        if mask & bit == 0 {
            return Some(false);
        }
        tags[usize::from(kind)] |= bit;
    }
    let configured_order = config.arib_element_order?;
    Some(tags == config.element_tags && elements == configured_order)
}

/// ARIBのPCEテキストは無視し、FDKがPCM配置に使う高さ情報は照合する。
pub fn same_aac_decoder_configuration(first: &[u8], second: &[u8]) -> bool {
    compare_aac_decoder_configuration(first, second, false)
}

/// 帯域内PCEは元のAUがデコーダへ到達するため、同じ配置なら係数もそのAUで更新できる。
pub fn same_in_band_aac_decoder_configuration(first: &[u8], second: &[u8]) -> bool {
    compare_aac_decoder_configuration(first, second, true)
}

fn compare_aac_decoder_configuration(first: &[u8], second: &[u8], in_band_pce: bool) -> bool {
    if first == second {
        return true;
    }
    let Some((left, a_settings, a, a_tail)) = comparison_asc(first) else {
        return false;
    };
    let Some((right, b_settings, b, b_tail)) = comparison_asc(second) else {
        return false;
    };
    left == right
        && a_settings == b_settings
        && same_asc_tail(first, a_tail, second, b_tail)
        && match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                same_program_layout(&a, first, &b, second) == Some(true)
                    && (in_band_pce || same_mixdown(first, &a, second, &b))
            }
            _ => false,
        }
}

fn same_mixdown(first: &[u8], a: &ProgramConfig<'_>, second: &[u8], b: &ProgramConfig<'_>) -> bool {
    equal_config_bits(
        first,
        a.mixdown_start..a.channel_element_start,
        second,
        b.mixdown_start..b.channel_element_start,
    )
}

fn comparison_asc(
    bytes: &[u8],
) -> Option<(
    AudioSpecificConfigHeader,
    AacGaSettings,
    Option<ProgramConfig<'_>>,
    usize,
)> {
    let mut bits = AudioConfigBits { bytes, offset: 0 };
    let header = read_asc_header(&mut bits)?;
    if !matches!(header.audio_object_type, 2 | 5) {
        return None;
    }
    let (settings, program) = read_aac_ga_config(&mut bits, &header)?;
    Some((header, settings, program, bits.offset))
}

fn same_asc_tail(first: &[u8], first_bit: usize, second: &[u8], second_bit: usize) -> bool {
    let a = first_bit..first.len() * 8;
    let b = second_bit..second.len() * 8;
    if equal_config_bits(first, a, second, b) {
        return true;
    }
    let first = semantic_asc_tail(first, first_bit);
    first.is_some() && first == semantic_asc_tail(second, second_bit)
}

#[derive(PartialEq, Eq)]
enum AacSyncExtension {
    Absent,
    Signaled {
        frequency: Option<u32>,
        ps: Option<bool>,
    },
}

// 既知のSBR/PS同期拡張とバイト境界のゼロ埋めだけを正規化する。
fn semantic_asc_tail(bytes: &[u8], offset: usize) -> Option<AacSyncExtension> {
    let mut bits = AudioConfigBits { bytes, offset };
    let remaining = |bits: &AudioConfigBits<'_>| bits.bytes.len() * 8 - bits.offset;
    let padding = |bits: &mut AudioConfigBits<'_>| {
        remaining(bits) < 8 && bits.read(remaining(bits)) == Some(0)
    };
    if padding(&mut bits) {
        return Some(AacSyncExtension::Absent);
    }
    if bits.read(11)? != 0x2b7 || bits.object_type()? != 5 {
        return None;
    }
    let frequency = if bits.read(1)? == 1 {
        Some(bits.frequency()?)
    } else {
        None
    };
    let ps = if remaining(&bits) >= 12 {
        if bits.read(11)? != 0x548 {
            return None;
        }
        Some(bits.read(1)? != 0)
    } else {
        None
    };
    let ps = if frequency.is_none() && ps == Some(false) {
        None
    } else {
        ps
    };
    padding(&mut bits).then_some(AacSyncExtension::Signaled { frequency, ps })
}

fn comparison_program_config(bytes: &[u8]) -> Option<ProgramConfig<'_>> {
    comparison_asc(bytes)?.2
}

/// 帯域内で更新できるPCEの係数だけを、外部設定に重ねて照合する。
pub fn same_effective_aac_decoder_configuration(
    configured: &[u8],
    submitted: &[u8],
    requested: &[u8],
) -> bool {
    let Some(input) = comparison_program_config(submitted) else {
        return same_aac_decoder_configuration(configured, requested);
    };
    let Some(output) = comparison_program_config(requested) else {
        return false;
    };
    same_in_band_aac_decoder_configuration(configured, requested)
        && same_mixdown(submitted, &input, requested, &output)
}

/// Codec再生成用ASCは外部の設定を保ち、投入済みPCEの係数だけを差し替える。
pub fn aac_asc_with_submitted_mixdown(configured: &[u8], submitted: &[u8]) -> Option<Vec<u8>> {
    let (configured_header, _, Some(output), _) = comparison_asc(configured)? else {
        return None;
    };
    let (submitted_header, _, Some(input), _) = comparison_asc(submitted)? else {
        return None;
    };
    if configured_header.sampling_frequency != submitted_header.sampling_frequency
        || same_program_layout(&output, configured, &input, submitted) != Some(true)
        || same_mixdown(configured, &output, submitted, &input)
    {
        return None;
    }
    let mut result = Vec::new();
    let mut offset = 0;
    for (source, range) in [
        (configured, 0..output.mixdown_start),
        (submitted, input.mixdown_start..input.channel_element_start),
        (configured, output.channel_element_start..output.fields_end),
    ] {
        append_config_bits(&mut result, &mut offset, source, range);
    }
    result.extend_from_slice(&configured[output.comment_range.start..]);
    Some(result)
}

fn append_config_bits(
    destination: &mut Vec<u8>,
    offset: &mut usize,
    source: &[u8],
    range: std::ops::Range<usize>,
) {
    for source_bit in range {
        if *offset / 8 == destination.len() {
            destination.push(0);
        }
        let value = (source[source_bit / 8] >> (7 - source_bit % 8)) & 1;
        destination[*offset / 8] |= value << (7 - *offset % 8);
        *offset += 1;
    }
}

/// ADTSで確認できるLCコアだけを比較し、PMTが指定したSBR/出力周波数は保持する。
pub fn same_aac_core_configuration(first: &[u8], second: &[u8]) -> Option<bool> {
    fn core(bytes: &[u8]) -> Option<(AudioSpecificConfigHeader, Option<ProgramConfig<'_>>)> {
        let mut bits = AudioConfigBits { bytes, offset: 0 };
        let header = read_asc_header(&mut bits)?;
        if header
            .core_audio_object_type
            .unwrap_or(header.audio_object_type)
            != 2
        {
            return None;
        }
        let program = (header.channel_configuration == 0)
            .then(|| read_asc_program_config(&mut bits, &header))
            .flatten();
        Some((header, program))
    }
    let (a, a_program) = core(first)?;
    let (b, b_program) = core(second)?;
    if a.sampling_frequency != b.sampling_frequency
        || a.channel_configuration != b.channel_configuration
    {
        return Some(false);
    }
    if a.channel_configuration != 0 {
        return Some(true);
    }
    let (a, b) = (a_program?, b_program?);
    same_program_layout(&a, first, &b, second)
}

fn same_program_layout(
    first: &ProgramConfig<'_>,
    a: &[u8],
    second: &ProgramConfig<'_>,
    b: &[u8],
) -> Option<bool> {
    let a_heights = first.element_heights.as_ref()?;
    let b_heights = second.element_heights.as_ref()?;
    Some(
        first.frequency_index == second.frequency_index
            && first.object_type == second.object_type
            && same_program_channel_elements(first, a, second, b)
            && a_heights.values().eq(b_heights.values()),
    )
}

/// 確認済みの固定ADTS構成、または明示PCEを持つMPEG-4構成を維持できるか照合する。
pub fn matches_confirmed_adts(
    prefix: [u8; 8],
    protected_payload_start: u8,
    frame_length: usize,
    confirmed_configuration: AdtsConfigurationDto,
) -> bool {
    let raw_data_blocks = prefix[6] & 3;
    let payload_start = if aac_elements::adts_payload_offset(prefix[1], raw_data_blocks) == 7 {
        prefix[7]
    } else {
        protected_payload_start
    };
    // 先頭PCEは、全体を判定できない場合でも既存の構成照合に渡す。
    (is_fixed_adts_configuration(confirmed_configuration)
        || (confirmed_configuration.mpeg_id == 0
            && confirmed_configuration.channel_configuration == 0))
        && raw_data_blocks == 0
        && payload_start >> 5 != 5
        && aac_elements::adts_frame_header(&prefix).is_some_and(|header| {
            header.length == frame_length && header.configuration == confirmed_configuration
        })
}

fn complete_adts_lc_header(prefix: &[u8], frame_length: usize) -> Option<aac_elements::AdtsHeader> {
    aac_elements::adts_frame_header(prefix)
        .filter(|header| header.length == frame_length && header.configuration.profile == 1)
}

/// 宣言長まで届いたAAC-LCのブロック数を返す。対象外の入力は0とする。
pub fn complete_adts_lc_block_count(prefix: [u8; 8], frame_length: usize) -> u8 {
    complete_adts_lc_header(&prefix, frame_length).map_or(0, |header| header.raw_data_blocks + 1)
}

fn is_fixed_adts_configuration(configuration: AdtsConfigurationDto) -> bool {
    (1..=6).contains(&configuration.channel_configuration)
        || (configuration.mpeg_id == 0 && configuration.channel_configuration == 7)
}

pub fn frame_presentation_dto(frame: &[u8]) -> AacFramePresentationDto {
    if frame.len() < 7 {
        return AacFramePresentationDto::unresolved(AacProbeStatusDto::Pending);
    }
    let Some(header) = aac_elements::adts_frame_header(frame) else {
        return AacFramePresentationDto::unresolved(AacProbeStatusDto::Invalid);
    };
    if frame.len() < header.length {
        return AacFramePresentationDto::unresolved(AacProbeStatusDto::Pending);
    }
    if frame.len() != header.length {
        return AacFramePresentationDto::unresolved(AacProbeStatusDto::Invalid);
    }
    let configuration = header.configuration;
    let fixed = is_fixed_adts_configuration(configuration);
    let (parsed, program_mismatch, disproved) = aac_elements::inspect_lc_frame(frame, &header);
    if program_mismatch || disproved {
        return AacFramePresentationDto {
            configuration: Some(configuration),
            has_program_config: header.starts_with_program_config(frame),
            ..AacFramePresentationDto::unresolved(AacProbeStatusDto::Invalid)
        };
    }
    let verified_program_config = parsed.as_ref().is_some_and(|parsed| {
        parsed.program_config_matches
            && parsed.program_config.is_some()
            && (configuration.mpeg_id == 0 || parsed.supported_arib_layout)
    });
    let parsed = parsed.filter(|parsed| {
        parsed.program_config_matches
            && (fixed || (configuration.mpeg_id == 1 && parsed.supported_arib_layout))
    });
    let fixed_adts_configuration = fixed
        && parsed
            .as_ref()
            .is_some_and(|parsed| parsed.program_config.is_none());
    let (dual_mono, front_pair, element_order, has_program_config) = match parsed {
        Some(parsed) => {
            let dual_mono = parsed.presentation == AacPresentation::DualMono;
            let front_pair = dual_mono.then(|| {
                let tags = parsed.first_elements.map(|(_, tag)| tag);
                AacFrontPairDto::new(configuration.sampling_frequency_index as u8, tags)
            });
            // 構成0の2要素を、型とタグを各4ビットで並べた比較値にする。
            let element_order = (configuration.channel_configuration == 0).then(|| {
                i32::from(u16::from_be_bytes(
                    parsed.first_elements.map(|(kind, tag)| (kind << 4) | tag),
                ))
            });
            (
                (configuration.mpeg_id == 1).then_some(dual_mono),
                front_pair,
                element_order,
                parsed.program_config.is_some(),
            )
        }
        None => {
            // 主副を確定できなくても、先頭PCEがあれば構成probeに照合を委ねる。
            (None, None, None, header.starts_with_program_config(frame))
        }
    };
    AacFramePresentationDto {
        status: AacProbeStatusDto::Ready,
        configuration: Some(configuration),
        dual_mono,
        front_pair,
        element_order,
        has_program_config,
        fixed_adts_configuration,
        verified_program_config,
    }
}

struct AudioConfigBits<'a> {
    bytes: &'a [u8],
    offset: usize,
}
impl AudioConfigBits<'_> {
    fn read(&mut self, count: usize) -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            value = (value << 1)
                | u32::from((self.bytes.get(self.offset / 8)? >> (7 - self.offset % 8)) & 1);
            self.offset += 1;
        }
        Some(value)
    }
    fn read_unique_element_tag(&mut self, tags: &mut u16, duplicate_tag: &mut bool) -> Option<u8> {
        let tag = self.read(4)? as u8;
        let bit = 1 << tag;
        if *tags & bit != 0 {
            *duplicate_tag = true;
            return None;
        }
        *tags |= bit;
        Some(tag)
    }
    fn object_type(&mut self) -> Option<u8> {
        let value = self.read(5)? as u8;
        if value == 31 {
            Some(32 + self.read(6)? as u8)
        } else {
            Some(value)
        }
    }
    fn frequency(&mut self) -> Option<u32> {
        let index = self.read(4)?;
        if index == 15 {
            self.read(24).filter(|value| *value != 0)
        } else {
            audio_frequency(index as u8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches_inherited_aac_configuration(frame: &[u8], asc: &[u8]) -> Option<bool> {
        match check_inherited_aac_configuration(frame, asc) {
            AacConfigurationMatchDto::Match => Some(true),
            AacConfigurationMatchDto::Mismatch => Some(false),
            AacConfigurationMatchDto::Corrupt | AacConfigurationMatchDto::Unknown => None,
        }
    }

    const DUAL_MONO_ADTS: &[u8] = &[
        0xff, 0xf1, 0x4c, 0, 0x02, 0xff, 0xfc, 0xa0, 0x99, 0, 0, 0, 0x02, 0x01, 0xab, 0, 0, 0, 0,
        0x10, 0, 0, 0x38,
    ];
    #[test]
    fn equivalent_frequency_encodings_keep_decoder_configuration() {
        assert!(same_aac_decoder_configuration(
            &[0x11, 0x90],
            &[0x17, 0x80, 0x5d, 0xc0, 0x10]
        ));
        assert!(!same_aac_decoder_configuration(
            &[0x11, 0x94],
            &[0x17, 0x80, 0x5d, 0xc0, 0x10]
        ));
        for (indexed, explicit) in [
            (
                &[0x11, 0x91, 0x00][..],
                &[0x17, 0x80, 0x5d, 0xc0, 0x11, 0x00][..],
            ),
            (
                &[0x11, 0x92, 0x00, 0x78][..],
                &[0x17, 0x80, 0x5d, 0xc0, 0x12, 0x00, 0x78][..],
            ),
            (
                &[0x11, 0x92, 0x00, 0x7c][..],
                &[0x17, 0x80, 0x5d, 0xc0, 0x12, 0x00, 0x7c][..],
            ),
            (
                &[0x11, 0x96, 0x00, 0x7c][..],
                &[0x17, 0x80, 0x5d, 0xc0, 0x16, 0x00, 0x7c][..],
            ),
            (
                &[0x2b, 0x11, 0x8b, 0x00, 0x3e][..],
                &[0x2f, 0x80, 0x2e, 0xe0, 0x11, 0x8b, 0x00, 0x3e][..],
            ),
            (
                &[0x2b, 0x11, 0x8b, 0x00, 0x3e][..],
                &[0x2b, 0x17, 0x80, 0x5d, 0xc0, 0x0b, 0x00, 0x3e][..],
            ),
            (
                &[0x2b, 0x11, 0x8b, 0x00, 0x3e][..],
                &[
                    0x2f, 0x80, 0x2e, 0xe0, 0x17, 0x80, 0x5d, 0xc0, 0x0b, 0x00, 0x3e,
                ][..],
            ),
        ] {
            assert!(same_aac_decoder_configuration(indexed, explicit));
            assert!(same_aac_decoder_configuration(explicit, indexed));
            assert!(same_in_band_aac_decoder_configuration(indexed, explicit));
        }
        assert!(!same_aac_decoder_configuration(
            &[0x11, 0x92, 0x00, 0x78],
            &[0x11, 0x92, 0x00, 0x80]
        ));
        assert!(!same_aac_decoder_configuration(
            &[0x11, 0x91],
            &[0x17, 0x80, 0x5d, 0xc0, 0x11, 0x00]
        ));
        let pce_explicit = [
            0x17, 0x80, 0x5d, 0xc0, 0x00, 0x04, 0xc8, 0x00, 0x00, 0x00, 0x10, 0x00,
        ];
        let pce_indexed = [0x11, 0x80, 0x04, 0xc8, 0x00, 0x00, 0x00, 0x10, 0x00];
        assert!(same_aac_decoder_configuration(&pce_indexed, &pce_explicit));
        assert!(same_aac_decoder_configuration(&pce_explicit, &pce_indexed));
        let he_indexed = [0x2b, 0x01, 0x88, 0x02, 0xc4, 0x00, 0x00, 0x00, 0x08, 0x00];
        for explicit in [
            &[
                0x2f, 0x80, 0x2e, 0xe0, 0x01, 0x88, 0x02, 0xc4, 0x00, 0x00, 0x00, 0x08, 0x00,
            ][..],
            &[
                0x2b, 0x07, 0x80, 0x5d, 0xc0, 0x08, 0x02, 0xc4, 0x00, 0x00, 0x00, 0x08, 0x00,
            ][..],
            &[
                0x2f, 0x80, 0x2e, 0xe0, 0x07, 0x80, 0x5d, 0xc0, 0x08, 0x02, 0xc4, 0x00, 0x00, 0x00,
                0x08, 0x00,
            ][..],
        ] {
            assert!(same_aac_decoder_configuration(&he_indexed, explicit));
        }
    }

    #[test]
    fn aac_empty_ga_extension_does_not_change_decoder_settings() {
        for (plain, empty_extension) in [
            (&[0x11, 0x90][..], &[0x11, 0x91, 0x00][..]),
            (&[0x11, 0x96, 0x00, 0x78][..], &[0x11, 0x96, 0x00, 0x7c][..]),
            (
                &[0x2b, 0x11, 0x89, 0x00, 0x3c][..],
                &[0x2b, 0x11, 0x89, 0x00, 0x3e][..],
            ),
            (
                &[0x11, 0x90, 0x56, 0xe5, 0x00][..],
                &[0x11, 0x91, 0x2b, 0x72, 0x80][..],
            ),
            (
                &[
                    0x11, 0x86, 0x00, 0x78, 0x13, 0x20, 0x00, 0x00, 0x00, 0x40, 0x00,
                ][..],
                &[
                    0x11, 0x86, 0x00, 0x7c, 0x13, 0x20, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00,
                ][..],
            ),
            (
                &[
                    0x2b, 0x01, 0x89, 0x00, 0x3c, 0x0b, 0x10, 0x00, 0x00, 0x00, 0x20, 0x00,
                ][..],
                &[
                    0x2b, 0x01, 0x89, 0x00, 0x3e, 0x0b, 0x10, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00,
                ][..],
            ),
        ] {
            assert!(same_aac_decoder_configuration(plain, empty_extension));
            assert!(same_aac_decoder_configuration(empty_extension, plain));
        }
        for changed in [
            &[0x11, 0x94][..],
            &[0x11, 0x91][..],
            &[0x11, 0x91, 0x80][..],
        ] {
            assert!(!same_aac_decoder_configuration(&[0x11, 0x90], changed));
        }
    }

    #[test]
    fn external_pce_with_ga_specific_fields_is_supported() {
        let frame = [
            0xff, 0xf8, 0x4c, 0x00, 0x02, 0x20, 0x04, 0x5e, 0x57, 0x00, 0xc8, 0x00, 0x00, 0x16,
            0x40, 0x00, 0x38,
        ];
        for asc in [
            &[0x11, 0x81, 0x04, 0xc8, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00][..],
            &[
                0x11, 0x82, 0x00, 0x78, 0x13, 0x20, 0x00, 0x00, 0x00, 0x40, 0x00,
            ][..],
            &[
                0x11, 0x82, 0x00, 0x7c, 0x13, 0x20, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00,
            ][..],
            &[0x11, 0x84, 0x04, 0xc8, 0x00, 0x00, 0x00, 0x10, 0x00][..],
        ] {
            assert_eq!(
                parse_asc_header(asc).and_then(|header| header.channel_count),
                Some(2)
            );
            assert!(configured_front_pair(asc).is_some());
            assert!(matches!(
                probe_adts_configuration(&frame, Some(asc), false),
                AacConfigurationProbe::Ready { .. }
            ));
            assert_eq!(
                check_inherited_aac_configuration(&frame, asc),
                AacConfigurationMatchDto::Match
            );
        }
        let unknown_extension = [0x11, 0x81, 0x04, 0xc8, 0, 0, 0, 0x10, 0, 0x80];
        assert_eq!(
            parse_asc_header(&unknown_extension).and_then(|header| header.channel_count),
            None
        );
        assert_eq!(
            parse_asc_header(&unknown_extension[..9]).and_then(|header| header.channel_count),
            None
        );
    }

    #[test]
    fn effective_aac_tracks_pce_mixdown_without_replacing_external_decoder_settings() {
        let configured = [
            0x2b, 0x01, 0x88, 0x02, 0xc4, 0x02, 0x80, 0x20, 0x10, 0x88, 0x00, 0x00,
        ];
        let requested = [
            0x2b, 0x01, 0x88, 0x02, 0xc4, 0x02, 0x80, 0x28, 0x10, 0x88, 0x00, 0x00,
        ];
        let submitted = [0x13, 0x00, 0x05, 0x88, 0x05, 0x00, 0x50, 0x21, 0x10, 0x00];
        assert_eq!(
            aac_asc_with_submitted_mixdown(&configured, &submitted).as_deref(),
            Some(requested.as_slice())
        );
        assert!(same_effective_aac_decoder_configuration(
            &configured,
            &submitted,
            &requested
        ));
        assert!(!same_effective_aac_decoder_configuration(
            &configured,
            &submitted,
            &configured
        ));
        assert!(!same_effective_aac_decoder_configuration(
            &configured,
            &submitted,
            &submitted
        ));
        assert!(!same_effective_aac_decoder_configuration(
            &[0x11, 0x94],
            &[0x11, 0x90],
            &[0x11, 0x90]
        ));
    }

    #[test]
    fn independent_aac_check_preserves_definitive_corruption() {
        let bad_dse = [
            0xff, 0xf8, 0x4c, 0x00, 0x01, 0x80, 0x04, 0xfe, 0x7f, 0x80, 0xff, 0xff,
        ];
        let bad_tags = [
            0xff, 0xf9, 0x4c, 0x00, 0x03, 0xff, 0xfc, 0xa0, 0x98, 0x80, 0x80, 0x04, 0x22, 0x03,
            0xac, 0x10, 0x43, 0x20, 0x64, 0x00, 0x01, 0x90, 0x00, 0x02, 0x06, 0x40, 0x00, 0x19,
            0x00, 0x00, 0xe0,
        ];
        assert_eq!(
            check_inherited_aac_configuration(&bad_dse, DUAL_MONO_ASC),
            AacConfigurationMatchDto::Corrupt
        );
        assert_eq!(
            check_inherited_aac_configuration(&bad_tags, DUAL_MONO_ASC),
            AacConfigurationMatchDto::Corrupt
        );
    }

    const DUAL_MONO_ASC: &[u8] = &[0x11, 0x80, 4, 0xc8, 0, 0, 0, 0x10, 1, 0xab];

    #[test]
    fn compares_confirmed_lc_core_without_discarding_signaled_sbr() {
        assert_eq!(
            same_aac_core_configuration(&[0x11, 0x90], &[0x29, 0x90, 0x08, 0x00]),
            Some(true)
        );
        assert_eq!(
            same_aac_core_configuration(&[0x11, 0x90], &[0x11, 0x88]),
            Some(false)
        );
        for asc in [
            &[0x11, 0x90][..],
            &[0x11, 0x90, 0][..],
            &[0x29, 0x90, 0x08, 0][..],
        ] {
            assert_eq!(
                matches_observed_aac_configuration(3, 2, None, asc),
                Some(true)
            );
            assert_eq!(
                matches_observed_aac_configuration(5, 2, None, asc),
                Some(false)
            );
            assert_eq!(
                matches_observed_aac_configuration(3, 1, None, asc),
                Some(false)
            );
        }
        let mono = [0x11, 0x80, 0x04, 0xc4, 0, 0, 0, 0];
        let retagged_mono = [0x11, 0x80, 0x14, 0xc4, 0, 0, 0, 0];
        assert_eq!(
            same_aac_core_configuration(&mono, &retagged_mono),
            Some(true)
        );
        assert!(same_aac_decoder_configuration(&mono, &retagged_mono));
        let mixdown = [0x11, 0x80, 0x04, 0xc4, 0x00, 0x00, 0x68, 0x00, 0x00];
        assert_eq!(same_aac_core_configuration(&mono, &mixdown), Some(true));
        assert!(!same_aac_decoder_configuration(&mono, &mixdown));
        assert!(same_in_band_aac_decoder_configuration(&mono, &mixdown));
        let mpeg4_pce21 = [
            0xff, 0xf0, 0x4c, 0x00, 0x03, 0x60, 0x04, 0x79, 0x9f, 0xa0, 0x98, 0x80, 0x80, 0x04,
            0x00, 0x00, 0x20, 0x64, 0x00, 0x01, 0x90, 0x00, 0x00, 0x0c, 0x80, 0x00, 0x70,
        ];
        let pce22 = [0x11, 0x80, 4, 0xc4, 4, 0, 0x21, 0x10, 0];
        assert_eq!(
            matches_inherited_aac_configuration(&mpeg4_pce21, &pce22),
            Some(false)
        );
        let frame = [
            0xff, 0xf8, 0x4c, 0, 2, 0x20, 4, 0x5e, 0x57, 0, 0xc8, 0, 0, 0x16, 0x40, 0, 0x38,
        ];
        assert_eq!(
            matches_observed_aac_configuration(3, 0, Some(1), &mono),
            Some(false)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&frame, &mono),
            Some(false)
        );
        for asc in [&[0x11, 0x94][..], &[0x29, 0x90, 0x0a, 0][..]] {
            assert_eq!(
                matches_observed_aac_configuration(5, 2, None, asc),
                Some(false)
            );
            assert_eq!(
                matches_observed_aac_configuration(3, 1, None, asc),
                Some(false)
            );
            assert_eq!(matches_observed_aac_configuration(3, 2, None, asc), None);
        }
        let horizontal = [0x11, 0x80, 4, 0xc4, 4, 0, 0x20, 0, 0];
        let raised = [0x11, 0x80, 4, 0xc4, 4, 0, 0x20, 0, 3, 0xac, 0x10, 0x43];
        assert_eq!(
            same_aac_core_configuration(&horizontal, &raised),
            Some(false)
        );
        assert_eq!(same_aac_core_configuration(&raised, &raised), Some(true));
        let side = [0x11, 0x80, 0x04, 0xc8, 0x41, 0x00, 0x01, 0x08, 0x80, 0x00];
        let back = [0x11, 0x80, 0x04, 0xc8, 0x05, 0x00, 0x01, 0x08, 0x80, 0x00];
        assert_eq!(same_aac_core_configuration(&side, &back), Some(false));
        assert_eq!(same_aac_core_configuration(&side, &side), Some(true));
        let he = [
            0x2b, 0x01, 0x88, 0x02, 0xc2, 0x02, 0x00, 0x10, 0x00, 0x03, 0xac, 0x10, 0x43,
        ];
        let lc = [
            0x13, 0x00, 0x05, 0x84, 0x04, 0x00, 0x20, 0x00, 0x03, 0xac, 0x10, 0x43,
        ];
        assert_eq!(same_aac_core_configuration(&he, &lc), Some(true));
        assert_eq!(
            matches_observed_aac_configuration(6, 0, Some(0x1011), &he),
            Some(false)
        );
    }

    #[test]
    fn partial_pce_comment_cannot_exceed_adts_frame() {
        let mut impossible = DUAL_MONO_ADTS[..13].to_vec();
        impossible.push(0xff);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&impossible, None, false, None, true),
            AacConfigurationProbe::Disproved {
                reason: "PCEコメントの後に音声要素の領域がありません"
            }
        ));
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(
                &DUAL_MONO_ADTS[..14],
                None,
                false,
                None,
                true
            ),
            AacConfigurationProbe::Pending
        ));
        let mut exact_end = DUAL_MONO_ADTS[..13].to_vec();
        exact_end[4] = (269 >> 3) as u8;
        exact_end[5] = (exact_end[5] & 0x1f) | (269 << 5) as u8;
        exact_end.push(0xff);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&exact_end, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
        let mut one_byte_tail = exact_end;
        one_byte_tail[4] = (270 >> 3) as u8;
        one_byte_tail[5] = (one_byte_tail[5] & 0x1f) | (270 << 5) as u8;
        one_byte_tail.resize(270, 0x41);
        one_byte_tail[269] = 0x80;
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&one_byte_tail, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
    }

    #[test]
    fn mixdown_pce_still_exposes_impossible_comment_length() {
        let mut prefix = vec![
            0xff, 0xf1, 0x54, 0, 0x1c, 0x3f, 0xfc, 0xa0, 0xa8, 0x80, 0x20, 0x10, 0x40, 0,
        ];
        prefix.push(0xff);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&prefix, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
    }

    #[test]
    fn coupling_and_duplicate_tags_disprove_only_known_pce_contradictions() {
        let mut duplicate = DUAL_MONO_ADTS.to_vec();
        duplicate[12] = 0;
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(
                &duplicate[..13],
                None,
                false,
                None,
                true
            ),
            AacConfigurationProbe::Disproved { .. }
        ));
        let mut coupling = vec![
            0xff, 0xf1, 0x4c, 0, 0x1c, 0x5f, 0xfc, 0xa0, 0x99, 0, 0, 0x40, 0x02, 0x30, 0xff,
        ];
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&coupling, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
        coupling.pop();
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&coupling, None, false, None, true),
            AacConfigurationProbe::Pending
        ));
    }

    #[test]
    fn complete_pce_tail_disproves_ancillary_overrun_and_extra_bytes_after_end() {
        let mut prefix = DUAL_MONO_ADTS[..14].to_vec();
        prefix[4] = (225 >> 3) as u8;
        prefix[5] = (prefix[5] & 0x1f) | (225 << 5) as u8;
        prefix[13] = 200;
        prefix.resize(214, 0x41);
        for first in [0x81, 0xdc, 0xe0] {
            let mut frame = prefix.clone();
            frame.push(first);
            frame.resize(225, 0x41);
            assert!(matches!(
                probe_adts_configuration_with_observed_layout(&frame, None, false, None, true),
                AacConfigurationProbe::Disproved { .. }
            ));
        }
    }

    #[test]
    fn incomplete_pce_tail_disproves_known_dse_length() {
        let mut prefix = DUAL_MONO_ADTS[..14].to_vec();
        prefix[4] = (268 >> 3) as u8;
        prefix[5] = (prefix[5] & 0x1f) | (268 << 5) as u8;
        prefix[13] = 40;
        prefix.resize(54, 0x41);
        prefix.extend_from_slice(&[0x80, 0xff, 0x10]);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&prefix, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
        let mut too_short_for_extended = DUAL_MONO_ADTS[..14].to_vec();
        too_short_for_extended[4] = (225 >> 3) as u8;
        too_short_for_extended[5] = (too_short_for_extended[5] & 0x1f) | (225 << 5) as u8;
        too_short_for_extended[13] = 40;
        too_short_for_extended.resize(54, 0x41);
        too_short_for_extended.extend_from_slice(&[0x80, 0xff]);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(
                &too_short_for_extended,
                None,
                false,
                None,
                true
            ),
            AacConfigurationProbe::Disproved { .. }
        ));
    }

    #[test]
    fn ancillary_length_must_leave_room_for_end_id() {
        let mut prefix = DUAL_MONO_ADTS[..14].to_vec();
        prefix[4] = (225 >> 3) as u8;
        prefix[5] = (prefix[5] & 0x1f) | (225 << 5) as u8;
        prefix[13] = 200;
        prefix.resize(214, 0x41);
        for header in [[0x80, 9], [0xd4, 0]] {
            let mut frame = prefix.clone();
            frame.extend_from_slice(&header);
            assert!(matches!(
                probe_adts_configuration_with_observed_layout(&frame, None, false, None, true),
                AacConfigurationProbe::Disproved { .. }
            ));
        }
    }

    #[test]
    fn parsed_audio_followed_by_dse_overrun_disproves_complete_frame() {
        let mut frame = DUAL_MONO_ADTS[..22].to_vec();
        frame.extend_from_slice(&[0x20, 0x3f, 0xc4, 0x38]);
        frame[4] = (26 >> 3) as u8;
        frame[5] = (frame[5] & 0x1f) | (26 << 5) as u8;
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&frame, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
        frame[4] = (268 >> 3) as u8;
        frame[5] = (frame[5] & 0x1f) | (268 << 5) as u8;
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&frame, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
    }

    #[test]
    fn partial_pce_reserved_frequency_disproves_inherited_frame() {
        let mut impossible = DUAL_MONO_ADTS[..8].to_vec();
        impossible.push(0xff);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&impossible, None, false, None, true),
            AacConfigurationProbe::Disproved {
                reason: "PCEのprofileまたは周波数がADTSと不一致です"
            }
        ));
    }

    #[test]
    fn partial_pce_profile_or_valid_frequency_mismatch_disproves_inherited_frame() {
        for suffix in [[0xa8, 0xe0], [0x18, 0xe0], [0x28, 0xe0]] {
            let mut impossible = DUAL_MONO_ADTS[..8].to_vec();
            impossible.extend_from_slice(&suffix);
            assert!(matches!(
                probe_adts_configuration_with_observed_layout(&impossible, None, false, None, true),
                AacConfigurationProbe::Disproved { .. }
            ));
        }
    }

    #[test]
    fn single_block_end_after_inherited_header_disproves_old_length() {
        let old = [
            0xff, 0xf1, 0x4c, 0, 0x03, 0x3f, 0xfc, 0xa0, 0x98, 0x80, 0x20, 0x04, 0, 0, 0x20, 0x64,
            0, 0x01, 0x90, 0, 0x06, 0x0c, 0x80, 0, 0x70,
        ];
        let mut split = old[..7].to_vec();
        split.push(0xff);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&split, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
        let mut changed = old;
        changed[2] = 0x54;
        changed[8] = 0xa8;
        split.extend_from_slice(&changed[1..18]);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&split, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&old, None, false, None, true),
            AacConfigurationProbe::Ready { .. }
        ));
    }

    #[test]
    fn empty_dse_then_end_disproves_completed_inherited_frame() {
        let old = [
            0xff, 0xf1, 0x4c, 0, 0x02, 0x9f, 0xfc, 0x80, 0, 0x20, 0x64, 0, 0x01, 0x90, 0, 0x06,
            0x0c, 0x80, 0, 0x70,
        ];
        let new = [
            0xff, 0xf1, 0x54, 0, 0x03, 0x3f, 0xfc, 0xa0, 0xa8, 0x80, 0x20, 0x04, 0, 0, 0x20, 0x64,
            0, 0x01, 0x90, 0, 0x06, 0x0c, 0x80, 0, 0x70,
        ];
        let mut split = old[..9].to_vec();
        split.push(new[0]);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&split, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
        split.extend_from_slice(&new[1..11]);
        assert!(matches!(
            probe_adts_configuration_with_observed_layout(&split, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
        assert!(!matches!(
            probe_adts_configuration_with_observed_layout(&old, None, false, None, true),
            AacConfigurationProbe::Disproved { .. }
        ));
    }

    #[test]
    fn audio_first_end_disproves_completed_inherited_frame() {
        for (old, split_at) in [
            ("fff14c00037ffc206400019000060c8000408000800400000000e0", 20),
            ("fff14c00029ffc011820040800800400000000e0", 13),
        ] {
            let old = (0..old.len())
                .step_by(2)
                .map(|index| u8::from_str_radix(&old[index..index + 2], 16).unwrap())
                .collect::<Vec<_>>();
            for (first, second) in [(0x4c, 0x54), (0x54, 0x4c)] {
                let mut original = old.clone();
                original[2] = first;
                let mut split = original[..split_at].to_vec();
                let changed = [0xff, 0xf1, second, 0, 0x03, 0x3f, 0xfc, 0xa0];
                split.push(changed[0]);
                assert!(matches!(
                    probe_adts_configuration_with_observed_layout(&split, None, false, None, true),
                    AacConfigurationProbe::Disproved { .. }
                ));
                split.extend_from_slice(&changed[1..]);
                assert!(matches!(
                    probe_adts_configuration_with_observed_layout(&split, None, false, None, true),
                    AacConfigurationProbe::Disproved { .. }
                ));
                assert!(!matches!(
                    probe_adts_configuration_with_observed_layout(
                        &original, None, false, None, true
                    ),
                    AacConfigurationProbe::Disproved { .. }
                ));
            }
        }
    }

    #[test]
    fn partial_dse_and_fil_extensions_disprove_only_when_end_cannot_fit() {
        let program = [
            0xff, 0xf1, 0x4c, 0, 0x03, 0x3f, 0xfc, 0xa0, 0x98, 0x80, 0x20, 0x04, 0, 0, 0x20, 0x64,
            0, 0x01, 0x90, 0, 0x06, 0x0c, 0x80, 0, 0x70,
        ];
        let mut new = program;
        new[2] = 0x54;
        new[8] = 0xa8;
        let mut prefix = program[..14].to_vec();
        prefix[13] = 25;
        prefix.extend_from_slice(&new);
        for (length, suffix, disproved) in [
            (301, &[0xc1, 0x83, 0x06, 0x08, 0x1f, 0xf0][..], true),
            (302, &[0xc1, 0x83, 0x06, 0x08, 0x1f, 0xf0][..], false),
            (301, &[0xc1, 0x83, 0x06, 0x08, 0x1f, 0xe0][..], false),
            (302, &[0xc1, 0x83, 0x06, 0x08, 0x0f, 0xff][..], true),
            (302, &[0xc1, 0x83, 0x06, 0x08, 0x0f, 0xf0][..], false),
            (64, &[0xc1, 0x83, 0x06, 0x08, 0x0f][..], true),
            (64, &[0xc1, 0x83, 0x06, 0x08, 0x00][..], false),
            (48, &[0xc1, 0x83, 0x06, 0x0d][..], true),
            (48, &[0xc1, 0x83, 0x06, 0x00][..], false),
            (64, &[0xdf][..], true),
            (64, &[0xde][..], false),
        ] {
            let mut frame = prefix.clone();
            frame[4] = (length >> 3) as u8;
            frame[5] = (frame[5] & 0x1f) | (length << 5) as u8;
            frame.extend_from_slice(suffix);
            assert_eq!(
                matches!(
                    probe_adts_configuration_with_observed_layout(&frame, None, false, None, true),
                    AacConfigurationProbe::Disproved { .. }
                ),
                disproved,
                "length={length} suffix={suffix:?}"
            );
        }
    }

    #[test]
    fn explicit_asc_preserves_header_check_and_rejects_corrupt_pce() {
        let mut frame = [
            0xff, 0xf1, 0x4c, 0, 0x03, 0x3f, 0xfc, 0xa0, 0x98, 0x80, 0x20, 0x04, 0, 0, 0x20, 0x64,
            0, 0x01, 0x90, 0, 0x06, 0x0c, 0x80, 0, 0x70,
        ];
        let asc = [0x11, 0x80, 0x04, 0xc4, 0x01, 0, 0x20, 0, 0];
        assert!(matches!(
            probe_adts_configuration(&frame, Some(&asc), false),
            AacConfigurationProbe::Ready { .. }
        ));
        frame[8] = 0xa8;
        assert!(matches!(
            probe_adts_configuration(&frame, Some(&asc), false),
            AacConfigurationProbe::Disproved { .. }
        ));
        let different_rate = [0x12, 0x80, 0x05, 0x44, 0x01, 0, 0x20, 0, 0];
        assert!(matches!(
            probe_adts_configuration(&frame, Some(&different_rate), false),
            AacConfigurationProbe::Invalid {
                reason: "AudioSpecificConfigとADTSが不一致です"
            }
        ));
        let two_blocks = [
            0xff, 0xf1, 0x4c, 0, 0x03, 0xbf, 0xfd, 0x20, 0x64, 0, 0x01, 0x90, 0, 0x06, 0x0c, 0x80,
            0, 0x70, 0x20, 0x64, 0, 0x01, 0x90, 0, 0x06, 0x0c, 0x80, 0, 0x70,
        ];
        assert!(matches!(
            probe_adts_configuration(&two_blocks, Some(&asc), false),
            AacConfigurationProbe::UnsupportedFrame { .. }
        ));
        assert!(matches!(
            probe_adts_configuration(&two_blocks, Some(&different_rate), false),
            AacConfigurationProbe::Invalid { .. }
        ));
        for profile in [0x0c, 0x8c] {
            let mut non_lc = two_blocks;
            non_lc[2] = profile;
            assert!(matches!(
                probe_adts_configuration(&non_lc, Some(&asc), false),
                AacConfigurationProbe::Invalid { .. }
            ));
        }
    }

    #[test]
    fn adts_configuration_keeps_the_four_header_fields() {
        for mpeg_id in 0..=1 {
            for profile in 0..=3 {
                for frequency_index in 0..13 {
                    for channels in 0..=7 {
                        let mut frame = [0xff, 0xf1, 0, 0, 2, 0, 0xfc];
                        frame[1] |= mpeg_id << 3;
                        frame[2] = (profile << 6) | (frequency_index << 2) | (channels >> 2);
                        frame[3] = (channels & 3) << 6;
                        let expected = AdtsConfigurationDto {
                            mpeg_id: i32::from(mpeg_id),
                            profile: i32::from(profile),
                            sampling_frequency_index: i32::from(frequency_index),
                            channel_configuration: i32::from(channels),
                        };
                        assert_eq!(
                            aac_elements::adts_frame_header(&frame)
                                .unwrap()
                                .configuration,
                            expected
                        );
                        frame[2] ^= 2;
                        assert_eq!(
                            aac_elements::adts_frame_header(&frame)
                                .unwrap()
                                .configuration,
                            expected
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn confirmed_fixed_adts_checks_length_configuration_and_leading_pce() {
        let protected = [0xff, 0xf8, 0x4c, 0x80, 2, 0, 4, 0x33];
        let unprotected = [0xff, 0xf9, 0x4c, 0x80, 1, 0xc0, 4, 0x20];
        let header = aac_elements::adts_frame_header(&protected).unwrap();
        let length = header.length;
        let configuration = header.configuration;
        assert!(matches_confirmed_adts(
            protected,
            0x20,
            length,
            configuration
        ));
        assert!(matches_confirmed_adts(unprotected, 0, 14, configuration));
        assert!(!matches_confirmed_adts(
            protected,
            0x20,
            length - 1,
            configuration
        ));
        assert!(!matches_confirmed_adts(
            protected,
            0xa0,
            length,
            configuration
        ));
        for (index, byte) in [(2, 0x54), (3, 0), (6, 5)] {
            let mut changed = protected;
            changed[index] = byte;
            assert!(!matches_confirmed_adts(
                changed,
                0x20,
                length,
                configuration
            ));
        }
    }

    #[test]
    fn adts_auxiliary_parser_covers_broadcast_rates_and_preserves_general_configuration() {
        // max_sfb=0の固定モノラルなので、周波数index以外の構文は全入力で共通。
        let mut mono = [0xff, 0xf9, 0x4c, 0x40, 1, 0x7f, 0xfc, 1, 0x18, 0x20, 7];
        let rates = [
            96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
        ];
        for (index, rate) in rates.into_iter().enumerate() {
            mono[2] = 0x40 | ((index as u8) << 2);
            let in_scope = (3..=8).contains(&index);
            let result = frame_presentation_dto(&mono);
            assert_eq!(result.dual_mono, in_scope.then_some(false), "{rate} Hz");
            assert_eq!(result.fixed_adts_configuration, in_scope, "{rate} Hz");
            let mut mpeg4 = mono;
            mpeg4[1] = 0xf1;
            let result = frame_presentation_dto(&mpeg4);
            assert_eq!(result.dual_mono, None, "{rate} Hz");
            assert!(result.fixed_adts_configuration, "{rate} Hz");
            let AacConfigurationProbe::Ready { configuration } =
                probe_adts_configuration(&mono, None, false)
            else {
                panic!("通常の構成取得に失敗しました: {rate} Hz");
            };
            assert_eq!(configuration.sampling_frequency, rate);
        }
    }

    #[test]
    fn recovery_distinguishes_leading_pce_in_multi_block_adts() {
        let recover = |frame: &[u8]| {
            probe_adts_configuration_with_observed_layout(frame, None, false, None, true)
        };
        let unprotected = [
            0xff, 0xf1, 0x4c, 0, 2, 0xdf, 0xfd, 0xa0, 0x98, 0x80, 0, 0, 0, 0, 1, 0x18, 0x20, 7, 1,
            0x18, 0x20, 7,
        ];
        let protected = [
            0xff, 0xf0, 0x4c, 0, 3, 0xdf, 0xfd, 0, 13, 0, 0, 0xa0, 0x98, 0x80, 0, 0, 0, 0, 1, 0x18,
            0x20, 7, 0, 0, 1, 0x18, 0x20, 7, 0, 0,
        ];
        // ヘッダCRCの上位ビットがPCEと同じでも、先頭raw data blockの音声要素を採る。
        let without_program = [
            0xff, 0xf0, 0x4c, 0, 2, 0xff, 0xfd, 0, 6, 0xa0, 0, 1, 0x18, 0x20, 7, 0, 0, 1, 0x18,
            0x20, 7, 0, 0,
        ];
        for with_program in [unprotected.as_slice(), protected.as_slice()] {
            let prefix = with_program[..8].try_into().unwrap();
            assert_eq!(complete_adts_lc_block_count(prefix, with_program.len()), 2);
            assert_eq!(
                complete_adts_lc_block_count(prefix, with_program.len() - 1),
                0
            );
            assert!(frame_presentation_dto(with_program).has_program_config);
            assert!(matches!(
                recover(with_program),
                AacConfigurationProbe::Invalid { .. }
            ));
            assert!(matches!(
                recover(&with_program[..with_program.len() - 1]),
                AacConfigurationProbe::Pending
            ));
        }
        assert!(!frame_presentation_dto(&without_program).has_program_config);
        let prefix: [u8; 8] = without_program[..8].try_into().unwrap();
        assert_eq!(
            complete_adts_lc_block_count(prefix, without_program.len()),
            2
        );
        let mut without_multiple_blocks: [u8; 8] = without_program[..8].try_into().unwrap();
        without_multiple_blocks[6] &= !3;
        assert_eq!(
            complete_adts_lc_block_count(without_multiple_blocks, without_program.len()),
            1
        );
        assert!(matches!(
            recover(&without_program),
            AacConfigurationProbe::Pending
        ));
    }

    #[test]
    fn adts_pce_is_relocated_to_asc_alignment_with_exact_comment() {
        let presentation = frame_presentation_dto(DUAL_MONO_ADTS);
        assert_eq!(presentation.dual_mono, None);
        assert!(presentation.has_program_config);
        let recover = |frame: &[u8]| {
            probe_adts_configuration_with_observed_layout(frame, None, false, None, true)
        };
        let rejected_pce = [
            0xff, 0xf1, 0x54, 0, 3, 0x5f, 0xfc, 0xa0, 0xa8, 0x80, 0x20, 0x10, 0x40, 0, 0, 0x20,
            0x64, 0, 1, 0x90, 0, 6, 0x0c, 0x80, 0, 0x70,
        ];
        let asc_48 = [0x11, 0x80, 0x04, 0xc4, 0x01, 0, 0x20, 0, 0];
        let asc_32 = [0x12, 0x80, 0x05, 0x44, 0x01, 0, 0x20, 0, 0];
        assert!(matches!(
            recover(&rejected_pce),
            AacConfigurationProbe::Invalid { .. }
        ));
        assert!(has_adts_lc_header_mismatch(
            &rejected_pce,
            rejected_pce.len(),
            &asc_48
        ));
        assert!(!has_adts_lc_header_mismatch(
            &rejected_pce,
            rejected_pce.len(),
            &asc_32
        ));
        assert!(!has_adts_lc_header_mismatch(
            &rejected_pce[..rejected_pce.len() - 1],
            rejected_pce.len() - 1,
            &asc_48
        ));
        let fixed = [
            0xff, 0xf1, 0x54, 0x80, 1, 0xdf, 0xfc, 0x20, 0x64, 0, 1, 0x90, 0, 0x0e,
        ];
        assert!(matches!(
            recover(&fixed),
            AacConfigurationProbe::Ready { configuration }
                if configuration.audio_specific_config_hex == "1290"
        ));
        assert!(matches!(
            recover(&fixed[..fixed.len() - 1]),
            AacConfigurationProbe::Pending
        ));
        let header_only = [0xff, 0xf1, 0x54, 0x80, 0, 0xff, 0xfc];
        assert!(matches!(
            recover(&header_only),
            AacConfigurationProbe::Pending
        ));
        let verified_program = [
            0xff, 0xf9, 0x4c, 0, 3, 0x9f, 0xfc, 0xa0, 0x98, 0x80, 0x80, 4, 0, 3, 0xac, 0x10, 0x43,
            0x20, 0x64, 0, 1, 0x90, 0, 0, 0x0c, 0x80, 0, 0x70,
        ];
        let AacConfigurationProbe::Ready { configuration } = recover(&verified_program) else {
            panic!("宣言と音声要素が一致するPCEを回収できません");
        };
        assert_eq!(
            configuration.audio_specific_config_hex,
            "118004c40400200003ac1043"
        );
        let mut conflicting = verified_program;
        conflicting[17] = 0x22;
        assert!(matches!(
            recover(&conflicting),
            AacConfigurationProbe::Disproved { .. }
        ));
        let mut invalid_height = verified_program;
        invalid_height[16] ^= 1;
        let mut conflicting_and_broken = conflicting;
        *conflicting_and_broken.last_mut().unwrap() = 0;
        for invalid in [conflicting, conflicting_and_broken] {
            assert!(matches!(
                recover(&invalid),
                AacConfigurationProbe::Disproved { .. }
            ));
            assert!(matches!(
                probe_adts_configuration(&invalid, None, false),
                AacConfigurationProbe::Disproved { .. }
            ));
            assert!(matches!(
                probe_adts_configuration(&[invalid, verified_program].concat(), None, false),
                AacConfigurationProbe::Ready { configuration }
                    if configuration.audio_specific_config_hex == "118004c40400200003ac1043"
            ));
        }
        let mut reserved_frequency = DUAL_MONO_ADTS.to_vec();
        reserved_frequency[2] |= 0x3c;
        assert!(matches!(
            recover(&invalid_height),
            AacConfigurationProbe::Invalid { .. }
        ));
        let mut missing_pce = DUAL_MONO_ADTS.to_vec();
        missing_pce[7] = 0x00;
        for invalid in [
            &DUAL_MONO_ADTS[..DUAL_MONO_ADTS.len() - 1],
            reserved_frequency.as_slice(),
            missing_pce.as_slice(),
            &[&[0][..], DUAL_MONO_ADTS].concat(),
            &[DUAL_MONO_ADTS, DUAL_MONO_ADTS].concat(),
        ] {
            assert!(matches!(recover(invalid), AacConfigurationProbe::Pending));
        }
        let AacConfigurationProbe::Ready { configuration } =
            probe_adts_configuration(DUAL_MONO_ADTS, None, false)
        else {
            panic!("PCEの構成を取得できません");
        };
        assert_eq!(configuration.channel_count, 2);
        assert_eq!(configuration.channel_configuration, 0);
        assert_eq!(
            configuration.audio_specific_config_hex,
            "118004c80000001001ab"
        );
        let parsed = parse_asc_header(DUAL_MONO_ASC).unwrap();
        assert_eq!(parsed.channel_count, Some(2));
        assert_eq!(parsed.sampling_frequency, 48000);
        let no_comment = &[0x11, 0x80, 4, 0xc8, 0, 0, 0, 0x10, 0];
        assert!(same_aac_decoder_configuration(DUAL_MONO_ASC, no_comment));
        assert_eq!(
            configured_front_pair(DUAL_MONO_ASC),
            Some(AacFrontPairDto {
                frequency_index: 3,
                first_sce_tag: 0,
                second_sce_tag: 1,
            })
        );
    }

    #[test]
    fn decoder_configuration_distinguishes_pce_height_from_text() {
        let horizontal_pair = [0x11, 0x80, 4, 0xc8, 0, 0, 0, 0x10, 0];
        let mut explicit_horizontal = horizontal_pair[..8].to_vec();
        explicit_horizontal.extend_from_slice(&[3, 0xac, 0x01, 0x34]);
        let mut raised_pair = horizontal_pair[..8].to_vec();
        raised_pair.extend_from_slice(&[3, 0xac, 0x40, 0xf4]);
        assert!(configured_front_pair(&horizontal_pair).is_some());
        assert_eq!(
            configured_front_pair(&explicit_horizontal),
            configured_front_pair(&horizontal_pair)
        );
        assert!(same_aac_decoder_configuration(
            &horizontal_pair,
            &explicit_horizontal
        ));
        assert_eq!(configured_front_pair(&raised_pair), None);
        assert!(!same_aac_decoder_configuration(
            &horizontal_pair,
            &raised_pair
        ));

        let rear = [0x11, 0x80, 4, 0xc4, 4, 0, 0x20, 0, 0];
        let mut top_rear = rear[..8].to_vec();
        top_rear.extend_from_slice(&[3, 0xac, 0x10, 0x43]);
        let mut top_rear_with_padding = rear[..8].to_vec();
        top_rear_with_padding.extend_from_slice(&[3, 0xac, 0x11, 0x44]);
        assert!(same_aac_decoder_configuration(
            &top_rear,
            &top_rear_with_padding
        ));
        assert!(!same_aac_decoder_configuration(&rear, &top_rear));
        let no_pce_adts = [
            0xff, 0xf9, 0x4c, 0, 2, 0x5f, 0xfc, 0x20, 0x64, 0, 1, 0x90, 0, 0, 0x0c, 0x80, 0, 0x70,
        ];
        for (asc, expected) in [
            (rear.as_slice(), "118004c40400200000"),
            (top_rear.as_slice(), "118004c40400200003ac1043"),
        ] {
            assert!(matches!(
                probe_adts_configuration(&no_pce_adts, Some(asc), false),
                AacConfigurationProbe::Ready { configuration }
                    if configuration.channel_count == 3 && configuration.audio_specific_config_hex == expected
            ));
        }
        let mut corrupt_top_rear = top_rear.clone();
        *corrupt_top_rear.last_mut().unwrap() ^= 1;
        assert!(matches!(
            probe_adts_configuration(&no_pce_adts, Some(&corrupt_top_rear), false),
            AacConfigurationProbe::Invalid { .. }
        ));
        let mut rear_with_text = rear;
        rear_with_text[8] = 1;
        assert!(same_aac_decoder_configuration(
            &rear,
            &[rear_with_text.as_slice(), b"A"].concat()
        ));
        let mut top_rear_with_text = top_rear.clone();
        top_rear_with_text[8] = 4;
        top_rear_with_text.push(b'A');
        assert!(same_aac_decoder_configuration(
            &top_rear,
            &top_rear_with_text
        ));
        top_rear_with_text[11] ^= 1;
        assert!(!same_aac_decoder_configuration(
            &top_rear,
            &top_rear_with_text
        ));
    }

    #[test]
    fn he_aac_ignores_only_the_pce_comment_in_decoder_comparison() {
        let explicit = [0x2b, 1, 0x88, 2, 0xc4, 0, 0, 0, 8, 0];
        let explicit_comment = [0x2b, 1, 0x88, 2, 0xc4, 0, 0, 0, 8, 1, 0x41];
        let implicit = [0x13, 0, 5, 0x88, 0, 0, 0, 0x10, 0, 0x56, 0xe5, 0x98];
        let implicit_comment = [0x13, 0, 5, 0x88, 0, 0, 0, 0x10, 1, 0x41, 0x56, 0xe5, 0x98];
        assert!(same_aac_decoder_configuration(&explicit, &explicit_comment));
        assert!(same_aac_decoder_configuration(&implicit, &implicit_comment));
        assert!(!same_aac_decoder_configuration(&explicit, &implicit));
        assert_eq!(configured_front_pair(&explicit), None);
        assert_eq!(configured_front_pair(&implicit), None);
        let mut shifted_rate = explicit_comment;
        shifted_rate[1] = 2;
        shifted_rate[2] = 8;
        assert!(!same_aac_decoder_configuration(&explicit, &shifted_rate));
        let mut different_sbr = implicit_comment;
        different_sbr[12] = 0xa0;
        assert!(!same_aac_decoder_configuration(&implicit, &different_sbr));
        assert!(!same_aac_decoder_configuration(
            &explicit,
            &explicit_comment[..10]
        ));
    }

    #[test]
    fn out_of_band_asc_with_disabled_sbr_and_ps_preserves_the_front_pair() {
        let frame = [
            0xff, 0xf9, 0x4c, 0, 2, 0x3f, 0xfc, 0x01, 0x54, 0, 0x84, 0x21, 0, 0x35, 0x40, 0, 0x70,
        ];
        let plain = [0x11, 0x80, 4, 0xc8, 0, 0, 0, 0x10, 0];
        let sbr_off = [0x11, 0x80, 4, 0xc8, 0, 0, 0, 0x10, 0, 0x56, 0xe5, 0x00];
        let sbr_ps_off = [
            0x11, 0x80, 4, 0xc8, 0, 0, 0, 0x10, 0, 0x56, 0xe5, 0x54, 0x80,
        ];
        let expected = Some(AacFrontPairDto::new(3, [0, 1]));
        assert_eq!(frame_presentation_dto(&frame).front_pair, expected);
        for asc in [&plain[..], &sbr_off[..], &sbr_ps_off[..]] {
            let AacConfigurationProbe::Ready { configuration } =
                probe_adts_configuration(&frame, Some(asc), false)
            else {
                panic!("有効な外部ASCの構成を取得できません");
            };
            assert_eq!(configuration.audio_specific_config_hex, hex(asc));
            assert_eq!(configured_front_pair(asc), expected);
            assert_eq!(matches_inherited_aac_configuration(&frame, asc), Some(true));
        }
        // SBR無効が明示されていればPS無効の有無は同じ設定になる。
        assert!(!same_aac_decoder_configuration(&plain, &sbr_off));
        assert!(same_aac_decoder_configuration(&sbr_off, &sbr_ps_off));
        assert_eq!(configured_front_pair(&sbr_off[..11]), None);
        assert_eq!(configured_front_pair(&sbr_ps_off[..12]), None);
        for (index, byte) in [(9, 0x54), (10, 0xe6), (11, 0x80), (11, 0x01)] {
            let mut unrecognized = sbr_off;
            unrecognized[index] = byte;
            assert_eq!(configured_front_pair(&unrecognized), None);
        }
        // 未知の拡張識別子、PS有効、ゼロでない埋めビット。
        for last_byte in [0x90, 0x88, 0x81] {
            let mut unrecognized = sbr_ps_off;
            unrecognized[12] = last_byte;
            assert_eq!(configured_front_pair(&unrecognized), None);
        }
    }

    #[test]
    fn adts_waits_for_pce_and_accepts_out_of_band_config_without_inventing_channels() {
        let absent = &[0xff, 0xf1, 0x4c, 0, 1, 0x1f, 0xfc, 0xe0];
        assert!(matches!(
            probe_adts_configuration(absent, None, false),
            AacConfigurationProbe::Pending
        ));
        let mut later = absent.to_vec();
        later.extend_from_slice(DUAL_MONO_ADTS);
        assert!(matches!(
            probe_adts_configuration(&later, None, false),
            AacConfigurationProbe::Ready { .. }
        ));
        assert!(matches!(
            probe_adts_configuration(&DUAL_MONO_ADTS[..13], None, false),
            AacConfigurationProbe::Pending
        ));
        let AacConfigurationProbe::Ready { configuration } =
            probe_adts_configuration(absent, Some(DUAL_MONO_ASC), false)
        else {
            panic!("帯域外PCEの構成を取得できません");
        };
        assert_eq!(configuration.audio_specific_config_hex, hex(DUAL_MONO_ASC));
        assert_eq!(configuration.channel_count, 2);
    }

    #[test]
    fn inherited_aac_rejects_header_mismatch_before_scanning_blocks() {
        let stereo_asc = [0x11, 0x90];
        let mut stereo = [
            0xff, 0xf1, 0x4c, 0x80, 0x02, 0x7f, 0xfd, 0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c, 0x21,
            0x10, 0x04, 0x60, 0x8c, 0x1c,
        ];
        assert_eq!(
            matches_inherited_aac_configuration(&stereo, &stereo_asc),
            None
        );
        stereo[2] = 0x54;
        assert_eq!(
            matches_inherited_aac_configuration(&stereo, &stereo_asc),
            Some(false)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&stereo, &[0x12, 0x90]),
            None
        );
        assert_eq!(
            matches_inherited_aac_configuration(&stereo[..18], &stereo_asc),
            None
        );

        let mono = [
            0xff, 0xf1, 0x4c, 0x40, 0x01, 0xff, 0xfd, 0x01, 0x18, 0x20, 0x07, 0x01, 0x18, 0x20,
            0x07,
        ];
        assert_eq!(
            matches_inherited_aac_configuration(&mono, &stereo_asc),
            Some(false)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&mono, &[0x11, 0x88]),
            None
        );
    }

    #[test]
    fn inherited_aac_distinguishes_fixed_and_program_defined_layouts() {
        let asc = [0x11, 0x80, 0x04, 0xc4, 0x04, 0, 0x21, 0x10, 0];
        let reversed_asc = [0x11, 0x80, 0x04, 0xc4, 0x04, 0, 0x23, 0, 0];
        let both_front = [0x11, 0x80, 0x04, 0xc8, 0, 0, 0x21, 0x10, 0];
        let frame = [
            0xff, 0xf8, 0x4c, 0, 0x02, 0xe0, 0x04, 0, 0, 0x20, 0x64, 0, 0x01, 0x90, 0, 0x02, 0x26,
            0x40, 0, 0x19, 0, 0, 0xe0,
        ];
        let mut reversed = frame;
        reversed[9] = 0x22;
        reversed[16] = 0x06;
        assert_eq!(frame_presentation_dto(&frame).element_order, Some(0x1011));
        assert_eq!(
            frame_presentation_dto(&reversed).element_order,
            Some(0x1110)
        );
        assert_eq!(frame_presentation_dto(&reversed[..22]).element_order, None);
        let stereo_asc = [0x11, 0x90];
        let stereo = [
            0xff, 0xf8, 0x4c, 0x80, 0x02, 0, 0x04, 0x33, 0xb4, 0x20, 0x64, 0, 0x01, 0x90, 0, 0x0e,
        ];
        assert_eq!(
            matches_inherited_aac_configuration(&frame, &stereo_asc),
            Some(false)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&frame[..22], &stereo_asc),
            None
        );
        let mpeg4_without_pce = [
            0xff, 0xf1, 0x4c, 0, 2, 0x5f, 0xfc, 0x20, 0x64, 0, 1, 0x90, 0, 6, 0x0c, 0x80, 0, 0x70,
        ];
        assert_eq!(
            matches_inherited_aac_configuration(&mpeg4_without_pce, &stereo_asc),
            Some(false)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&mpeg4_without_pce[..17], &stereo_asc),
            None
        );
        let mut different_rate = mpeg4_without_pce;
        different_rate[2] = 0x54;
        assert_eq!(
            matches_inherited_aac_configuration(
                &different_rate,
                &[0x11, 0x80, 4, 0xc4, 1, 0, 0x20, 0, 0]
            ),
            Some(false)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&stereo, &stereo_asc),
            Some(true)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&frame, &[0x11, 0x92]),
            Some(false)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&frame, &asc),
            Some(true)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&reversed, &asc),
            Some(false)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&reversed, &reversed_asc),
            Some(true)
        );
        assert_eq!(
            matches_inherited_aac_configuration(&reversed[..22], &asc),
            None
        );
        assert_eq!(
            matches_inherited_aac_configuration(&frame, &both_front),
            None
        );
    }

    #[test]
    fn conflicting_or_truncated_complete_pce_is_rejected() {
        let mut malformed = DUAL_MONO_ADTS.to_vec();
        malformed[8] ^= 0x08;
        assert!(matches!(
            probe_adts_configuration(&malformed, None, false),
            AacConfigurationProbe::Disproved { .. }
        ));
        let mut duplicate = DUAL_MONO_ADTS.to_vec();
        duplicate[12] = 0;
        assert!(matches!(
            probe_adts_configuration(&duplicate, None, false),
            AacConfigurationProbe::Disproved { .. }
        ));
        let mut truncated = DUAL_MONO_ADTS[..13].to_vec();
        truncated[4] = 1;
        truncated[5] = 0xbf;
        assert!(matches!(
            probe_adts_configuration(&truncated, None, false),
            AacConfigurationProbe::Invalid { .. }
        ));
    }

    #[test]
    fn avc_duplicates_preserve_conflict_and_raw_evidence() {
        let mut facts = CodecDescriptorFacts::default();
        facts.observe(0x28, &[100, 0, 40, 0x3f]);
        facts.observe(0x28, &[100, 0, 41, 0x3f]);
        facts.observe(0x28, &[100, 0, 40, 0x3f]);
        assert!(!facts.is_resolved());
        assert_eq!(facts.avc.unwrap().level_idc, 40);
        assert_eq!(
            facts.raw_descriptors_hex,
            "28046400283f28046400293f28046400283f"
        );
    }
    #[test]
    fn audio_profile_namespaces_are_not_interchangeable() {
        let mut base = CodecDescriptorFacts::default();
        base.observe(0x1c, &[0x5a]);
        assert_eq!(base.audio_codec(), Some("HE-AAC"));
        let mut extension = CodecDescriptorFacts::default();
        extension.observe(0x1c, &[0xff]);
        assert!(!extension.is_resolved());
        for profile in [0x3c, 0x5a, 0x5b, 0x5c] {
            let mut facts = extension.clone();
            facts.observe(0x2e, &[0x71, profile]);
            assert_eq!(facts.audio_codec(), Some("MPEG-4-ALS"));
        }
        for (profile, codec) in [
            (0x28, "AAC-LC"),
            (0x2c, "HE-AAC"),
            (0x30, "HE-AAC-v2"),
            (0x50, "AAC-LC"),
            (0x53, "HE-AAC"),
            (0x55, "HE-AAC-v2"),
        ] {
            let mut facts = extension.clone();
            facts.observe(0x2e, &[0x71, profile]);
            assert_eq!(facts.audio_codec(), Some(codec));
        }
        let mut conflict = extension;
        conflict.observe(0x2e, &[0x72, 0x3c, 0x2c]);
        assert!(!conflict.is_resolved());
    }
    #[test]
    fn asc_preserves_bytes_and_bounded_header_without_inventing_config() {
        let mut facts = CodecDescriptorFacts::default();
        facts.observe(0x2e, &[0xf0, 2, 0x11, 0x90]);
        assert_eq!(facts.audio_codec(), Some("AAC"));
        facts.observe(0x1c, &[0x58]);
        assert_eq!(facts.audio_codec(), Some("HE-AAC"));
        let extension = facts.audio_extension.unwrap();
        assert_eq!(extension.audio_specific_config_hex.as_deref(), Some("1190"));
        let header = extension.header.unwrap();
        assert_eq!(
            (header.sampling_frequency, header.channel_configuration),
            (48000, 2)
        );
        for bytes in [&[0xf0][..], &[0xf0, 2, 0x11], &[0x71], &[0x70, 0], &[0x00]] {
            assert!(parse_audio_extension(bytes).is_none());
        }
        assert!(parse_asc_header(&[0xff]).is_none());
        let he = parse_asc_header(&[0x2b, 0x11, 0x88, 0]).unwrap();
        assert_eq!(
            (
                he.audio_object_type,
                he.sampling_frequency,
                he.extension_sampling_frequency,
                he.core_audio_object_type
            ),
            (5, 24000, Some(48000), Some(2))
        );
    }
    #[test]
    fn unsupported_and_malformed_signaling_does_not_become_a_known_profile() {
        let mut facts = CodecDescriptorFacts::default();
        facts.observe(0x1c, &[0x3c]);
        assert_eq!(facts.audio_codec(), None);
        facts.observe(0x28, &[66, 3, 31, 0x3f]);
        assert!(!facts.is_resolved());
        assert!(facts.avc.is_none());
    }
}
