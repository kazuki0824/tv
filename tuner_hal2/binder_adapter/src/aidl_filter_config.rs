//! AIDL型から内部の型付きfilter設定へ直接変換する層。
//!
//! Debug文字列、文字列field list、欠落値の寛容な既定値補完には依存しない。
//! filter open / configure 検証の本番正本である。

use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::{
    DemuxAlpFilterType::DemuxAlpFilterType, DemuxFilterMainType::DemuxFilterMainType,
    DemuxFilterScIndexMask::DemuxFilterScIndexMask, DemuxFilterSectionBits::DemuxFilterSectionBits,
    DemuxFilterSectionSettings::DemuxFilterSectionSettings,
    DemuxFilterSectionSettingsCondition::DemuxFilterSectionSettingsCondition,
    DemuxFilterSectionSettingsConditionTableInfo::DemuxFilterSectionSettingsConditionTableInfo,
    DemuxFilterSettings::DemuxFilterSettings, DemuxFilterSubType::DemuxFilterSubType,
    DemuxFilterType::DemuxFilterType, DemuxIpFilterType::DemuxIpFilterType,
    DemuxMmtpFilterType::DemuxMmtpFilterType, DemuxTlvFilterType::DemuxTlvFilterType,
    DemuxTsFilterSettingsFilterSettings::DemuxTsFilterSettingsFilterSettings,
    DemuxTsFilterType::DemuxTsFilterType, DemuxTsIndex::DemuxTsIndex,
};
use maleicacid_tuner_hal2_common::{HalError, HalInvalidArgumentKind};
use maleicacid_tuner_hal2_demux::config::{
    AvSettings, FilterConfig, FilterConfigKind, FilterOpenType, OpenFilterRequest, PesSettings,
    RecordIndexSettings, SectionCondition, SectionConditionKind,
};
#[cfg(test)]
use maleicacid_tuner_hal2_demux::HEVC_SC_AUD;
use maleicacid_tuner_hal2_demux::{
    normalize_length_field_bits, supported_record_sc_index_mask, supported_record_ts_index_mask,
    PES_STREAM_ID_WILDCARD, RECORD_SC_TYPE_NONE, RECORD_SC_TYPE_SC, RECORD_SC_TYPE_SC_AVC,
    RECORD_SC_TYPE_SC_HEVC, RECORD_SC_TYPE_SC_VVC,
};

const MAX_SECTION_FILTER_BYTES: usize = 16;

fn invalid(detail: &'static str) -> HalError {
    HalError::invalid_argument(HalInvalidArgumentKind::NumericRange, detail)
}

pub fn filter_main_type_supported(main_type: DemuxFilterMainType) -> bool {
    main_type == DemuxFilterMainType::TS
}

pub fn filter_open_type(filter_type: &DemuxFilterType) -> Result<FilterOpenType, HalError> {
    match filter_type.mainType {
        DemuxFilterMainType::TS => match &filter_type.subType {
            DemuxFilterSubType::TsFilterType(DemuxTsFilterType::UNDEFINED) => {
                Ok(FilterOpenType::TsUndefined)
            }
            DemuxFilterSubType::TsFilterType(DemuxTsFilterType::TS) => Ok(FilterOpenType::TsRaw),
            DemuxFilterSubType::TsFilterType(DemuxTsFilterType::AUDIO) => {
                Ok(FilterOpenType::TsAudio)
            }
            DemuxFilterSubType::TsFilterType(DemuxTsFilterType::VIDEO) => {
                Ok(FilterOpenType::TsVideo)
            }
            DemuxFilterSubType::TsFilterType(DemuxTsFilterType::SECTION) => {
                Ok(FilterOpenType::TsSection)
            }
            DemuxFilterSubType::TsFilterType(DemuxTsFilterType::PES) => Ok(FilterOpenType::TsPes),
            DemuxFilterSubType::TsFilterType(DemuxTsFilterType::RECORD) => {
                Ok(FilterOpenType::TsRecord)
            }
            DemuxFilterSubType::TsFilterType(DemuxTsFilterType::PCR) => Ok(FilterOpenType::TsPcr),
            DemuxFilterSubType::TsFilterType(DemuxTsFilterType::TEMI) => Err(
                HalError::unsupported_detail("filter.subType", "TS TEMI filter is unavailable"),
            ),
            DemuxFilterSubType::TsFilterType(_) => {
                Err(invalid("TS filter subtype contains a reserved enum value"))
            }
            _ => Err(invalid(
                "filter main type and subtype union arm do not match",
            )),
        },
        DemuxFilterMainType::MMTP => match &filter_type.subType {
            DemuxFilterSubType::MmtpFilterType(value)
                if matches!(
                    *value,
                    DemuxMmtpFilterType::UNDEFINED
                        | DemuxMmtpFilterType::SECTION
                        | DemuxMmtpFilterType::PES
                        | DemuxMmtpFilterType::MMTP
                        | DemuxMmtpFilterType::AUDIO
                        | DemuxMmtpFilterType::VIDEO
                        | DemuxMmtpFilterType::RECORD
                        | DemuxMmtpFilterType::DOWNLOAD
                ) =>
            {
                Err(HalError::unsupported_detail(
                    "filter.mainType",
                    "MMTP filter is unavailable in the TS-only product profile",
                ))
            }
            DemuxFilterSubType::MmtpFilterType(_) => Err(invalid(
                "MMTP filter subtype contains a reserved enum value",
            )),
            _ => Err(invalid(
                "filter main type and subtype union arm do not match",
            )),
        },
        DemuxFilterMainType::IP => match &filter_type.subType {
            DemuxFilterSubType::IpFilterType(value)
                if matches!(
                    *value,
                    DemuxIpFilterType::UNDEFINED
                        | DemuxIpFilterType::SECTION
                        | DemuxIpFilterType::NTP
                        | DemuxIpFilterType::IP_PAYLOAD
                        | DemuxIpFilterType::IP
                        | DemuxIpFilterType::PAYLOAD_THROUGH
                ) =>
            {
                Err(HalError::unsupported_detail(
                    "filter.mainType",
                    "IP filter is unavailable in the TS-only product profile",
                ))
            }
            DemuxFilterSubType::IpFilterType(_) => {
                Err(invalid("IP filter subtype contains a reserved enum value"))
            }
            _ => Err(invalid(
                "filter main type and subtype union arm do not match",
            )),
        },
        DemuxFilterMainType::TLV => match &filter_type.subType {
            DemuxFilterSubType::TlvFilterType(value)
                if matches!(
                    *value,
                    DemuxTlvFilterType::UNDEFINED
                        | DemuxTlvFilterType::SECTION
                        | DemuxTlvFilterType::TLV
                        | DemuxTlvFilterType::PAYLOAD_THROUGH
                ) =>
            {
                Err(HalError::unsupported_detail(
                    "filter.mainType",
                    "TLV filter is unavailable in the TS-only product profile",
                ))
            }
            DemuxFilterSubType::TlvFilterType(_) => {
                Err(invalid("TLV filter subtype contains a reserved enum value"))
            }
            _ => Err(invalid(
                "filter main type and subtype union arm do not match",
            )),
        },
        DemuxFilterMainType::ALP => match &filter_type.subType {
            DemuxFilterSubType::AlpFilterType(value)
                if matches!(
                    *value,
                    DemuxAlpFilterType::UNDEFINED
                        | DemuxAlpFilterType::SECTION
                        | DemuxAlpFilterType::PTP
                        | DemuxAlpFilterType::PAYLOAD_THROUGH
                ) =>
            {
                Err(HalError::unsupported_detail(
                    "filter.mainType",
                    "ALP filter is unavailable in the TS-only product profile",
                ))
            }
            DemuxFilterSubType::AlpFilterType(_) => {
                Err(invalid("ALP filter subtype contains a reserved enum value"))
            }
            _ => Err(invalid(
                "filter main type and subtype union arm do not match",
            )),
        },
        DemuxFilterMainType::UNDEFINED => Err(invalid("filter main type must not be UNDEFINED")),
        _ => Err(invalid("filter main type contains a reserved enum value")),
    }
}

pub fn build_open_filter_request(
    filter_type: &DemuxFilterType,
    buffer_size: i32,
    callback_present: bool,
) -> Result<OpenFilterRequest, HalError> {
    if buffer_size <= 0 {
        return Err(invalid("filter buffer size must be positive"));
    }
    Ok(OpenFilterRequest {
        open_type: filter_open_type(filter_type)?,
        buffer_size,
        callback_present,
    })
}

pub fn validate_ts_pid(pid: i32) -> Result<(), HalError> {
    if (0..=0x1fff).contains(&pid) {
        Ok(())
    } else {
        Err(invalid("TS PID must be 0..=0x1fff"))
    }
}

pub fn normalize_pes_stream_id(stream_id: i32) -> Result<i32, HalError> {
    if stream_id == PES_STREAM_ID_WILDCARD || (0..=0xff).contains(&stream_id) {
        Ok(stream_id)
    } else {
        Err(invalid("PES stream id must be 0..=255 or 0xffff"))
    }
}

pub fn build_section_condition_kind(
    condition: &DemuxFilterSectionSettingsCondition,
) -> SectionConditionKind {
    match condition {
        DemuxFilterSectionSettingsCondition::SectionBits(_) => SectionConditionKind::SectionBits,
        DemuxFilterSectionSettingsCondition::TableInfo(_) => SectionConditionKind::TableInfo,
    }
}

fn normalize_table_info_version(version: i32) -> Result<Option<i32>, HalError> {
    if version == -1 {
        Ok(None)
    } else if (0..=31).contains(&version) {
        Ok(Some(version))
    } else {
        Err(invalid("section version must be -1 or 0..=31"))
    }
}

fn normalize_section_table_id(table_id: i32) -> Result<i32, HalError> {
    if (0..=255).contains(&table_id) {
        Ok(table_id)
    } else {
        Err(invalid("section table id must be 0..=255"))
    }
}

fn build_section_bits_condition(
    bits: &DemuxFilterSectionBits,
) -> Result<SectionCondition, HalError> {
    if bits.mask.len() > MAX_SECTION_FILTER_BYTES {
        return Err(invalid("section mask exceeds maximum length"));
    }
    for (index, mask) in bits.mask.iter().copied().enumerate() {
        if mask != 0 && (bits.filter.get(index).is_none() || bits.mode.get(index).is_none()) {
            return Err(invalid(
                "active section mask byte requires corresponding filter and mode bytes",
            ));
        }
    }
    Ok(SectionCondition {
        kind: SectionConditionKind::SectionBits,
        filter: bits.filter.clone(),
        mask: bits.mask.clone(),
        mode: bits.mode.clone(),
        table_id: None,
        version: None,
    })
}

fn build_table_info_condition(
    table: &DemuxFilterSectionSettingsConditionTableInfo,
) -> Result<SectionCondition, HalError> {
    let table_id = normalize_section_table_id(table.tableId)?;
    let version = normalize_table_info_version(table.version)?;
    Ok(SectionCondition {
        kind: SectionConditionKind::TableInfo,
        filter: vec![table_id as u8],
        mask: vec![0xff],
        mode: vec![0],
        table_id: Some(table_id),
        version,
    })
}

pub fn build_section_condition(
    condition: &DemuxFilterSectionSettingsCondition,
) -> Result<SectionCondition, HalError> {
    match condition {
        DemuxFilterSectionSettingsCondition::SectionBits(bits) => {
            build_section_bits_condition(bits)
        }
        DemuxFilterSectionSettingsCondition::TableInfo(table) => build_table_info_condition(table),
    }
}

fn record_sc_mask_variant_type(mask: &DemuxFilterScIndexMask) -> (i32, i32) {
    match mask {
        DemuxFilterScIndexMask::ScIndex(v) => (RECORD_SC_TYPE_SC, *v),
        DemuxFilterScIndexMask::ScAvc(v) => (RECORD_SC_TYPE_SC_AVC, *v),
        DemuxFilterScIndexMask::ScHevc(v) => (RECORD_SC_TYPE_SC_HEVC, *v),
        DemuxFilterScIndexMask::ScVvc(v) => (RECORD_SC_TYPE_SC_VVC, *v),
    }
}

pub fn validate_record_index_settings(
    ts_index_mask: i32,
    sc_index_type: i32,
    sc_index_mask: &DemuxFilterScIndexMask,
) -> Result<i32, HalError> {
    let supported_ts_mask = supported_record_ts_index_mask();
    let known_ts_mask = supported_ts_mask
        | DemuxTsIndex::MPT_INDEX_MPT.0
        | DemuxTsIndex::MPT_INDEX_VIDEO.0
        | DemuxTsIndex::MPT_INDEX_AUDIO.0
        | DemuxTsIndex::MPT_INDEX_TIMESTAMP_TARGET_VIDEO.0
        | DemuxTsIndex::MPT_INDEX_TIMESTAMP_TARGET_AUDIO.0;
    if ts_index_mask < 0 || (ts_index_mask & !known_ts_mask) != 0 {
        return Err(invalid("record.tsIndexMask contains reserved bits"));
    }
    if (ts_index_mask & !supported_ts_mask) != 0 {
        return Err(HalError::unsupported_detail(
            "record.tsIndexMask",
            "known MPT record index bits are unavailable in the TS-only profile",
        ));
    }
    let (variant_type, mask_bits) = record_sc_mask_variant_type(sc_index_mask);
    if sc_index_type == RECORD_SC_TYPE_NONE {
        if variant_type == RECORD_SC_TYPE_SC && mask_bits == 0 {
            return Ok(0);
        }
        return Err(invalid("record.scIndexType NONE requires ScIndex(0)"));
    }
    if !matches!(
        sc_index_type,
        RECORD_SC_TYPE_SC | RECORD_SC_TYPE_SC_AVC | RECORD_SC_TYPE_SC_HEVC | RECORD_SC_TYPE_SC_VVC
    ) {
        return Err(invalid("record.scIndexType is unsupported"));
    }
    let supported_mask = supported_record_sc_index_mask(sc_index_type);
    if variant_type != sc_index_type {
        return Err(invalid(
            "record.scIndexType does not match scIndexMask union variant",
        ));
    }
    if mask_bits < 0 || (mask_bits & !supported_mask) != 0 {
        return Err(invalid("record.scIndexMask contains unsupported bits"));
    }
    Ok(mask_bits)
}

fn build_section_config(
    open_type: FilterOpenType,
    tpid: i32,
    settings: &DemuxFilterSectionSettings,
) -> Result<FilterConfig, HalError> {
    let length_field_bits = normalize_length_field_bits(settings.bitWidthOfLengthField)
        .ok_or_else(|| invalid("section bitWidthOfLengthField is unsupported"))?;
    Ok(FilterConfig {
        open_type,
        tpid,
        kind: FilterConfigKind::TsSection {
            check_crc: settings.isCheckCrc,
            repeat: settings.isRepeat,
            raw: settings.isRaw,
            length_field_bits,
            condition: build_section_condition(&settings.condition)?,
        },
    })
}

pub fn build_filter_summary_for_open_type(
    settings: &DemuxFilterSettings,
    open_type: FilterOpenType,
) -> Result<FilterConfig, HalError> {
    let DemuxFilterSettings::Ts(ts) = settings else {
        return Err(HalError::Unsupported(
            "filter settings root is outside the TS-only tuner_hal2 profile",
        ));
    };
    validate_ts_pid(ts.tpid)?;
    let tpid = ts.tpid;
    match &ts.filterSettings {
        DemuxTsFilterSettingsFilterSettings::Noinit(_) => {
            if open_type != FilterOpenType::TsRaw && open_type != FilterOpenType::TsPcr {
                return Err(invalid("noinit settings require TS raw/PCR filter"));
            }
            Ok(FilterConfig {
                open_type,
                tpid,
                kind: FilterConfigKind::TsRaw,
            })
        }
        DemuxTsFilterSettingsFilterSettings::Section(section) => {
            if open_type != FilterOpenType::TsSection {
                return Err(invalid("section settings require section filter"));
            }
            build_section_config(open_type, tpid, section)
        }
        DemuxTsFilterSettingsFilterSettings::Av(av) => {
            if open_type != FilterOpenType::TsAudio && open_type != FilterOpenType::TsVideo {
                return Err(invalid("AV settings require audio/video filter"));
            }
            if av.isPassthrough {
                return Err(HalError::Unsupported("AV passthrough is not implemented"));
            }
            if av.isSecureMemory {
                return Err(HalError::Unsupported("secure AV memory is not implemented"));
            }
            Ok(FilterConfig {
                open_type,
                tpid,
                kind: FilterConfigKind::TsAv(AvSettings {
                    is_passthrough: false,
                    is_secure_memory: false,
                }),
            })
        }
        DemuxTsFilterSettingsFilterSettings::PesData(pes) => {
            if open_type != FilterOpenType::TsPes {
                return Err(invalid("PES settings require PES filter"));
            }
            Ok(FilterConfig {
                open_type,
                tpid,
                kind: FilterConfigKind::TsPes(PesSettings {
                    stream_id: normalize_pes_stream_id(pes.streamId)?,
                    raw: pes.isRaw,
                }),
            })
        }
        DemuxTsFilterSettingsFilterSettings::Record(record) => {
            if open_type != FilterOpenType::TsRecord {
                return Err(invalid("record settings require record filter"));
            }
            let mask = validate_record_index_settings(
                record.tsIndexMask,
                record.scIndexType.0,
                &record.scIndexMask,
            )?;
            Ok(FilterConfig {
                open_type,
                tpid,
                kind: FilterConfigKind::TsRecord(RecordIndexSettings {
                    ts_index_mask: record.tsIndexMask,
                    sc_index_type: record.scIndexType.0,
                    sc_index_mask: mask,
                }),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::{
        DemuxFilterMainType::DemuxFilterMainType, DemuxFilterSectionBits::DemuxFilterSectionBits,
        DemuxFilterSectionSettingsCondition::DemuxFilterSectionSettingsCondition,
        DemuxFilterSubType::DemuxFilterSubType, DemuxFilterType::DemuxFilterType,
        DemuxMmtpFilterType::DemuxMmtpFilterType, DemuxTsFilterType::DemuxTsFilterType,
    };
    #[test]
    fn invalid_pid_is_invalid_argument() {
        assert!(validate_ts_pid(0x2000).is_err());
    }

    #[test]
    fn invalid_section_condition_is_invalid_argument() {
        let condition = DemuxFilterSectionSettingsCondition::TableInfo(
            DemuxFilterSectionSettingsConditionTableInfo {
                tableId: 300,
                version: -1,
            },
        );
        assert!(build_section_condition(&condition).is_err());
    }

    #[test]
    fn invalid_pes_stream_id_is_invalid_argument() {
        assert_eq!(normalize_pes_stream_id(0xffff).unwrap(), 0xffff);
        assert!(normalize_pes_stream_id(-1).is_err());
        assert!(normalize_pes_stream_id(256).is_err());
        assert!(normalize_pes_stream_id(0xfffe).is_err());
        assert!(normalize_pes_stream_id(0x1_0000).is_err());
    }

    #[test]
    fn record_sc_type_mask_mismatch_is_invalid_argument() {
        let mask = DemuxFilterScIndexMask::ScHevc(HEVC_SC_AUD);
        assert!(validate_record_index_settings(0, RECORD_SC_TYPE_SC_AVC, &mask).is_err());
    }

    #[test]
    fn record_sc_type_none_accepts_zero_mask_regardless_of_union_arm() {
        for (zero, nonzero) in [
            (
                DemuxFilterScIndexMask::ScIndex(0),
                DemuxFilterScIndexMask::ScIndex(1),
            ),
            (
                DemuxFilterScIndexMask::ScAvc(0),
                DemuxFilterScIndexMask::ScAvc(1),
            ),
            (
                DemuxFilterScIndexMask::ScHevc(0),
                DemuxFilterScIndexMask::ScHevc(1),
            ),
            (
                DemuxFilterScIndexMask::ScVvc(0),
                DemuxFilterScIndexMask::ScVvc(1),
            ),
        ] {
            assert_eq!(
                validate_record_index_settings(0, RECORD_SC_TYPE_NONE, &zero),
                Ok(0)
            );
            assert!(matches!(
                validate_record_index_settings(0, RECORD_SC_TYPE_NONE, &nonzero),
                Err(HalError::InvalidArgument { .. })
            ));
        }
    }

    #[test]
    fn known_mpt_record_index_bit_is_unavailable_not_invalid() {
        assert!(matches!(
            validate_record_index_settings(
                DemuxTsIndex::MPT_INDEX_MPT.0,
                RECORD_SC_TYPE_NONE,
                &DemuxFilterScIndexMask::ScIndex(0),
            ),
            Err(HalError::UnsupportedDetail { .. })
        ));
    }

    #[test]
    fn known_unsupported_filter_type_is_unavailable_profile() {
        let filter_type = DemuxFilterType {
            mainType: DemuxFilterMainType::MMTP,
            subType: DemuxFilterSubType::MmtpFilterType(DemuxMmtpFilterType::SECTION),
        };
        assert!(matches!(
            filter_open_type(&filter_type),
            Err(HalError::UnsupportedDetail { .. })
        ));
    }

    #[test]
    fn mismatched_filter_subtype_union_is_invalid_argument() {
        let filter_type = DemuxFilterType {
            mainType: DemuxFilterMainType::MMTP,
            subType: DemuxFilterSubType::TsFilterType(DemuxTsFilterType::SECTION),
        };
        assert!(matches!(
            filter_open_type(&filter_type),
            Err(HalError::InvalidArgument { .. })
        ));
    }

    #[test]
    fn section_mask_limit_does_not_limit_inactive_filter_shape() {
        let bits = DemuxFilterSectionBits {
            filter: vec![0; MAX_SECTION_FILTER_BYTES + 8],
            mask: vec![0; MAX_SECTION_FILTER_BYTES],
            mode: vec![0; MAX_SECTION_FILTER_BYTES + 8],
        };
        assert!(build_section_bits_condition(&bits).is_ok());
    }

    #[test]
    fn active_section_mask_requires_filter_and_mode_bytes() {
        let bits = DemuxFilterSectionBits {
            filter: vec![0x42],
            mask: vec![0, 0xff],
            mode: vec![0],
        };
        assert!(matches!(
            build_section_bits_condition(&bits),
            Err(HalError::InvalidArgument { .. })
        ));
    }
}
