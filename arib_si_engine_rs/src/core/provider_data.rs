use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const PROGRAM_SCHEMA_VERSION: i64 = 2;
const PROGRAM_REQUEST_SCHEMA_VERSION: i64 = 1;
const PROGRAM_SCHEMA_NAME: &str = "maleicacid.tv.program";
const CHANNEL_SCHEMA_NAME: &str = "maleicacid.tv.channel";
const PROGRAM_REQUEST_SCHEMA_NAME: &str = "maleicacid.tv.programRequest";
const CHANNEL_REQUEST_SCHEMA_NAME: &str = "maleicacid.tv.channelRequest";
pub const CHANNEL_SCHEMA_VERSION: i64 = 1;
const SOFT_LIMIT_BYTES: usize = 16 * 1024;
const HARD_LIMIT_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderDataResult {
    pub success: bool,
    pub description_merge: Option<serde_json::Value>,
    pub json: String,
    pub schema_version: i64,
    pub truncated: bool,
    pub diagnostics_dropped_count: i64,
    pub error_code: String,
    pub error_message: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProgramKeyResult {
    pub original_network_id: i64,
    pub transport_stream_id: i64,
    pub service_id: i64,
    pub event_id: i64,
    pub key: String,
    pub table_id: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProgramKeyV1 {
    kind: String,
    original_network_id: i64,
    transport_stream_id: i64,
    service_id: i64,
    event_id: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ServiceKeyV1 {
    original_network_id: i64,
    transport_stream_id: i64,
    service_id: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TimingV1 {
    start_utc_millis: i64,
    duration_millis: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProgramRequestTimingV1 {
    start_utc_millis: i64,
    duration_millis: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SourceV1 {
    pid: i64,
    table_id: i64,
    version: i64,
    section_number: i64,
    last_section_number: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScheduleLanguageObservationV1 {
    cycle: i64,
    present: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScheduleDetailSourceV2 {
    pid: i64,
    table_id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    section_number: Option<i64>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    known_present_languages: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    language_overrides: BTreeMap<String, Option<ScheduleLanguageObservationV1>>,
}

impl ScheduleDetailSourceV2 {
    fn is_valid(&self) -> bool {
        (0..=8191).contains(&self.pid)
            && matches!(self.table_id, 0x58..=0x5f | 0x68..=0x6f)
            && self
                .section_number
                .map_or(true, |section| (0..=255).contains(&section))
    }

    fn same_family(&self, previous: &Self) -> bool {
        self.pid == previous.pid && self.table_id >> 4 == previous.table_id >> 4
    }

    fn coverage_key(&self) -> String {
        format!("{}:{:x}", self.pid, self.table_id >> 4)
    }

    fn cycle(&self) -> Option<i64> {
        // 同一放送回の掲載周期は日欄とtable_idから比較できる。
        self.section_number
            .map(|section| -(self.table_id & 7) * 4 - section / 64)
    }

    fn may_update_cycle(&self, previous_cycle: i64, table_complete: bool) -> bool {
        match self.cycle() {
            Some(current) if current != previous_cycle => current > previous_cycle,
            // 新旧を確定できない場合は既存値を保持し、次の完全表で再構成する。
            _ => table_complete,
        }
    }

    fn may_update(&self, previous: &Self, table_complete: bool) -> bool {
        if self.same_family(previous) {
            if let Some(cycle) = previous.cycle() {
                return self.may_update_cycle(cycle, table_complete);
            }
        }
        table_complete
    }

    fn confirmed_language(&self, language: &str) -> Option<ScheduleLanguageObservationV1> {
        if let Some(observation) = self.language_overrides.get(language) {
            return *observation;
        }
        Some(ScheduleLanguageObservationV1 {
            cycle: self.cycle()?,
            present: self.known_present_languages.contains(language),
        })
    }

    fn merge_coverage(&mut self, incoming: &Self) {
        // 完全表の基準周期を更新し、その周期と異なる言語の確定事実だけを例外として残す。
        let basis = if incoming
            .cycle()
            .is_some_and(|cycle| self.cycle().map_or(true, |current| cycle >= current))
        {
            incoming
        } else {
            &*self
        };
        let mut merged = Self {
            pid: basis.pid,
            table_id: basis.table_id,
            section_number: basis.section_number,
            known_present_languages: BTreeSet::new(),
            language_overrides: BTreeMap::new(),
        };
        let languages: BTreeSet<_> = self
            .known_present_languages
            .iter()
            .chain(self.language_overrides.keys())
            .chain(incoming.known_present_languages.iter())
            .chain(incoming.language_overrides.keys())
            .collect();
        for language in languages {
            let previous = self.confirmed_language(language);
            let latest = incoming
                .confirmed_language(language)
                .filter(|fact| previous.map_or(true, |prior| fact.cycle >= prior.cycle))
                .or(previous);
            match (merged.cycle(), latest) {
                (Some(basis_cycle), Some(fact)) if basis_cycle == fact.cycle => {
                    if fact.present {
                        merged.known_present_languages.insert(language.clone());
                    }
                }
                (None, None) => {}
                _ => {
                    merged.language_overrides.insert(language.clone(), latest);
                }
            }
        }
        *self = merged;
    }

    fn valid_coverage(&self) -> bool {
        if !self.known_present_languages.iter().all(|language| {
            valid_iso639(language) && !self.language_overrides.contains_key(language)
        }) {
            return false;
        }
        let basis = self.cycle();
        if basis.is_none()
            && (!self.known_present_languages.is_empty() || self.language_overrides.is_empty())
        {
            return false;
        }
        self.language_overrides.iter().all(|(language, fact)| {
            valid_iso639(language)
                && match (basis, fact) {
                    (None, Some(fact)) => fact.present && (-31..=0).contains(&fact.cycle),
                    (None, None) => false,
                    (Some(_), None) => true,
                    (Some(basis), Some(fact)) => {
                        (-31..=0).contains(&fact.cycle)
                            && fact.cycle != basis
                            && (fact.present || fact.cycle < basis)
                    }
                }
        })
    }
}

impl From<&SourceV1> for ScheduleDetailSourceV2 {
    fn from(source: &SourceV1) -> Self {
        Self {
            pid: source.pid,
            table_id: source.table_id,
            section_number: Some(source.section_number),
            known_present_languages: BTreeSet::new(),
            language_overrides: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DetailCandidateV1 {
    extended_texts: Vec<ExtendedTextV1>,
    extended_items: Vec<ExtendedItemV1>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScheduleDetailObservationV1 {
    pid: i64,
    table_id: i64,
    #[serde(default)]
    section_number: Option<i64>,
    complete: bool,
    #[serde(default)]
    language_coverage_incomplete: bool,
    table_complete: bool,
    descriptors: DetailCandidateV1,
    #[serde(skip)]
    languages: BTreeSet<String>,
    #[serde(skip)]
    present_languages: BTreeSet<String>,
    #[serde(default)]
    incomplete_languages: BTreeSet<String>,
}

impl ScheduleDetailObservationV1 {
    fn source(&self) -> ScheduleDetailSourceV2 {
        ScheduleDetailSourceV2 {
            pid: self.pid,
            table_id: self.table_id,
            section_number: self.section_number,
            known_present_languages: BTreeSet::new(),
            language_overrides: BTreeMap::new(),
        }
    }

    fn incomplete(&self, language: &str) -> bool {
        !self.complete || self.incomplete_languages.contains(language)
    }

    fn can_confirm_absence(&self) -> bool {
        self.table_complete && self.complete && !self.language_coverage_incomplete
    }

    fn replaces(&self, previous: &ScheduleDetailSourceV2, language: &str) -> bool {
        let source = self.source();
        self.can_confirm_absence()
            && !self.incomplete(language)
            && !self.present_languages.contains(language)
            && source.same_family(previous)
            && source.may_update(previous, true)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CasV1 {
    requires_cas: bool,
    source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CasFactsV1 {
    pmt_pid: Option<i64>,
    pub(crate) parse_status: String,
    sdt_free_ca_mode: Option<bool>,
    descriptors: Vec<CaBasisV1>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CaBasisV1 {
    scope: String,
    es_pid: Option<i64>,
    ca_system_id: i64,
    ca_pid: i64,
    pub(crate) raw_descriptor_hex: String,
}

impl From<&crate::service_discovery::ServiceSemanticFacts> for CasFactsV1 {
    fn from(facts: &crate::service_discovery::ServiceSemanticFacts) -> Self {
        let basis = |descriptor: &crate::ca_descriptor::CaDescriptor,
                     scope: &str,
                     es_pid: Option<u16>| CaBasisV1 {
            scope: scope.to_string(),
            es_pid: es_pid.map(i64::from),
            ca_system_id: i64::from(descriptor.ca_system_id),
            ca_pid: i64::from(descriptor.ca_pid),
            raw_descriptor_hex: crate::ca_descriptor::hex_prefix(
                &descriptor.raw_descriptor,
                descriptor.raw_descriptor.len(),
            ),
        };
        let mut descriptors = facts
            .program_ca_descriptors
            .iter()
            .map(|descriptor| basis(descriptor, "PROGRAM", None))
            .collect::<Vec<_>>();
        for group in &facts.es_ca_descriptors {
            descriptors.extend(
                group
                    .descriptors
                    .iter()
                    .map(|descriptor| basis(descriptor, "ES", Some(group.elementary_pid))),
            );
        }
        Self {
            pmt_pid: facts.pmt_pid.map(i64::from),
            parse_status: if !facts.pmt_parsed {
                "PMT_UNRESOLVED"
            } else if !facts.ca_descriptors_resolved {
                "CA_UNRESOLVED"
            } else {
                "OK"
            }
            .to_string(),
            sdt_free_ca_mode: facts.free_ca_mode,
            descriptors,
        }
    }
}

pub fn serialize_cas_facts_json<S: serde::Serializer>(
    facts: &CasFactsV1,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let json = serde_json::to_string(facts).map_err(serde::ser::Error::custom)?;
    serializer.serialize_str(&json)
}

fn valid_cas_facts(facts: &Option<CasFactsV1>, requires_cas: bool) -> bool {
    validate_cas_facts(facts, requires_cas).is_ok()
}

fn validate_cas_facts(facts: &Option<CasFactsV1>, requires_cas: bool) -> Result<(), &'static str> {
    let Some(facts) = facts else {
        return Ok(());
    };
    require_valid(
        facts
            .pmt_pid
            .map(|pid| (0..=8191).contains(&pid))
            .unwrap_or(true),
        "casFacts.pmtPid",
    )?;
    require_valid(
        matches!(
            facts.parse_status.as_str(),
            "OK" | "PMT_UNRESOLVED" | "CA_UNRESOLVED"
        ),
        "casFacts.parseStatus",
    )?;
    require_valid(
        facts.parse_status != "OK" || facts.pmt_pid.is_some(),
        "casFacts.missingPmtPid",
    )?;
    // 全ESの一覧を持たない保存形式では、PROGRAM指定の実効性を再計算しない。
    // 全ESの明示clearによってPROGRAM ECMが無効でも、raw記述子は保持する。
    require_valid(
        !requires_cas
            || facts
                .descriptors
                .iter()
                .any(|descriptor| descriptor.ca_pid != 0x1fff),
        "casFacts.requiresCasMismatch",
    )?;
    require_valid(
        requires_cas
            || facts
                .descriptors
                .iter()
                .all(|descriptor| descriptor.scope != "ES" || descriptor.ca_pid == 0x1fff),
        "casFacts.requiresCasMismatch",
    )?;
    require_valid(
        facts.descriptors.iter().all(|descriptor| {
            let scope_valid = match descriptor.scope.as_str() {
                "PROGRAM" => descriptor.es_pid.is_none(),
                "ES" => descriptor
                    .es_pid
                    .map(|pid| (0..=8191).contains(&pid))
                    .unwrap_or(false),
                _ => false,
            };
            scope_valid
                && in_u16(descriptor.ca_system_id)
                && (0..=8191).contains(&descriptor.ca_pid)
                && valid_hex(&descriptor.raw_descriptor_hex)
                && descriptor.raw_descriptor_hex.len() <= 514
        }),
        "casFacts.descriptors.invalid",
    )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RatingV1 {
    pub(crate) country_code: String,
    pub(crate) raw_rating_byte: i64,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GenreV1 {
    level1: i64,
    level2: i64,
    user_nibble: i64,
    arib_name: String,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SeriesV1 {
    series_id: i64,
    repeat_label: i64,
    program_pattern: i64,
    expire_date_valid: bool,
    expire_date: Option<i64>,
    episode_number: i64,
    last_episode_number: i64,
    name: Option<String>,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FreeCaModeV1 {
    raw: i64,
    scrambled: bool,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ShortEventV1 {
    language_code: String,
    title: String,
    text: String,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExtendedTextV1 {
    language_code: String,
    text: String,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExtendedItemV1 {
    language_code: String,
    description: String,
    text: String,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EventGroupReferenceV1 {
    service_id: i64,
    event_id: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OtherNetworkEventReferenceV1 {
    original_network_id: i64,
    transport_stream_id: i64,
    service_id: i64,
    event_id: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EventGroupV1 {
    group_type: i64,
    events: Vec<EventGroupReferenceV1>,
    other_network_events: Vec<OtherNetworkEventReferenceV1>,
    private_data_hex: String,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LinkageV1 {
    transport_stream_id: i64,
    original_network_id: i64,
    service_id: i64,
    linkage_type: i64,
    private_data_prefix_hex: String,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SectionScopeV1 {
    pub(crate) pid: Option<i64>,
    pub(crate) table_id: Option<i64>,
    pub(crate) table_id_extension: Option<i64>,
    pub(crate) version: Option<i64>,
    pub(crate) section_number: Option<i64>,
    pub(crate) original_network_id: Option<i64>,
    pub(crate) transport_stream_id: Option<i64>,
    pub(crate) service_id: Option<i64>,
    pub(crate) event_id: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DescriptorScopeV1 {
    pub(crate) tag: i64,
    pub(crate) name: Option<String>,
    pub(crate) offset: i64,
    pub(crate) declared_length: i64,
    pub(crate) actual_remaining_length: i64,
    pub(crate) parse_status: String,
    pub(crate) raw_prefix_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DescriptorDiagnosticV1 {
    pub(crate) schema: String,
    pub(crate) schema_version: i64,
    pub(crate) severity: String,
    pub(crate) code: String,
    pub(crate) scope: SectionScopeV1,
    pub(crate) descriptor: DescriptorScopeV1,
    pub(crate) message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VideoComponentV1 {
    es_pid: Option<i64>,
    stream_type: Option<i64>,
    #[serde(default)]
    stream_content: Option<i64>,
    component_tag: Option<i64>,
    component_type: Option<i64>,
    codec: Option<String>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    text: Option<String>,
    resolution: Option<String>,
    scan: Option<String>,
    aspect: Option<String>,
    profile_level: Option<String>,
    source_descriptor: Option<String>,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AudioComponentV1 {
    es_pid: Option<i64>,
    stream_type: Option<i64>,
    #[serde(default)]
    stream_content: Option<i64>,
    component_tag: Option<i64>,
    component_type: Option<i64>,
    codec: Option<String>,
    language: Option<String>,
    second_language: Option<String>,
    channel_configuration: Option<String>,
    #[serde(default)]
    simulcast_group_tag: Option<i64>,
    #[serde(default)]
    sampling_rate: Option<i64>,
    sampling_info: Option<String>,
    #[serde(default)]
    text: Option<String>,
    source_descriptor: Option<String>,
    #[serde(default)]
    main: Option<bool>,
    #[serde(default)]
    multi_lingual: Option<bool>,
    #[serde(default)]
    quality_indicator: Option<i64>,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubtitleComponentV1 {
    es_pid: Option<i64>,
    component_tag: Option<i64>,
    data_component_id: Option<i64>,
    caption_dmf: Option<i64>,
    caption_timing: Option<i64>,
    automatic_presentation_on_reception: Option<bool>,
    language: Option<String>,
    caption_service_kind: String,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DataComponentV1 {
    es_pid: Option<i64>,
    component_tag: Option<i64>,
    data_component_id: Option<i64>,
    component_type: Option<i64>,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ComponentsV1 {
    video: Vec<VideoComponentV1>,
    audio: Vec<AudioComponentV1>,
    subtitle: Vec<SubtitleComponentV1>,
    data: Vec<DataComponentV1>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RawDescriptorV1 {
    pub(crate) tag: i64,
    pub(crate) raw_descriptor_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ParentalRatingDescriptorV1 {
    pub(crate) entries: Vec<RatingV1>,
    pub(crate) raw_descriptor_hex: String,
    pub(crate) parse_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DescriptorFactsV1 {
    pub(crate) parental_rating_descriptors: Vec<ParentalRatingDescriptorV1>,
    pub(crate) unknown_descriptors: Vec<RawDescriptorV1>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DiagnosticItemV1 {
    code: String,
    message: String,
    severity: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawProviderDataExtensionV1 {
    key: String,
    value: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DiagnosticsV1 {
    #[serde(skip_serializing_if = "Option::is_none")]
    descriptor_facts: Option<DescriptorFactsV1>,
    descriptor_diagnostics: Vec<DescriptorDiagnosticV1>,
    publish_diagnostics: Vec<DiagnosticItemV1>,
    parser_diagnostics: Vec<DiagnosticItemV1>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    raw_provider_data_extensions: Vec<RawProviderDataExtensionV1>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_hard_limit_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_soft_limit_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_dropped_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_dropped_counts: Option<BTreeMap<String, i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_data_detail_drops: Option<BTreeMap<String, BTreeMap<String, i64>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_original_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_final_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_truncation_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    malformed_ca_descriptor_count: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgramProviderDataV2 {
    schema: String,
    schema_version: i64,
    program_key: ProgramKeyV1,
    timing: TimingV1,
    source: SourceV1,
    cas: CasV1,
    #[serde(default)]
    cas_facts: Option<CasFactsV1>,
    ratings: Vec<RatingV1>,
    genres: Vec<GenreV1>,
    series: Option<SeriesV1>,
    event_groups: Vec<EventGroupV1>,
    linkage: Vec<LinkageV1>,
    free_ca_mode: Option<FreeCaModeV1>,
    short_events: Vec<ShortEventV1>,
    extended_texts: Vec<ExtendedTextV1>,
    extended_items: Vec<ExtendedItemV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule_detail_sources: Option<BTreeMap<String, ScheduleDetailSourceV2>>,
    components: ComponentsV1,
    diagnostics: DiagnosticsV1,
    #[serde(default, flatten)]
    extensions: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProgramRequestDiagnosticsV1 {
    descriptor_diagnostics_canonical_json: String,
    descriptor_facts_canonical_json: Option<String>,
    publish_diagnostics: Vec<DiagnosticItemV1>,
    parser_diagnostics: Vec<DiagnosticItemV1>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProgramProviderDataRequestV1 {
    #[serde(default)]
    update_only_extended: bool,
    #[serde(default)]
    retain_missing_short_events: bool,
    schema: String,
    schema_version: i64,
    program_key: ProgramKeyV1,
    timing: ProgramRequestTimingV1,
    source: SourceV1,
    cas: CasV1,
    cas_facts_canonical_json: Option<String>,
    ratings: Vec<RatingV1>,
    genres: Vec<GenreV1>,
    series: Option<SeriesV1>,
    series_candidates_canonical_json: Option<String>,
    event_groups: Vec<EventGroupV1>,
    linkage: Vec<LinkageV1>,
    free_ca_mode: Option<FreeCaModeV1>,
    short_events: Vec<ShortEventV1>,
    extended_texts: Vec<ExtendedTextV1>,
    extended_items: Vec<ExtendedItemV1>,
    #[serde(default)]
    observed_schedule_details: Vec<ScheduleDetailObservationV1>,
    components: ComponentsV1,
    diagnostics: ProgramRequestDiagnosticsV1,
    #[serde(default)]
    malformed_ca_descriptor_count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChannelTuneV1 {
    delivery_system: String,
    frequency_hz: i64,
    stream_id: Option<i64>,
    stream_id_type: String,
    physical_channel: Option<i64>,
    satellite_band: Option<String>,
    remote_control_key_id: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChannelRequestTuneV1 {
    delivery_system: String,
    frequency_hz: i64,
    stream_id: Option<i64>,
    stream_id_type: String,
    physical_channel: Option<i64>,
    satellite_band: Option<String>,
    remote_control_key_id: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChannelCasV1 {
    requires_cas: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChannelDiagnosticsV1 {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    raw_provider_data_extensions: Vec<RawProviderDataExtensionV1>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_hard_limit_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_soft_limit_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_dropped_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_dropped_counts: Option<BTreeMap<String, i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_original_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_final_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_data_truncation_code: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelProviderDataV1 {
    schema: String,
    schema_version: i64,
    service_key: ServiceKeyV1,
    tune: ChannelTuneV1,
    cas: ChannelCasV1,
    #[serde(default)]
    cas_facts: Option<CasFactsV1>,
    diagnostics: ChannelDiagnosticsV1,
    #[serde(default, flatten)]
    extensions: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelRequestDiagnosticsV1 {}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChannelProviderDataRequestV1 {
    schema: String,
    schema_version: i64,
    service_key: ServiceKeyV1,
    tune: ChannelRequestTuneV1,
    cas: ChannelCasV1,
    cas_facts_canonical_json: Option<String>,
    diagnostics: ChannelRequestDiagnosticsV1,
}

pub fn build_program_key(onid: i32, tsid: i32, sid: i32, event_id: i32) -> String {
    serde_json::to_string(&ProgramKeyV1 {
        kind: "arib-event-v1".to_string(),
        original_network_id: i64::from(onid),
        transport_stream_id: i64::from(tsid),
        service_id: i64::from(sid),
        event_id: i64::from(event_id),
    })
    .unwrap_or_default()
}

pub fn build_program_provider_data(
    request_json: &str,
    existing: Option<&[u8]>,
) -> ProviderDataResult {
    let mut request = match serde_json::from_str::<ProgramProviderDataRequestV1>(request_json) {
        Ok(request) => request,
        Err(err) => {
            return failure_result(
                "PROGRAM_REQUEST_PARSE_FAILED",
                format!("Program provider-data request JSONの解析に失敗しました: {err}"),
                PROGRAM_SCHEMA_VERSION,
            )
        }
    };
    let existing = match existing {
        Some(bytes) => match serde_json::from_slice::<ProgramProviderDataV2>(bytes) {
            Ok(data) => Some(data),
            Err(err) => {
                return failure_result(
                    "PROGRAM_REQUEST_INVALID",
                    format!("保存済み番組BLOBの解析に失敗しました: {err}"),
                    PROGRAM_SCHEMA_VERSION,
                )
            }
        },
        None => None,
    };
    let update_only_extended = request.update_only_extended;
    let retain_missing_short_events = request.retain_missing_short_events;
    let mut observed_schedule = std::mem::take(&mut request.observed_schedule_details);
    let mut describe = !observed_schedule.is_empty();
    let Some(coverage) = select_detail_candidates(&mut request, &mut observed_schedule) else {
        return failure_result(
            "PROGRAM_REQUEST_PARSE_FAILED",
            "番組詳細の観測が不正です".to_string(),
            PROGRAM_SCHEMA_VERSION,
        );
    };
    let mut data = match program_data_from_request(request) {
        Ok(data) => data,
        Err(reason) => {
            return failure_result(
                "PROGRAM_REQUEST_INVALID",
                format!(
                    "Program provider-data requestがschema v1の不変条件を満たしません: {reason}"
                ),
                PROGRAM_SCHEMA_VERSION,
            )
        }
    };
    register_schedule_detail_sources(&mut data, &observed_schedule, coverage);
    let mut retained_display = None;
    let mut retained_unknown_display = false;
    if let Some(previous) = existing {
        let Some(mut previous) = normalize_program_extensions(previous).filter(|previous| {
            valid_program_provider_data(previous) && previous.program_key == data.program_key
        }) else {
            return failure_result(
                "PROGRAM_REQUEST_INVALID",
                "保存済みの番組情報が不正か、番組キーが一致しません".to_string(),
                PROGRAM_SCHEMA_VERSION,
            );
        };
        let previous_source = ScheduleDetailSourceV2::from(&previous.source);
        if previous.schedule_detail_sources.is_none() && previous_source.is_valid() {
            // 詳細出所が未記録で行そのものが拡張scheduleなら、保存済み詳細の出所が分かる。
            previous.schedule_detail_sources = Some(
                detail_languages(&previous)
                    .into_iter()
                    .map(|language| (language, previous_source.clone()))
                    .collect(),
            );
        }
        let updated_languages =
            updated_detail_languages(&mut data, Some(&previous), &observed_schedule);
        let legacy_detail_drops = previous
            .diagnostics
            .provider_data_detail_drops
            .as_ref()
            .map_or(true, |drops| drops.contains_key(""));
        let previous_display = if legacy_detail_drops {
            // 詳細言語別の欠落内訳がない保存行では短形式がなければ日本語を優先する。
            // 空の本文も保存上限で本文を失った言語の手掛かりになる。
            previous
                .short_events
                .first()
                .map(|text| text.language_code.as_str())
                .or_else(|| {
                    previous
                        .extended_texts
                        .iter()
                        .find(|text| text.language_code == "jpn")
                        .or_else(|| previous.extended_texts.first())
                        .map(|text| text.language_code.as_str())
                })
                .or_else(|| {
                    previous
                        .extended_items
                        .first()
                        .map(|item| item.language_code.as_str())
                })
        } else {
            description_language(&previous)
        }
        .map(str::to_owned);
        describe |= !updated_languages.is_empty() || previous_display.is_some();
        let mut detail_drops = previous
            .diagnostics
            .provider_data_detail_drops
            .take()
            .unwrap_or_default();
        let unknown_legacy_detail_loss = previous_display.is_none()
            && (detail_drops.contains_key("")
                || (legacy_detail_drops
                    && previous
                        .diagnostics
                        .provider_data_dropped_counts
                        .as_ref()
                        .is_some_and(|counts| counts.contains_key("extendedItems"))));
        describe |= detail_drops.keys().any(|language| valid_iso639(language));
        detail_drops
            .retain(|language, _| valid_iso639(language) && !updated_languages.contains(language));
        if let Some(language) =
            previous_display.filter(|language| !updated_languages.contains(language))
        {
            // 現行v2行で詳細の欠落先が不明なら、既存長文列を保持する判断にだけ使う。
            let legacy_drops = previous
                .diagnostics
                .provider_data_dropped_counts
                .as_ref()
                .is_some_and(|counts| {
                    counts.contains_key("extendedItems")
                        || (counts.contains_key("longTextUtf8Bytes")
                            && legacy_extended_text_may_be_shortened(&previous, &language))
                });
            if detail_drops.contains_key(&language) || (legacy_detail_drops && legacy_drops) {
                detail_drops.entry(language.clone()).or_default();
                retained_display = Some(language);
            }
        }
        let retain_short_events = retain_missing_short_events
            && data.short_events.is_empty()
            && !previous.short_events.is_empty();
        previous
            .extended_texts
            .retain(|text| !updated_languages.contains(text.language_code.as_str()));
        previous
            .extended_items
            .retain(|item| !updated_languages.contains(item.language_code.as_str()));
        data.extended_texts.extend(previous.extended_texts);
        data.extended_items.extend(previous.extended_items);
        if update_only_extended {
            previous.extended_texts = data.extended_texts;
            previous.extended_items = data.extended_items;
            previous.schedule_detail_sources = data.schedule_detail_sources;
            data = previous;
        } else if retain_short_events {
            // 同じ放送回の部分更新では、標準列と同じ短形式の言語選択を保持する。
            data.short_events = previous.short_events;
        }
        if unknown_legacy_detail_loss
            && updated_languages.is_empty()
            && data.short_events.is_empty()
            && data.extended_texts.is_empty()
            && data.extended_items.is_empty()
        {
            retained_unknown_display = true;
            detail_drops.entry(String::new()).or_default();
        }
        for counts in detail_drops.values_mut() {
            // 未更新言語の欠落の有無だけを保持し、件数・バイト数は今回の切詰め分から求める。
            counts.clear();
        }
        data.diagnostics.provider_data_dropped_counts = None;
        data.diagnostics.provider_data_detail_drops =
            (!detail_drops.is_empty()).then_some(detail_drops);
        // 更新前の非切詰めサイズは、統合後の内容には対応しない。
        data.diagnostics.provider_data_original_bytes = None;
    } else {
        updated_detail_languages(&mut data, None, &observed_schedule);
    }
    order_extended_details(&mut data);
    let display_language = description_language(&data);
    let retain_existing_description = retained_unknown_display
        || (retained_display.is_some() && retained_display.as_deref() == display_language);
    let description_merge = (retain_existing_description
        || !data.extended_texts.is_empty()
        || !data.extended_items.is_empty()
        || describe)
        .then(|| {
            serde_json::json!({
                "shortLanguage": data.short_events.first().map(|text| &text.language_code),
                "extendedTexts": data.extended_texts,
                "extendedItems": data.extended_items,
                "supplements": description_supplement_facts(&data),
                "retainExistingDescription": retain_existing_description,
            })
        });
    if data.extended_texts.is_empty()
        && data.extended_items.is_empty()
        && data
            .schedule_detail_sources
            .as_ref()
            .is_some_and(BTreeMap::is_empty)
    {
        data.schedule_detail_sources = None;
    }
    let mut result = finalize_program(data);
    if result.success {
        result.description_merge = description_merge;
    }
    result
}

fn detail_language_rank<'a>(
    sources: Option<&BTreeMap<String, ScheduleDetailSourceV2>>,
    language: &'a str,
) -> (std::cmp::Reverse<(bool, Option<i64>)>, &'a str) {
    let source = sources.and_then(|sources| sources.get(language));
    (
        std::cmp::Reverse((
            source.is_some(),
            source.and_then(ScheduleDetailSourceV2::cycle),
        )),
        language,
    )
}

fn order_extended_details(data: &mut ProgramProviderDataV2) {
    let sources = data.schedule_detail_sources.as_ref();
    // 詳細本文と項目の順序を受信順から切り離し、同じ言語内の項目順は保つ。
    let compare = |left: &str, right: &str| {
        detail_language_rank(sources, left).cmp(&detail_language_rank(sources, right))
    };
    data.extended_texts
        .sort_by(|left, right| compare(&left.language_code, &right.language_code));
    data.extended_items
        .sort_by(|left, right| compare(&left.language_code, &right.language_code));
}

fn description_language(data: &ProgramProviderDataV2) -> Option<&str> {
    data.short_events
        .first()
        .map(|text| text.language_code.as_str())
        .or_else(|| {
            data.extended_texts
                .first()
                .map(|text| text.language_code.as_str())
        })
        .or_else(|| {
            let stored_items = data
                .extended_items
                .iter()
                .map(|item| item.language_code.as_str());
            let omitted_items = data
                .diagnostics
                .provider_data_detail_drops
                .iter()
                .flat_map(BTreeMap::keys)
                .map(String::as_str)
                .filter(|language| valid_iso639(language));
            // 標準列にだけ残った項目も、保存できた項目と同じ順位で比較する。
            let sources = data.schedule_detail_sources.as_ref();
            stored_items
                .chain(omitted_items)
                .min_by_key(|language| detail_language_rank(sources, language))
        })
}

fn legacy_extended_text_may_be_shortened(data: &ProgramProviderDataV2, language: &str) -> bool {
    // 現行v2では後ろの拡張本文を空にしてから前の本文へ進む。最後の空でない本文より前は完全。
    let texts = &data.extended_texts;
    let first_possible = texts
        .iter()
        .rposition(|text| !text.text.is_empty())
        .unwrap_or(0);
    texts[first_possible..]
        .iter()
        .any(|text| text.language_code == language)
}

fn detail_languages(data: &ProgramProviderDataV2) -> BTreeSet<String> {
    data.extended_texts
        .iter()
        .map(|text| text.language_code.clone())
        .chain(
            data.extended_items
                .iter()
                .map(|item| item.language_code.clone()),
        )
        .collect()
}

fn select_detail_candidates(
    request: &mut ProgramProviderDataRequestV1,
    observed: &mut Vec<ScheduleDetailObservationV1>,
) -> Option<BTreeMap<String, ScheduleDetailSourceV2>> {
    if observed.is_empty() {
        return Some(BTreeMap::new());
    }
    if observed.iter().any(|observation| {
        !(0..=8191).contains(&observation.pid)
            || !(0x4e..=0x6f).contains(&observation.table_id)
            || !observation
                .section_number
                .is_some_and(|section| (0..=255).contains(&section))
    }) || !request.extended_texts.is_empty()
        || !request.extended_items.is_empty()
    {
        return None;
    }

    for observation in observed.iter_mut() {
        let candidate = &observation.descriptors;
        observation.present_languages = candidate
            .extended_texts
            .iter()
            .map(|text| text.language_code.clone())
            .chain(
                candidate
                    .extended_items
                    .iter()
                    .map(|item| item.language_code.clone()),
            )
            .collect();
    }
    let coverage = schedule_coverage(observed);
    observed.sort_by_key(|observation| {
        let source = observation.source();
        (
            source.is_valid(),
            source.cycle().filter(|_| source.is_valid()),
            observation.table_complete,
        )
    });
    let mut selected = BTreeSet::new();
    for observation in observed.iter_mut().rev() {
        let source = observation.source();
        let candidate = std::mem::take(&mut observation.descriptors);
        let confirmed = coverage.get(&source.coverage_key());
        // 部分表と復号不能な言語は欠落を確定しない。掲載が確認できた候補を、その言語の最後の確定事実と照合する。
        let can_select = |language: &str| {
            !selected.contains(language)
                && !observation.incomplete(language)
                && confirmed
                    .and_then(|table| table.confirmed_language(language))
                    .map_or(true, |fact| {
                        source.may_update_cycle(
                            fact.cycle,
                            observation.table_complete && fact.present,
                        )
                    })
        };
        let mut chosen = BTreeSet::new();
        for text in candidate.extended_texts {
            if can_select(&text.language_code) {
                chosen.insert(text.language_code.clone());
                request.extended_texts.push(text);
            }
        }
        for item in candidate.extended_items {
            if can_select(&item.language_code) {
                chosen.insert(item.language_code.clone());
                request.extended_items.push(item);
            }
        }
        selected.extend(chosen.iter().cloned());
        observation.languages = chosen;
    }
    observed.retain(|observation| observation.source().is_valid());
    Some(coverage)
}

fn schedule_coverage(
    observed: &[ScheduleDetailObservationV1],
) -> BTreeMap<String, ScheduleDetailSourceV2> {
    let mut result = BTreeMap::<_, ScheduleDetailSourceV2>::new();
    for observation in observed {
        let source = observation.source();
        let present = &observation.present_languages;
        if !source.is_valid() || !observation.table_complete || !observation.complete {
            continue;
        }
        let Some(cycle) = source.cycle() else {
            continue;
        };
        let coverage = if observation.can_confirm_absence() {
            ScheduleDetailSourceV2 {
                known_present_languages: present
                    .difference(&observation.incomplete_languages)
                    .cloned()
                    .collect(),
                language_overrides: observation
                    .incomplete_languages
                    .iter()
                    .cloned()
                    .map(|language| (language, None))
                    .collect(),
                ..source
            }
        } else {
            let language_overrides: BTreeMap<_, _> = present
                .difference(&observation.incomplete_languages)
                .map(|language| {
                    (
                        language.clone(),
                        Some(ScheduleLanguageObservationV1 {
                            cycle,
                            present: true,
                        }),
                    )
                })
                .collect();
            if language_overrides.is_empty() {
                continue;
            }
            ScheduleDetailSourceV2 {
                section_number: None,
                language_overrides,
                ..source
            }
        };
        result
            .entry(coverage.coverage_key())
            .and_modify(|current| current.merge_coverage(&coverage))
            .or_insert(coverage);
    }
    result
}

fn register_schedule_detail_sources(
    data: &mut ProgramProviderDataV2,
    observed: &[ScheduleDetailObservationV1],
    mut sources: BTreeMap<String, ScheduleDetailSourceV2>,
) {
    for observation in observed {
        for language in &observation.languages {
            sources.insert(language.clone(), observation.source());
        }
    }
    data.schedule_detail_sources = Some(sources);
}

fn updated_detail_languages(
    incoming: &mut ProgramProviderDataV2,
    stored: Option<&ProgramProviderDataV2>,
    observed: &[ScheduleDetailObservationV1],
) -> BTreeSet<String> {
    let mut updated = detail_languages(incoming);
    let mut discard_incoming = BTreeSet::new();
    let mut preserve_stored = BTreeSet::new();
    let details = incoming
        .schedule_detail_sources
        .get_or_insert_with(BTreeMap::new);
    let complete = |source: &ScheduleDetailSourceV2, language: &str| {
        observed.iter().any(|observation| {
            observation.table_complete
                && observation.languages.contains(language)
                && observation.source() == *source
        })
    };

    if let Some(previous) = stored.and_then(|row| row.schedule_detail_sources.as_ref()) {
        details.retain(|key, source| {
            if *key == source.coverage_key() {
                return true;
            }
            let blocked = previous
                .get(&source.coverage_key())
                .and_then(|coverage| coverage.confirmed_language(key))
                .is_some_and(|confirmed| {
                    !source.may_update_cycle(confirmed.cycle, complete(source, key))
                });
            if blocked {
                discard_incoming.insert(key.clone());
                preserve_stored.insert(key.clone());
            }
            !blocked
        });

        for (key, source) in previous
            .iter()
            .filter(|(key, source)| **key == source.coverage_key())
        {
            details
                .entry(key.clone())
                .and_modify(|incoming| {
                    let mut merged = source.clone();
                    merged.merge_coverage(incoming);
                    *incoming = merged;
                })
                .or_insert_with(|| source.clone());
        }
        for (key, source) in previous
            .iter()
            .filter(|(key, source)| **key != source.coverage_key())
        {
            if details
                .get(key)
                .is_some_and(|current| current.may_update(source, complete(current, key)))
            {
                continue;
            }
            let coverage = details.get(&source.coverage_key());
            if observed.iter().any(|current| {
                current.replaces(source, key)
                    && current
                        .source()
                        .cycle()
                        .and_then(|_| coverage?.confirmed_language(key))
                        .map_or(true, |confirmed| {
                            !confirmed.present
                                && current.source().may_update_cycle(confirmed.cycle, true)
                        })
            }) {
                details.remove(key);
                preserve_stored.remove(key);
                updated.insert(key.clone());
            } else {
                details.insert(key.clone(), source.clone());
                preserve_stored.insert(key.clone());
            }
            discard_incoming.insert(key.clone());
        }
    }
    // 拡張表の未掲載は、基本表由来の詳細の受信候補と保存済み値に同じように適用する。
    let mut stored_languages = stored.map(detail_languages).unwrap_or_default();
    // 長い説明には、保存上限でBLOBから省いた言語も残り得る。
    if let Some(drops) = stored.and_then(|row| row.diagnostics.provider_data_detail_drops.as_ref())
    {
        stored_languages.extend(
            drops
                .keys()
                .filter(|language| valid_iso639(language))
                .cloned(),
        );
    }
    // 不完全な上位候補を避けて選んだ下位候補は、その言語の初回取得にだけ使う。
    // 短形式だけの保存行は拡張詳細の初回取得を妨げない。
    for language in updated.intersection(&stored_languages) {
        if discard_incoming.contains(language) {
            continue;
        }
        let selected_cycle = observed
            .iter()
            .find(|observation| observation.languages.contains(language))
            .and_then(|observation| observation.source().cycle());
        if observed.iter().any(|observation| {
            observation.incomplete(language) && observation.source().cycle() > selected_cycle
        }) {
            discard_incoming.insert(language.clone());
            preserve_stored.insert(language.clone());
            if let Some(source) = stored
                .and_then(|row| row.schedule_detail_sources.as_ref())
                .and_then(|sources| sources.get(language))
            {
                details.insert(language.clone(), source.clone());
            } else {
                details.remove(language);
            }
        }
    }
    // 保存済みの標準列にも短形式が示す言語の詳細が残り得る。
    if let Some(short) = stored.and_then(|row| row.short_events.first()) {
        stored_languages.insert(short.language_code.clone());
    }
    let withdrawn: Vec<_> = updated
        .union(&stored_languages)
        .filter(|language| {
            !details.contains_key(*language)
                && details.iter().any(|(key, source)| {
                    *key == source.coverage_key()
                        && source
                            .confirmed_language(language)
                            .is_some_and(|confirmed| !confirmed.present)
                })
        })
        .cloned()
        .collect();
    discard_incoming.extend(withdrawn.iter().cloned());
    for language in &withdrawn {
        preserve_stored.remove(language);
    }
    updated.extend(withdrawn);
    incoming
        .extended_texts
        .retain(|text| !discard_incoming.contains(&text.language_code));
    incoming
        .extended_items
        .retain(|item| !discard_incoming.contains(&item.language_code));
    updated.retain(|language| !preserve_stored.contains(language));
    updated
}

fn description_supplement_facts(data: &ProgramProviderDataV2) -> serde_json::Value {
    serde_json::json!({
        "videoTexts": data.components.video.iter().filter_map(|component| component.text.as_deref()).collect::<Vec<_>>(),
        "audioTexts": data.components.audio.iter().filter_map(|component| component.text.as_deref()).collect::<Vec<_>>(),
        "genreNames": data.genres.iter().map(|genre| genre.arib_name.as_str()).collect::<Vec<_>>(),
        "scrambled": data.free_ca_mode.as_ref().map(|mode| mode.scrambled),
    })
}

pub fn build_channel_provider_data(request_json: &str) -> ProviderDataResult {
    let request = match serde_json::from_str::<ChannelProviderDataRequestV1>(request_json) {
        Ok(request) => request,
        Err(err) => {
            return failure_result(
                "CHANNEL_REQUEST_PARSE_FAILED",
                format!("Channel provider-data request JSONの解析に失敗しました: {err}"),
                CHANNEL_SCHEMA_VERSION,
            )
        }
    };
    let Some(data) = channel_data_from_request(request) else {
        return failure_result(
            "CHANNEL_REQUEST_INVALID",
            "Channel provider-data requestがschema v1の不変条件を満たしません".to_string(),
            CHANNEL_SCHEMA_VERSION,
        );
    };
    finalize_channel(data)
}

pub fn extract_program_key_result(raw_bytes: &[u8]) -> Option<ProgramKeyResult> {
    let text = std::str::from_utf8(raw_bytes).ok()?;
    let data = serde_json::from_str::<ProgramProviderDataV2>(text.trim()).ok()?;
    let data = normalize_program_extensions(data)?;
    if !valid_program_provider_data(&data) {
        return None;
    }
    Some(ProgramKeyResult {
        original_network_id: data.program_key.original_network_id,
        transport_stream_id: data.program_key.transport_stream_id,
        service_id: data.program_key.service_id,
        event_id: data.program_key.event_id,
        key: serde_json::to_string(&data.program_key).unwrap_or_default(),
        table_id: data.source.table_id,
    })
}

#[cfg(test)]
fn extract_program_key(raw_bytes: &[u8]) -> Option<String> {
    extract_program_key_result(raw_bytes).map(|v| v.key)
}

pub fn decode_channel_provider_data(provider_data: &[u8]) -> String {
    let Ok(text) = std::str::from_utf8(provider_data) else {
        return String::new();
    };
    let Ok(data) = serde_json::from_str::<ChannelProviderDataV1>(text.trim()) else {
        return String::new();
    };
    let data = normalize_channel_extensions(data);
    if !valid_channel_provider_data(&data) {
        return String::new();
    }
    let canonical_result = finalize_channel(data.clone());
    if !canonical_result.success {
        return String::new();
    }
    serde_json::json!({
        "canonical": canonical_result.json,
        "schemaVersion": data.schema_version,
        "serviceKey": {
            "originalNetworkId": data.service_key.original_network_id,
            "transportStreamId": data.service_key.transport_stream_id,
            "serviceId": data.service_key.service_id,
        },
        "tune": {
            "deliverySystem": data.tune.delivery_system,
            "frequencyHz": data.tune.frequency_hz,
            "streamId": data.tune.stream_id,
            "streamIdType": data.tune.stream_id_type,
            "physicalChannel": data.tune.physical_channel,
            "satelliteBand": data.tune.satellite_band,
            "remoteControlKeyId": data.tune.remote_control_key_id,
        },
        "cas": { "requiresCas": data.cas.requires_cas },
    })
    .to_string()
}

fn program_data_from_request(
    request: ProgramProviderDataRequestV1,
) -> Result<ProgramProviderDataV2, &'static str> {
    require_valid(request.schema == PROGRAM_REQUEST_SCHEMA_NAME, "schema")?;
    require_valid(
        request.schema_version == PROGRAM_REQUEST_SCHEMA_VERSION,
        "schemaVersion",
    )?;
    require_valid(
        request.program_key.kind == "arib-event-v1",
        "programKey.kind",
    )?;
    let descriptor_diagnostics =
        parse_descriptor_diagnostics(&request.diagnostics.descriptor_diagnostics_canonical_json)?;
    let series_extensions = match request.series_candidates_canonical_json.as_deref() {
        None => Vec::new(),
        Some(raw) => {
            let candidates: Vec<SeriesV1> = serde_json::from_str(raw)
                .map_err(|_| "seriesCandidatesCanonicalJson.invalidJson")?;
            require_valid(
                request.series.is_none(),
                "seriesCandidatesCanonicalJson.conflictsWithSeries",
            )?;
            require_valid(candidates.len() >= 2, "seriesCandidatesCanonicalJson.count")?;
            for candidate in &candidates {
                validate_series(candidate)?;
            }
            vec![RawProviderDataExtensionV1 {
                key: "seriesDescriptorFacts".to_string(),
                value: serde_json::to_value(candidates)
                    .map_err(|_| "seriesCandidatesCanonicalJson.serialization")?,
            }]
        }
    };
    // p/f otherと自他TSのscheduleは、対象サービスのPMTより先に届くことがある。
    let cas_facts = match request.cas_facts_canonical_json.as_deref() {
        Some(raw) => serde_json::from_str(raw).map_err(|_| "casFactsCanonicalJson.invalidJson")?,
        None if (0x4f..=0x6f).contains(&request.source.table_id) => {
            CasFactsV1::from(&crate::service_discovery::ServiceSemanticFacts::default())
        }
        None => return Err("casFactsCanonicalJson.missing"),
    };
    let data = ProgramProviderDataV2 {
        schema: PROGRAM_SCHEMA_NAME.to_string(),
        schema_version: PROGRAM_SCHEMA_VERSION,
        program_key: request.program_key,
        timing: TimingV1 {
            start_utc_millis: request.timing.start_utc_millis,
            duration_millis: request.timing.duration_millis,
        },
        source: request.source,
        cas: request.cas,
        cas_facts: Some(cas_facts),
        ratings: request.ratings,
        genres: request.genres,
        series: request.series,
        event_groups: request.event_groups,
        linkage: request.linkage,
        free_ca_mode: request.free_ca_mode,
        short_events: request.short_events,
        extended_texts: request.extended_texts,
        extended_items: request.extended_items,
        schedule_detail_sources: Some(BTreeMap::new()),
        components: request.components,
        diagnostics: DiagnosticsV1 {
            descriptor_facts: match request.diagnostics.descriptor_facts_canonical_json {
                Some(json) => Some(
                    serde_json::from_str(&json)
                        .map_err(|_| "diagnostics.descriptorFactsCanonicalJson.invalidJson")?,
                ),
                None => None,
            },
            descriptor_diagnostics,
            publish_diagnostics: request.diagnostics.publish_diagnostics,
            parser_diagnostics: request.diagnostics.parser_diagnostics,
            raw_provider_data_extensions: series_extensions,
            provider_data_truncated: None,
            provider_data_hard_limit_bytes: None,
            provider_data_soft_limit_bytes: None,
            provider_data_dropped_count: None,
            provider_data_dropped_counts: None,
            provider_data_detail_drops: None,
            provider_data_original_bytes: None,
            provider_data_final_bytes: None,
            provider_data_truncation_code: None,
            malformed_ca_descriptor_count: (request.malformed_ca_descriptor_count > 0)
                .then_some(request.malformed_ca_descriptor_count),
        },
        extensions: serde_json::Map::new(),
    };
    validate_program_provider_data(&data)?;
    Ok(data)
}

fn channel_data_from_request(
    request: ChannelProviderDataRequestV1,
) -> Option<ChannelProviderDataV1> {
    if request.schema != CHANNEL_REQUEST_SCHEMA_NAME
        || request.schema_version != CHANNEL_SCHEMA_VERSION
    {
        return None;
    }
    let _request_diagnostics = request.diagnostics;
    let data = ChannelProviderDataV1 {
        schema: CHANNEL_SCHEMA_NAME.to_string(),
        schema_version: CHANNEL_SCHEMA_VERSION,
        service_key: request.service_key,
        tune: ChannelTuneV1 {
            delivery_system: request.tune.delivery_system,
            frequency_hz: request.tune.frequency_hz,
            stream_id: request.tune.stream_id,
            stream_id_type: request.tune.stream_id_type,
            physical_channel: request.tune.physical_channel,
            satellite_band: request.tune.satellite_band,
            remote_control_key_id: request.tune.remote_control_key_id,
        },
        cas: request.cas,
        cas_facts: Some(serde_json::from_str(request.cas_facts_canonical_json.as_deref()?).ok()?),
        diagnostics: ChannelDiagnosticsV1::default(),
        extensions: serde_json::Map::new(),
    };
    valid_channel_provider_data(&data).then_some(data)
}

fn normalize_program_extensions(mut data: ProgramProviderDataV2) -> Option<ProgramProviderDataV2> {
    if !data.diagnostics.publish_diagnostics.is_empty()
        || data
            .diagnostics
            .raw_provider_data_extensions
            .iter()
            .any(|extension| forbidden_program_extension(&extension.key))
        || data
            .extensions
            .keys()
            .any(|key| forbidden_program_extension(key))
    {
        return None;
    }
    let extensions = std::mem::take(&mut data.extensions);
    for (key, value) in extensions {
        data.diagnostics
            .raw_provider_data_extensions
            .push(RawProviderDataExtensionV1 { key, value });
    }
    Some(data)
}

fn normalize_channel_extensions(mut data: ChannelProviderDataV1) -> ChannelProviderDataV1 {
    data.diagnostics
        .raw_provider_data_extensions
        .retain(|extension| !forbidden_channel_extension(&extension.key));
    let extensions = std::mem::take(&mut data.extensions);
    for (key, value) in extensions {
        if forbidden_channel_extension(&key) {
            continue;
        }
        data.diagnostics
            .raw_provider_data_extensions
            .push(RawProviderDataExtensionV1 { key, value });
    }
    data
}

fn forbidden_program_extension(key: &str) -> bool {
    matches!(
        key,
        "serviceKey"
            | "audioLanguages"
            | "audio"
            | "video"
            | "eventGroupText"
            | "freeCaText"
            | "seriesName"
            | "canonicalGenres"
            | "signature"
            | "contentDigest"
            | "cas.unsupportedCas"
            | "cas.clearLivePlaybackSupported"
            | "cas.channelRegistrationReady"
            | "cas.epgPublishable"
            | "cas.publishStateSource"
            | "diagnostics.currentProgram"
    ) || indexed_field_is_forbidden(key, "ratings", &["supported", "mappedTvContentRating"])
        || indexed_field_is_forbidden(
            key,
            "genres",
            &["unmappedReason", "canonicalGenre", "mappedCanonicalGenre"],
        )
        || indexed_field_is_forbidden(
            key,
            "components.video",
            &["r51PlaybackSupported", "liveViewableClaim"],
        )
        || indexed_field_is_forbidden(
            key,
            "components.audio",
            &["r51PlaybackSupported", "liveViewableClaim"],
        )
        || indexed_field_is_forbidden(key, "components.subtitle", &["trackId"])
}

fn forbidden_channel_extension(key: &str) -> bool {
    matches!(
        key,
        "inputId"
            | "backend"
            | "backendHint"
            | "driver"
            | "driverName"
            | "px4RelativeSlot"
            | "relativeSlot"
            | "signature"
            | "contentDigest"
            | "tune.inputId"
            | "tune.backend"
            | "tune.backendHint"
            | "tune.driver"
            | "tune.driverName"
            | "tune.px4RelativeSlot"
            | "tune.relativeSlot"
            | "cas.unsupportedCas"
            | "cas.clearLivePlaybackSupported"
            | "cas.channelRegistrationReady"
            | "cas.epgPublishable"
            | "cas.publishStateSource"
            | "diagnostics.channelRegistrationReady"
            | "diagnostics.epgPublishable"
            | "diagnostics.publishStateSource"
            | "diagnostics.unsupportedCas"
            | "diagnostics.clearLivePlaybackSupported"
    )
}

fn indexed_field_is_forbidden(key: &str, collection: &str, fields: &[&str]) -> bool {
    let Some(rest) = key
        .strip_prefix(collection)
        .and_then(|value| value.strip_prefix('['))
    else {
        return false;
    };
    let Some((index, field)) = rest.split_once("].") else {
        return false;
    };
    !index.is_empty()
        && index.bytes().all(|byte| byte.is_ascii_digit())
        && fields.iter().any(|forbidden| *forbidden == field)
}

fn note_drop(counts: &mut BTreeMap<String, i64>, kind: &str, count: i64) {
    let current = counts.get(kind).copied().unwrap_or(0);
    counts.insert(kind.to_string(), current.saturating_add(count));
}

fn total_dropped(counts: &BTreeMap<String, i64>) -> i64 {
    counts
        .values()
        .copied()
        .fold(0i64, |total, value| total.saturating_add(value))
}

fn shorten_utf8_tail(value: &mut String, requested_bytes: usize, keep_one_scalar: bool) -> usize {
    let minimum = if keep_one_scalar {
        value.chars().next().map(char::len_utf8).unwrap_or(0)
    } else {
        0
    };
    if value.len() <= minimum {
        return 0;
    }
    let mut target = value
        .len()
        .saturating_sub(requested_bytes.max(1))
        .max(minimum);
    while target > minimum && !value.is_char_boundary(target) {
        target -= 1;
    }
    if target == value.len() {
        target = value[..target]
            .char_indices()
            .next_back()
            .map(|(index, _)| index.max(minimum))
            .unwrap_or(minimum);
    }
    let removed = value.len().saturating_sub(target);
    value.truncate(target);
    removed
}

fn shorten_program_long_text(data: &mut ProgramProviderDataV2, requested_bytes: usize) -> usize {
    for item in data.short_events.iter_mut().rev() {
        if !item.text.is_empty() {
            return shorten_utf8_tail(&mut item.text, requested_bytes, false);
        }
        if !item.title.is_empty() {
            return shorten_utf8_tail(&mut item.title, requested_bytes, false);
        }
    }
    if let Some(item) = data
        .diagnostics
        .parser_diagnostics
        .iter_mut()
        .rev()
        .find(|item| item.message.chars().count() > 1)
    {
        return shorten_utf8_tail(&mut item.message, requested_bytes, true);
    }
    if let Some(item) = data
        .genres
        .iter_mut()
        .rev()
        .find(|item| !item.arib_name.is_empty())
    {
        return shorten_utf8_tail(&mut item.arib_name, requested_bytes, false);
    }
    if let Some(name) = data.series.as_mut().and_then(|series| series.name.as_mut()) {
        if !name.is_empty() {
            return shorten_utf8_tail(name, requested_bytes, false);
        }
    }
    if let Some(item) = data
        .linkage
        .iter_mut()
        .rev()
        .find(|item| !item.private_data_prefix_hex.is_empty())
    {
        let removed = shorten_utf8_tail(&mut item.private_data_prefix_hex, requested_bytes, false);
        if item.private_data_prefix_hex.len() % 2 != 0 {
            item.private_data_prefix_hex.pop();
            return removed.saturating_add(1);
        }
        return removed;
    }
    for item in data.components.video.iter_mut().rev() {
        for value in [
            &mut item.source_descriptor,
            &mut item.profile_level,
            &mut item.aspect,
            &mut item.scan,
            &mut item.resolution,
        ] {
            if let Some(text) = value.as_mut() {
                if !text.is_empty() {
                    return shorten_utf8_tail(text, requested_bytes, false);
                }
            }
        }
    }
    for item in data.components.audio.iter_mut().rev() {
        for value in [
            &mut item.source_descriptor,
            &mut item.sampling_info,
            &mut item.channel_configuration,
        ] {
            if let Some(text) = value.as_mut() {
                if !text.is_empty() {
                    return shorten_utf8_tail(text, requested_bytes, false);
                }
            }
        }
    }
    0
}

fn serialize_program_with_truncation_metadata(
    data: &mut ProgramProviderDataV2,
    counts: &BTreeMap<String, i64>,
) -> Result<String, serde_json::Error> {
    data.diagnostics.provider_data_dropped_count = Some(total_dropped(counts));
    data.diagnostics.provider_data_dropped_counts = Some(counts.clone());
    let mut text = serde_json::to_string(data)?;
    for _ in 0..16 {
        data.diagnostics.provider_data_final_bytes = Some(text.len() as i64);
        let next = serde_json::to_string(data)?;
        if next.len() == text.len() {
            return Ok(next);
        }
        text = next;
    }
    Ok(text)
}

fn serialize_channel_with_truncation_metadata(
    data: &mut ChannelProviderDataV1,
    counts: &BTreeMap<String, i64>,
) -> Result<String, serde_json::Error> {
    data.diagnostics.provider_data_dropped_count = Some(total_dropped(counts));
    data.diagnostics.provider_data_dropped_counts = Some(counts.clone());
    let mut text = serde_json::to_string(data)?;
    for _ in 0..16 {
        data.diagnostics.provider_data_final_bytes = Some(text.len() as i64);
        let next = serde_json::to_string(data)?;
        if next.len() == text.len() {
            return Ok(next);
        }
        text = next;
    }
    Ok(text)
}

fn parse_descriptor_diagnostics(text: &str) -> Result<Vec<DescriptorDiagnosticV1>, &'static str> {
    let items = serde_json::from_str::<Vec<DescriptorDiagnosticV1>>(text)
        .map_err(|_| "diagnostics.descriptorDiagnosticsCanonicalJson.invalidJson")?;
    require_valid(
        items.iter().all(valid_descriptor_diagnostic),
        "diagnostics.descriptorDiagnostics.invalid",
    )?;
    Ok(items)
}

fn valid_descriptor_diagnostic(item: &DescriptorDiagnosticV1) -> bool {
    item.schema == "maleicacid.tv.descriptorDiagnostic"
        && item.schema_version == 1
        && !item.severity.is_empty()
        && !item.code.is_empty()
        && item.descriptor.tag >= 0
        && item.descriptor.tag <= 255
        && item.descriptor.offset >= 0
        && item.descriptor.declared_length >= 0
        && item.descriptor.declared_length <= 4095
        && item.descriptor.actual_remaining_length >= 0
        && !item.descriptor.parse_status.is_empty()
        && item.message.chars().count() <= 256
        && item.descriptor.raw_prefix_hex.len() <= 128
        && valid_hex(&item.descriptor.raw_prefix_hex)
        && valid_section_scope(&item.scope)
}

fn valid_section_scope(scope: &SectionScopeV1) -> bool {
    let bounded = |value: Option<i64>, maximum| {
        value
            .map(|value| (0..=maximum).contains(&value))
            .unwrap_or(true)
    };
    bounded(scope.pid, 8191)
        && bounded(scope.table_id, 255)
        && bounded(scope.table_id_extension, 65535)
        && bounded(scope.version, 31)
        && bounded(scope.section_number, 255)
        && bounded(scope.original_network_id, 65535)
        && bounded(scope.transport_stream_id, 65535)
        && bounded(scope.service_id, 65535)
        && bounded(scope.event_id, 65535)
}

// 入力値ではなく、既存の検証条件を識別する固定文字列だけを返す。
fn require_valid(condition: bool, reason: &'static str) -> Result<(), &'static str> {
    condition.then_some(()).ok_or(reason)
}

fn valid_program_provider_data(data: &ProgramProviderDataV2) -> bool {
    validate_program_provider_data(data).is_ok()
}

fn validate_program_provider_data(data: &ProgramProviderDataV2) -> Result<(), &'static str> {
    require_valid(data.schema == PROGRAM_SCHEMA_NAME, "schema")?;
    require_valid(
        data.schema_version == PROGRAM_SCHEMA_VERSION,
        "schemaVersion",
    )?;
    require_valid(data.program_key.kind == "arib-event-v1", "programKey.kind")?;
    require_valid(
        in_u16(data.program_key.original_network_id),
        "programKey.originalNetworkId",
    )?;
    require_valid(
        in_u16(data.program_key.transport_stream_id),
        "programKey.transportStreamId",
    )?;
    require_valid(in_u16(data.program_key.service_id), "programKey.serviceId")?;
    require_valid(in_u16(data.program_key.event_id), "programKey.eventId")?;
    require_valid(data.timing.start_utc_millis >= 0, "timing.startUtcMillis")?;
    require_valid(data.timing.duration_millis >= 0, "timing.durationMillis")?;
    require_valid(
        data.timing
            .start_utc_millis
            .checked_add(data.timing.duration_millis)
            .is_some(),
        "timing.endOverflow",
    )?;
    require_valid(data.cas_facts.is_some(), "casFacts.missing")?;
    require_valid((0..=8191).contains(&data.source.pid), "source.pid")?;
    require_valid((0..=255).contains(&data.source.table_id), "source.tableId")?;
    require_valid((0..=31).contains(&data.source.version), "source.version")?;
    require_valid(
        (0..=255).contains(&data.source.section_number),
        "source.sectionNumber",
    )?;
    require_valid(
        (data.source.section_number..=255).contains(&data.source.last_section_number),
        "source.lastSectionNumber",
    )?;
    require_valid(!data.cas.source.is_empty(), "cas.source")?;
    validate_cas_facts(&data.cas_facts, data.cas.requires_cas)?;
    require_valid(data.ratings.iter().all(valid_rating), "ratings.invalid")?;
    require_valid(data.genres.iter().all(valid_genre), "genres.invalid")?;
    if let Some(series) = &data.series {
        validate_series(series)?;
    }
    require_valid(
        data.event_groups.iter().all(valid_event_group),
        "eventGroups.invalid",
    )?;
    require_valid(data.linkage.iter().all(valid_linkage), "linkage.invalid")?;
    require_valid(
        data.free_ca_mode
            .as_ref()
            .map(valid_free_ca_mode)
            .unwrap_or(true),
        "freeCaMode.invalid",
    )?;
    require_valid(
        data.short_events.iter().all(valid_short_event),
        "shortEvents.invalid",
    )?;
    require_valid(
        data.extended_texts.iter().all(valid_extended_text),
        "extendedTexts.invalid",
    )?;
    for item in &data.extended_items {
        validate_extended_item(item)?;
    }
    require_valid(
        data.schedule_detail_sources
            .iter()
            .flatten()
            .all(|(key, source)| {
                source.is_valid()
                    && if *key == source.coverage_key() {
                        source.valid_coverage()
                    } else {
                        valid_iso639(key)
                            && source.section_number.is_some()
                            && source.known_present_languages.is_empty()
                            && source.language_overrides.is_empty()
                    }
            }),
        "scheduleDetailSources.invalid",
    )?;
    validate_components(&data.components)?;
    require_valid(
        data.diagnostics
            .descriptor_facts
            .as_ref()
            .map(valid_descriptor_facts)
            .unwrap_or(true),
        "diagnostics.descriptorFacts.invalid",
    )?;
    require_valid(
        data.diagnostics
            .descriptor_diagnostics
            .iter()
            .all(valid_descriptor_diagnostic),
        "diagnostics.descriptorDiagnostics.invalid",
    )?;
    require_valid(
        data.diagnostics.publish_diagnostics.is_empty(),
        "diagnostics.publishDiagnostics.notEmpty",
    )?;
    require_valid(
        data.diagnostics
            .parser_diagnostics
            .iter()
            .all(valid_diagnostic_item),
        "diagnostics.parserDiagnostics.invalid",
    )
}

fn valid_channel_provider_data(data: &ChannelProviderDataV1) -> bool {
    data.schema == CHANNEL_SCHEMA_NAME
        && data.schema_version == CHANNEL_SCHEMA_VERSION
        && in_u16(data.service_key.original_network_id)
        && in_u16(data.service_key.transport_stream_id)
        && in_u16(data.service_key.service_id)
        && valid_cas_facts(&data.cas_facts, data.cas.requires_cas)
        && !data.tune.delivery_system.is_empty()
        && data.tune.frequency_hz > 0
        && (data.tune.satellite_band.as_deref() != Some("110CS")
            || data.tune.stream_id_type == "NONE")
        && matches!(data.tune.stream_id_type.as_str(), "NONE" | "TSID")
        && (if data.tune.stream_id_type == "NONE" {
            data.tune.stream_id.is_none()
        } else {
            data.tune.stream_id.map(valid_stream_id).unwrap_or(false)
        })
}

fn in_u16(v: i64) -> bool {
    (0..=0xffff).contains(&v)
}
fn valid_stream_id(v: i64) -> bool {
    (0..=0xfffe).contains(&v)
}
fn nonempty(s: &str) -> bool {
    !s.is_empty()
}
fn valid_iso639(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|byte| byte.is_ascii_alphabetic())
}
fn valid_raw_descriptor_hex(raw: &str, tag: i64) -> bool {
    (0..=255).contains(&tag)
        && (4..=514).contains(&raw.len())
        && valid_hex(raw)
        && u8::from_str_radix(&raw[..2], 16).ok().map(i64::from) == Some(tag)
}

fn valid_descriptor_facts(facts: &DescriptorFactsV1) -> bool {
    facts
        .unknown_descriptors
        .iter()
        .all(|item| valid_raw_descriptor_hex(&item.raw_descriptor_hex, item.tag))
        && facts.parental_rating_descriptors.iter().all(|item| {
            valid_raw_descriptor_hex(&item.raw_descriptor_hex, 0x55)
                && matches!(
                    item.parse_status.as_str(),
                    "OK" | "MalformedLength" | "TruncatedDescriptor" | "UnsupportedValue"
                )
                && item.entries.iter().all(|entry| {
                    entry.country_code.chars().count() == 3
                        && entry.country_code.chars().all(|ch| u32::from(ch) <= 255)
                        && (0..=255).contains(&entry.raw_rating_byte)
                        && entry.parse_status == item.parse_status
                })
                && (item.parse_status == "OK"
                    || item.parse_status == "UnsupportedValue"
                    || item.entries.is_empty())
        })
}

fn valid_rating(v: &RatingV1) -> bool {
    valid_iso639(&v.country_code)
        && (0..=255).contains(&v.raw_rating_byte)
        && nonempty(&v.parse_status)
}
fn valid_genre(v: &GenreV1) -> bool {
    (0..=15).contains(&v.level1)
        && (0..=15).contains(&v.level2)
        && (0..=255).contains(&v.user_nibble)
        && nonempty(&v.parse_status)
}
fn validate_series(v: &SeriesV1) -> Result<(), &'static str> {
    require_valid(in_u16(v.series_id), "series.seriesId")?;
    require_valid((0..=15).contains(&v.repeat_label), "series.repeatLabel")?;
    require_valid(
        (0..=7).contains(&v.program_pattern),
        "series.programPattern",
    )?;
    require_valid(
        v.expire_date_valid == v.expire_date.is_some(),
        "series.expireDateValidityMismatch",
    )?;
    require_valid(
        v.expire_date.map(in_u16).unwrap_or(true),
        "series.expireDate",
    )?;
    require_valid(
        (0..=4095).contains(&v.episode_number),
        "series.episodeNumber",
    )?;
    require_valid(
        (0..=4095).contains(&v.last_episode_number),
        "series.lastEpisodeNumber",
    )?;
    require_valid(nonempty(&v.parse_status), "series.parseStatus")
}

fn valid_event_group_reference(v: &EventGroupReferenceV1) -> bool {
    in_u16(v.service_id) && in_u16(v.event_id)
}
fn valid_other_network_event_reference(v: &OtherNetworkEventReferenceV1) -> bool {
    in_u16(v.original_network_id)
        && in_u16(v.transport_stream_id)
        && in_u16(v.service_id)
        && in_u16(v.event_id)
}
fn valid_hex(value: &str) -> bool {
    value.len() % 2 == 0 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
fn valid_event_group(v: &EventGroupV1) -> bool {
    (0..=15).contains(&v.group_type)
        && v.events.iter().all(valid_event_group_reference)
        && v.other_network_events
            .iter()
            .all(valid_other_network_event_reference)
        && valid_hex(&v.private_data_hex)
        && nonempty(&v.parse_status)
        && if matches!(v.group_type, 4 | 5) {
            v.private_data_hex.is_empty()
        } else {
            v.other_network_events.is_empty()
        }
}
fn valid_linkage(v: &LinkageV1) -> bool {
    in_u16(v.original_network_id)
        && in_u16(v.transport_stream_id)
        && in_u16(v.service_id)
        && (0..=255).contains(&v.linkage_type)
        && nonempty(&v.parse_status)
}
fn valid_free_ca_mode(v: &FreeCaModeV1) -> bool {
    (0..=1).contains(&v.raw) && nonempty(&v.parse_status)
}
fn valid_short_event(v: &ShortEventV1) -> bool {
    valid_iso639(&v.language_code) && nonempty(&v.parse_status)
}
fn valid_extended_text(v: &ExtendedTextV1) -> bool {
    valid_iso639(&v.language_code) && nonempty(&v.parse_status)
}
fn validate_extended_item(v: &ExtendedItemV1) -> Result<(), &'static str> {
    require_valid(valid_iso639(&v.language_code), "extendedItems.languageCode")?;
    require_valid(
        nonempty(&v.description) || nonempty(&v.text),
        "extendedItems.emptyContent",
    )?;
    require_valid(nonempty(&v.parse_status), "extendedItems.parseStatus")
}

fn valid_diagnostic_item(v: &DiagnosticItemV1) -> bool {
    nonempty(&v.code) && nonempty(&v.message)
}
fn valid_optional_u8(v: Option<i64>) -> bool {
    v.map(|value| (0..=255).contains(&value)).unwrap_or(true)
}
fn valid_optional_u16(v: Option<i64>) -> bool {
    v.map(in_u16).unwrap_or(true)
}
fn valid_optional_iso639(v: &Option<String>) -> bool {
    v.as_deref().map(valid_iso639).unwrap_or(true)
}
fn validate_components(v: &ComponentsV1) -> Result<(), &'static str> {
    require_valid(
        v.video.iter().all(valid_video_component),
        "components.video.invalid",
    )?;
    require_valid(
        v.audio.iter().all(valid_audio_component),
        "components.audio.invalid",
    )?;
    require_valid(
        v.subtitle.iter().all(valid_subtitle_component),
        "components.subtitle.invalid",
    )?;
    require_valid(
        v.data.iter().all(valid_data_component),
        "components.data.invalid",
    )
}

fn valid_video_component(v: &VideoComponentV1) -> bool {
    valid_optional_es_pid(v.es_pid)
        && valid_optional_u8(v.stream_type)
        && v.stream_content
            .map(|value| (0..=15).contains(&value))
            .unwrap_or(true)
        && valid_optional_u8(v.component_tag)
        && valid_optional_u8(v.component_type)
        && v.codec.as_deref().map(nonempty).unwrap_or(true)
        && valid_optional_iso639(&v.language)
        && v.text.as_deref().map(nonempty).unwrap_or(true)
        && (v.es_pid.is_some() || v.component_tag.is_some())
        && nonempty(&v.parse_status)
}
fn valid_audio_component(v: &AudioComponentV1) -> bool {
    valid_optional_es_pid(v.es_pid)
        && valid_optional_u8(v.stream_type)
        && v.stream_content
            .map(|value| (0..=15).contains(&value))
            .unwrap_or(true)
        && valid_optional_u8(v.component_tag)
        && valid_optional_u8(v.component_type)
        && v.codec.as_deref().map(nonempty).unwrap_or(true)
        && (v.es_pid.is_some() || v.component_tag.is_some())
        && valid_optional_iso639(&v.language)
        && valid_optional_iso639(&v.second_language)
        && valid_optional_u8(v.simulcast_group_tag)
        && v.sampling_rate
            .map(|value| (0..=7).contains(&value))
            .unwrap_or(true)
        && v.text.as_deref().map(nonempty).unwrap_or(true)
        && v.quality_indicator
            .map(|value| (0..=3).contains(&value))
            .unwrap_or(true)
        && nonempty(&v.parse_status)
}
fn valid_subtitle_component(v: &SubtitleComponentV1) -> bool {
    valid_optional_es_pid(v.es_pid)
        && valid_optional_u8(v.component_tag)
        && (v.es_pid.is_some() || v.component_tag.is_some())
        && valid_optional_u16(v.data_component_id)
        && v.caption_dmf
            .map(|value| (0..=15).contains(&value))
            .unwrap_or(true)
        && v.caption_timing
            .map(|value| (0..=3).contains(&value))
            .unwrap_or(true)
        && v.language.is_none()
        && nonempty(&v.caption_service_kind)
        && nonempty(&v.parse_status)
}
fn valid_data_component(v: &DataComponentV1) -> bool {
    valid_optional_es_pid(v.es_pid)
        && valid_optional_u8(v.component_tag)
        && (v.es_pid.is_some() || v.component_tag.is_some())
        && valid_optional_u16(v.data_component_id)
        && valid_optional_u8(v.component_type)
        && nonempty(&v.parse_status)
}

fn valid_optional_es_pid(v: Option<i64>) -> bool {
    v.map(|value| (1..=8191).contains(&value)).unwrap_or(true)
}

fn failure_result(code: &str, message: String, schema_version: i64) -> ProviderDataResult {
    ProviderDataResult {
        success: false,
        description_merge: None,
        json: String::new(),
        schema_version,
        truncated: false,
        diagnostics_dropped_count: 0,
        error_code: code.to_string(),
        error_message: message,
    }
}

fn success_result(
    json: String,
    schema_version: i64,
    truncated: bool,
    diagnostics_dropped_count: i64,
) -> ProviderDataResult {
    ProviderDataResult {
        success: true,
        description_merge: None,
        json,
        schema_version,
        truncated,
        diagnostics_dropped_count,
        error_code: String::new(),
        error_message: String::new(),
    }
}

fn finalize_program(mut data: ProgramProviderDataV2) -> ProviderDataResult {
    if !valid_program_provider_data(&data) {
        return failure_result(
            "PROGRAM_PROVIDER_DATA_INVALID",
            "Program provider-data JSON v2の不変条件を満たしません".to_string(),
            PROGRAM_SCHEMA_VERSION,
        );
    }
    let mut counts = data
        .diagnostics
        .provider_data_dropped_counts
        .take()
        .unwrap_or_default();
    data.diagnostics.provider_data_truncated = None;
    data.diagnostics.provider_data_hard_limit_bytes = None;
    data.diagnostics.provider_data_soft_limit_bytes = None;
    data.diagnostics.provider_data_final_bytes = None;
    data.diagnostics.provider_data_dropped_count = None;
    data.diagnostics.provider_data_truncation_code = None;
    let text = match serde_json::to_string(&data) {
        Ok(text) => text,
        Err(err) => {
            return failure_result(
                "PROGRAM_PROVIDER_DATA_SERIALIZE_FAILED",
                format!("Program provider-dataのserializationに失敗しました: {err}"),
                PROGRAM_SCHEMA_VERSION,
            )
        }
    };
    if text.len() <= HARD_LIMIT_BYTES && counts.is_empty() {
        return success_result(text, PROGRAM_SCHEMA_VERSION, false, 0);
    }

    data.diagnostics.provider_data_truncated = Some(true);
    data.diagnostics.provider_data_hard_limit_bytes = Some(HARD_LIMIT_BYTES as i64);
    data.diagnostics.provider_data_soft_limit_bytes = Some(SOFT_LIMIT_BYTES as i64);
    data.diagnostics.provider_data_truncation_code = Some("PROVIDER_DATA_TRUNCATED".to_string());
    loop {
        let encoded = match serialize_program_with_truncation_metadata(&mut data, &counts) {
            Ok(text) => text,
            Err(err) => {
                return failure_result(
                    "PROGRAM_PROVIDER_DATA_SERIALIZE_FAILED",
                    format!("切詰め後Program provider-dataのserializationに失敗しました: {err}"),
                    PROGRAM_SCHEMA_VERSION,
                )
            }
        };
        if encoded.len() <= HARD_LIMIT_BYTES {
            return success_result(
                encoded,
                PROGRAM_SCHEMA_VERSION,
                true,
                total_dropped(&counts),
            );
        }

        // 引き継いだ欠落数によらず、今回の最初の切詰め前に統合内容のサイズを記録する。
        data.diagnostics
            .provider_data_original_bytes
            .get_or_insert(text.len() as i64);
        data.diagnostics
            .provider_data_detail_drops
            .get_or_insert_with(BTreeMap::new);
        if data
            .diagnostics
            .raw_provider_data_extensions
            .pop()
            .is_some()
        {
            note_drop(&mut counts, "rawProviderDataExtensions", 1);
            continue;
        }
        if let Some(facts) = data.diagnostics.descriptor_facts.as_mut() {
            if facts.unknown_descriptors.pop().is_some() {
                note_drop(&mut counts, "unknownDescriptors", 1);
                continue;
            }
            if facts.parental_rating_descriptors.pop().is_some() {
                note_drop(&mut counts, "parentalRatingDescriptors", 1);
                continue;
            }
        }
        if data.diagnostics.descriptor_diagnostics.pop().is_some() {
            note_drop(&mut counts, "descriptorDiagnostics", 1);
            continue;
        }
        if let Some(item) = data.extended_items.pop() {
            note_drop(&mut counts, "extendedItems", 1);
            note_drop(
                data.diagnostics
                    .provider_data_detail_drops
                    .get_or_insert_with(BTreeMap::new)
                    .entry(item.language_code)
                    .or_default(),
                "extendedItems",
                1,
            );
            continue;
        }
        let excess = encoded.len().saturating_sub(HARD_LIMIT_BYTES);
        if let Some(item) = data
            .extended_texts
            .iter_mut()
            .rev()
            .find(|item| !item.text.is_empty())
        {
            let removed = shorten_utf8_tail(&mut item.text, excess, false) as i64;
            note_drop(&mut counts, "longTextUtf8Bytes", removed);
            note_drop(
                data.diagnostics
                    .provider_data_detail_drops
                    .get_or_insert_with(BTreeMap::new)
                    .entry(item.language_code.clone())
                    .or_default(),
                "longTextUtf8Bytes",
                removed,
            );
            continue;
        }
        let removed =
            shorten_program_long_text(&mut data, encoded.len().saturating_sub(HARD_LIMIT_BYTES));
        if removed > 0 {
            note_drop(&mut counts, "longTextUtf8Bytes", removed as i64);
            continue;
        }
        return failure_result(
            "PROGRAM_PROVIDER_DATA_HARD_LIMIT_EXCEEDED",
            format!(
                "保護対象の意味情報を保持したままProgram provider-dataを{} byte以下にできません（現在{} byte）",
                HARD_LIMIT_BYTES,
                encoded.len()
            ),
            PROGRAM_SCHEMA_VERSION,
        );
    }
}

fn finalize_channel(mut data: ChannelProviderDataV1) -> ProviderDataResult {
    if !valid_channel_provider_data(&data) {
        return failure_result(
            "CHANNEL_PROVIDER_DATA_INVALID",
            "Channel provider-data JSON v1の不変条件を満たしません".to_string(),
            CHANNEL_SCHEMA_VERSION,
        );
    }
    let text = match serde_json::to_string(&data) {
        Ok(text) => text,
        Err(err) => {
            return failure_result(
                "CHANNEL_PROVIDER_DATA_SERIALIZE_FAILED",
                format!("Channel provider-dataのserializationに失敗しました: {err}"),
                CHANNEL_SCHEMA_VERSION,
            )
        }
    };
    if text.len() <= HARD_LIMIT_BYTES {
        return success_result(text, CHANNEL_SCHEMA_VERSION, false, 0);
    }

    let original_bytes = text.len() as i64;
    data.diagnostics.provider_data_truncated = Some(true);
    data.diagnostics.provider_data_hard_limit_bytes = Some(HARD_LIMIT_BYTES as i64);
    data.diagnostics.provider_data_soft_limit_bytes = Some(SOFT_LIMIT_BYTES as i64);
    data.diagnostics.provider_data_original_bytes = Some(original_bytes);
    data.diagnostics.provider_data_truncation_code = Some("PROVIDER_DATA_TRUNCATED".to_string());
    let mut counts = BTreeMap::new();

    loop {
        let encoded = match serialize_channel_with_truncation_metadata(&mut data, &counts) {
            Ok(text) => text,
            Err(err) => {
                return failure_result(
                    "CHANNEL_PROVIDER_DATA_SERIALIZE_FAILED",
                    format!("切詰め後Channel provider-dataのserializationに失敗しました: {err}"),
                    CHANNEL_SCHEMA_VERSION,
                )
            }
        };
        if encoded.len() <= HARD_LIMIT_BYTES {
            return success_result(
                encoded,
                CHANNEL_SCHEMA_VERSION,
                true,
                total_dropped(&counts),
            );
        }
        if data
            .diagnostics
            .raw_provider_data_extensions
            .pop()
            .is_some()
        {
            note_drop(&mut counts, "rawProviderDataExtensions", 1);
            continue;
        }
        return failure_result(
            "CHANNEL_PROVIDER_DATA_HARD_LIMIT_EXCEEDED",
            format!(
                "保護対象の選局/CAS情報を保持したままChannel provider-dataを{} byte以下にできません（現在{} byte）",
                HARD_LIMIT_BYTES,
                encoded.len()
            ),
            CHANNEL_SCHEMA_VERSION,
        );
    }
}

#[cfg(test)]
mod provider_data_tests {
    use super::*;

    #[test]
    fn existing_program_blob_is_parsed_in_rust_and_invalid_bytes_fail() {
        let request = minimal_program_request_value().to_string();
        let first = build_program_provider_data(&request, None);
        assert!(first.success);
        assert!(build_program_provider_data(&request, Some(first.json.as_bytes())).success);
        for invalid in [b"{".as_slice(), b"{}".as_slice(), &[0xff]] {
            let result = build_program_provider_data(&request, Some(invalid));
            assert!(!result.success);
            assert_eq!(result.error_code, "PROGRAM_REQUEST_INVALID");
        }
    }

    #[test]
    fn runtime_publish_judgement_is_rejected_in_requests_and_stored_programs() {
        let diagnostic =
            serde_json::json!([{"code":"OLD_POLICY","message":"旧公開判断","severity":null}]);
        let mut request = minimal_program_request_value();
        request["diagnostics"]["publishDiagnostics"] = diagnostic.clone();
        assert!(!build_program_provider_data(&request.to_string(), None).success);

        let mut stored: serde_json::Value =
            serde_json::from_str(&minimal_program_json("")).unwrap();
        stored["diagnostics"]["publishDiagnostics"] = diagnostic;
        assert!(extract_program_key_result(stored.to_string().as_bytes()).is_none());
    }

    #[test]
    fn subtitle_language_reserved_field_rejects_pmt_or_pes_language_input() {
        let mut request = minimal_program_request_value();
        request["components"]["subtitle"] = serde_json::json!([{
            "esPid":300,"componentTag":48,"dataComponentId":8,"captionDmf":null,
            "captionTiming":null,"automaticPresentationOnReception":null,
            "language":null,"captionServiceKind":"CAPTION","parseStatus":"OK"
        }]);
        assert!(build_program_provider_data(&request.to_string(), None).success);
        request["components"]["subtitle"][0]["language"] = serde_json::json!("jpn");
        assert!(!build_program_provider_data(&request.to_string(), None).success);
    }

    #[test]
    fn stored_cas_basis_preserves_parse_state_and_rejects_inconsistent_claims() {
        let mut value: serde_json::Value = serde_json::from_str(&minimal_program_json("")).unwrap();
        value["cas"]["requiresCas"] = serde_json::json!(true);
        value["casFacts"] = serde_json::json!({"pmtPid":256,"parseStatus":"CA_UNRESOLVED","sdtFreeCaMode":true,
            "descriptors":[{"scope":"ES","esPid":273,"caSystemId":5,"caPid":500,"rawDescriptorHex":"09040005e1f4"}]});
        let data: ProgramProviderDataV2 = serde_json::from_value(value.clone()).unwrap();
        let result = finalize_program(data);
        assert!(result.success);
        let output: serde_json::Value = serde_json::from_str(&result.json).unwrap();
        assert_eq!(output["casFacts"], value["casFacts"]);
        assert!(extract_program_key_result(result.json.as_bytes()).is_some());
        value["cas"]["requiresCas"] = serde_json::json!(false);
        assert!(extract_program_key_result(value.to_string().as_bytes()).is_none());
        value["cas"]["requiresCas"] = serde_json::json!(true);
        value["casFacts"]["descriptors"][0]["esPid"] = serde_json::Value::Null;
        assert!(extract_program_key_result(value.to_string().as_bytes()).is_none());
    }

    #[test]
    fn program_key_extraction_rejects_missing_required_arrays() {
        let mut stored: serde_json::Value =
            serde_json::from_str(&minimal_program_json("")).unwrap();
        stored.as_object_mut().unwrap().remove("shortEvents");
        stored.as_object_mut().unwrap().remove("extendedTexts");

        assert!(extract_program_key_result(stored.to_string().as_bytes()).is_none());
    }

    #[test]
    fn unique_omitted_detail_language_without_short_event_preserves_display_until_withdrawn() {
        let mut initial = minimal_program_request_value();
        initial["extendedItems"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","description":"制作","text":"x".repeat(HARD_LIMIT_BYTES)}
        ]);
        let first = build_program_provider_data(&initial.to_string(), None);
        assert!(first.success && first.truncated);
        let blob: serde_json::Value = serde_json::from_str(&first.json).unwrap();
        assert_eq!(blob["extendedItems"], serde_json::json!([]));

        let basic = minimal_program_request_value();
        let retained = build_program_provider_data(&basic.to_string(), Some(first.json.as_bytes()));
        assert!(retained.success);
        assert_eq!(
            retained.description_merge.unwrap()["retainExistingDescription"],
            true
        );

        let mut withdrawn = basic.clone();
        withdrawn["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":true,"complete":true}
        ]);
        let removed = build_schedule_fixture(&withdrawn, Some(retained.json.as_bytes()));
        assert!(removed.success);
        assert_eq!(
            removed.description_merge.unwrap()["retainExistingDescription"],
            false
        );

        let mut other = basic;
        other["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"eng","title":"Title","text":""}
        ]);
        let switched =
            build_program_provider_data(&other.to_string(), Some(retained.json.as_bytes()));
        assert!(switched.success);
        assert_eq!(
            switched.description_merge.unwrap()["retainExistingDescription"],
            false
        );
    }

    #[test]
    fn multiple_omitted_detail_languages_retain_display_until_there_is_new_evidence() {
        let mut initial = minimal_program_request_value();
        initial["extendedItems"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"eng","description":"Credits","text":"x".repeat(HARD_LIMIT_BYTES)},
            {"parseStatus":"OK","languageCode":"jpn","description":"制作","text":"x".repeat(HARD_LIMIT_BYTES)}
        ]);
        let first = build_program_provider_data(&initial.to_string(), None);
        assert!(first.success && first.truncated, "{first:?}");
        let blob: serde_json::Value = serde_json::from_str(&first.json).unwrap();
        assert_eq!(blob["extendedItems"], serde_json::json!([]));
        let omissions = &blob["diagnostics"]["providerDataDetailDrops"];
        assert!(omissions["eng"].is_object() && omissions["jpn"].is_object());
        let mut partial = minimal_program_request_value();
        let retained =
            build_program_provider_data(&partial.to_string(), Some(first.json.as_bytes()));
        assert_eq!(
            retained.description_merge.unwrap()["retainExistingDescription"],
            true
        );
        partial["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":""}
        ]);
        let changed =
            build_program_provider_data(&partial.to_string(), Some(retained.json.as_bytes()));
        assert_eq!(
            changed.description_merge.unwrap()["retainExistingDescription"],
            false
        );
    }

    #[test]
    fn omitted_schedule_items_keep_the_previously_ranked_language() {
        let mut initial = minimal_program_request_value();
        initial["extendedItems"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","description":"制作","text":"j".repeat(HARD_LIMIT_BYTES)},
            {"parseStatus":"OK","languageCode":"eng","description":"Credits","text":"e".repeat(HARD_LIMIT_BYTES)}
        ]);
        initial["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":true,"complete":true}
        ]);
        let initial = build_schedule_fixture(&initial, None);
        assert!(initial.success && initial.truncated, "{initial:?}");
        let saved: serde_json::Value = serde_json::from_str(&initial.json).unwrap();
        assert_eq!(saved["extendedItems"], serde_json::json!([]));
        assert!(saved["scheduleDetailSources"]["eng"].is_object());
        assert!(saved["scheduleDetailSources"]["jpn"].is_object());
        let mut update = minimal_program_request_value();
        let replay =
            build_program_provider_data(&update.to_string(), Some(initial.json.as_bytes()));
        assert_eq!(
            replay.description_merge.unwrap()["retainExistingDescription"],
            true
        );
        for (language, retain) in [("eng", true), ("jpn", false)] {
            update["shortEvents"] = serde_json::json!([
                {"parseStatus":"OK","languageCode":language,"title":"Title","text":""}
            ]);
            let result =
                build_program_provider_data(&update.to_string(), Some(replay.json.as_bytes()));
            assert!(result.success, "{result:?}");
            assert_eq!(
                result.description_merge.unwrap()["retainExistingDescription"],
                retain
            );
        }
        let mut correction = minimal_program_request_value();
        correction["extendedItems"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","description":"制作","text":"訂正版"}
        ]);
        correction["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":true,"complete":true,
             "incompleteLanguages":["eng"]}
        ]);
        let corrected = build_schedule_fixture(&correction, Some(initial.json.as_bytes()));
        assert!(corrected.success, "{corrected:?}");
        let merge = corrected.description_merge.unwrap();
        assert_eq!(merge["extendedItems"][0]["text"], "訂正版");
        assert_eq!(merge["retainExistingDescription"], true);
    }

    #[test]
    fn omitted_items_without_an_extended_source_keep_the_original_rank() {
        for (japanese_table, preferred, alternate) in [(0x50, "eng", "jpn"), (0x58, "jpn", "eng")] {
            let mut initial = minimal_program_request_value();
            initial["observedScheduleDetails"] = serde_json::json!([
                {"pid":18,"tableId":0x4e,"sectionNumber":0,"tableComplete":false,"complete":true,
                 "descriptors":{"extendedTexts":[],"extendedItems":[{"parseStatus":"OK","languageCode":"eng",
                  "description":"Credits","text":"e".repeat(HARD_LIMIT_BYTES)}]}},
                {"pid":18,"tableId":japanese_table,"sectionNumber":0,"tableComplete":true,"complete":true,
                 "descriptors":{"extendedTexts":[],"extendedItems":[{"parseStatus":"OK","languageCode":"jpn",
                  "description":"制作","text":"j".repeat(HARD_LIMIT_BYTES)}]}}
            ]);
            let first = build_program_provider_data(&initial.to_string(), None);
            assert!(first.success && first.truncated, "{first:?}");
            let saved: serde_json::Value = serde_json::from_str(&first.json).unwrap();
            assert_eq!(saved["extendedItems"], serde_json::json!([]));
            assert!(saved["scheduleDetailSources"]["eng"].is_null());
            for (language, retain) in [(preferred, true), (alternate, false)] {
                let mut update = minimal_program_request_value();
                update["shortEvents"] = serde_json::json!([
                    {"parseStatus":"OK","languageCode":language,"title":"Title","text":""}
                ]);
                let revised =
                    build_program_provider_data(&update.to_string(), Some(first.json.as_bytes()));
                assert!(revised.success, "{revised:?}");
                assert_eq!(
                    revised.description_merge.unwrap()["retainExistingDescription"],
                    retain
                );
            }
        }
    }

    #[test]
    fn legacy_truncation_of_later_language_does_not_freeze_complete_display_language() {
        let mut request = minimal_program_request_value();
        request["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":""}
        ]);
        let first = build_program_provider_data(&request.to_string(), None);
        assert!(first.success, "{first:?}");
        let mut legacy: serde_json::Value = serde_json::from_str(&first.json).unwrap();
        legacy["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","text":"日本語の本文"},
            {"parseStatus":"OK","languageCode":"eng","text":"Clipped English"}
        ]);
        legacy["diagnostics"]["providerDataDroppedCounts"] =
            serde_json::json!({"longTextUtf8Bytes": 329});
        let bytes = serde_json::to_vec(&legacy).unwrap();
        let merged = build_program_provider_data(&request.to_string(), Some(&bytes));
        assert_eq!(
            merged.description_merge.unwrap()["retainExistingDescription"],
            false
        );

        legacy["extendedTexts"][1]["text"] = serde_json::json!("");
        let bytes = serde_json::to_vec(&legacy).unwrap();
        let possibly_shortened = build_program_provider_data(&request.to_string(), Some(&bytes));
        assert_eq!(
            possibly_shortened.description_merge.unwrap()["retainExistingDescription"],
            true
        );
    }

    #[test]
    fn legacy_item_loss_does_not_keep_another_language_when_english_is_available() {
        let initial =
            build_program_provider_data(&minimal_program_request_value().to_string(), None);
        let mut legacy: serde_json::Value = serde_json::from_str(&initial.json).unwrap();
        legacy["diagnostics"]["providerDataDroppedCounts"] =
            serde_json::json!({"extendedItems": 1});
        for use_body in [false, true] {
            if use_body {
                legacy["extendedItems"] = serde_json::json!([]);
                legacy["extendedTexts"] = serde_json::json!([
                    {"parseStatus":"OK","languageCode":"jpn","text":"日本語本文"},
                    {"parseStatus":"OK","languageCode":"eng","text":"English body"}
                ]);
            } else {
                legacy["extendedItems"] = serde_json::json!([
                    {"parseStatus":"OK","languageCode":"jpn","description":"","text":"日本語項目"},
                    {"parseStatus":"OK","languageCode":"eng","description":"","text":"English item"}
                ]);
            }
            let mut update = minimal_program_request_value();
            update["shortEvents"] = serde_json::json!([
                {"parseStatus":"OK","languageCode":"eng","title":"Title","text":""}
            ]);
            let merged = build_program_provider_data(
                &update.to_string(),
                Some(&serde_json::to_vec(&legacy).unwrap()),
            );
            assert!(merged.success, "{merged:?}");
            let description = merged.description_merge.unwrap();
            assert_eq!(description["shortLanguage"], "eng");
            assert_eq!(description["retainExistingDescription"], false);
            let field = if use_body {
                "extendedTexts"
            } else {
                "extendedItems"
            };
            assert_eq!(description[field][0]["languageCode"], "eng");
        }
    }

    #[test]
    fn legacy_body_order_and_partial_item_loss_follow_the_old_display() {
        let mut base = minimal_program_request_value();
        let initial = build_program_provider_data(&base.to_string(), None);
        let mut legacy: serde_json::Value = serde_json::from_str(&initial.json).unwrap();
        legacy["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"eng","text":"available English"},
            {"parseStatus":"OK","languageCode":"jpn","text":""}
        ]);
        legacy["diagnostics"]["providerDataDroppedCounts"] =
            serde_json::json!({"longTextUtf8Bytes": 666});
        for (lang, keep) in [("jpn", true), ("eng", false)] {
            base["shortEvents"] = serde_json::json!([
                {"parseStatus":"OK","languageCode":lang,"title":"Title","text":""}
            ]);
            let revised = build_program_provider_data(
                &base.to_string(),
                Some(&serde_json::to_vec(&legacy).unwrap()),
            );
            assert_eq!(
                revised.description_merge.unwrap()["retainExistingDescription"],
                keep
            );
        }

        legacy["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":""}
        ]);
        legacy["extendedTexts"][1]["text"] = serde_json::json!("日本語本文");
        legacy["diagnostics"]["providerDataDroppedCounts"] =
            serde_json::json!({"extendedItems": 1});
        base["shortEvents"] = legacy["shortEvents"].clone();
        let partial = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","description":"制作","text":"制作情報"}
        ]);
        for items in [partial, serde_json::json!([])] {
            legacy["extendedItems"] = items;
            let mut saved = serde_json::to_vec(&legacy).unwrap();
            for _ in 0..2 {
                let revised = build_program_provider_data(&base.to_string(), Some(&saved));
                assert!(revised.success, "{revised:?}");
                assert_eq!(
                    revised.description_merge.unwrap()["retainExistingDescription"],
                    true
                );
                saved = revised.json.into_bytes();
            }
        }
    }

    #[test]
    fn legacy_short_text_truncation_alone_does_not_preserve_old_description() {
        let mut initial = minimal_program_request_value();
        initial["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":"x".repeat(HARD_LIMIT_BYTES)}
        ]);
        let first = build_program_provider_data(&initial.to_string(), None);
        assert!(first.success && first.truncated);
        let mut legacy: serde_json::Value = serde_json::from_str(&first.json).unwrap();
        let diagnostics = legacy["diagnostics"].as_object_mut().unwrap();
        diagnostics.remove("providerDataDetailDrops");
        assert!(diagnostics["providerDataDroppedCounts"]["longTextUtf8Bytes"].is_number());
        let legacy = serde_json::to_vec(&legacy).unwrap();

        initial["shortEvents"][0]["text"] = serde_json::json!("基本");
        let updated = build_program_provider_data(&initial.to_string(), Some(&legacy));
        assert!(updated.success && !updated.truncated);
        assert_eq!(
            updated.description_merge.unwrap()["retainExistingDescription"],
            false
        );
        let stored: serde_json::Value = serde_json::from_str(&updated.json).unwrap();
        assert!(stored["diagnostics"]["providerDataDetailDrops"].is_null());
    }

    #[test]
    fn basic_updates_return_language_when_all_extended_items_were_dropped() {
        let mut basic = minimal_program_request_value();
        basic["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK", "languageCode":"jpn","title":"番組", "text":"基本"}
        ]);
        let mut initial = basic.clone();
        initial["shortEvents"][0]["text"] = serde_json::json!("x".repeat(HARD_LIMIT_BYTES));
        initial["extendedItems"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","description":"項","text":"目"}
        ]);
        let first = build_program_provider_data(&initial.to_string(), None);
        assert!(first.success && first.truncated);
        let bytes: serde_json::Value = serde_json::from_str(&first.json).unwrap();
        assert_eq!(bytes["extendedTexts"], serde_json::json!([]));
        assert_eq!(bytes["extendedItems"], serde_json::json!([]));
        let existing = serde_json::to_vec(&bytes).unwrap();
        let before = &bytes["diagnostics"]["providerDataDroppedCounts"]["longTextUtf8Bytes"];
        assert!(before.as_i64().is_some_and(|count| count > 0));
        let mut omitted = minimal_program_request_value();
        omitted["retainMissingShortEvents"] = serde_json::json!(true);
        let retained = build_program_provider_data(&omitted.to_string(), Some(&existing));
        assert!(retained.success, "{retained:?}");
        let retained: serde_json::Value = serde_json::from_str(&retained.json).unwrap();
        assert_eq!(retained["shortEvents"], bytes["shortEvents"]);
        assert!(retained["diagnostics"]["providerDataDetailDrops"]["jpn"].is_object());
        assert!(
            retained["diagnostics"]["providerDataDroppedCounts"]["longTextUtf8Bytes"]
                .as_i64()
                .unwrap_or_default()
                < before.as_i64().unwrap()
        );

        basic["shortEvents"][0]["languageCode"] = serde_json::json!("eng");
        let merged = build_program_provider_data(&basic.to_string(), Some(&existing));
        assert!(merged.success && !merged.truncated);
        let stored: serde_json::Value = serde_json::from_str(&merged.json).unwrap();
        assert!(stored["diagnostics"]["providerDataDroppedCounts"]["longTextUtf8Bytes"].is_null());
        let facts = merged.description_merge.unwrap();
        assert_eq!(facts["shortLanguage"], "eng");
        assert_eq!(facts["retainExistingDescription"], false);
        assert_eq!(facts["extendedItems"], serde_json::json!([]));
    }

    #[test]
    fn basic_update_without_short_descriptors_keeps_description_language() {
        let mut initial = minimal_program_request_value();
        initial["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","title":"春の特集","text":"番組概要"},
            {"parseStatus":"OK","languageCode":"eng","title":"Spring","text":"Summary"}
        ]);
        initial["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"eng","text":"English details"},
            {"parseStatus":"OK","languageCode":"jpn","text":"日本語の詳細"}
        ]);
        let existing = build_program_provider_data(&initial.to_string(), None);
        assert!(existing.success, "{existing:?}");
        let mut update = minimal_program_request_value();
        update["source"]["tableId"] = serde_json::json!(0x50);
        update["retainMissingShortEvents"] = serde_json::json!(true);
        update["eventGroups"] = serde_json::json!([{
            "groupType":1,"events":[{"serviceId":2,"eventId":3}],
            "otherNetworkEvents":[],"privateDataHex":"","parseStatus":"OK"
        }]);
        let merged =
            build_program_provider_data(&update.to_string(), Some(existing.json.as_bytes()));
        assert!(merged.success, "{merged:?}");
        let stored: serde_json::Value = serde_json::from_str(&merged.json).unwrap();
        assert_eq!(stored["shortEvents"], initial["shortEvents"]);
        assert_eq!(stored["eventGroups"], update["eventGroups"]);
        assert_eq!(merged.description_merge.unwrap()["shortLanguage"], "jpn");

        update["retainMissingShortEvents"] = serde_json::json!(false);
        let authoritative =
            build_program_provider_data(&update.to_string(), Some(merged.json.as_bytes()));
        assert!(authoritative.success, "{authoritative:?}");
        let stored: serde_json::Value = serde_json::from_str(&authoritative.json).unwrap();
        assert_eq!(stored["shortEvents"], serde_json::json!([]));

        update["retainMissingShortEvents"] = serde_json::json!(true);
        update["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"eng","title":"","text":""}
        ]);
        let explicit =
            build_program_provider_data(&update.to_string(), Some(merged.json.as_bytes()));
        assert!(explicit.success, "{explicit:?}");
        let stored: serde_json::Value = serde_json::from_str(&explicit.json).unwrap();
        assert_eq!(stored["shortEvents"], update["shortEvents"]);
        assert_eq!(explicit.description_merge.unwrap()["shortLanguage"], "eng");
    }

    #[test]
    fn detail_update_replaces_only_received_languages() {
        let mut initial = minimal_program_request_value();
        initial["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":""}
        ]);
        initial["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","text":"日本語の詳細"},
            {"parseStatus":"OK","languageCode":"eng","text":"Previous English details"}
        ]);
        initial["extendedItems"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","description":"出演","text":"出演者"},
            {"parseStatus":"OK","languageCode":"eng","description":"Cast","text":"Previous cast"}
        ]);
        let previous = build_program_provider_data(&initial.to_string(), None);
        assert!(previous.success, "{previous:?}");

        let mut update = minimal_program_request_value();
        update["updateOnlyExtended"] = serde_json::json!(true);
        update["source"]["tableId"] = serde_json::json!(0x58);
        update["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":false,"complete":true}
        ]);
        update["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"eng","text":"English details"}
        ]);
        let result = build_schedule_fixture(&update, Some(previous.json.as_bytes()));
        assert!(result.success, "{result:?}");
        let stored: serde_json::Value = serde_json::from_str(&result.json).unwrap();
        assert_eq!(stored["extendedTexts"][0]["text"], "English details");
        assert_eq!(stored["extendedTexts"][1]["text"], "日本語の詳細");
        assert_eq!(stored["extendedTexts"].as_array().unwrap().len(), 2);
        assert_eq!(stored["extendedItems"].as_array().unwrap().len(), 1);
        assert_eq!(stored["extendedItems"][0]["languageCode"], "jpn");
        let facts = result.description_merge.unwrap();
        assert_eq!(facts["shortLanguage"], "jpn");
        assert_eq!(facts["extendedTexts"], stored["extendedTexts"]);
        assert_eq!(facts["extendedItems"], stored["extendedItems"]);
        assert_eq!(facts["retainExistingDescription"], false);

        // 基本表の更新にも別言語の拡張記述子がある場合、未更新言語を残す。
        update["updateOnlyExtended"] = serde_json::json!(false);
        update
            .as_object_mut()
            .unwrap()
            .remove("observedScheduleDetails");
        update["source"]["tableId"] = serde_json::json!(0x4e);
        update["shortEvents"] = initial["shortEvents"].clone();
        let basic =
            build_program_provider_data(&update.to_string(), Some(previous.json.as_bytes()));
        assert!(basic.success, "{basic:?}");
        let stored: serde_json::Value = serde_json::from_str(&basic.json).unwrap();
        assert_eq!(stored["extendedTexts"][0]["text"], "English details");
        assert_eq!(stored["extendedTexts"][1]["text"], "日本語の詳細");
        assert_eq!(stored["extendedItems"][0]["languageCode"], "jpn");
        assert_eq!(
            basic.description_merge.unwrap()["retainExistingDescription"],
            false
        );
    }

    fn build_schedule_fixture(
        fixture: &serde_json::Value,
        existing: Option<&[u8]>,
    ) -> ProviderDataResult {
        let mut request = fixture.clone();
        if request.get("observedScheduleDetails").is_some() {
            let texts = std::mem::replace(&mut request["extendedTexts"], serde_json::json!([]));
            let items = std::mem::replace(&mut request["extendedItems"], serde_json::json!([]));
            request["observedScheduleDetails"][0]["descriptors"] = serde_json::json!({
                "extendedTexts": texts, "extendedItems": items
            });
        }
        build_program_provider_data(&request.to_string(), existing)
    }

    #[test]
    fn present_following_replay_preserves_schedule_details_until_their_source_updates() {
        let mut pf = minimal_program_request_value();
        pf["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":""}
        ]);
        pf["extendedItems"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","description":"出演","text":"出演者"}
        ]);
        let mut combined = pf.clone();
        combined["extendedItems"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "parseStatus":"OK","languageCode":"jpn","description":"司会","text":"司会者"
            }));
        combined["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x59,"sectionNumber":0,"tableComplete":true,"complete":true}
        ]);
        let saved = build_schedule_fixture(&combined, None);
        assert!(saved.success, "{saved:?}");
        let replay = build_schedule_fixture(&pf, Some(saved.json.as_bytes()));
        assert!(replay.success, "{replay:?}");
        let stored: serde_json::Value = serde_json::from_str(&replay.json).unwrap();
        assert_eq!(stored["extendedItems"], combined["extendedItems"]);
        assert_eq!(
            replay.description_merge.unwrap()["extendedItems"],
            combined["extendedItems"]
        );

        // baseのp/f行は受理したp/fイベント自体の詳細だけを持つ。
        let base_pf = build_schedule_fixture(&pf, None);
        let mut base_blob: serde_json::Value = serde_json::from_str(&base_pf.json).unwrap();
        base_blob
            .as_object_mut()
            .unwrap()
            .remove("scheduleDetailSources");
        let legacy = build_schedule_fixture(&pf, Some(base_blob.to_string().as_bytes()));
        assert!(legacy.success, "{legacy:?}");
        let legacy: serde_json::Value = serde_json::from_str(&legacy.json).unwrap();
        assert_eq!(legacy["extendedItems"], pf["extendedItems"]);

        // 出所を記録する前の拡張schedule単独行は、行のsourceから詳細の出所が分かる。
        let mut schedule_only = combined.clone();
        schedule_only["source"]["tableId"] = serde_json::json!(0x58);
        schedule_only["source"]["version"] = serde_json::json!(1);
        let saved_schedule = build_schedule_fixture(&schedule_only, None);
        assert!(saved_schedule.success, "{saved_schedule:?}");
        let mut legacy_schedule: serde_json::Value =
            serde_json::from_str(&saved_schedule.json).unwrap();
        legacy_schedule
            .as_object_mut()
            .unwrap()
            .remove("scheduleDetailSources");
        let replay_legacy_schedule =
            build_schedule_fixture(&pf, Some(&serde_json::to_vec(&legacy_schedule).unwrap()));
        assert!(replay_legacy_schedule.success, "{replay_legacy_schedule:?}");
        let stored: serde_json::Value = serde_json::from_str(&replay_legacy_schedule.json).unwrap();
        assert_eq!(stored["extendedItems"], combined["extendedItems"]);

        let mut update = pf.clone();
        update["source"]["tableId"] = serde_json::json!(0x58);
        update["source"]["version"] = serde_json::json!(2);
        update["updateOnlyExtended"] = serde_json::json!(true);
        update["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":true,
             "complete":true}
        ]);
        let smaller = build_schedule_fixture(&update, Some(replay.json.as_bytes()));
        assert!(smaller.success, "{smaller:?}");
        let stored: serde_json::Value = serde_json::from_str(&smaller.json).unwrap();
        assert_eq!(stored["extendedItems"], pf["extendedItems"]);
        assert_eq!(
            smaller.description_merge.unwrap()["extendedItems"],
            pf["extendedItems"]
        );

        update["extendedItems"] = serde_json::json!([]);
        update["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":true,"complete":false}
        ]);
        let malformed = build_schedule_fixture(&update, Some(smaller.json.as_bytes()));
        assert!(malformed.success, "{malformed:?}");
        let stored: serde_json::Value = serde_json::from_str(&malformed.json).unwrap();
        assert_eq!(stored["extendedItems"], pf["extendedItems"]);
        update["observedScheduleDetails"][0]["complete"] = serde_json::json!(true);
        let removed = build_schedule_fixture(&update, Some(malformed.json.as_bytes()));
        assert!(removed.success, "{removed:?}");
        let stored: serde_json::Value = serde_json::from_str(&removed.json).unwrap();
        assert_eq!(stored["extendedItems"], serde_json::json!([]));
        assert_eq!(
            removed.description_merge.unwrap()["retainExistingDescription"],
            false
        );

        // 日送りでtable_idが変わり、版番号が同じでも、確定した同系列の詳細に従う。
        let mut rolled = pf.clone();
        rolled["extendedItems"] = serde_json::json!([]);
        rolled["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":true,"complete":true}
        ]);
        let rolled = build_schedule_fixture(&rolled, Some(replay.json.as_bytes()));
        assert!(rolled.success, "{rolled:?}");
        let stored: serde_json::Value = serde_json::from_str(&rolled.json).unwrap();
        assert_eq!(stored["extendedItems"], serde_json::json!([]));

        // 新形式のp/f単独行は同値版でも、解析器が受理した新しい詳細へ更新する。
        combined
            .as_object_mut()
            .unwrap()
            .remove("observedScheduleDetails");
        let pf_only = build_schedule_fixture(&combined, None);
        assert!(pf_only.success, "{pf_only:?}");
        let new_pf = build_schedule_fixture(&pf, Some(pf_only.json.as_bytes()));
        assert!(new_pf.success, "{new_pf:?}");
        let stored: serde_json::Value = serde_json::from_str(&new_pf.json).unwrap();
        assert_eq!(stored["extendedItems"], pf["extendedItems"]);
    }

    #[test]
    fn incomplete_higher_detail_preserves_stored_language_instead_of_lower_fallback() {
        let details = |language: &str, text: &str| {
            serde_json::json!({
                "extendedTexts":[{"parseStatus":"OK","languageCode":language,"text":text}],
                "extendedItems":[{"parseStatus":"OK","languageCode":language,"description":"出演","text":text}]
            })
        };
        let old = details("jpn", "old");
        let new = details("jpn", "new");
        let english = details("eng", "english");
        let corrected = details("jpn", "corrected");
        let observation = |table: i64, incomplete: bool, descriptors: &serde_json::Value| {
            serde_json::json!({
                "pid":18,"tableId":table,"sectionNumber":0,"tableComplete":true,"complete":true,
                "incompleteLanguages": if incomplete { vec!["jpn"] } else { Vec::new() },
                "descriptors":descriptors
            })
        };
        let check =
            |result: ProviderDataResult, japanese: &serde_json::Value, has_english: bool| {
                assert!(result.success, "{result:?}");
                let blob: serde_json::Value = serde_json::from_str(&result.json).unwrap();
                let merge = result.description_merge.unwrap();
                assert_eq!(merge["shortLanguage"], "jpn");
                assert_eq!(merge["retainExistingDescription"], false);
                for column in ["extendedTexts", "extendedItems"] {
                    for data in [&blob, &merge] {
                        let values = data[column].as_array().unwrap();
                        assert_eq!(
                            values
                                .iter()
                                .filter(|v| v["languageCode"] == "jpn")
                                .collect::<Vec<_>>(),
                            vec![&japanese[column][0]]
                        );
                        assert_eq!(
                            values
                                .iter()
                                .filter(|v| v["languageCode"] == "eng")
                                .collect::<Vec<_>>(),
                            if has_english {
                                vec![&english[column][0]]
                            } else {
                                Vec::new()
                            }
                        );
                    }
                }
            };
        for lower_table in [0x4e, 0x50, 0x59] {
            let mut initial = minimal_program_request_value();
            initial["source"]["tableId"] = serde_json::json!(lower_table);
            initial["shortEvents"] = serde_json::json!([
                {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":""}
            ]);
            let short_only = build_program_provider_data(&initial.to_string(), None);
            assert!(short_only.success, "{short_only:?}");
            initial["extendedTexts"] = old["extendedTexts"].clone();
            initial["extendedItems"] = old["extendedItems"].clone();
            let saved = build_program_provider_data(&initial.to_string(), None);
            assert!(saved.success, "{saved:?}");
            let mut legacy: serde_json::Value = serde_json::from_str(&saved.json).unwrap();
            legacy["schemaVersion"] = serde_json::json!(1);
            let legacy = legacy.to_string();
            let mut incoming = initial.clone();
            incoming["extendedTexts"] = serde_json::json!([]);
            incoming["extendedItems"] = serde_json::json!([]);
            let lower = observation(lower_table, false, &new);
            let higher = observation(0x58, true, &english);
            for order in [[&lower, &higher], [&higher, &lower]] {
                incoming["observedScheduleDetails"] = serde_json::json!(order);
                check(
                    build_program_provider_data(&incoming.to_string(), None),
                    &new,
                    true,
                );
                check(
                    build_program_provider_data(
                        &incoming.to_string(),
                        Some(short_only.json.as_bytes()),
                    ),
                    &new,
                    true,
                );
                check(
                    build_program_provider_data(&incoming.to_string(), Some(saved.json.as_bytes())),
                    &old,
                    true,
                );
                // v2移行の既存契約に従い、旧形式をv2の保存済み値として解釈しない。
                let rejected =
                    build_program_provider_data(&incoming.to_string(), Some(legacy.as_bytes()));
                assert!(!rejected.success);
                assert!(rejected.description_merge.is_none());
            }
            let completed_higher = observation(0x58, false, &corrected);
            for order in [[&lower, &completed_higher], [&completed_higher, &lower]] {
                incoming["observedScheduleDetails"] = serde_json::json!(order);
                check(
                    build_program_provider_data(&incoming.to_string(), Some(saved.json.as_bytes())),
                    &corrected,
                    false,
                );
            }
            incoming["observedScheduleDetails"] = serde_json::json!([lower]);
            check(
                build_program_provider_data(&incoming.to_string(), Some(saved.json.as_bytes())),
                &new,
                false,
            );
        }
    }

    #[test]
    fn incomplete_detail_keeps_other_items_until_the_language_is_complete() {
        let mut request = minimal_program_request_value();
        let production = serde_json::json!({
            "parseStatus":"OK","languageCode":"jpn","description":"制作","text":"制作人甲"
        });
        let director = serde_json::json!({
            "parseStatus":"OK","languageCode":"jpn","description":"監督","text":"監督者乙"
        });
        request["extendedItems"] = serde_json::json!([production.clone(), director.clone()]);
        request["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":true,"complete":true}
        ]);
        let previous = build_schedule_fixture(&request, None);
        assert!(previous.success, "{previous:?}");

        let mut updated_production = production.clone();
        updated_production["text"] = serde_json::json!("制作人乙");
        request["extendedItems"] = serde_json::json!([updated_production.clone()]);
        request["observedScheduleDetails"][0]["complete"] = serde_json::json!(false);
        let partial = build_schedule_fixture(&request, Some(previous.json.as_bytes()));
        assert!(partial.success, "{partial:?}");
        let stored: serde_json::Value = serde_json::from_str(&partial.json).unwrap();
        assert_eq!(
            stored["extendedItems"],
            serde_json::json!([production, director])
        );

        request["observedScheduleDetails"][0]["complete"] = serde_json::json!(true);
        let complete = build_schedule_fixture(&request, Some(partial.json.as_bytes()));
        assert!(complete.success, "{complete:?}");
        let stored: serde_json::Value = serde_json::from_str(&complete.json).unwrap();
        assert_eq!(stored["extendedItems"], request["extendedItems"]);

        let english = serde_json::json!({
            "parseStatus":"OK","languageCode":"eng","description":"Music","text":"Performer"
        });
        let mut bilingual = request.clone();
        bilingual["extendedItems"]
            .as_array_mut()
            .unwrap()
            .extend([director, english.clone()]);
        let previous = build_schedule_fixture(&bilingual, None);
        assert!(previous.success, "{previous:?}");
        request["observedScheduleDetails"][0]["incompleteLanguages"] = serde_json::json!(["eng"]);
        let partial = build_schedule_fixture(&request, Some(previous.json.as_bytes()));
        assert!(partial.success, "{partial:?}");
        let stored: serde_json::Value = serde_json::from_str(&partial.json).unwrap();
        assert_eq!(
            stored["extendedItems"],
            serde_json::json!([english, request["extendedItems"][0]])
        );

        let mut repeated = request.clone();
        let mut another_production = request["extendedItems"][0].clone();
        another_production["text"] = serde_json::json!("制作人丙");
        repeated["extendedItems"]
            .as_array_mut()
            .unwrap()
            .push(another_production.clone());
        repeated["observedScheduleDetails"][0]["incompleteLanguages"] = serde_json::json!([]);
        let previous = build_schedule_fixture(&repeated, None);
        assert!(previous.success, "{previous:?}");
        request["observedScheduleDetails"][0]["complete"] = serde_json::json!(false);
        let partial = build_schedule_fixture(&request, Some(previous.json.as_bytes()));
        assert!(partial.success, "{partial:?}");
        let stored: serde_json::Value = serde_json::from_str(&partial.json).unwrap();
        assert_eq!(
            stored["extendedItems"],
            serde_json::json!([request["extendedItems"][0], another_production])
        );
    }

    #[test]
    fn schedule_coverage_keeps_one_disjoint_fact_per_language() {
        let parse = |value: serde_json::Value| {
            serde_json::from_value::<ScheduleDetailSourceV2>(value).unwrap()
        };
        let mut coverage = parse(serde_json::json!({
            "pid":18,"tableId":0x58,
            "languageOverrides":{"jpn":{"cycle":-1,"present":true}}
        }));
        assert!(coverage.valid_coverage());
        assert_eq!(coverage.confirmed_language("eng"), None);
        let complete = parse(serde_json::json!({
            "pid":18,"tableId":0x58,"sectionNumber":0,
            "knownPresentLanguages":["eng"],"languageOverrides":{"jpn":null}
        }));
        assert!(complete.valid_coverage());
        coverage.merge_coverage(&complete);
        assert_eq!(
            serde_json::to_value(&coverage).unwrap(),
            serde_json::json!({
                "pid":18,"tableId":0x58,"sectionNumber":0,
                "knownPresentLanguages":["eng"],"languageOverrides":{"jpn":{"cycle":-1,"present":true}}
            })
        );
        let older_complete = parse(serde_json::json!({
            "pid":18,"tableId":0x58,"sectionNumber":64
        }));
        coverage.merge_coverage(&older_complete);
        assert_eq!(
            coverage.confirmed_language("jpn"),
            Some(ScheduleLanguageObservationV1 {
                cycle: -1,
                present: false
            })
        );
        assert!(coverage.valid_coverage());
        let delayed_positive = parse(serde_json::json!({
            "pid":18,"tableId":0x58,"languageOverrides":{"jpn":{"cycle":-1,"present":true}}
        }));
        coverage.merge_coverage(&delayed_positive);
        assert_eq!(
            coverage.confirmed_language("jpn"),
            Some(ScheduleLanguageObservationV1 {
                cycle: -1,
                present: true
            })
        );
        let refreshed = parse(serde_json::json!({
            "pid":18,"tableId":0x58,"sectionNumber":0,"knownPresentLanguages":["jpn"]
        }));
        coverage.merge_coverage(&refreshed);
        assert_eq!(coverage, refreshed);
        assert_eq!(
            coverage.confirmed_language("eng"),
            Some(ScheduleLanguageObservationV1 {
                cycle: 0,
                present: false
            })
        );
        assert!(coverage.valid_coverage());

        // 同じ言語の二重記録・基準周期の冗長な例外・根拠のない未掲載を拒否する。
        for invalid in [
            serde_json::json!({"pid":18,"tableId":0x58,"sectionNumber":0,
                "knownPresentLanguages":["jpn"],"languageOverrides":{"jpn":null}}),
            serde_json::json!({"pid":18,"tableId":0x58,"sectionNumber":0,
                "languageOverrides":{"jpn":{"cycle":0,"present":true}}}),
            serde_json::json!({"pid":18,"tableId":0x58,
                "languageOverrides":{"jpn":null}}),
            serde_json::json!({"pid":18,"tableId":0x58,
                "languageOverrides":{"jpn":{"cycle":-1,"present":false}}}),
            serde_json::json!({"pid":18,"tableId":0x58,"sectionNumber":64,
                "languageOverrides":{"jpn":{"cycle":0,"present":false}}}),
        ] {
            assert!(!parse(invalid).valid_coverage());
        }
        for field in [
            "presentLanguageCycles",
            "undecodedLanguages",
            "languagesNotWithdrawn",
        ] {
            let mut old = serde_json::json!({"pid":18,"tableId":0x58,"sectionNumber":0});
            old[field] = serde_json::json!({});
            assert!(serde_json::from_value::<ScheduleDetailSourceV2>(old).is_err());
        }
    }

    #[test]
    fn unknown_extended_language_preserves_unobserved_details_and_updates_known_languages() {
        use crate::descriptors::{extended_item, parse_event_descriptors};
        let old_japanese = extended_item(0, b"jpn", b"\x0eA", b"\x0eB");
        let english = extended_item(0, b"eng", b"\x0eC", b"\x0eD");
        let new_japanese = extended_item(0, b"jpn", b"\x0eI", b"\x0eJ");
        let unknown = extended_item(0, b"\0\0\0", b"\x0eE", b"\x0eF");
        for onid in [4, 0x7fe0] {
            let request = |wire: &[u8]| {
                let parsed = parse_event_descriptors(wire, onid);
                let mut request = minimal_program_request_value();
                request["extendedItems"] = serde_json::json!(parsed
                    .extended_items
                    .iter()
                    .map(|item| {
                        serde_json::json!({"parseStatus":"OK","languageCode":item.language_code,
                        "description":item.item_description,"text":item.item_text})
                    })
                    .collect::<Vec<_>>());
                request["observedScheduleDetails"] = serde_json::json!([{
                    "pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":true,"complete":true,
                    "incompleteLanguages":parsed.incomplete_extended_languages,
                    "languageCoverageIncomplete":parsed.unknown_extended_language
                }]);
                request
            };
            let stored_items = |result: ProviderDataResult| {
                assert!(result.success, "{result:?}");
                let data: serde_json::Value = serde_json::from_str(&result.json).unwrap();
                data["extendedItems"].clone()
            };
            let initial = request(&[old_japanese.as_slice(), english.as_slice()].concat());
            let stored = build_schedule_fixture(&initial, None);
            assert!(stored.success, "{stored:?}");
            assert_eq!(stored.schema_version, PROGRAM_SCHEMA_VERSION);
            assert!(extract_program_key_result(stored.json.as_bytes()).is_some());
            let known = request(&new_japanese)["extendedItems"][0].clone();
            let retained = request(&english)["extendedItems"][0].clone();
            for order in [[&new_japanese, &unknown], [&unknown, &new_japanese]] {
                let input = request(&order.into_iter().flatten().copied().collect::<Vec<_>>());
                assert_eq!(
                    input["observedScheduleDetails"][0]["languageCoverageIncomplete"],
                    true
                );
                let updated = build_schedule_fixture(&input, Some(stored.json.as_bytes()));
                assert_eq!(updated.schema_version, PROGRAM_SCHEMA_VERSION);
                let mut updated_json: serde_json::Value =
                    serde_json::from_str(&updated.json).unwrap();
                assert_eq!(updated_json["schemaVersion"], 2);
                // 同周期で掲載済みの言語は例外に重複せず基準集合へ統合する。
                let coverage = &updated_json["scheduleDetailSources"]["18:5"];
                assert_eq!(
                    coverage["knownPresentLanguages"],
                    serde_json::json!(["eng", "jpn"])
                );
                assert!(coverage.get("languageOverrides").is_none());
                assert!(extract_program_key_result(updated.json.as_bytes()).is_some());
                for row in [&stored.json, &updated.json] {
                    let mut old: serde_json::Value = serde_json::from_str(row).unwrap();
                    old["schemaVersion"] = serde_json::json!(1);
                    let old = old.to_string();
                    assert!(extract_program_key_result(old.as_bytes()).is_none());
                    assert!(!build_schedule_fixture(&input, Some(old.as_bytes())).success);
                }
                // 同じv2でも未知の入れ子は受理しない。
                updated_json["scheduleDetailSources"]["jpn"]["unknown"] = serde_json::json!(true);
                assert!(extract_program_key_result(updated_json.to_string().as_bytes()).is_none());
                assert_eq!(
                    stored_items(updated.clone()),
                    serde_json::json!([retained, known])
                );
                assert_eq!(
                    stored_items(build_schedule_fixture(&input, None)),
                    serde_json::json!([known])
                );
                let withdrawn =
                    build_schedule_fixture(&request(&new_japanese), Some(updated.json.as_bytes()));
                assert_eq!(stored_items(withdrawn), serde_json::json!([known]));
            }
            for (family, other) in [(0x58, 0x68), (0x68, 0x58)] {
                let at = |mut request: serde_json::Value, table, section| {
                    request["observedScheduleDetails"][0]["tableId"] = serde_json::json!(table);
                    request["observedScheduleDetails"][0]["sectionNumber"] =
                        serde_json::json!(section);
                    request
                };
                let old = at(request(&old_japanese), family + 1, 0);
                let mixed = at(
                    request(&[new_japanese.as_slice(), &unknown].concat()),
                    family,
                    192,
                );
                let same_detail = at(request(&new_japanese), other, 192);
                let mut saved = build_schedule_fixture(&old, None);
                assert!(saved.success, "{saved:?}");
                for observation in [&mixed, &same_detail, &old] {
                    saved = build_schedule_fixture(observation, Some(saved.json.as_bytes()));
                    assert_eq!(stored_items(saved.clone()), serde_json::json!([known]));
                }
            }
            let input = request(&unknown);
            let recovered = input["extendedItems"][0].clone();
            assert_eq!(recovered["languageCode"], "jpn");
            let updated = build_schedule_fixture(&input, Some(stored.json.as_bytes()));
            assert_eq!(
                stored_items(updated.clone()),
                serde_json::json!([retained, recovered])
            );
            let withdrawn = build_schedule_fixture(&request(&[]), Some(updated.json.as_bytes()));
            assert_eq!(stored_items(withdrawn), serde_json::json!([]));
        }
    }

    #[test]
    fn unconfirmed_absence_preserves_details_but_confirmed_absence_removes_them() {
        let mut request = minimal_program_request_value();
        request["extendedItems"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","description":"監督","text":"監督者乙"}
        ]);
        request["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":64,"tableComplete":true,"complete":true}
        ]);
        let previous = build_schedule_fixture(&request, None);
        assert!(previous.success, "{previous:?}");

        let mut empty = request.clone();
        empty["extendedItems"] = serde_json::json!([]);
        empty["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":64,"tableComplete":true,"complete":false}
        ]);
        let other_day = build_schedule_fixture(&empty, Some(previous.json.as_bytes()));
        assert!(other_day.success, "{other_day:?}");
        let stored: serde_json::Value = serde_json::from_str(&other_day.json).unwrap();
        assert_eq!(stored["extendedItems"], request["extendedItems"]);

        empty["observedScheduleDetails"][0]["complete"] = serde_json::json!(true);
        // 記述子候補が必要であり、旧形式では確定観測を報告できない。
        let mut obsolete = empty.clone();
        obsolete["observedScheduleDetails"][0]["descriptors"] = serde_json::json!({
            "extendedTexts": [], "extendedItems": []
        });
        obsolete["observedScheduleDetails"][0]["languages"] = serde_json::json!([]);
        obsolete["observedScheduleDetails"][0]["presentLanguages"] = serde_json::json!([]);
        let invalid =
            build_program_provider_data(&obsolete.to_string(), Some(previous.json.as_bytes()));
        assert!(!invalid.success);
        assert_eq!(invalid.error_code, "PROGRAM_REQUEST_PARSE_FAILED");

        let same_day = build_schedule_fixture(&empty, Some(previous.json.as_bytes()));
        assert!(same_day.success, "{same_day:?}");
        let stored: serde_json::Value = serde_json::from_str(&same_day.json).unwrap();
        assert_eq!(stored["extendedItems"], empty["extendedItems"]);
        request["observedScheduleDetails"][0]["tableComplete"] = serde_json::json!(false);
        let replay = build_schedule_fixture(&request, Some(same_day.json.as_bytes()));
        assert!(replay.success, "{replay:?}");
        let stored: serde_json::Value = serde_json::from_str(&replay.json).unwrap();
        assert_eq!(stored["extendedItems"], empty["extendedItems"]);
    }

    #[test]
    fn independent_schedule_publications_do_not_roll_back_corrections_or_withdrawals() {
        for (old_table, old_section, new_table, new_section) in [
            (0x59, 0, 0x58, 0xc0),
            (0x58, 0x80, 0x58, 0x40),
            (0x69, 0, 0x68, 0xc0),
        ] {
            let request = |table, section, details: Option<&str>| {
                let mut record = minimal_program_request_value();
                record["shortEvents"] = serde_json::json!([
                    {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":""}
                ]);
                if let Some(text) = details {
                    record["extendedItems"] = serde_json::json!([
                        {"parseStatus":"OK","languageCode":"jpn","description":"制作","text":text}
                    ]);
                }
                record["observedScheduleDetails"] = serde_json::json!([
                    {"pid":18,"tableId":table,"sectionNumber":section,
                     "tableComplete":true,"complete":true}
                ]);
                record
            };
            let old = request(old_table, old_section, Some("制作人甲"));
            let old_empty = request(old_table, old_section, None);
            let old_row = build_schedule_fixture(&old, None);
            assert!(old_row.success, "{old_row:?}");

            let empty_first = request(new_table, new_section, None);
            let empty_row = build_schedule_fixture(&empty_first, None);
            assert!(empty_row.success, "{empty_row:?}");
            let replay = build_schedule_fixture(&old, Some(empty_row.json.as_bytes()));
            assert!(replay.success, "{replay:?}");
            let blob: serde_json::Value = serde_json::from_str(&replay.json).unwrap();
            assert_eq!(blob["extendedItems"], empty_first["extendedItems"]);

            let mut english = empty_first.clone();
            english["extendedTexts"] = serde_json::json!([
                {"parseStatus":"OK","languageCode":"eng","text":"English description"}
            ]);

            for broken in [serde_json::json!([]), serde_json::json!(["fra"])] {
                english["observedScheduleDetails"][0]["incompleteLanguages"] = broken;
                for base in [None, Some(old_row.json.as_bytes())] {
                    let english_row = build_schedule_fixture(&english, base);
                    assert!(english_row.success, "{english_row:?}");
                    let replay = build_schedule_fixture(&old, Some(english_row.json.as_bytes()));
                    assert!(replay.success, "{replay:?}");
                    let blob: serde_json::Value = serde_json::from_str(&replay.json).unwrap();
                    assert_eq!(blob["extendedItems"], english["extendedItems"]);
                    assert_eq!(blob["extendedTexts"], english["extendedTexts"]);
                }
            }

            for details in [Some("制作人乙"), None] {
                let new = request(new_table, new_section, details);
                let new_row = build_schedule_fixture(&new, Some(old_row.json.as_bytes()));
                assert!(new_row.success, "{new_row:?}");
                for delayed in [&old, &old_empty] {
                    let replay = build_schedule_fixture(delayed, Some(new_row.json.as_bytes()));
                    assert!(replay.success, "{replay:?}");
                    let blob: serde_json::Value = serde_json::from_str(&replay.json).unwrap();
                    assert_eq!(blob["extendedItems"], new["extendedItems"]);
                    assert_eq!(
                        replay.description_merge.unwrap()["extendedItems"],
                        new["extendedItems"]
                    );
                }
            }
        }
    }

    #[test]
    fn delayed_complete_schedule_cannot_roll_back_details_saved_from_another_family() {
        let request = |table, section, text: &str| {
            let mut record = minimal_program_request_value();
            record["shortEvents"] = serde_json::json!([
                {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":""}
            ]);
            record["extendedTexts"] = serde_json::json!([
                {"parseStatus":"OK","languageCode":"jpn","text":text}
            ]);
            record["extendedItems"] = serde_json::json!([
                {"parseStatus":"OK","languageCode":"jpn","description":"制作","text":text}
            ]);
            record["observedScheduleDetails"] = serde_json::json!([
                {"pid":18,"tableId":table,"sectionNumber":section,
                 "tableComplete":true,"complete":true}
            ]);
            record
        };
        for (family, other) in [(0x50, 0x60), (0x60, 0x50)] {
            let stale = request(family + 9, 0, "制作人甲");
            let correction = request(family + 8, 0xc0, "制作人乙");
            let other_correction = request(other + 8, 0xc0, "制作人乙");
            let mut broken = request(family + 8, 0x80, "不正な詳細");
            broken["observedScheduleDetails"][0]["incompleteLanguages"] =
                serde_json::json!(["jpn"]);
            let latest = request(family + 8, 0x80, "制作人丙");
            let mut previous = None::<ProviderDataResult>;
            for (incoming, expected, source) in [
                (&stale, &stale, family + 9),
                (&correction, &correction, family + 8),
                (&other_correction, &correction, other + 8),
                (&broken, &correction, other + 8),
                (&stale, &correction, other + 8),
                (&latest, &latest, family + 8),
            ] {
                let existing = previous.as_ref().map(|result| result.json.as_bytes());
                let result = build_schedule_fixture(incoming, existing);
                assert!(result.success, "{result:?}");
                let blob: serde_json::Value = serde_json::from_str(&result.json).unwrap();
                let description = result.description_merge.as_ref().unwrap();
                assert_eq!(blob["scheduleDetailSources"]["jpn"]["tableId"], source);
                for column in ["extendedTexts", "extendedItems"] {
                    assert_eq!(blob[column], expected[column]);
                    assert_eq!(description[column], expected[column]);
                }
                previous = Some(result);
            }
        }
    }

    #[test]
    fn confirmed_withdrawal_cannot_revive_a_same_cycle_partial_from_another_family() {
        for (family, other) in [(0x58, 0x68), (0x68, 0x58)] {
            let request = |table, section, complete, item: Option<&str>| {
                let mut record = minimal_program_request_value();
                if let Some(text) = item {
                    record["extendedTexts"] = serde_json::json!([
                        {"parseStatus":"OK","languageCode":"jpn","text":text}
                    ]);
                    record["extendedItems"] = serde_json::json!([
                        {"parseStatus":"OK","languageCode":"jpn","description":"制作","text":text}
                    ]);
                }
                record["observedScheduleDetails"] = serde_json::json!([
                    {"pid":18,"tableId":table,"sectionNumber":section,
                     "tableComplete":complete,"complete":true}
                ]);
                record
            };
            let partial = request(family, 0xc0, false, Some("旧制作"));
            let confirmed = request(family, 0xc0, true, Some("訂正制作"));
            let confirmed_other = request(other, 0xc0, true, Some("訂正制作"));
            let withdrawn = request(other, 0x80, true, None);
            let new = request(family, 0x80, true, Some("再掲載"));
            let mut previous = None::<ProviderDataResult>;
            for (incoming, expected) in [
                (&partial, &partial),
                (&confirmed, &confirmed),
                (&confirmed_other, &confirmed_other),
                (&withdrawn, &withdrawn),
                (&partial, &withdrawn),
                (&new, &new),
            ] {
                let existing = previous.as_ref().map(|result| result.json.as_bytes());
                let result = build_schedule_fixture(incoming, existing);
                assert!(result.success, "{result:?}");
                let blob: serde_json::Value = serde_json::from_str(&result.json).unwrap();
                let description = result.description_merge.as_ref().unwrap();
                for column in ["extendedTexts", "extendedItems"] {
                    assert_eq!(blob[column], expected[column]);
                    assert_eq!(description[column], expected[column]);
                }
                previous = Some(result);
            }
        }
    }

    #[test]
    fn incomplete_language_preserves_last_confirmed_schedule_observation() {
        let request = |section, japanese: Option<&str>, broken| {
            let mut record = minimal_program_request_value();
            record["shortEvents"] = serde_json::json!([
                {"parseStatus":"OK","languageCode":"jpn","title":"番組","text":""}
            ]);
            if let Some(text) = japanese {
                record["extendedItems"] = serde_json::json!([
                    {"parseStatus":"OK","languageCode":"jpn","description":"制作","text":text}
                ]);
            }
            record["observedScheduleDetails"] = serde_json::json!([
                {"pid":18,"tableId":0x58,"sectionNumber":section,"tableComplete":true,
                 "complete":true,
                 "incompleteLanguages":broken}
            ]);
            record
        };
        let old = request(0x80, Some("旧制作"), Vec::<&str>::new());
        let mut broken = request(0, None, vec!["jpn"]);
        broken["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"eng","text":"English"}
        ]);

        let mut partial = old.clone();
        partial["observedScheduleDetails"][0]["tableComplete"] = serde_json::json!(false);
        let mut pf = old.clone();
        pf.as_object_mut()
            .unwrap()
            .remove("observedScheduleDetails");
        let mut other = pf.clone();
        other["source"]["tableId"] = serde_json::json!(0x4f);
        let publish = |record: &serde_json::Value, stored: Option<&ProviderDataResult>| {
            let result =
                build_schedule_fixture(record, stored.map(|stored| stored.json.as_bytes()));
            assert!(result.success, "{result:?}");
            result
        };
        for mid in [None, Some("訂正制作")] {
            let middle = request(0x40, mid, vec![]);
            let old_row = publish(&old, None);
            let expected = &middle["extendedItems"];
            for base in [None, Some(&old_row)] {
                for (first, second) in [(&middle, &broken), (&broken, &middle)] {
                    let first_row = publish(first, base);
                    let mut row = publish(second, Some(&first_row));
                    for replay in [&pf, &other, &old, &partial] {
                        row = publish(replay, Some(&row));
                        let saved: serde_json::Value = serde_json::from_str(&row.json).unwrap();
                        assert_eq!(&saved["extendedItems"], expected);
                        assert_eq!(saved["extendedTexts"], broken["extendedTexts"]);
                        assert_eq!(
                            &row.description_merge.as_ref().unwrap()["extendedItems"],
                            expected
                        );
                    }
                    let restored = request(0, Some("再掲載"), vec![]);
                    let row = publish(&restored, Some(&row));
                    let saved: serde_json::Value = serde_json::from_str(&row.json).unwrap();
                    assert_eq!(saved["extendedItems"], restored["extendedItems"]);
                }
            }
        }
    }

    #[test]
    fn ambiguous_same_cycle_holds_partial_and_refreshes_from_a_complete_table() {
        let mut current = minimal_program_request_value();
        current["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"jpn","text":"新版"}
        ]);
        current["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0xc0,"complete":true,
             "tableComplete":true}
        ]);
        let mut old = current.clone();
        old["extendedTexts"][0]["text"] = serde_json::json!("旧版");
        let mut withdrawn = current.clone();

        withdrawn["extendedTexts"] = serde_json::json!([]);
        for expected in [&current, &withdrawn] {
            let baseline = build_schedule_fixture(expected, None);
            assert!(baseline.success, "{baseline:?}");
            for delayed in [&old, &withdrawn] {
                let mut partial = delayed.clone();
                partial["observedScheduleDetails"][0]["tableComplete"] = serde_json::json!(false);
                let retained = build_schedule_fixture(&partial, Some(baseline.json.as_bytes()));
                assert!(retained.success, "{retained:?}");
                let blob: serde_json::Value = serde_json::from_str(&retained.json).unwrap();
                assert_eq!(blob["extendedTexts"], expected["extendedTexts"]);
                assert_eq!(
                    retained.description_merge.unwrap()["extendedTexts"],
                    expected["extendedTexts"]
                );
            }
            let refreshed = build_schedule_fixture(&old, Some(baseline.json.as_bytes()));
            assert!(refreshed.success, "{refreshed:?}");
            let blob: serde_json::Value = serde_json::from_str(&refreshed.json).unwrap();
            assert_eq!(blob["extendedTexts"], old["extendedTexts"]);

            let converged = build_schedule_fixture(expected, Some(refreshed.json.as_bytes()));
            assert!(converged.success, "{converged:?}");
            let blob: serde_json::Value = serde_json::from_str(&converged.json).unwrap();
            assert_eq!(blob["extendedTexts"], expected["extendedTexts"]);
        }
    }

    #[test]
    fn detail_update_recomputes_truncation_for_replaced_and_untouched_languages() {
        let mut initial = minimal_program_request_value();
        initial["extendedItems"] = serde_json::Value::Array(
            (0..200)
                .map(|_| serde_json::json!({
                    "parseStatus": "OK", "languageCode": "jpn", "description": "", "text": "x".repeat(512)
                }))
                .collect(),
        );
        let first = build_program_provider_data(&initial.to_string(), None);
        assert!(first.success && first.truncated);

        let mut update = minimal_program_request_value();
        update["updateOnlyExtended"] = serde_json::json!(true);
        update["source"]["tableId"] = serde_json::json!(0x58);
        update["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":false,"complete":true}
        ]);
        update["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"eng","text":"English details"}
        ]);
        let retained = build_schedule_fixture(&update, Some(first.json.as_bytes()));
        assert!(
            retained.success
                && retained.diagnostics_dropped_count < first.diagnostics_dropped_count
        );
        let stored: serde_json::Value = serde_json::from_str(&retained.json).unwrap();
        assert!(stored["diagnostics"]["providerDataDetailDrops"]["jpn"].is_object());

        update["extendedTexts"][0]["languageCode"] = serde_json::json!("jpn");
        let replaced = build_schedule_fixture(&update, Some(retained.json.as_bytes()));
        assert!(replaced.success && !replaced.truncated);
        assert_eq!(replaced.diagnostics_dropped_count, 0);
        let stored: serde_json::Value = serde_json::from_str(&replaced.json).unwrap();
        assert!(stored["diagnostics"].get("providerDataTruncated").is_none());
        assert!(stored["diagnostics"]
            .get("providerDataFinalBytes")
            .is_none());
        assert_eq!(stored["extendedTexts"].as_array().unwrap().len(), 2);
        assert!(stored["extendedItems"].as_array().unwrap().is_empty());
    }

    #[test]
    fn legacy_detail_drop_counts_are_not_reconstructed() {
        let mut initial = minimal_program_request_value();
        initial["extendedItems"] = serde_json::Value::Array(
            (0..200)
                .map(|index| serde_json::json!({
                    "parseStatus": "OK", "languageCode": if index < 100 { "eng" } else { "jpn" },
                    "description": "", "text": "x".repeat(512)
                }))
                .collect(),
        );
        let first = build_program_provider_data(&initial.to_string(), None);
        assert!(first.success && first.truncated);
        let mut legacy: serde_json::Value = serde_json::from_str(&first.json).unwrap();
        assert!(legacy["extendedItems"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["languageCode"] == "eng"));
        legacy["diagnostics"]
            .as_object_mut()
            .unwrap()
            .remove("providerDataDetailDrops");
        let legacy = serde_json::to_vec(&legacy).unwrap();

        let mut update = minimal_program_request_value();
        update["updateOnlyExtended"] = serde_json::json!(true);
        update["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK","languageCode":"eng","text":"English details"}
        ]);
        let merged = build_program_provider_data(&update.to_string(), Some(&legacy));
        assert!(merged.success && !merged.truncated);
        assert_eq!(merged.diagnostics_dropped_count, 0);
        let output: serde_json::Value = serde_json::from_str(&merged.json).unwrap();
        assert!(output["diagnostics"]["providerDataDetailDrops"].is_null());
        assert!(output["diagnostics"]["providerDataDroppedCounts"].is_null());
    }

    #[test]
    fn merged_detail_records_size_before_new_truncation_with_retained_drops() {
        let mut initial = minimal_program_request_value();
        initial["extendedItems"] = serde_json::json!(vec![
            serde_json::json!({"parseStatus":"OK","languageCode":"eng","description":"","text":"x".repeat(512)});
            100
        ]);
        let first = build_program_provider_data(&initial.to_string(), None);
        assert!(first.success && first.truncated);
        let mut update = initial;
        update["updateOnlyExtended"] = serde_json::json!(true);
        for item in update["extendedItems"].as_array_mut().unwrap() {
            item["languageCode"] = serde_json::json!("jpn");
        }
        let updated = build_program_provider_data(&update.to_string(), Some(first.json.as_bytes()));
        assert!(updated.success && updated.truncated);
        let output: serde_json::Value = serde_json::from_str(&updated.json).unwrap();
        assert!(
            output["diagnostics"]["providerDataOriginalBytes"]
                .as_u64()
                .unwrap()
                > HARD_LIMIT_BYTES as u64
        );
        assert_eq!(
            output["diagnostics"]["providerDataFinalBytes"],
            updated.json.len()
        );
    }

    #[test]
    fn size_limit_shortens_text_without_removing_languages() {
        let mut value = minimal_program_request_value();
        value["shortEvents"] = serde_json::json!([
            {"parseStatus":"OK", "languageCode":"jpn","title":"日本語", "text":"本文".repeat(5000)},
            {"parseStatus":"OK", "languageCode":"eng","title":"English", "text":"text".repeat(5000)}
        ]);
        value["extendedTexts"] = serde_json::json!([
            {"parseStatus":"OK", "languageCode":"jpn","text":"長文".repeat(5000)},
            {"parseStatus":"OK", "languageCode":"eng","text":"long".repeat(5000)}
        ]);
        let input = value.to_string();
        let first = build_program_provider_data(&input, None);
        assert!(first.success && first.truncated, "{}", first.json);
        assert!(first.json.len() <= HARD_LIMIT_BYTES);
        assert_eq!(build_program_provider_data(&input, None).json, first.json);
        let output: serde_json::Value = serde_json::from_str(&first.json).unwrap();
        assert_eq!(output["shortEvents"].as_array().unwrap().len(), 2);
        assert_eq!(output["shortEvents"][0]["languageCode"], "jpn");
        assert_eq!(output["shortEvents"][1]["languageCode"], "eng");
        assert_eq!(output["shortEvents"][0]["title"], "日本語");
        assert_eq!(output["extendedTexts"].as_array().unwrap().len(), 2);
        assert_eq!(output["extendedTexts"][0]["languageCode"], "eng");
        assert_eq!(output["extendedTexts"][1]["languageCode"], "jpn");
        assert_eq!(output["extendedTexts"][1]["text"], "");
        assert_eq!(
            first.description_merge.as_ref().unwrap()["shortLanguage"],
            "jpn"
        );
        let mut basic = minimal_program_request_value();
        let existing = serde_json::to_vec(&output).unwrap();
        basic["shortEvents"] = value["shortEvents"].clone();
        let merged = build_program_provider_data(&basic.to_string(), Some(&existing));
        assert!(merged.success);
        let facts = merged.description_merge.unwrap();
        assert_eq!(facts["extendedTexts"], output["extendedTexts"]);
        assert_eq!(facts["retainExistingDescription"], true);
        assert_eq!(
            finalize_program(serde_json::from_str(&first.json).unwrap()).json,
            first.json
        );
    }

    #[test]
    fn shared_boundary_corpus_matches_program_key_extraction_and_channel_decode() {
        #[derive(Deserialize)]
        struct Case {
            name: String,
            boundary: String,
            encoding: String,
            data: String,
            accepted: bool,
        }
        let cases: Vec<Case> = serde_json::from_str(include_str!(
            "../../testdata/provider_data_boundary/cases.json"
        ))
        .unwrap();
        for case in cases {
            let bytes = match case.encoding.as_str() {
                "UTF8" => case.data.as_bytes().to_vec(),
                "HEX" => case
                    .data
                    .as_bytes()
                    .chunks_exact(2)
                    .map(|chunk| {
                        u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16).unwrap()
                    })
                    .collect(),
                other => panic!("未知のfixture符号化: {other}"),
            };
            let accepted = match case.boundary.as_str() {
                "PROGRAM" => extract_program_key_result(&bytes).is_some(),
                "CHANNEL" => !decode_channel_provider_data(&bytes).is_empty(),
                other => panic!("未知のfixture境界: {other}"),
            };
            assert_eq!(accepted, case.accepted, "{}", case.name);
        }
    }

    fn minimal_channel_request(extra_top_level: &str, stream_id: i64) -> String {
        format!(
            r#"{{
            "schema":"maleicacid.tv.channelRequest",
            "schemaVersion":1,
            "serviceKey":{{"originalNetworkId":4,"transportStreamId":16400,"serviceId":101}},
            "tune":{{"deliverySystem":"ISDB_T","frequencyHz":473142857,"streamId":{},"streamIdType":"TSID","physicalChannel":13,"satelliteBand":null,"remoteControlKeyId":1}},
            "cas":{{"requiresCas":false}},
            "casFactsCanonicalJson": "{{\"pmtPid\":null,\"parseStatus\":\"PMT_UNRESOLVED\",\"sdtFreeCaMode\":null,\"descriptors\":[]}}",
            "diagnostics":{{}}
            {}
        }}"#,
            stream_id, extra_top_level
        )
    }

    #[test]
    fn cs110_rejects_tsid_in_both_request_and_stored_boundaries() {
        let mut request: serde_json::Value =
            serde_json::from_str(&minimal_channel_request("", 16400)).unwrap();
        request["tune"]["deliverySystem"] = serde_json::json!("ISDB_S");
        request["tune"]["satelliteBand"] = serde_json::json!("110CS");
        assert!(!build_channel_provider_data(&request.to_string()).success);
        request["schema"] = serde_json::json!(CHANNEL_SCHEMA_NAME);
        assert!(decode_channel_provider_data(request.to_string().as_bytes()).is_empty());
        request["tune"]["streamIdType"] = serde_json::json!("NONE");
        request["tune"]["streamId"] = serde_json::Value::Null;
        assert!(!decode_channel_provider_data(request.to_string().as_bytes()).is_empty());
        request["schema"] = serde_json::json!("maleicacid.tv.channelRequest");
        assert!(build_channel_provider_data(&request.to_string()).success);
    }

    fn minimal_program_json(extra_top_level: &str) -> String {
        format!(
            r#"{{
            "schema":"maleicacid.tv.program",
            "schemaVersion":2,
            "programKey":{{"kind":"arib-event-v1","originalNetworkId":4,"transportStreamId":16400,"serviceId":101,"eventId":12345}},
            "timing":{{"startUtcMillis":1730000000000,"durationMillis":1800000}},
            "source":{{"pid":18,"tableId":78,"version":12,"sectionNumber":0,"lastSectionNumber":1}},
            "cas":{{"requiresCas":false,"source":"SI_SEMANTICS"}},
            "casFacts":{{"pmtPid":null,"parseStatus":"PMT_UNRESOLVED","sdtFreeCaMode":null,"descriptors":[]}},
            "ratings":[],
            "genres":[],
            "series":null,
            "eventGroups":[],
            "linkage":[],
            "freeCaMode":{{"raw":0,"scrambled":false,"parseStatus":"OK"}},
            "shortEvents":[],
            "extendedTexts":[],
            "extendedItems":[],
            "components":{{"video":[],"audio":[],"subtitle":[],"data":[]}},
            "diagnostics":{{"descriptorDiagnostics":[],"publishDiagnostics":[],"parserDiagnostics":[]}}
            {}
        }}"#,
            extra_top_level
        )
    }

    fn minimal_program_request_value() -> serde_json::Value {
        let mut value =
            serde_json::from_str::<serde_json::Value>(&minimal_program_json("")).unwrap();
        value["schema"] = serde_json::json!("maleicacid.tv.programRequest");
        value["schemaVersion"] = serde_json::json!(PROGRAM_REQUEST_SCHEMA_VERSION);
        value.as_object_mut().unwrap().remove("casFacts");
        value["casFactsCanonicalJson"] = serde_json::json!(
            r#"{"pmtPid":null,"parseStatus":"PMT_UNRESOLVED","sdtFreeCaMode":null,"descriptors":[]}"#
        );
        value["diagnostics"] = serde_json::json!({
            "descriptorDiagnosticsCanonicalJson": "[]",
            "publishDiagnostics": [],
            "parserDiagnostics": [],
        });
        value["malformedCaDescriptorCount"] = serde_json::json!(0);
        value
    }

    fn assert_program_request_reason(request: &serde_json::Value, reason: &str) {
        let result = build_program_provider_data(&request.to_string(), None);
        assert_eq!(
            result,
            ProviderDataResult {
                success: false,
                description_merge: None,
                json: String::new(),
                schema_version: PROGRAM_SCHEMA_VERSION,
                truncated: false,
                diagnostics_dropped_count: 0,
                error_code: "PROGRAM_REQUEST_INVALID".to_string(),
                error_message: format!(
                    "Program provider-data requestがschema v1の不変条件を満たしません: {reason}"
                ),
            }
        );
    }

    #[test]
    fn program_request_reports_conversion_failure_without_input_values() {
        use serde_json::json;
        let valid = minimal_program_request_value();
        let cases = [
            ("/schema", json!("not-the-schema"), "schema"),
            ("/schemaVersion", json!(2), "schemaVersion"),
            ("/programKey/kind", json!("not-the-kind"), "programKey.kind"),
            (
                "/diagnostics/descriptorDiagnosticsCanonicalJson",
                json!("not-json"),
                "diagnostics.descriptorDiagnosticsCanonicalJson.invalidJson",
            ),
            (
                "/casFactsCanonicalJson",
                json!("not-json"),
                "casFactsCanonicalJson.invalidJson",
            ),
            (
                "/casFactsCanonicalJson",
                json!(null),
                "casFactsCanonicalJson.missing",
            ),
        ];
        for (pointer, value, reason) in cases {
            let mut request = valid.clone();
            *request.pointer_mut(pointer).unwrap() = value;
            assert_program_request_reason(&request, reason);
        }
        let mut request = valid.clone();
        request["seriesCandidatesCanonicalJson"] = json!("not-json");
        assert_program_request_reason(&request, "seriesCandidatesCanonicalJson.invalidJson");
        request["seriesCandidatesCanonicalJson"] = json!("[]");
        assert_program_request_reason(&request, "seriesCandidatesCanonicalJson.count");

        let series = json!({
            "seriesId": 0x1234, "repeatLabel": 2, "programPattern": 3,
            "expireDateValid": true, "expireDate": 0xe123, "episodeNumber": 3,
            "lastEpisodeNumber": 12, "name": "シリーズ", "parseStatus": "OK",
        });
        request["series"] = series.clone();
        request["seriesCandidatesCanonicalJson"] =
            json!(json!([series.clone(), series.clone()]).to_string());
        assert_program_request_reason(
            &request,
            "seriesCandidatesCanonicalJson.conflictsWithSeries",
        );
        request["series"] = json!(null);
        assert!(build_program_provider_data(&request.to_string(), None).success);
        let mut invalid_series = series.clone();
        invalid_series["expireDateValid"] = json!(false);
        request["seriesCandidatesCanonicalJson"] =
            json!(json!([series, invalid_series]).to_string());
        assert_program_request_reason(&request, "series.expireDateValidityMismatch");

        let mut request = valid.clone();
        request["diagnostics"]["descriptorFactsCanonicalJson"] = json!("not-json");
        assert_program_request_reason(
            &request,
            "diagnostics.descriptorFactsCanonicalJson.invalidJson",
        );
        let mut diagnostic: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/descriptor_diagnostic_v1/malformed_length.json"
        ))
        .unwrap();
        diagnostic["code"] = json!("");
        let mut request = valid;
        request["diagnostics"]["descriptorDiagnosticsCanonicalJson"] =
            json!(json!([diagnostic]).to_string());
        assert_program_request_reason(&request, "diagnostics.descriptorDiagnostics.invalid");
    }

    #[test]
    fn program_request_reports_first_failed_validation_condition() {
        use serde_json::json;
        let valid = minimal_program_request_value();
        let cases = [
            (
                "/programKey/originalNetworkId",
                json!(-1),
                "programKey.originalNetworkId",
            ),
            (
                "/programKey/transportStreamId",
                json!(65536),
                "programKey.transportStreamId",
            ),
            (
                "/programKey/serviceId",
                json!(65536),
                "programKey.serviceId",
            ),
            ("/programKey/eventId", json!(-1), "programKey.eventId"),
            ("/timing/startUtcMillis", json!(-1), "timing.startUtcMillis"),
            ("/timing/durationMillis", json!(-1), "timing.durationMillis"),
            (
                "/timing/startUtcMillis",
                json!(i64::MAX),
                "timing.endOverflow",
            ),
            ("/source/pid", json!(8192), "source.pid"),
            ("/source/tableId", json!(256), "source.tableId"),
            ("/source/version", json!(32), "source.version"),
            ("/source/sectionNumber", json!(256), "source.sectionNumber"),
            (
                "/source/lastSectionNumber",
                json!(-1),
                "source.lastSectionNumber",
            ),
            ("/cas/source", json!(""), "cas.source"),
            (
                "/ratings",
                json!([{"countryCode":"", "rawRatingByte":0, "parseStatus":"OK"}]),
                "ratings.invalid",
            ),
            (
                "/genres",
                json!([{"level1":16, "level2":0, "userNibble":0, "aribName":"", "parseStatus":"OK"}]),
                "genres.invalid",
            ),
            (
                "/eventGroups",
                json!([{"groupType":16, "events":[], "otherNetworkEvents":[], "privateDataHex":"", "parseStatus":"OK"}]),
                "eventGroups.invalid",
            ),
            (
                "/linkage",
                json!([{"originalNetworkId":-1, "transportStreamId":1, "serviceId":1, "linkageType":1, "privateDataPrefixHex":"", "parseStatus":"OK"}]),
                "linkage.invalid",
            ),
            ("/freeCaMode/raw", json!(2), "freeCaMode.invalid"),
            (
                "/shortEvents",
                json!([{"languageCode":"", "title":"", "text":"", "parseStatus":"OK"}]),
                "shortEvents.invalid",
            ),
            (
                "/extendedTexts",
                json!([{"languageCode":"", "text":"", "parseStatus":"OK"}]),
                "extendedTexts.invalid",
            ),
            (
                "/components/video",
                json!([{"parseStatus":"OK"}]),
                "components.video.invalid",
            ),
            (
                "/components/audio",
                json!([{"parseStatus":"OK"}]),
                "components.audio.invalid",
            ),
            (
                "/components/subtitle",
                json!([{"captionServiceKind":"subtitle", "parseStatus":"OK"}]),
                "components.subtitle.invalid",
            ),
            (
                "/components/data",
                json!([{"parseStatus":"OK"}]),
                "components.data.invalid",
            ),
            (
                "/cas/requiresCas",
                json!(true),
                "casFacts.requiresCasMismatch",
            ),
            (
                "/diagnostics/publishDiagnostics",
                json!([{"code":"unexpected","message":"unexpected","severity":null}]),
                "diagnostics.publishDiagnostics.notEmpty",
            ),
            (
                "/diagnostics/parserDiagnostics",
                json!([{"code":"","message":"unexpected","severity":null}]),
                "diagnostics.parserDiagnostics.invalid",
            ),
        ];
        for (pointer, value, reason) in cases {
            let mut request = valid.clone();
            *request.pointer_mut(pointer).unwrap() = value;
            assert_program_request_reason(&request, reason);
        }
        // 変換時の拒否は最終validatorより前に発生し、その後はvalidatorの順序に従う。
        let mut request = valid;
        request["source"]["lastSectionNumber"] = json!(-1);
        request["cas"]["requiresCas"] = json!(true);
        assert_program_request_reason(&request, "source.lastSectionNumber");
        request["casFactsCanonicalJson"] = json!("not-json");
        assert_program_request_reason(&request, "casFactsCanonicalJson.invalidJson");
    }

    #[test]
    fn program_request_distinguishes_empty_extended_item_from_valid_detail() {
        use serde_json::json;
        let mut request = minimal_program_request_value();
        request["extendedItems"] = json!([{
            "languageCode": "jpn", "description": "", "text": "本文", "parseStatus": "OK"
        }]);
        let valid = build_program_provider_data(&request.to_string(), None);
        assert!(valid.success, "{}", valid.error_message);
        assert!(valid.error_message.is_empty());
        let canonical: serde_json::Value = serde_json::from_str(&valid.json).unwrap();
        assert_eq!(canonical["extendedItems"], request["extendedItems"]);

        // trim済みの空項目は従来どおり拒否し、原因だけを識別できる。
        request["extendedItems"][0]["text"] = json!("");
        assert_program_request_reason(&request, "extendedItems.emptyContent");
        request["extendedItems"][0]["languageCode"] = json!("invalid-language");
        assert_program_request_reason(&request, "extendedItems.languageCode");
        request["extendedItems"][0]["languageCode"] = json!("jpn");
        // この変更では記述子のtrim処理やprovider-dataの受理条件を変更しない。
        request["extendedItems"][0]["text"] = json!(" ");
        assert!(build_program_provider_data(&request.to_string(), None).success);
        request["extendedItems"][0]["parseStatus"] = json!("");
        assert_program_request_reason(&request, "extendedItems.parseStatus");
    }

    #[test]
    fn actual_pf_channel_and_stored_programs_require_cas_evidence() {
        let mut program = minimal_program_request_value();
        program
            .as_object_mut()
            .unwrap()
            .remove("casFactsCanonicalJson");
        assert!(!build_program_provider_data(&program.to_string(), None).success);
        program["casFactsCanonicalJson"] = serde_json::Value::Null;
        assert!(!build_program_provider_data(&program.to_string(), None).success);

        // p/f otherとscheduleの入力でのみ、PMT未受信を明示した保存値を作る。
        let unresolved = serde_json::json!({
            "pmtPid":null, "parseStatus":"PMT_UNRESOLVED", "sdtFreeCaMode":null, "descriptors":[]
        });
        for table_id in [0x4f, 0x50, 0x5f, 0x60, 0x6f] {
            program["source"]["tableId"] = serde_json::json!(table_id);
            program["cas"]["requiresCas"] = serde_json::json!(false);
            program
                .as_object_mut()
                .unwrap()
                .remove("casFactsCanonicalJson");
            for evidence in [None, Some(serde_json::Value::Null)] {
                if let Some(value) = evidence {
                    program["casFactsCanonicalJson"] = value;
                }
                let result = build_program_provider_data(&program.to_string(), None);
                assert!(result.success, "table {table_id:#x}: {}", result.json);
                let stored: serde_json::Value = serde_json::from_str(&result.json).unwrap();
                assert_eq!(stored["casFacts"], unresolved);
            }
            program["cas"]["requiresCas"] = serde_json::json!(true);
            assert!(!build_program_provider_data(&program.to_string(), None).success);
            program["cas"]["requiresCas"] = serde_json::json!(false);
            program["casFactsCanonicalJson"] = serde_json::json!("{");
            assert!(!build_program_provider_data(&program.to_string(), None).success);
        }
        let mut channel: serde_json::Value =
            serde_json::from_str(&minimal_channel_request("", 16400)).unwrap();
        channel
            .as_object_mut()
            .unwrap()
            .remove("casFactsCanonicalJson");
        assert!(!build_channel_provider_data(&channel.to_string()).success);

        let mut stored: serde_json::Value =
            serde_json::from_str(&minimal_program_json("")).unwrap();
        stored.as_object_mut().unwrap().remove("casFacts");
        assert!(extract_program_key_result(stored.to_string().as_bytes()).is_none());

        assert!(extract_program_key_result(minimal_program_json("").as_bytes()).is_some());
        assert!(
            build_program_provider_data(&minimal_program_request_value().to_string(), None).success
        );
        assert!(build_channel_provider_data(&minimal_channel_request("", 16400)).success);
    }

    #[test]
    fn production_builder_output_matches_schema_validated_fixture() {
        let mut request = minimal_program_request_value();
        request["genres"] = serde_json::json!([{
            "level1": 0,
            "level2": 0,
            "userNibble": 0,
            "aribName": "ニュース／報道",
            "parseStatus": "OK",
        }]);

        let result = build_program_provider_data(&request.to_string(), None);
        assert!(result.success, "{}", result.error_message);
        let actual: serde_json::Value = serde_json::from_str(&result.json).unwrap();
        let expected: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/program_provider_data_v2/minimal_clear_program.json"
        ))
        .unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn program_request_rejects_derived_free_ca_text() {
        let mut request = minimal_program_request_value();
        request["freeCaMode"]["text"] = serde_json::json!("無料放送");

        let result = build_program_provider_data(&request.to_string(), None);
        assert!(!result.success);
        assert_eq!(result.error_code, "PROGRAM_REQUEST_PARSE_FAILED");
    }

    #[test]
    fn subtitle_component_preserves_data_component_presentation_facts() {
        let mut request = minimal_program_request_value();
        request["components"]["subtitle"] = serde_json::json!([{
            "esPid": 0x123,
            "componentTag": 0x30,
            "dataComponentId": 0x0008,
            "captionDmf": 0x0c,
            "captionTiming": 0x02,
            "automaticPresentationOnReception": true,
            "language": null,
            "captionServiceKind": "superimpose",
            "parseStatus": "OK"
        }]);

        let result = build_program_provider_data(&request.to_string(), None);
        assert!(result.success, "{}", result.error_message);
        let canonical: serde_json::Value = serde_json::from_str(&result.json).unwrap();
        let subtitle = &canonical["components"]["subtitle"][0];
        assert_eq!(subtitle["captionDmf"], 0x0c);
        assert_eq!(subtitle["captionTiming"], 0x02);
        assert_eq!(subtitle["automaticPresentationOnReception"], true);
        assert!(subtitle["language"].is_null());
    }

    #[test]
    fn series_expire_date_requires_matching_validity_flag() {
        let mut request = minimal_program_request_value();
        request["series"] = serde_json::json!({
            "seriesId": 0x1234,
            "repeatLabel": 2,
            "programPattern": 3,
            "expireDateValid": true,
            "expireDate": 0xe123,
            "episodeNumber": 3,
            "lastEpisodeNumber": 12,
            "name": "シリーズ",
            "parseStatus": "OK",
        });

        let valid = build_program_provider_data(&request.to_string(), None);
        assert!(valid.success, "{}", valid.error_message);
        let canonical: serde_json::Value = serde_json::from_str(&valid.json).unwrap();
        assert_eq!(canonical["series"]["expireDate"], 0xe123);

        request["series"]["expireDateValid"] = serde_json::json!(false);
        let invalid = build_program_provider_data(&request.to_string(), None);
        assert!(!invalid.success);
        assert_eq!(invalid.error_code, "PROGRAM_REQUEST_INVALID");
        assert_program_request_reason(&request, "series.expireDateValidityMismatch");
    }

    #[test]
    fn extended_event_item_allows_empty_description_when_text_exists() {
        let item = ExtendedItemV1 {
            language_code: "jpn".to_string(),
            description: String::new(),
            text: "本文".to_string(),
            parse_status: "OK".to_string(),
        };
        assert_eq!(validate_extended_item(&item), Ok(()));
    }

    #[test]
    fn program_extension_validation_preserves_top_level_unknown_key() {
        let mut request = minimal_program_request_value();
        let detail = "a".repeat(2_200);
        request["updateOnlyExtended"] = serde_json::json!(true);
        request["source"]["tableId"] = serde_json::json!(0x58);
        request["observedScheduleDetails"] = serde_json::json!([
            {"pid":18,"tableId":0x58,"sectionNumber":0,"tableComplete":false,"complete":true}
        ]);
        request["extendedTexts"] =
            serde_json::json!([{"parseStatus":"OK","languageCode":"jpn","text":detail}]);

        let mut existing: serde_json::Value =
            serde_json::from_str(&minimal_program_json("")).unwrap();
        for payload in ["x".to_string(), "x".repeat(HARD_LIMIT_BYTES - 1_600)] {
            existing["futureVendorKey"] = serde_json::json!({"x":payload});
            let bytes = existing.to_string();
            assert!(bytes.len() <= HARD_LIMIT_BYTES);
            assert!(extract_program_key_result(bytes.as_bytes()).is_some());
            let result = build_schedule_fixture(&request, Some(bytes.as_bytes()));
            assert!(result.success, "{}", result.error_message);
            let value: serde_json::Value = serde_json::from_str(&result.json).unwrap();
            let diagnostics = &value["diagnostics"];
            assert!(value.get("futureVendorKey").is_none());
            assert_eq!(value["extendedTexts"][0]["text"], detail);
            assert!(result.json.len() <= HARD_LIMIT_BYTES);
            if payload.len() == 1 {
                let extensions = diagnostics["rawProviderDataExtensions"].as_array().unwrap();
                assert_eq!(extensions[0]["key"], "futureVendorKey");
                assert_eq!(extensions[0]["value"]["x"], payload);
                assert!(!result.truncated);
            } else {
                assert!(diagnostics["rawProviderDataExtensions"].is_null());
                assert_eq!(
                    diagnostics["providerDataDroppedCounts"]["rawProviderDataExtensions"],
                    1
                );
                assert!(diagnostics["providerDataDroppedCounts"]["longTextUtf8Bytes"].is_null());
            }
        }
    }

    #[test]
    fn program_key_extraction_rejects_legacy_duplicate_fields() {
        let mut stored: serde_json::Value =
            serde_json::from_str(&minimal_program_json("")).unwrap();
        stored["serviceKey"] = serde_json::json!({
            "originalNetworkId": 4,
            "transportStreamId": 16400,
            "serviceId": 101,
        });
        stored["timing"]["endUtcMillis"] = serde_json::json!(1_730_001_800_000_i64);
        stored["audioLanguages"] = serde_json::json!([]);
        assert!(extract_program_key_result(stored.to_string().as_bytes()).is_none());
    }

    #[test]
    fn program_key_extraction_rejects_nested_policy_extensions() {
        let mut stored: serde_json::Value =
            serde_json::from_str(&minimal_program_json("")).unwrap();
        stored["cas"]["unsupportedCas"] = serde_json::json!(true);
        assert!(extract_program_key_result(stored.to_string().as_bytes()).is_none());
    }

    #[test]
    fn program_request_rejects_nested_unknown_fields_and_preserves_event_group_shape() {
        let mut request = minimal_program_request_value();
        request["eventGroups"] = serde_json::json!([
              {
        "groupType": 2,
        "events": [{"serviceId": 102, "eventId": 456}],
        "otherNetworkEvents": [],
        "privateDataHex": "dead",
        "parseStatus": "OK"
              },
              {
        "groupType": 4,
        "events": [{"serviceId": 103, "eventId": 457}],
        "otherNetworkEvents": [{
            "originalNetworkId": 6,
            "transportStreamId": 16500,
            "serviceId": 104,
            "eventId": 458
        }],
        "privateDataHex": "",
        "parseStatus": "OK"
              }
          ]);
        let valid = build_program_provider_data(&request.to_string(), None);
        assert!(valid.success, "{}", valid.error_message);
        let canonical: serde_json::Value = serde_json::from_str(&valid.json).unwrap();
        assert!(canonical.get("skippedUnresolvedTransport").is_none());
        assert!(canonical.get("relatedItems").is_none());
        assert_eq!(canonical["eventGroups"][0]["events"][0]["serviceId"], 102);
        assert_eq!(canonical["eventGroups"][0]["privateDataHex"], "dead");
        assert_eq!(
            canonical["eventGroups"][1]["otherNetworkEvents"][0]["originalNetworkId"],
            6
        );

        let mut invalid = minimal_program_request_value();
        invalid["eventGroups"] = serde_json::json!([{
              "groupType": 2,
              "events": [{"serviceId": 102, "eventId": 456}],
              "otherNetworkEvents": [{
        "originalNetworkId": 6,
        "transportStreamId": 16500,
        "serviceId": 104,
        "eventId": 458
              }],
              "privateDataHex": "",
              "parseStatus": "OK"
          }]);
        let rejected = build_program_provider_data(&invalid.to_string(), None);
        assert!(!rejected.success);
        assert_eq!(rejected.error_code, "PROGRAM_REQUEST_INVALID");

        let mut legacy = minimal_program_request_value();
        legacy["skippedUnresolvedTransport"] = serde_json::json!(false);
        let rejected = build_program_provider_data(&legacy.to_string(), None);
        assert!(!rejected.success);
        assert_eq!(rejected.error_code, "PROGRAM_REQUEST_PARSE_FAILED");
    }

    #[test]
    fn generated_program_key_matches_key_extracted_from_provider_data() {
        let result =
            build_program_provider_data(&minimal_program_request_value().to_string(), None);
        assert!(result.success, "{}", result.error_message);
        assert_eq!(
            build_program_key(4, 16400, 101, 12345),
            extract_program_key(result.json.as_bytes()).unwrap()
        );
    }

    #[test]
    fn program_request_preserves_combined_user_nibble_byte() {
        let mut request = minimal_program_request_value();
        request["genres"] = serde_json::json!([{
            "level1": 1,
            "level2": 2,
            "userNibble": 0x34,
            "aribName": "試験分類",
            "parseStatus": "OK",
        }]);

        let result = build_program_provider_data(&request.to_string(), None);
        assert!(result.success, "{}", result.error_message);
        let canonical: serde_json::Value = serde_json::from_str(&result.json).unwrap();
        assert_eq!(canonical["genres"][0]["userNibble"], 0x34);
    }

    #[test]
    fn oversized_program_provider_data_records_truncation_diagnostic() {
        let mut data: ProgramProviderDataV2 =
            serde_json::from_str(&minimal_program_json("")).unwrap();
        data.extended_items = (0..200)
            .map(|i| ExtendedItemV1 {
                language_code: "jpn".to_string(),
                description: String::new(),
                text: format!("{}{}", i, "x".repeat(512)),
                parse_status: "OK".to_string(),
            })
            .collect();
        let result = finalize_program(data);
        assert!(result.success, "{}", result.error_message);
        assert!(result.json.len() <= HARD_LIMIT_BYTES);
        let value: serde_json::Value = serde_json::from_str(&result.json).unwrap();
        assert_eq!(value["diagnostics"]["providerDataTruncated"], true);
        assert_eq!(
            value["diagnostics"]["providerDataTruncationCode"],
            "PROVIDER_DATA_TRUNCATED"
        );
        assert!(
            value["diagnostics"]["providerDataOriginalBytes"]
                .as_i64()
                .unwrap()
                > HARD_LIMIT_BYTES as i64
        );
        assert_eq!(
            value["diagnostics"]["providerDataFinalBytes"],
            result.json.len() as i64
        );
        assert!(
            value["diagnostics"]["providerDataDroppedCounts"]["extendedItems"]
                .as_i64()
                .unwrap()
                > 0
        );
        assert!(
            value["diagnostics"]["providerDataDroppedCount"]
                .as_i64()
                .unwrap()
                > 0
        );
    }

    #[test]
    fn invalid_program_provider_data_returns_failure_not_empty_json() {
        let result = build_program_provider_data("{not-json", None);
        assert!(!result.success);
        assert!(result.json.is_empty());
        assert_eq!(result.error_code, "PROGRAM_REQUEST_PARSE_FAILED");
    }

    #[test]
    fn channel_request_rejects_unknown_and_reserved_stream_id() {
        let unknown =
            build_channel_provider_data(&minimal_channel_request(",\"inputId\":\"legacy\"", 1));
        assert!(!unknown.success);
        assert_eq!(unknown.error_code, "CHANNEL_REQUEST_PARSE_FAILED");

        let reserved = build_channel_provider_data(&minimal_channel_request("", 65_535));
        assert!(!reserved.success);
        assert_eq!(reserved.error_code, "CHANNEL_REQUEST_INVALID");
    }

    #[test]
    fn channel_decode_returns_canonical_bytes_and_typed_tune_only() {
        let built = build_channel_provider_data(&minimal_channel_request("", 16_400));
        assert!(built.success, "{}", built.error_message);
        let decoded = decode_channel_provider_data(built.json.as_bytes());
        let value: serde_json::Value = serde_json::from_str(&decoded).unwrap();
        assert_eq!(value["schemaVersion"], 1);
        assert_eq!(value["serviceKey"]["originalNetworkId"], 4);
        assert_eq!(value["serviceKey"]["transportStreamId"], 16400);
        assert_eq!(value["serviceKey"]["serviceId"], 101);
        assert_eq!(value["tune"]["streamId"], 16400);
        assert_eq!(value["tune"]["streamIdType"], "TSID");
        let canonical: serde_json::Value =
            serde_json::from_str(value["canonical"].as_str().unwrap()).unwrap();
        assert_eq!(canonical["cas"]["requiresCas"], false);
        assert!(decode_channel_provider_data(&[0xff, 0xfe]).is_empty());
    }

    #[test]
    fn channel_decode_rejects_nested_unknown_fields() {
        let built = build_channel_provider_data(&minimal_channel_request("", 16_400));
        assert!(built.success, "{}", built.error_message);
        let mut stored: serde_json::Value = serde_json::from_str(&built.json).unwrap();
        stored["tune"]["futureSelector"] = serde_json::json!({"kind": "future"});

        assert!(decode_channel_provider_data(stored.to_string().as_bytes()).is_empty());
    }

    #[test]
    fn channel_decode_drops_forbidden_legacy_policy_extensions() {
        let built = build_channel_provider_data(&minimal_channel_request("", 16_400));
        assert!(built.success, "{}", built.error_message);
        let mut stored: serde_json::Value = serde_json::from_str(&built.json).unwrap();
        stored["cas"]["unsupportedCas"] = serde_json::json!(true);
        assert!(decode_channel_provider_data(stored.to_string().as_bytes()).is_empty());
    }
}

#[cfg(test)]
mod nullable_component_fact_tests {
    use super::*;

    #[test]
    fn component_descriptor_absence_is_a_valid_fact() {
        assert!(valid_video_component(&VideoComponentV1 {
            es_pid: Some(0x120),
            stream_type: Some(0x24),
            stream_content: None,
            component_tag: None,
            component_type: None,
            codec: Some("HEVC".to_string()),
            language: None,
            text: None,
            resolution: None,
            scan: None,
            aspect: None,
            profile_level: None,
            source_descriptor: None,
            parse_status: "OK".to_string(),
        }));
        assert!(valid_audio_component(&AudioComponentV1 {
            es_pid: Some(0x110),
            stream_type: Some(0x0f),
            stream_content: None,
            component_tag: None,
            component_type: None,
            codec: Some("AAC".to_string()),
            language: None,
            second_language: None,
            channel_configuration: None,
            simulcast_group_tag: None,
            sampling_rate: None,
            sampling_info: None,
            text: None,
            main: None,
            multi_lingual: None,
            quality_indicator: None,
            source_descriptor: None,
            parse_status: "OK".to_string(),
        }));
    }

    #[test]
    fn eit_only_component_keeps_descriptor_facts_without_invented_pmt_identity() {
        assert!(valid_video_component(&VideoComponentV1 {
            es_pid: None,
            stream_type: None,
            stream_content: None,
            component_tag: Some(7),
            component_type: Some(0xb3),
            codec: None,
            language: None,
            text: None,
            resolution: Some("1080".to_string()),
            scan: Some("interlaced".to_string()),
            aspect: Some("16:9".to_string()),
            profile_level: None,
            source_descriptor: Some("component_descriptor".to_string()),
            parse_status: "OK".to_string(),
        }));
    }
}
