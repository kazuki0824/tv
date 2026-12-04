use crate::codec_signaling::{AacAdtsConfiguration, AacConfigurationProbe};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AacConfigurationMatchDto {
    Unknown,
    Mismatch,
    Match,
    Corrupt,
}

impl From<Option<bool>> for AacConfigurationMatchDto {
    fn from(value: Option<bool>) -> Self {
        match value {
            Some(true) => Self::Match,
            Some(false) => Self::Mismatch,
            None => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum AacProbeStatusDto {
    Pending,
    Invalid,
    Ready,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AacFrontPairDto {
    pub frequency_index: i32,
    pub first_sce_tag: i32,
    pub second_sce_tag: i32,
}

impl AacFrontPairDto {
    pub(super) fn new(frequency_index: u8, [first_sce_tag, second_sce_tag]: [u8; 2]) -> Self {
        Self {
            frequency_index: i32::from(frequency_index),
            first_sce_tag: i32::from(first_sce_tag),
            second_sce_tag: i32::from(second_sce_tag),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AacFramePresentationDto {
    pub status: AacProbeStatusDto,
    pub configuration: Option<AdtsConfigurationDto>,
    pub dual_mono: Option<bool>,
    pub front_pair: Option<AacFrontPairDto>,
    pub element_order: Option<i32>,
    pub has_program_config: bool,
    pub fixed_adts_configuration: bool,
    pub verified_program_config: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdtsConfigurationDto {
    pub mpeg_id: i32,
    pub profile: i32,
    pub sampling_frequency_index: i32,
    pub channel_configuration: i32,
}

impl AdtsConfigurationDto {
    pub fn from_fields(
        mpeg_id: i32,
        profile: i32,
        sampling_frequency_index: i32,
        channel_configuration: i32,
    ) -> Option<Self> {
        ((0..=1).contains(&mpeg_id)
            && (0..=3).contains(&profile)
            && (0..13).contains(&sampling_frequency_index)
            && (0..=7).contains(&channel_configuration))
        .then_some(Self {
            mpeg_id,
            profile,
            sampling_frequency_index,
            channel_configuration,
        })
    }
}

impl AacFramePresentationDto {
    pub fn unresolved(status: AacProbeStatusDto) -> Self {
        Self {
            status,
            configuration: None,
            dual_mono: None,
            front_pair: None,
            element_order: None,
            has_program_config: false,
            fixed_adts_configuration: false,
            verified_program_config: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AacAdtsConfigurationDto {
    pub audio_object_type: i32,
    pub sampling_frequency: i32,
    pub extension_sampling_frequency: Option<i32>,
    pub channel_configuration: i32,
    pub channel_count: i32,
    pub audio_specific_config_hex: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AacConfigurationProbeDto {
    pub status: AacProbeStatusDto,
    pub reason: Option<String>,
    pub configuration: Option<AacAdtsConfigurationDto>,
    pub disproved: bool,
    pub unsupported_frame: bool,
}

impl From<AacAdtsConfiguration> for AacAdtsConfigurationDto {
    fn from(value: AacAdtsConfiguration) -> Self {
        Self {
            audio_object_type: i32::from(value.audio_object_type),
            sampling_frequency: value.sampling_frequency as i32,
            extension_sampling_frequency: value
                .extension_sampling_frequency
                .map(|item| item as i32),
            channel_configuration: i32::from(value.channel_configuration),
            channel_count: i32::from(value.channel_count),
            audio_specific_config_hex: value.audio_specific_config_hex,
        }
    }
}

impl From<AacConfigurationProbe> for AacConfigurationProbeDto {
    fn from(value: AacConfigurationProbe) -> Self {
        match value {
            AacConfigurationProbe::Pending => Self {
                status: AacProbeStatusDto::Pending,
                reason: None,
                configuration: None,
                disproved: false,
                unsupported_frame: false,
            },
            AacConfigurationProbe::Invalid { reason } => Self {
                status: AacProbeStatusDto::Invalid,
                reason: Some(reason.to_string()),
                configuration: None,
                disproved: false,
                unsupported_frame: false,
            },
            AacConfigurationProbe::Disproved { reason } => Self {
                status: AacProbeStatusDto::Invalid,
                reason: Some(reason.to_string()),
                configuration: None,
                disproved: true,
                unsupported_frame: false,
            },
            AacConfigurationProbe::UnsupportedFrame { reason } => Self {
                status: AacProbeStatusDto::Invalid,
                reason: Some(reason.to_string()),
                configuration: None,
                disproved: false,
                unsupported_frame: true,
            },
            AacConfigurationProbe::Ready { configuration } => Self {
                status: AacProbeStatusDto::Ready,
                reason: None,
                configuration: Some(configuration.into()),
                disproved: false,
                unsupported_frame: false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_dto_preserves_probe_variants_without_json_contract() {
        assert_eq!(
            AacConfigurationProbeDto::from(AacConfigurationProbe::Pending),
            AacConfigurationProbeDto {
                status: AacProbeStatusDto::Pending,
                reason: None,
                configuration: None,
                disproved: false,
                unsupported_frame: false,
            }
        );

        let invalid =
            AacConfigurationProbeDto::from(AacConfigurationProbe::Invalid { reason: "invalid" });
        assert_eq!(invalid.status, AacProbeStatusDto::Invalid);
        assert_eq!(invalid.reason.as_deref(), Some("invalid"));
        assert!(invalid.configuration.is_none());
        assert!(!invalid.disproved);
        assert!(!invalid.unsupported_frame);

        let disproved = AacConfigurationProbeDto::from(AacConfigurationProbe::Disproved {
            reason: "structural",
        });
        assert_eq!(disproved.status, AacProbeStatusDto::Invalid);
        assert!(disproved.disproved);
        assert!(!disproved.unsupported_frame);

        let unsupported = AacConfigurationProbeDto::from(AacConfigurationProbe::UnsupportedFrame {
            reason: "unsupported frame",
        });
        assert_eq!(unsupported.status, AacProbeStatusDto::Invalid);
        assert!(!unsupported.disproved);
        assert!(unsupported.unsupported_frame);

        let ready = AacConfigurationProbeDto::from(AacConfigurationProbe::Ready {
            configuration: AacAdtsConfiguration {
                audio_object_type: 2,
                sampling_frequency: 48_000,
                extension_sampling_frequency: None,
                channel_configuration: 2,
                channel_count: 2,
                audio_specific_config_hex: "1190".to_string(),
            },
        });
        assert_eq!(ready.status, AacProbeStatusDto::Ready);
        assert!(ready.reason.is_none());
        assert_eq!(ready.configuration.expect("configuration").channel_count, 2);
    }
}
