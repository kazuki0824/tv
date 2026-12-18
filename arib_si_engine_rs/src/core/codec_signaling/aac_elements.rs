//! AAC LCの構文要素を終端まで読む。ADTS伝送CRCの照合や係数・PCMの展開は行わない。
use super::{aac_tables::*, audio_frequency, AdtsConfigurationDto, AudioConfigBits, ProgramConfig};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum AacPresentation {
    DualMono,
    Other,
}

pub(super) struct ParsedAacFrame<'a> {
    pub(super) presentation: AacPresentation,
    pub(super) first_elements: [(u8, u8); 2],
    pub(super) element_tags: [u16; 4],
    pub(super) program_config: Option<ProgramConfig<'a>>,
    pub(super) program_config_matches: bool,
    pub(super) supported_arib_layout: bool,
}

// ARIB STD-B32 第2部5.2.3(2) と MPEG-2 AAC の既定の音声要素順。
const FIXED_AUDIO_ELEMENT_ORDER: [&[u8]; 7] = [
    &[],
    &[0],
    &[1],
    &[0, 1],
    &[0, 1, 0],
    &[0, 1, 1],
    &[0, 1, 1, 3],
];

pub(super) struct AdtsHeader {
    pub(super) length: usize,
    pub(super) payload: usize,
    pub(super) raw_data_blocks: u8,
    pub(super) sampling_frequency: u32,
    pub(super) configuration: AdtsConfigurationDto,
}

impl AdtsHeader {
    pub(super) fn starts_with_program_config(&self, frame: &[u8]) -> bool {
        frame.get(self.payload).is_some_and(|byte| byte >> 5 == 5)
    }
}

pub(super) fn read_adts_header(frame: &[u8]) -> Option<AdtsHeader> {
    let h = frame.get(..7)?;
    let length = ((h[3] as usize & 3) << 11) | ((h[4] as usize) << 3) | (h[5] as usize >> 5);
    let raw_data_blocks = h[6] & 3;
    let payload = adts_payload_offset(h[1], raw_data_blocks);
    let frequency = (h[2] >> 2) & 15;
    if h[0] != 255 || h[1] & 0xf6 != 0xf0 || length < payload {
        return None;
    }
    Some(AdtsHeader {
        length,
        payload,
        raw_data_blocks,
        sampling_frequency: audio_frequency(frequency)?,
        configuration: AdtsConfigurationDto {
            mpeg_id: i32::from((h[1] >> 3) & 1),
            profile: i32::from(h[2] >> 6),
            sampling_frequency_index: i32::from(frequency),
            channel_configuration: i32::from(((h[2] & 1) << 2) | (h[3] >> 6)),
        },
    })
}

pub(super) fn adts_frame_header(frame: &[u8]) -> Option<AdtsHeader> {
    read_adts_header(frame).filter(|header| header.length > header.payload)
}

pub(super) fn adts_payload_offset(sync_low: u8, raw_data_blocks: u8) -> usize {
    if sync_low & 1 == 0 {
        // CRC付きの複数ブロックでは、ヘッダCRCの前に16ビットの位置情報が並ぶ。
        9 + 2 * usize::from(raw_data_blocks)
    } else {
        7
    }
}

#[cfg(test)]
fn adts_presentation(frame: &[u8]) -> Option<AacPresentation> {
    parse_frame_with_header(frame, &read_adts_header(frame)?).map(|parsed| parsed.presentation)
}

pub(super) fn parse_frame_with_header<'a>(
    frame: &'a [u8],
    header: &AdtsHeader,
) -> Option<ParsedAacFrame<'a>> {
    inspect_lc_frame(frame, header)
        .0
        .filter(|parsed| parsed.supported_arib_layout && parsed.program_config_matches)
}

/// 音声要素で確定したPCEとの矛盾を、構文未判定とは区別する。
pub(super) fn inspect_lc_frame<'a>(
    frame: &'a [u8],
    header: &AdtsHeader,
) -> (Option<ParsedAacFrame<'a>>, bool, bool) {
    let Some(payload) = frame.get(header.payload..) else {
        return (None, false, false);
    };
    let mut bits = AudioConfigBits::new(payload, 0);
    let mut program_mismatch = false;
    let mut structural_disproof = false;
    let parsed = scan_lc_frame(
        frame,
        header,
        &mut bits,
        &mut program_mismatch,
        &mut structural_disproof,
    );
    // 完全AU内の必須読取りの枯渇と、未対応構文による未判定を区別する。
    (
        parsed,
        program_mismatch,
        structural_disproof || bits.exhausted,
    )
}

fn scan_lc_frame<'a>(
    frame: &'a [u8],
    header: &AdtsHeader,
    bits: &mut AudioConfigBits<'a>,
    program_mismatch: &mut bool,
    structural_disproof: &mut bool,
) -> Option<ParsedAacFrame<'a>> {
    let frequency = header.configuration.sampling_frequency_index as u8;
    let configuration = header.configuration.channel_configuration as u8;
    if header.configuration.profile != 1
        || header.configuration.mpeg_id != 1
        // STD-B32 §5.2.2(1) の地上・衛星製品向けMPEG-2 AAC。V-Low専用の96 kHzは対象外。
        || !(3..=8).contains(&frequency)
        || configuration > 6
        || header.length != frame.len()
        || header.raw_data_blocks != 0
    {
        return None;
    }
    let declared_bits = (header.length - header.payload) * 8;
    let mut tags = [0u16; 4];
    let mut first_elements = [(0, 0); 2];
    let mut next_element = first_elements.iter_mut();
    let mut channels = 0;
    let fixed_order =
        (configuration != 0).then(|| FIXED_AUDIO_ELEMENT_ORDER[configuration as usize]);
    let mut audio_elements = 0;
    let mut pce: Option<ProgramConfig<'_>> = None;
    loop {
        let Some(element) = bits.read(3) else {
            *structural_disproof = true;
            return None;
        };
        let element = element as usize;
        match element {
            0 | 1 | 3 => {
                if fixed_order
                    .is_some_and(|order| order.get(audio_elements) != Some(&(element as u8)))
                {
                    return None;
                }
                let tag = bits.read_unique_element_tag(&mut tags[element], structural_disproof)?;
                let tag_bit = 1 << tag;
                let element_ref = (element as u8, tag);
                let program = pce.as_ref().filter(|_| configuration == 0);
                if program.is_some_and(|program| {
                    program.element_tags[element] & tag_bit == 0
                        || program
                            .arib_element_order
                            .is_some_and(|order| order.get(audio_elements) != Some(&element_ref))
                }) {
                    *program_mismatch = true;
                    return None;
                }
                audio_elements += 1;
                if let Some(slot) = next_element.next() {
                    *slot = element_ref;
                }
                let shared = if element == 1 && bits.read(1)? != 0 {
                    let window = Window::read(bits, frequency, None)?;
                    match bits.read(2)? {
                        1 => bits.skip(window.groups.len() * window.bands)?,
                        3 => return None,
                        _ => {}
                    }
                    Some(window)
                } else {
                    None
                };
                for index in 0..if element == 1 { 2 } else { 1 } {
                    channel(
                        bits,
                        frequency,
                        shared.as_ref(),
                        index == 1 && shared.is_some(),
                        (element == 3).then_some(&mut *structural_disproof),
                    )?;
                    channels += 1;
                }
            }
            4 | 6 => {
                if skip_ancillary(bits, element as u32).is_none() {
                    *structural_disproof = true;
                    return None;
                }
            }
            5 => {
                // ISO/IEC 13818-7 §8.5.2.2。対応する単一PCEは他の構文要素に先行する。
                if bits.offset != 3 {
                    return None;
                }
                let mut duplicate_tag = false;
                let parsed = super::read_program_config(bits, false, false, &mut duplicate_tag);
                *structural_disproof |= duplicate_tag;
                let parsed = parsed?;
                if parsed.object_type != 2
                    || parsed.frequency_index != frequency
                    || parsed.comment_range.end * 8 >= declared_bits
                {
                    *structural_disproof = true;
                    return None;
                }
                pce = Some(parsed);
            }
            7 => break,
            _ => return None,
        }
    }
    bits.align()?;
    if bits.offset != declared_bits {
        *structural_disproof = true;
        return None;
    }
    if configuration == 0
        && pce
            .as_ref()
            .is_some_and(|program| program.element_tags != tags)
    {
        *program_mismatch = true;
        return None;
    }
    if channels == 0 || fixed_order.is_some_and(|order| audio_elements != order.len()) {
        return None;
    }
    let sce = tags[0].count_ones();
    // ARIB STD-B32 第2部5.2.3(2) の送出順。
    let supported_arib_layout = configuration != 0
        || (matches!(
            (
                first_elements[0].0,
                sce,
                tags[1].count_ones(),
                tags[3].count_ones()
            ),
            (0, 2, 0, 0) | (1, 1, 1, 0) | (1, 0, 2, 0)
        ) && pce
            .as_ref()
            .map_or(true, |config| config.arib_element_order.is_some()));
    Some(ParsedAacFrame {
        presentation: if configuration == 0
            && sce == 2
            && channels == 2
            && pce.as_ref().map_or(true, |config| config.is_horizontal())
        {
            AacPresentation::DualMono
        } else {
            AacPresentation::Other
        },
        first_elements,
        element_tags: tags,
        program_config_matches: pce.as_ref().map_or(true, |config| {
            config.element_tags == tags
                && usize::from(config.channel_count) == channels
                && config
                    .arib_element_order
                    .map_or(true, |order| order == first_elements)
                && config.element_heights.is_some()
        }),
        supported_arib_layout,
        program_config: pce,
    })
}

fn skip_ancillary(bits: &mut AudioConfigBits<'_>, element: u32) -> Option<()> {
    let length = if element == 4 {
        bits.skip(4)?;
        let aligned = bits.read(1)? != 0;
        let mut size = bits.read(8)?;
        if size == 255 {
            size += bits.read(8)?;
        }
        if aligned {
            bits.align()?;
        }
        size
    } else {
        match bits.read(4)? {
            15 => 14 + bits.read(8)?,
            size => size,
        }
    };
    let payload_bits = length as usize * 8;
    // 補助要素の後にID_ENDを含む次の要素IDが必要。
    if bits.offset + payload_bits + 3 > bits.bytes.len() * 8 {
        return None;
    }
    bits.skip(payload_bits)
}

/// 完成済み旧フレームのPCEコメント後に確定した長さ・単一ブロック終端の矛盾のみ返す。
pub(super) fn disproves_tail_after_pce(
    frame: &[u8],
    header: &AdtsHeader,
    comment_end: usize,
) -> bool {
    let payload = &frame[header.payload..];
    let declared_bits = payload.len() * 8;
    let mut bits = AudioConfigBits::new(payload, comment_end * 8);
    loop {
        match bits.read(3) {
            Some(element @ (4 | 6)) => {
                if skip_ancillary(&mut bits, element).is_none() {
                    return true;
                }
            }
            Some(7) => return bits.offset.div_ceil(8) * 8 != declared_bits,
            Some(_) => return false,
            None => return true,
        }
    }
}

impl AudioConfigBits<'_> {
    fn skip(&mut self, count: usize) -> Option<()> {
        let end = self.offset.checked_add(count)?;
        if end > self.bytes.len() * 8 {
            self.exhausted = true;
            return None;
        }
        self.offset = end;
        Some(())
    }
    fn align(&mut self) -> Option<()> {
        self.skip((8 - self.offset % 8) % 8)
    }
    fn symbol(&mut self, book: usize) -> Option<usize> {
        let tree = HUFFMAN[book];
        let mut node = 0;
        loop {
            let next = tree[node][self.read(1)? as usize];
            if next < 0 {
                return Some((-1 - next) as usize);
            }
            node = next as usize;
        }
    }
}

struct Window {
    short: bool,
    bands: usize,
    offsets: &'static [usize],
    groups: Vec<usize>,
}

impl Window {
    fn read(
        bits: &mut AudioConfigBits<'_>,
        frequency: u8,
        lfe_disproof: Option<&mut bool>,
    ) -> Option<Self> {
        if bits.read(1)? != 0 {
            return None;
        }
        let sequence = bits.read(2)?;
        let shape = bits.read(1)?;
        if sequence != 0 || shape != 0 {
            if let Some(disproved) = lfe_disproof {
                *disproved = true;
                return None;
            }
        }
        let short = sequence == 2;
        let bands = bits.read(if short { 4 } else { 6 })? as usize;
        let mut groups = vec![1];
        if short {
            for _ in 1..8 {
                if bits.read(1)? != 0 {
                    *groups.last_mut()? += 1;
                } else {
                    groups.push(1);
                }
            }
        } else if bits.read(1)? != 0 {
            if let Some(disproved) = lfe_disproof {
                *disproved = true;
            }
            return None;
        }
        let (long, small) = match frequency {
            3 | 4 => (LONG_48K, SHORT_48K),
            5 => (LONG_32K, SHORT_48K),
            6 | 7 => (LONG_24K, SHORT_24K),
            8 => (LONG_16K, SHORT_16K),
            _ => return None,
        };
        let offsets = if short { small } else { long };
        offsets.get(bands)?;
        Some(Self {
            short,
            bands,
            offsets,
            groups,
        })
    }
}

fn channel(
    bits: &mut AudioConfigBits<'_>,
    frequency: u8,
    shared: Option<&Window>,
    intensity_allowed: bool,
    mut lfe_disproof: Option<&mut bool>,
) -> Option<()> {
    // ISO/IEC 13818-7 §8.4.1: LFEでは最初の12スペクトル係数だけが非ゼロになり得る。
    const LFE_COEFFICIENTS: usize = 12;
    let gain = bits.read(8)? as i32;
    let own;
    let window = if let Some(w) = shared {
        w
    } else {
        own = Window::read(bits, frequency, lfe_disproof.as_deref_mut())?;
        &own
    };
    let width = if window.short { 3 } else { 5 };
    let escape = (1 << width) - 1;
    let mut books = Vec::with_capacity(window.groups.len() * window.bands);
    for _ in &window.groups {
        let mut band = 0;
        while band < window.bands {
            let book = bits.read(4)? as usize;
            if matches!(book, 12 | 13) || (book >= 14 && !intensity_allowed) {
                return None;
            }
            let mut length = 0;
            loop {
                let part = bits.read(width)?;
                length += part as usize;
                if band + length > window.bands {
                    return None;
                }
                if part != escape {
                    break;
                }
            }
            if length == 0 {
                return None;
            }
            books.resize(books.len() + length, book);
            band += length;
        }
    }
    let mut scale = gain;
    for &book in &books {
        if book != 0 {
            let delta = bits.symbol(0)? as i32 - 60;
            if book <= 11 {
                scale += delta;
                if !(0..=255).contains(&scale) {
                    return None;
                }
            }
        }
    }
    if bits.read(1)? != 0 {
        if window.short {
            return None;
        }
        let count = bits.read(2)? + 1;
        let start = bits.read(6)? as usize;
        if start >= window.bands {
            return None;
        }
        let mut pos = *window.offsets.get(start)?;
        for _ in 0..count {
            pos += bits.read(5)? as usize;
            if pos >= 1024 {
                return None;
            }
            let amplitude = bits.read(4)?;
            if let Some(disproved) = lfe_disproof.as_deref_mut() {
                if pos >= LFE_COEFFICIENTS && amplitude != 0 {
                    *disproved = true;
                    return None;
                }
            }
        }
    }
    if bits.read(1)? != 0 {
        if let Some(disproved) = lfe_disproof.as_deref_mut() {
            *disproved = true;
            return None;
        }
        for _ in 0..if window.short { 8 } else { 1 } {
            let filters = bits.read(if window.short { 1 } else { 2 })?;
            if filters == 0 {
                continue;
            }
            let resolution = 3 + bits.read(1)?;
            for _ in 0..filters {
                bits.skip(if window.short { 4 } else { 6 })?;
                let order = bits.read(if window.short { 3 } else { 5 })?;
                if !window.short && order > 12 {
                    return None;
                }
                if order > 0 {
                    bits.skip(1)?;
                    let compressed = bits.read(1)?;
                    bits.skip((order * (resolution - compressed)) as usize)?;
                }
            }
        }
    }
    if bits.read(1)? != 0 {
        return None;
    }
    let mut books = books.into_iter();
    for &windows in &window.groups {
        for band in 0..window.bands {
            let book = books.next()?;
            if !(1..=11).contains(&book) {
                continue;
            }
            let dimension = if book <= 4 { 4 } else { 2 };
            let lines = (window.offsets[band + 1] - window.offsets[band]) * windows;
            for tuple in 0..lines / dimension {
                let mut symbol = bits.symbol(book)?;
                if let Some(disproved) = lfe_disproof.as_deref_mut() {
                    // 各帯域の境界と12係数の境界は符号語をまたがない。
                    let zero_symbol = if matches!(book, 1 | 2 | 5 | 6) { 40 } else { 0 };
                    if window.offsets[band] + tuple * dimension >= LFE_COEFFICIENTS
                        && symbol != zero_symbol
                    {
                        *disproved = true;
                        return None;
                    }
                }
                let radix = match book {
                    3 | 4 => 3,
                    7 | 8 => 8,
                    9 | 10 => 13,
                    11 => 17,
                    _ => continue,
                };
                let mut escapes = 0;
                for _ in 0..dimension {
                    let magnitude = symbol % radix;
                    symbol /= radix;
                    if magnitude != 0 {
                        bits.skip(1)?;
                    }
                    if magnitude == 16 {
                        escapes += 1;
                    }
                }
                for _ in 0..escapes {
                    let mut size = 4;
                    while bits.read(1)? != 0 {
                        size += 1;
                        if size > 12 {
                            return None;
                        }
                    }
                    bits.skip(size)?;
                }
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec_probe_dto::AacProbeStatusDto;
    use crate::codec_signaling::{
        frame_presentation_dto, probe_adts_configuration, AacConfigurationProbe,
    };

    fn test_frame(hex: &str) -> Vec<u8> {
        assert_eq!(hex.len() % 2, 0);
        hex.as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn same_type_duplicate_tag_is_corrupt_without_pce() {
        for (header, duplicate, asc) in [
            (
                "fff84c000220045e5700c8000016400038",
                "fff84c00022004b90000c8000006400038",
                "118004c80000001000",
            ),
            (
                "fff84c0002e004000020640001900002264000190000e0",
                "fff84c0002e004000020640001900002064000190000e0",
                "118004c40400211000",
            ),
            (
                "fff84d00030004000000c800010320000c80000164000380",
                "fff84d00030004000000c800010320000c80000064000380",
                "11a0",
            ),
            (
                "fff84d8003c004000000c800010320000c800011320000c8000306400038",
                "fff84d8003c004000000c800010320000c800010320000c8000306400038",
                "11b0",
            ),
        ] {
            use crate::codec_signaling::check_inherited_aac_configuration;
            let asc = test_frame(asc);
            let accepted = test_frame(header);
            let bad = test_frame(duplicate);
            assert_eq!(
                frame_presentation_dto(&accepted).status,
                AacProbeStatusDto::Ready
            );
            assert_eq!(
                frame_presentation_dto(&bad).status,
                AacProbeStatusDto::Invalid
            );
            assert_eq!(
                check_inherited_aac_configuration(&bad, &asc),
                crate::codec_signaling::AacConfigurationMatchDto::Corrupt
            );
        }
    }

    #[test]
    fn full_lfe_scan_applies_only_lfe_restrictions() {
        use crate::codec_signaling::{check_inherited_aac_configuration, AacConfigurationMatchDto};
        for (case, frame, corrupt) in [
            (
                "validLfe",
                "fff84d8003c0044dca00c800010320000c800011320000c8000306400038",
                false,
            ),
            (
                "LfeKBD",
                "fff84d8003c0045bac00c800010320000c800011320000c8000306410038",
                true,
            ),
            (
                "LfeLongStart",
                "fff84d8003c004610600c800010320000c800011320000c8000306420038",
                true,
            ),
            (
                "LfeShort",
                "fff84d8003e004947600c800010320000c800011320000c800030644000380",
                true,
            ),
            (
                "LfeLongStop",
                "fff84d8003c004389e00c800010320000c800011320000c8000306460038",
                true,
            ),
            (
                "LfeTNS",
                "fff84d8003c004454100c800010320000c800011320000c800030640008e",
                true,
            ),
            (
                "LfeLowCoefficient",
                "fff84d800420048a6900c800010320000c800011320000c8000306400c02108538",
                false,
            ),
            (
                "LfeHighCoefficient",
                "fff84d800420042ef700c800010320000c800011320000c8000306401003108538",
                true,
            ),
            (
                "SceKBD",
                "fff84d8003c0044ddc00c820010320000c800011320000c8000306400038",
                false,
            ),
            (
                "SceShort",
                "fff84d8003e004cdb600c8800010320000c800011320000c80003064000380",
                false,
            ),
            (
                "SceTNS",
                "fff84d8003c004314b00c8001040c800032000044c8000320000c190000e",
                false,
            ),
            (
                "SceHighCoefficient",
                "fff84d80042004775800c802006210a10320000c800011320000c8000306400038",
                false,
            ),
        ] {
            let frame = test_frame(frame);
            let fact = frame_presentation_dto(&frame);
            if corrupt {
                assert_eq!(fact.status, AacProbeStatusDto::Invalid, "{case}");
                assert_eq!(
                    check_inherited_aac_configuration(&frame, &[0x11, 0xb0]),
                    AacConfigurationMatchDto::Corrupt,
                    "{case}"
                );
            } else {
                assert!(fact.fixed_adts_configuration, "{case}");
                assert_eq!(
                    check_inherited_aac_configuration(&frame, &[0x11, 0xb0]),
                    AacConfigurationMatchDto::Match,
                    "{case}"
                );
            }
        }
    }

    #[test]
    fn pulse_start_must_belong_to_transmitted_band() {
        use crate::codec_signaling::{check_inherited_aac_configuration, AacConfigurationMatchDto};
        let asc = test_frame("118004c80000001000");
        // 同じ2 SCE・max_sfb=1の開始帯域だけを変えた境界対照。
        let valid = test_frame("fff84c00028004ad6f00c800803000880590000e");
        let outside = test_frame("fff84c00028004eeed00c800803010880590000e");
        assert_eq!(frame_presentation_dto(&valid).dual_mono, Some(true));
        assert_eq!(frame_presentation_dto(&outside).dual_mono, None);
        assert_eq!(
            check_inherited_aac_configuration(&valid, &asc),
            AacConfigurationMatchDto::Match
        );
        assert_eq!(
            check_inherited_aac_configuration(&outside, &asc),
            AacConfigurationMatchDto::Unknown
        );
    }

    #[test]
    fn skipped_required_bits_record_exhaustion() {
        let mut bits = AudioConfigBits::new(&[0], 0);
        assert_eq!(bits.skip(8), Some(()));
        assert!(!bits.exhausted);
        assert_eq!(bits.skip(1), None);
        assert!(bits.exhausted);
    }

    #[test]
    fn skipped_mask_and_unsupported_mask_are_distinguished() {
        use crate::codec_signaling::{check_inherited_aac_configuration, AacConfigurationMatchDto};
        let incomplete = test_frame("fff84c800180040000210c08");
        let unsupported = test_frame("fff84c800180040000210c18");
        assert_eq!(
            frame_presentation_dto(&incomplete).status,
            AacProbeStatusDto::Invalid
        );
        assert_eq!(
            check_inherited_aac_configuration(&incomplete, &[0x11, 0x90]),
            AacConfigurationMatchDto::Corrupt
        );
        assert_eq!(
            frame_presentation_dto(&unsupported).status,
            AacProbeStatusDto::Ready
        );
        assert_eq!(
            check_inherited_aac_configuration(&unsupported, &[0x11, 0x90]),
            AacConfigurationMatchDto::Unknown
        );
    }

    #[test]
    fn ancillary_length_requires_a_complete_field_payload_and_end() {
        for (element, body, offset, fits) in [
            (4, &[0x00, 0x08, 0x00][..], 0, true),
            (4, &[0x00, 0x08][..], 0, false),
            (4, &[0, 0xff, 0x80][..], 4, false),
            (6, &[0x10, 0x00][..], 0, true),
            (6, &[0x10][..], 0, false),
            (6, &[0xf0][..], 0, false),
        ] {
            let mut bits = AudioConfigBits::new(body, offset);
            assert_eq!(skip_ancillary(&mut bits, element).is_some(), fits);
        }
    }

    #[test]
    fn program_config_must_precede_other_syntax_elements() {
        let first = [
            0xff, 0xf9, 0x4c, 0, 2, 0xdf, 0xfc, 0xa0, 0x99, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0x10, 0, 0,
            0x38,
        ];
        let late = [
            0xff, 0xf9, 0x4c, 0, 2, 0xdf, 0xfc, 0, 0, 0, 5, 4, 0xc8, 0, 0, 0, 0x10, 0, 2, 0, 0, 7,
        ];
        assert_eq!(frame_presentation_dto(&first).dual_mono, Some(true));
        // 同じ2 SCEで先頭SCEの高さだけが変わると、主副の根拠に使えない。
        let mut raised = first.to_vec();
        raised.splice(13..14, [3, 0xac, 0x40, 0xf4]);
        raised[4] = 3;
        raised[5] = 0x3f; // 高さ情報を追加した後のADTSフレーム長は25バイト
        let raised = frame_presentation_dto(&raised);
        assert!(raised.has_program_config);
        assert_eq!(raised.dual_mono, Some(false));
        assert_eq!(raised.front_pair, None);
        let undecided = frame_presentation_dto(&late);
        assert_eq!(
            undecided.configuration,
            frame_presentation_dto(&first).configuration
        );
        assert_eq!(undecided.dual_mono, None);
        assert_eq!(undecided.front_pair, None);
        assert!(!undecided.has_program_config);
    }

    #[test]
    fn program_config_requires_matching_audio_element_order() {
        // 前方CPE tag 0・後方SCE tag 0のPCEを持つ2/1。
        let surround = [
            0xff, 0xf8, 0x4c, 0, 3, 0x60, 4, 0x79, 0x9f, 0xa0, 0x98, 0x80, 0x80, 4, 0, 0, 0x20,
            0x64, 0, 1, 0x90, 0, 0, 0x0c, 0x80, 0, 0x70,
        ];
        // 前方CPE tag 0・後方CPE tag 1のPCEを持つ2/2。
        let ordered = [
            0xff, 0xf9, 0x4c, 0, 3, 0x80, 4, 0xa0, 0x98, 0x80, 0x80, 4, 0x22, 0, 0x20, 0x64, 0, 1,
            0x90, 0, 2, 0x26, 0x40, 0, 0x19, 0, 0, 0xe0,
        ];
        let mut reversed = ordered;
        // PCEとチャンネル数を保ち、CPEのタグ順を1→0にする。
        reversed[14] = 0x22;
        reversed[21] = 0x06;
        // タグ集合・チャンネル数・受信順を保ち、PCEだけを前方2 CPE・後方0にする。
        let mut both_front = ordered;
        both_front[8..11].copy_from_slice(&[0x99, 0, 0]);

        for (frame, order, asc) in [
            (
                surround.as_slice(),
                Some(0x1000),
                Some("118004c40400200000"),
            ),
            (ordered.as_slice(), Some(0x1011), Some("118004c40400211000")),
            (reversed.as_slice(), None, None),
            (both_front.as_slice(), None, Some("118004c80000211000")),
        ] {
            let fact = frame_presentation_dto(frame);
            assert_eq!(fact.dual_mono, order.map(|_| false));
            assert_eq!(fact.element_order, order);
            assert!(fact.has_program_config);
            match (probe_adts_configuration(frame, None, false), asc) {
                (AacConfigurationProbe::Ready { configuration }, Some(asc)) => {
                    assert_eq!(configuration.audio_specific_config_hex, asc);
                }
                (AacConfigurationProbe::Disproved { .. }, None) => {}
                _ => panic!("帯域内PCEの構成照合結果が異なります"),
            }
        }
        let mut reversed_without_end = reversed[..reversed.len() - 1].to_vec();
        reversed_without_end[5] = 0x60;
        let mut duplicated = ordered;
        duplicated[21] = 0x06;
        let missing = [
            0xff, 0xf9, 0x4c, 0, 2, 0x5f, 0xfc, 0xa0, 0x98, 0x80, 0x80, 4, 0, 3, 0xac, 0x10, 0x43,
            0xe0,
        ];
        for invalid in [
            &reversed_without_end,
            duplicated.as_slice(),
            missing.as_slice(),
        ] {
            assert!(matches!(
                probe_adts_configuration(invalid, None, true),
                AacConfigurationProbe::Disproved { .. }
            ));
        }
    }

    #[test]
    fn fixed_configuration_requires_audio_elements_in_transmission_order() {
        // 同じ無音SCE・CPEを構成3で送出し、要素順だけを反転した対照。
        let ordered = [
            0xff, 0xf9, 0x4c, 0xc0, 2, 0x5f, 0xfc, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0x70,
        ];
        let reversed = [
            0xff, 0xf9, 0x4c, 0xc0, 2, 0x5f, 0xfc, 0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x70,
        ];
        assert!(frame_presentation_dto(&ordered).fixed_adts_configuration);
        assert!(!frame_presentation_dto(&reversed).fixed_adts_configuration);
        assert!(matches!(
            probe_adts_configuration(&reversed, None, false),
            AacConfigurationProbe::Ready { .. }
        ));
    }

    #[test]
    fn complete_elements_determine_presentation_and_decoder_config() {
        let dual = &[
            255, 248, 76, 0, 2, 32, 4, 94, 87, 0, 200, 0, 0, 22, 64, 0, 56,
        ];
        let stereo = &[
            255, 248, 76, 128, 2, 0, 4, 51, 180, 32, 100, 0, 1, 144, 0, 14,
        ];
        assert_eq!(adts_presentation(dual), Some(AacPresentation::DualMono));
        assert_eq!(adts_presentation(stereo), Some(AacPresentation::Other));
        assert!(matches!(
            probe_adts_configuration(dual, None, false),
            AacConfigurationProbe::Pending
        ));
        let AacConfigurationProbe::Ready { configuration } =
            probe_adts_configuration(dual, None, true)
        else {
            panic!("2 SCEの構成が必要");
        };
        assert_eq!(configuration.channel_count, 2);
        let asc = test_frame(&configuration.audio_specific_config_hex);
        assert_eq!(
            crate::codec_signaling::configured_front_pair(&asc),
            crate::codec_signaling::frame_presentation_dto(dual).front_pair
        );
        // 同じタグ集合を逆順で指定した有効なPCEも異なる前方配置として返す。
        let reversed = [0x11, 0x80, 0x04, 0xc8, 0, 0, 0x02, 0, 0];
        assert_eq!(
            crate::codec_signaling::configured_front_pair(&reversed),
            Some(crate::codec_probe_dto::AacFrontPairDto {
                frequency_index: 3,
                first_sce_tag: 1,
                second_sce_tag: 0,
            })
        );
        let different_frequency = [0x12, 0, 0x05, 0x08, 0, 0, 0, 0x10, 0];
        assert_eq!(
            crate::codec_signaling::configured_front_pair(&different_frequency),
            Some(crate::codec_probe_dto::AacFrontPairDto {
                frequency_index: 4,
                first_sce_tag: 0,
                second_sce_tag: 1,
            })
        );
        assert!(matches!(
            probe_adts_configuration(dual, Some(&asc), false),
            AacConfigurationProbe::Ready { .. }
        ));
        for end in 0..dual.len() {
            assert_eq!(adts_presentation(&dual[..end]), None);
        }
        let mut invalid = *dual;
        *invalid.last_mut().unwrap() = 0;
        assert_eq!(adts_presentation(&invalid), None);
    }
    #[test]
    fn intensity_is_only_valid_on_common_window_right_channel() {
        let vectors: &[(&[u8], &[u8])] = &[
            (
                &[
                    255, 248, 76, 0, 2, 96, 4, 168, 4, 0, 200, 0, 184, 32, 5, 144, 1, 0, 71,
                ],
                &[
                    255, 248, 76, 128, 2, 64, 4, 106, 85, 33, 0, 67, 32, 4, 50, 112, 67, 128,
                ],
            ),
            (
                &[
                    255, 248, 76, 0, 2, 96, 4, 74, 68, 0, 200, 0, 188, 32, 5, 144, 1, 0, 71,
                ],
                &[
                    255, 248, 76, 128, 2, 64, 4, 250, 108, 33, 0, 67, 32, 4, 50, 120, 67, 128,
                ],
            ),
        ];
        for &(single, pair) in vectors {
            assert_eq!(adts_presentation(single), None);
            assert!(matches!(
                probe_adts_configuration(single, None, true),
                AacConfigurationProbe::Pending
            ));
            assert_eq!(adts_presentation(pair), Some(AacPresentation::Other));
        }
        // 左チャンネルの共有窓と右チャンネルの非共有窓を独立に拒否する。
        for case in [
            "fff84c80024004325c210043270419002380",
            "fff84c80026004fa962064004010c800b821c0",
        ] {
            let frame = test_frame(case);
            assert_eq!(
                crate::codec_signaling::check_inherited_aac_configuration(&frame, &[0x11, 0x90]),
                crate::codec_signaling::AacConfigurationMatchDto::Unknown
            );
        }
        // channel_configuration=0のCPEから2 SCEのASCを合成しない。
        let mut other = [
            255, 248, 76, 128, 2, 0, 4, 51, 180, 32, 100, 0, 1, 144, 0, 14,
        ];
        other[3] = 0;
        assert_eq!(adts_presentation(&other), None);
        assert!(matches!(
            probe_adts_configuration(&other, None, true),
            AacConfigurationProbe::Pending
        ));
    }

    // 48 kHz/36 kbit/sの440 Hz・1100 Hzを個別に符号化し、同じraw blockに収録した。
    #[test]
    fn coded_spectra_follow_element_boundaries_with_and_without_pce() {
        let text = concat!(
            "fff94c0014dffc0108328967a73cff7ffebfcfffa7f3492b833cf77372eb771cea94df91",
            "f29e749d8d9e7e69e79564aef9294b592c35588def5121a8b4ae88b10ce0bd848b245128",
            "c82608c84808ae80014a81000a02b400bd0ca1f993e3dfcfe97bf1e3fff57effffe7d9af",
            "1e78def5cc5e638e6eaa4b1487a21d612f4ebd695d72534a7354d78f5d208a0320b2d140",
            "4c69125222600924104c50009a62404000480b8b01c0"
        );
        let frame = test_frame(text);
        assert_eq!(adts_presentation(&frame), Some(AacPresentation::DualMono));
        let mut with_pce = vec![255, 249, 76, 0, 21, 191, 252, 160, 153, 0, 0, 0, 2, 0];
        with_pce.extend_from_slice(&frame[7..]);
        assert_eq!(
            adts_presentation(&with_pce),
            Some(AacPresentation::DualMono)
        );
        let AacConfigurationProbe::Ready { configuration } =
            probe_adts_configuration(&with_pce, None, false)
        else {
            panic!("帯域内PCEを取得できません");
        };
        assert_eq!(configuration.channel_count, 2);
        // PCEが存在しないSCEを指定した場合は判定しない。
        with_pce[12] ^= 4;
        assert_eq!(adts_presentation(&with_pce), None);
    }
}
