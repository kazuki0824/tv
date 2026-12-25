use crate::arib_string::decode_arib_string_lossy;
use crate::ca_descriptor::{
    parse_ca_descriptors_with_diagnostics, CaDescriptor, CaDescriptorParseContext,
    MalformedCaDescriptorDiagnostic,
};
use crate::discovery_requirements::{optional_table_requirement, DiscoveryProfile};
use crate::sections::{
    parse_section_header, section_crc_valid, section_has_malformed_descriptor_loop, SectionHeader,
    SectionTracker,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiscoveredElementaryStream {
    pub codec_facts: crate::codec_signaling::CodecDescriptorFacts,
    pub elementary_pid: u16,
    pub stream_type: u8,
    pub component_tag: Option<u8>,
    pub stream_content: Option<u8>,
    pub component_type: Option<u8>,
    pub data_component_id: Option<u16>,
    pub caption_dmf: Option<u8>,
    pub caption_timing: Option<u8>,
    pub automatic_presentation_on_reception: Option<bool>,
    pub language_codes: Vec<String>,
    pub is_caption: bool,
    pub is_superimpose: bool,
}

impl DiscoveredElementaryStream {
    pub fn codec_signaling(&self) -> Option<(&'static str, &'static str)> {
        match self.stream_type {
            0x02 => Some(("VIDEO", "MPEG-2")),
            0x1b => Some(("VIDEO", "H.264")),
            0x24 => Some(("VIDEO", "HEVC")),
            0x03 | 0x04 => Some(("AUDIO", "MPEG-Audio")),
            0x0f => Some((
                "AUDIO",
                self.codec_facts.audio_codec().unwrap_or(
                    if self.codec_facts.mpeg4_audio_profile_and_level.is_some()
                        || self.codec_facts.audio_extension.is_some()
                    {
                        "MPEG-4-Audio"
                    } else {
                        "AAC"
                    },
                ),
            )),
            0x11 | 0x1c => Some((
                "AUDIO",
                self.codec_facts.audio_codec().unwrap_or("MPEG-4-Audio"),
            )),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SmdSemanticState {
    SupportedBroadcast,
    NonBroadcast,
    UndefinedBroadcastClass,
    UnsupportedBroadcastSystem,
    #[default]
    UndeterminedSmd,
}

impl SmdSemanticState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SupportedBroadcast => "SUPPORTED_BROADCAST",
            Self::NonBroadcast => "NON_BROADCAST",
            Self::UndefinedBroadcastClass => "UNDEFINED_BROADCAST_CLASS",
            Self::UnsupportedBroadcastSystem => "UNSUPPORTED_BROADCAST_SYSTEM",
            Self::UndeterminedSmd => "UNDETERMINED_SMD",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BroadcastSystem {
    IsdbSBs,
    IsdbT,
    IsdbS110Cs,
}

pub(crate) fn is_satellite_original_network(original_network_id: u16) -> bool {
    matches!(original_network_id, 0x0004 | 0x0006 | 0x0007)
}

impl BroadcastSystem {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IsdbSBs => "ISDB_S_BS",
            Self::IsdbT => "ISDB_T",
            Self::IsdbS110Cs => "ISDB_S_110CS",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SystemManagementFacts {
    pub descriptor_present: bool,
    pub syntax_valid: bool,
    pub system_management_id: Option<u16>,
    pub broadcasting_flag: Option<u8>,
    pub broadcasting_identifier: Option<u8>,
    pub broadcast_system: Option<BroadcastSystem>,
    pub additional_broadcasting_identification: Option<u8>,
    pub additional_identification_info: Vec<u8>,
    pub semantic_state: SmdSemanticState,
    pub diagnostic: Option<&'static str>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiscoveredService {
    pub transport_stream_id: u16,
    pub original_network_id: u16,
    pub service_id: u16,
    pub service_type: Option<u8>,
    pub partial_reception: bool,
    pub service_name: Option<String>,
    pub provider_name: Option<String>,
    pub bouquet_name: Option<String>,
    pub network_name: Option<String>,
    pub ts_name: Option<String>,
    pub remote_control_key_id: Option<u8>,
    pub system_management: SystemManagementFacts,
    actual_sdt_eit_flags: SdtEitFlags,
    other_sdt_member: bool,
    actual_sdt_service_type: ServiceTypeEvidence,
    other_sdt_service_type: ServiceTypeEvidence,
    satellite_sdt_names: Option<Box<SdtNames>>,
    pub running_status: Option<u8>,
    pub free_ca_mode: Option<bool>,
    pub pmt_pid: Option<u16>,
    pub pmt_parsed: bool,
    pub pcr_pid: Option<u16>,
    pub streams: Vec<DiscoveredElementaryStream>,
    pub program_ca_descriptors: Vec<CaDescriptor>,
    pub es_ca_descriptors: Vec<EsCaMetadata>,
    pub text_decode_diagnostics: Vec<SiTextDiagnostic>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EsCaMetadata {
    pub elementary_pid: u16,
    pub descriptors: Vec<CaDescriptor>,
}

/// PMT第2ループは同じCA方式の第1ループをES単位で上書きする。
/// raw descriptorは変更せず、実際にECMを送出する束縛だけを返す。
pub(crate) fn effective_ca_bindings<'a>(
    streams: &[DiscoveredElementaryStream],
    program: &'a [CaDescriptor],
    es: &'a [EsCaMetadata],
) -> Vec<(&'a CaDescriptor, Option<u16>)> {
    let explicit = es
        .iter()
        .flat_map(|group| {
            group
                .descriptors
                .iter()
                .map(|descriptor| (group.elementary_pid, descriptor.ca_system_id))
        })
        .collect::<BTreeSet<_>>();
    let applicable_programs = program.iter().filter(|descriptor| {
        descriptor.ca_pid != 0x1fff
            && (streams.is_empty()
                || streams.iter().any(|stream| {
                    !explicit.contains(&(stream.elementary_pid, descriptor.ca_system_id))
                }))
    });
    let mut result = applicable_programs
        .clone()
        .map(|descriptor| (descriptor, None))
        .collect::<Vec<_>>();
    result.extend(es.iter().flat_map(|group| {
        group
            .descriptors
            .iter()
            .filter(|descriptor| descriptor.ca_pid != 0x1fff)
            .map(|descriptor| (descriptor, Some(group.elementary_pid)))
    }));
    let mut seen = result
        .iter()
        .filter_map(|(descriptor, pid)| {
            pid.map(|pid| (descriptor.ca_system_id, descriptor.ca_pid, pid))
        })
        .collect::<BTreeSet<_>>();
    for descriptor in applicable_programs {
        for stream in streams {
            let pid = stream.elementary_pid;
            if !explicit.contains(&(pid, descriptor.ca_system_id))
                && seen.insert((descriptor.ca_system_id, descriptor.ca_pid, pid))
            {
                result.push((descriptor, Some(pid)));
            }
        }
    }
    result
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CatCaMetadata {
    pub descriptors: Vec<CaDescriptor>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiscoveredTransport {
    pub transport_stream_id: u16,
    pub original_network_id: u16,
    pub network_name: Option<String>,
    pub ts_name: Option<String>,
    pub remote_control_key_id: Option<u8>,
    pub system_management: SystemManagementFacts,
    pub services: BTreeSet<u16>,
    pub text_decode_diagnostics: Vec<SiTextDiagnostic>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiscoverySnapshot {
    pub services: Vec<DiscoveredService>,
    pub transports: Vec<DiscoveredTransport>,
    pub pmt_pids_by_service: Vec<PmtPidMapping>,
    pub cat_ca: CatCaMetadata,
    pub malformed_ca_descriptor_diagnostics: Vec<MalformedCaDescriptorDiagnostic>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PmtPidMapping {
    pub transport_stream_id: u16,
    pub original_network_id: u16,
    pub service_id: u16,
    pub pmt_pid: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiscoveryPublishStage {
    Incomplete,
    Partial,
    Complete,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoverySnapshotEnvelope {
    pub stage: DiscoveryPublishStage,
    pub snapshot: DiscoverySnapshot,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum TableComponent {
    Bat,
    NitActual,
    NitOther,
    Pat,
    Pmt,
    SdtActual,
    SdtOther,
}

impl TableComponent {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bat => "BAT",
            Self::NitActual => "NIT",
            Self::NitOther => "NIT-other",
            Self::Pat => "PAT",
            Self::Pmt => "PMT",
            Self::SdtActual => "SDT",
            Self::SdtOther => "SDT-other",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableRequirementStatus {
    pub component: TableComponent,
    pub original_network_id: Option<u16>,
    pub transport_stream_id: Option<u16>,
    pub service_id: Option<u16>,
    pub required: bool,
    pub complete: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServiceSemanticFacts {
    pub original_network_id: u16,
    pub transport_stream_id: u16,
    pub service_id: u16,
    pub service_type: Option<u8>,
    pub partial_reception: bool,
    pub pmt_pid_resolved: bool,
    pub pmt_parsed: bool,
    pub pcr_pid_resolved: bool,
    pub elementary_streams: Vec<DiscoveredElementaryStream>,
    pub requires_cas: bool,
    pub ca_descriptors_resolved: bool,
    pub free_ca_mode: Option<bool>,
    pub system_management: SystemManagementFacts,
    pub eit_present_following: Option<bool>,
    pub eit_schedule: Option<bool>,
    pub eit_layer_flags: Option<u8>,
    pub missing_components: Vec<&'static str>,
    pub only_sdt_actual_missing: bool,
    pub semantic_diagnostics: Vec<&'static str>,
    pub name: Option<String>,
    pub provider_name: Option<String>,
    pub pmt_pid: Option<u16>,
    pub pcr_pid: Option<u16>,
    pub program_ca_descriptors: Vec<CaDescriptor>,
    pub es_ca_descriptors: Vec<EsCaMetadata>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DiscoveryCollectionState {
    pub snapshot: DiscoverySnapshot,
    pub table_requirements: Vec<TableRequirementStatus>,
    pub semantic_facts_by_service: Vec<ServiceSemanticFacts>,
}

impl DiscoveryCollectionState {
    pub fn is_complete(&self) -> bool {
        !self.table_requirements.is_empty()
            && self
                .table_requirements
                .iter()
                .filter(|status| status.required)
                .all(|status| status.complete)
    }

    #[cfg(test)]
    fn missing_components(&self) -> Vec<&'static str> {
        let mut missing = self
            .table_requirements
            .iter()
            .filter(|status| status.required && !status.complete)
            .map(|status| status.component.label())
            .collect::<Vec<_>>();
        missing.sort_unstable();
        missing.dedup();
        missing
    }

    #[cfg(test)]
    fn missing_components_by_scope(&self) -> Vec<TableRequirementStatus> {
        self.table_requirements
            .iter()
            .filter(|status| status.required && !status.complete)
            .cloned()
            .collect()
    }

    #[cfg(test)]
    fn component_complete(&self, component: TableComponent) -> bool {
        let statuses = self
            .table_requirements
            .iter()
            .filter(|status| status.required && status.component == component)
            .collect::<Vec<_>>();
        !statuses.is_empty() && statuses.iter().all(|status| status.complete)
    }

    pub fn is_partially_complete(&self) -> bool {
        self.table_requirements
            .iter()
            .any(|status| status.required && status.complete)
    }

    pub fn publish_stage(&self) -> DiscoveryPublishStage {
        if self.is_complete() {
            DiscoveryPublishStage::Complete
        } else if self.is_partially_complete() {
            DiscoveryPublishStage::Partial
        } else {
            DiscoveryPublishStage::Incomplete
        }
    }

    #[cfg(test)]
    fn partial_snapshot(&self) -> Option<DiscoverySnapshot> {
        (self
            .table_requirements
            .iter()
            .any(|status| status.required && status.complete))
        .then(|| self.snapshot.clone())
    }

    #[cfg(test)]
    fn best_available_snapshot(&self) -> Option<DiscoverySnapshotEnvelope> {
        if let Some(snapshot) = self.complete_snapshot() {
            return Some(DiscoverySnapshotEnvelope {
                stage: DiscoveryPublishStage::Complete,
                snapshot,
            });
        }
        self.partial_snapshot()
            .map(|snapshot| DiscoverySnapshotEnvelope {
                stage: DiscoveryPublishStage::Partial,
                snapshot,
            })
    }

    #[cfg(test)]
    fn complete_snapshot(&self) -> Option<DiscoverySnapshot> {
        self.is_complete().then(|| self.snapshot.clone())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct PendingPmtInfo {
    pmt_pid: u16,
    pmt_parsed: bool,
    pcr_pid: Option<u16>,
    streams: Vec<DiscoveredElementaryStream>,
    program_ca_descriptors: Vec<CaDescriptor>,
    es_ca_descriptors: Vec<EsCaMetadata>,
}

#[derive(Default)]
pub struct ServiceDiscoveryCollector {
    engine: ServiceDiscoveryEngine,
    discovery_profile: DiscoveryProfile,
    terrestrial_input: bool,
    section_trackers: BTreeMap<(u16, u8, u16, u16), SectionTracker>,
    bat_transport_scopes: BTreeMap<u16, BTreeSet<(u16, u16)>>,
    sdt_actual_transport_scopes: BTreeSet<(u16, u16)>,
    sdt_other_transport_scopes: BTreeSet<(u16, u16)>,
}

type ServiceKey = (u16, u16, u16);
type NitSubtable = (u8, u16);

#[derive(Clone, Debug, Default)]
struct NitServices {
    entries: BTreeMap<ServiceKey, ServiceTypeEvidence>,
    listed_transports: BTreeSet<(u16, u16)>,
    transport_facts: BTreeMap<(u16, u16), NitTransportFacts>,
    satellite_network: bool,
    network_name: NitNetworkName,
    system_management: SystemManagementFacts,
}

#[derive(Clone, Debug, Default)]
struct NitNetworkName {
    name: Option<DecodedSiText>,
    conflict: bool,
    diagnostics: Vec<SiTextDiagnostic>,
}

impl NitNetworkName {
    fn observe(&mut self, bytes: &[u8]) {
        let name = decode_si_text_lossy(SiTextField::Network, bytes);
        retain_text_decode_diagnostic(&mut self.diagnostics, name.diagnostic.clone());
        if self.conflict {
            return;
        }
        if self.name.as_ref().is_some_and(|previous| previous != &name) {
            self.name = None;
            self.conflict = true;
        } else {
            self.name = Some(name);
        }
    }
}

impl NitServices {
    fn observe_network_descriptors(&mut self, descriptors: &[u8], smd: &SystemManagementFacts) {
        parse_network_names(descriptors, &mut self.network_name);
        // 第1ループが空のsectionは、同じ版の先行SMDを失効させない。
        if !self.system_management.descriptor_present {
            if smd.descriptor_present
                || self.system_management.diagnostic.is_none()
                || (self.system_management.diagnostic == Some("SMD_DESCRIPTOR_MISSING")
                    && smd.diagnostic == Some("SMD_DESCRIPTOR_LENGTH_INVALID"))
            {
                self.system_management = smd.clone();
            }
        } else if smd.descriptor_present && self.system_management != *smd {
            self.system_management = SystemManagementFacts {
                descriptor_present: true,
                diagnostic: Some("SMD_DESCRIPTOR_CONFLICT"),
                ..SystemManagementFacts::default()
            };
        }
    }

    fn confirmed_satellite_network(&self, onid: u16) -> bool {
        is_satellite_original_network(onid)
            || matches!(
                self.system_management.broadcast_system,
                Some(BroadcastSystem::IsdbSBs | BroadcastSystem::IsdbS110Cs)
            )
    }

    fn transport_network_name<'a>(
        &'a self,
        facts: &'a NitTransportFacts,
        onid: u16,
    ) -> Option<&'a DecodedSiText> {
        let satellite_name = facts
            .satellite_network_name
            .name
            .as_ref()
            .filter(|_| self.confirmed_satellite_network(onid));
        satellite_name.or(self.network_name.name.as_ref())
    }

    fn contains_service(&self, key: &ServiceKey) -> bool {
        self.entries.contains_key(key)
            || self
                .transport_facts
                .get(&(key.0, key.1))
                .is_some_and(|transport| transport.partial_services.contains(&key.2))
    }
}

#[derive(Clone, Debug, Default)]
struct NitTransportFacts {
    metadata: DiscoveredTransport,
    satellite_network_name: NitNetworkName,
    partial_services: BTreeSet<u16>,
    satellite_delivery: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ObservedByte {
    #[default]
    Unspecified,
    Known(u8),
    Conflicting,
}

impl ObservedByte {
    fn observe(&mut self, candidate: u8) {
        *self = match *self {
            Self::Unspecified => Self::Known(candidate),
            Self::Known(current) if current == candidate => *self,
            Self::Known(_) | Self::Conflicting => Self::Conflicting,
        };
    }

    fn resolved(self) -> Option<u8> {
        match self {
            Self::Known(kind) => Some(kind),
            Self::Unspecified | Self::Conflicting => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ServiceTypeEvidence {
    common: ObservedByte,
    satellite_compatibility: bool,
}

impl ServiceTypeEvidence {
    fn observe(&mut self, value: u8) {
        if value == 0xa8 {
            self.satellite_compatibility = true;
        } else if valid_service_type(value, false) {
            self.common.observe(value);
        }
    }

    fn resolved(self, satellite: bool) -> Option<u8> {
        if satellite && self.satellite_compatibility {
            (self.common == ObservedByte::Unspecified).then_some(0xa8)
        } else {
            self.common.resolved()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct SdtEitFlags {
    sending: ObservedByte,
    layers: ObservedByte,
}

impl SdtEitFlags {
    fn observe(&mut self, flags: u8) {
        self.sending.observe(flags & 0x03);
        self.layers.observe(flags & 0x1c);
    }

    fn is_observed(self) -> bool {
        self.sending != ObservedByte::Unspecified
    }

    fn resolved(self, terrestrial: bool) -> Option<u8> {
        let layers = if terrestrial {
            self.layers.resolved()?
        } else {
            0x1c
        };
        Some(self.sending.resolved()? | layers)
    }
}

#[derive(Clone, Debug, Default)]
struct Bouquet {
    name: Option<DecodedSiText>,
    services: BTreeSet<ServiceKey>,
}

#[derive(Clone, Debug, Default)]
pub struct ServiceDiscoveryEngine {
    pat_programs: BTreeMap<(u16, u16), u16>,
    transports: BTreeMap<(u16, u16), DiscoveredTransport>,
    services: BTreeMap<ServiceKey, DiscoveredService>,
    unresolved_pmts_by_pat: BTreeMap<(u16, u16, u16), PendingPmtInfo>,
    pmts_invalidated_by_pat: BTreeSet<(u16, u16, u16)>,
    pending_pmts: BTreeMap<(u16, u16, u16, u16), PendingPmtInfo>,
    cat_ca: CatCaMetadata,
    malformed_ca_descriptor_diagnostics: Vec<MalformedCaDescriptorDiagnostic>,
    bouquets: BTreeMap<u16, Bouquet>,
    nit_members: BTreeMap<NitSubtable, NitServices>,
}

impl ServiceDiscoveryEngine {
    pub fn push_section(&mut self, pid: u16, section: &[u8]) {
        if !valid_current_section(section) {
            return;
        }
        match section.first().copied() {
            Some(0x00) if pid == 0x0000 => self.parse_pat(section),
            Some(0x02) if self.pat_programs.values().any(|p| *p == pid) => {
                self.parse_pmt(pid, section, false)
            }
            Some(0x01) if pid == 0x0001 => self.parse_cat(section),
            Some(0x40 | 0x41) if pid == 0x0010 => self.parse_nit(section, false),
            Some(0x4a) if pid == 0x0011 => self.parse_bat(section),
            Some(0x42 | 0x46) if pid == 0x0011 => self.parse_sdt(section),
            _ => {}
        }
    }

    pub fn is_known_pmt_pid(&self, pid: u16) -> bool {
        self.pat_programs.values().any(|pmt_pid| *pmt_pid == pid)
    }

    fn snapshot(&self) -> DiscoverySnapshot {
        let mut transports = self.transports.clone();
        let mut services: BTreeMap<_, _> = self
            .services
            .iter()
            .filter(|(key, service)| {
                self.sdt_or_bat_contains(key, service)
                    || self
                        .nit_members
                        .values()
                        .any(|nit| nit.contains_service(key))
            })
            .map(|(key, service)| (*key, service.clone()))
            .collect();
        for transport in transports.values_mut() {
            let tsid = transport.transport_stream_id;
            let onid = transport.original_network_id;
            transport
                .services
                .retain(|sid| services.contains_key(&(tsid, onid, *sid)));
        }
        // 最小のbouquet_idを代表名とし、別のサービスの追加や受信順で切り替えない。
        for bouquet in self.bouquets.values() {
            for &(tsid, onid, sid) in &bouquet.services {
                if let Some(service) = services.get_mut(&(tsid, onid, sid)) {
                    transports
                        .entry((tsid, onid))
                        .or_insert_with(|| DiscoveredTransport {
                            transport_stream_id: tsid,
                            original_network_id: onid,
                            ..DiscoveredTransport::default()
                        })
                        .services
                        .insert(sid);
                    if let Some(name) = &bouquet.name {
                        if service.bouquet_name.is_none() && !name.value.is_empty() {
                            service.bouquet_name = Some(name.value.clone());
                        }
                        retain_text_decode_diagnostic(
                            &mut service.text_decode_diagnostics,
                            name.diagnostic.clone(),
                        );
                    }
                }
            }
        }
        let mut transports: Vec<_> = transports.into_values().collect();
        transports.sort_by_key(|t| (t.original_network_id, t.transport_stream_id));
        let mut services: Vec<DiscoveredService> = services.into_values().collect();
        services.sort_by_key(|s| (s.original_network_id, s.transport_stream_id, s.service_id));
        let mut pmt_pids_by_service = Vec::new();
        for service in &services {
            if let Some(pmt_pid) = service.pmt_pid {
                pmt_pids_by_service.push(PmtPidMapping {
                    transport_stream_id: service.transport_stream_id,
                    original_network_id: service.original_network_id,
                    service_id: service.service_id,
                    pmt_pid,
                });
            }
        }
        pmt_pids_by_service.sort_by_key(|m| {
            (
                m.original_network_id,
                m.transport_stream_id,
                m.service_id,
                m.pmt_pid,
            )
        });
        pmt_pids_by_service.dedup_by_key(|m| {
            (
                m.original_network_id,
                m.transport_stream_id,
                m.service_id,
                m.pmt_pid,
            )
        });
        DiscoverySnapshot {
            services,
            transports,
            pmt_pids_by_service,
            cat_ca: self.cat_ca.clone(),
            malformed_ca_descriptor_diagnostics: self.malformed_ca_descriptor_diagnostics.clone(),
        }
    }

    fn invalidate_table(&mut self, pid: u16, table_id: u8, table_extension: u16) {
        match (pid, table_id) {
            (0x0001, 0x01) => {
                self.cat_ca.descriptors.clear();
                self.malformed_ca_descriptor_diagnostics.retain(|d| {
                    !(d.pid == pid
                        && d.table_id == table_id
                        && d.table_id_extension == Some(table_extension))
                });
            }
            (0x0000, 0x00) => {
                self.retain_current_pmt_recovery_targets(table_extension);
                self.pmts_invalidated_by_pat
                    .extend(self.unresolved_pmts_by_pat.iter().filter_map(|(key, pmt)| {
                        (key.0 == table_extension && pmt.pmt_parsed).then_some(*key)
                    }));
                self.pat_programs
                    .retain(|(tsid, _), _| *tsid != table_extension);
                self.unresolved_pmts_by_pat
                    .retain(|(tsid, _, _), _| *tsid != table_extension);
                self.pending_pmts
                    .retain(|(_, tsid, _, _), _| *tsid != table_extension);
                for service in self
                    .services
                    .values_mut()
                    .filter(|service| service.transport_stream_id == table_extension)
                {
                    service.pmt_pid = None;
                    Self::clear_pmt_state(service);
                }
            }
            (_, 0x02) => {
                let program_number = table_extension;
                self.pmts_invalidated_by_pat
                    .retain(|(_, sid, pmt_pid)| *sid != program_number || *pmt_pid != pid);
                let affected_tsids: BTreeSet<u16> = self
                    .pat_programs
                    .iter()
                    .filter_map(|((tsid, pat_program), pmt_pid)| {
                        (*pat_program == program_number && *pmt_pid == pid).then_some(*tsid)
                    })
                    .collect();
                self.unresolved_pmts_by_pat
                    .retain(|(tsid, pat_program, pmt_pid), _| {
                        !(*pat_program == program_number
                            && *pmt_pid == pid
                            && affected_tsids.contains(tsid))
                    });
                self.pending_pmts
                    .retain(|(_, tsid, pat_program, pmt_pid), _| {
                        !(*pat_program == program_number
                            && *pmt_pid == pid
                            && affected_tsids.contains(tsid))
                    });
                for service in self.services.values_mut().filter(|service| {
                    service.pmt_pid == Some(pid)
                        && service.service_id == program_number
                        && affected_tsids.contains(&service.transport_stream_id)
                }) {
                    Self::clear_pmt_state(service);
                }
                self.malformed_ca_descriptor_diagnostics.retain(|d| {
                    !(d.pid == pid
                        && d.table_id == table_id
                        && d.service_id == Some(program_number))
                });
            }
            (0x0010, 0x40 | 0x41) => {
                if let Some(removed) = self.nit_members.remove(&(table_id, table_extension)) {
                    for (tsid, _, service_id) in removed.entries.into_keys() {
                        self.refresh_pat_pmt_mapping(tsid, service_id);
                    }
                    for ((tsid, _), facts) in removed.transport_facts {
                        for service_id in facts.partial_services {
                            self.refresh_pat_pmt_mapping(tsid, service_id);
                        }
                    }
                }
            }
            (0x0011, 0x42 | 0x46) => {}
            (0x0011, 0x4a) => {
                if let Some(removed) = self.bouquets.remove(&table_extension) {
                    for (tsid, _, service_id) in removed.services {
                        self.refresh_pat_pmt_mapping(tsid, service_id);
                    }
                }
            }
            _ => {}
        }
    }

    fn invalidate_sdt_service_metadata(&mut self, tsid: u16, onid: u16, actual: bool) {
        let mut changed = Vec::new();
        for (_, service) in self
            .services
            .range_mut((tsid, onid, 0)..=(tsid, onid, u16::MAX))
        {
            if !actual {
                service.other_sdt_member = false;
                service.other_sdt_service_type = ServiceTypeEvidence::default();
                if service.actual_sdt_eit_flags.is_observed() {
                    continue;
                }
            }
            changed.push(service.service_id);
            service.provider_name = None;
            service.service_name = None;
            service.satellite_sdt_names = None;
            if actual {
                service.actual_sdt_eit_flags = SdtEitFlags::default();
                service.actual_sdt_service_type = ServiceTypeEvidence::default();
            }
            service.running_status = None;
            service.free_ca_mode = None;
            service.text_decode_diagnostics.retain(|diagnostic| {
                !matches!(
                    diagnostic.field,
                    SiTextField::Service | SiTextField::Provider
                )
            });
        }
        for service_id in changed {
            self.refresh_pat_pmt_mapping(tsid, service_id);
        }
    }

    fn service_entry_mut(
        &mut self,
        tsid: u16,
        onid: u16,
        service_id: u16,
    ) -> &mut DiscoveredService {
        self.services
            .entry((tsid, onid, service_id))
            .or_insert_with(|| DiscoveredService {
                transport_stream_id: tsid,
                original_network_id: onid,
                service_id,
                service_type: None,
                partial_reception: false,
                service_name: None,
                provider_name: None,
                bouquet_name: None,
                network_name: None,
                ts_name: None,
                remote_control_key_id: None,
                system_management: SystemManagementFacts::default(),
                actual_sdt_eit_flags: SdtEitFlags::default(),
                other_sdt_member: false,
                actual_sdt_service_type: ServiceTypeEvidence::default(),
                other_sdt_service_type: ServiceTypeEvidence::default(),
                satellite_sdt_names: None,
                running_status: None,
                free_ca_mode: None,
                pmt_pid: None,
                pmt_parsed: false,
                pcr_pid: None,
                streams: Vec::new(),
                program_ca_descriptors: Vec::new(),
                es_ca_descriptors: Vec::new(),
                text_decode_diagnostics: Vec::new(),
            })
    }

    fn pat_pmt_pid_candidate_for_service(&self, tsid: u16, service_id: u16) -> Option<u16> {
        self.pat_programs.get(&(tsid, service_id)).copied()
    }

    fn sdt_or_bat_contains(&self, key: &ServiceKey, service: &DiscoveredService) -> bool {
        service.actual_sdt_eit_flags.is_observed()
            || service.other_sdt_member
            || self
                .bouquets
                .values()
                .any(|bouquet| bouquet.services.contains(key))
    }

    fn has_actual_membership(&self, key: &ServiceKey, service: &DiscoveredService) -> bool {
        service.actual_sdt_eit_flags.is_observed()
            || self
                .nit_members
                .get(&(0x40, key.1))
                .is_some_and(|nit| nit.contains_service(key))
    }

    fn resolved_onid_for_pat_program(&self, tsid: u16, service_id: u16) -> Option<u16> {
        let candidates = self
            .services
            .range((tsid, 0, 0)..=(tsid, u16::MAX, u16::MAX))
            .filter(|(_, service)| service.service_id == service_id);
        let mut actual = candidates
            .clone()
            .filter(|(key, service)| self.has_actual_membership(key, service));
        if let Some(((_, onid, _), _)) = actual.next() {
            return actual.next().is_none().then_some(*onid);
        }
        let mut supplemental = candidates.filter(|(key, service)| {
            self.sdt_or_bat_contains(key, service)
                || self
                    .nit_members
                    .get(&(0x41, key.1))
                    .is_some_and(|nit| nit.contains_service(key))
        });
        let ((_, onid, _), _) = supplemental.next()?;
        supplemental.next().is_none().then_some(*onid)
    }

    fn refresh_pat_pmt_mapping(&mut self, tsid: u16, service_id: u16) {
        if self
            .pat_pmt_pid_candidate_for_service(tsid, service_id)
            .is_none()
        {
            return;
        }
        let onid = self.resolved_onid_for_pat_program(tsid, service_id);
        for ((_, candidate, sid), service) in self
            .services
            .range_mut((tsid, 0, 0)..=(tsid, u16::MAX, u16::MAX))
        {
            if *sid == service_id && Some(*candidate) != onid && service.pmt_pid.take().is_some() {
                Self::clear_pmt_state(service);
            }
        }
        if let Some(onid) = onid {
            self.apply_pmt_to_resolved_service(tsid, onid, service_id);
        }
    }

    fn clear_pmt_state(service: &mut DiscoveredService) {
        service.pmt_parsed = false;
        service.pcr_pid = None;
        service.streams.clear();
        service.program_ca_descriptors.clear();
        service.es_ca_descriptors.clear();
    }

    fn apply_pmt_to_resolved_service(&mut self, tsid: u16, onid: u16, service_id: u16) {
        let Some(pmt_pid) = self.pat_pmt_pid_candidate_for_service(tsid, service_id) else {
            return;
        };
        // PMT PID は PMT 本文ではなく PAT で確定する。
        // PAT が SDT より先に到着した場合も、service が一意に解決できた時点で
        // filter bootstrap 用の PID を公開し、PMT 受信前の循環依存を作らない。
        {
            let entry = self.service_entry_mut(tsid, onid, service_id);
            if entry.pmt_pid != Some(pmt_pid) {
                Self::clear_pmt_state(entry);
                entry.pmt_pid = Some(pmt_pid);
            }
        }

        let full_key = (onid, tsid, service_id, pmt_pid);
        if let std::collections::btree_map::Entry::Vacant(e) = self.pending_pmts.entry(full_key) {
            if let Some(parsed) = self
                .unresolved_pmts_by_pat
                .get(&(tsid, service_id, pmt_pid))
                .cloned()
            {
                e.insert(parsed);
            }
        }
        let Some(pending) = self.pending_pmts.get(&full_key).cloned() else {
            return;
        };
        let entry = self.service_entry_mut(tsid, onid, service_id);
        entry.pmt_pid = Some(pending.pmt_pid);
        entry.pmt_parsed = pending.pmt_parsed;
        entry.pcr_pid = pending.pcr_pid;
        entry.streams = pending.streams;
        entry.program_ca_descriptors = pending.program_ca_descriptors;
        entry.es_ca_descriptors = pending.es_ca_descriptors;
    }

    fn transport_entry_mut(&mut self, tsid: u16, onid: u16) -> &mut DiscoveredTransport {
        self.transports
            .entry((tsid, onid))
            .or_insert_with(|| DiscoveredTransport {
                transport_stream_id: tsid,
                original_network_id: onid,
                network_name: None,
                ts_name: None,
                remote_control_key_id: None,
                system_management: SystemManagementFacts::default(),
                services: BTreeSet::new(),
                text_decode_diagnostics: Vec::new(),
            })
    }

    fn parse_pat(&mut self, section: &[u8]) {
        let tsid = u16::from_be_bytes([section[3], section[4]]);
        for (program_number, pid) in pat_program_associations(section) {
            self.pat_programs.insert((tsid, program_number), pid);
            if let Some(onid) = self.resolved_onid_for_pat_program(tsid, program_number) {
                let entry = self.service_entry_mut(tsid, onid, program_number);
                entry.pmt_pid = Some(pid);
                Self::clear_pmt_state(entry);
                self.apply_pmt_to_resolved_service(tsid, onid, program_number);
            }
        }
    }

    fn parse_cat(&mut self, section: &[u8]) {
        if section.len() < 8 {
            return;
        }
        let body_end = 3 + section_len(section) - 4;
        if body_end <= 8 || body_end > section.len() {
            return;
        }
        let result = parse_ca_descriptors_with_diagnostics(
            &section[8..body_end],
            CaDescriptorParseContext {
                pid: 0x0001,
                table_id: 0x01,
                table_id_extension: parse_section_header(section)
                    .and_then(|h| h.table_id_extension),
                service_id: None,
                elementary_pid: None,
                scope: "CAT",
            },
        );
        self.cat_ca.descriptors.extend(result.descriptors);
        self.malformed_ca_descriptor_diagnostics
            .extend(result.diagnostics);
        dedup_ca_descriptors(&mut self.cat_ca.descriptors);
        dedup_malformed_ca_diagnostics(&mut self.malformed_ca_descriptor_diagnostics);
    }

    fn retain_current_pmt_recovery_targets(&mut self, tsid: u16) {
        self.pmts_invalidated_by_pat
            .retain(|&(target_tsid, sid, pid)| {
                target_tsid != tsid || self.pat_programs.get(&(tsid, sid)) == Some(&pid)
            });
    }

    fn has_pmt_recovery_target(&self, pid: u16, sid: u16) -> bool {
        self.pmts_invalidated_by_pat
            .iter()
            .any(|&(tsid, target_sid, target_pid)| {
                target_sid == sid
                    && target_pid == pid
                    && self.pat_programs.get(&(tsid, sid)) == Some(&pid)
            })
    }

    fn parse_pmt(&mut self, pid: u16, section: &[u8], reacquire_only: bool) {
        if section.len() < 12 {
            return;
        }
        let pmt_parsed = !section_has_malformed_descriptor_loop(pid, 0x02, section, true);
        let service_id = u16::from_be_bytes([section[3], section[4]]);
        let body_end = 3 + section_len(section) - 4;
        let raw_pcr_pid = (((section[8] & 0x1f) as u16) << 8) | section[9] as u16;
        let pcr_pid = (raw_pcr_pid != 0x1fff).then_some(raw_pcr_pid);
        let program_info_length = (((section[10] & 0x0f) as usize) << 8) | section[11] as usize;
        let program_info_start = 12usize;
        let Some(program_info_end) = checked_end(program_info_start, program_info_length, body_end)
        else {
            return;
        };
        let program_ca_result = parse_ca_descriptors_with_diagnostics(
            &section[program_info_start..program_info_end],
            CaDescriptorParseContext {
                pid,
                table_id: 0x02,
                table_id_extension: Some(service_id),
                service_id: Some(service_id),
                elementary_pid: None,
                scope: "PMT_PROGRAM",
            },
        );
        let program_ca_descriptors = program_ca_result.descriptors;
        self.malformed_ca_descriptor_diagnostics
            .extend(program_ca_result.diagnostics);
        let mut service_es_ca_descriptors = Vec::new();
        let mut cursor = program_info_end;
        let mut streams = Vec::new();
        while cursor + 5 <= body_end {
            let stream_type = section[cursor];
            let elementary_pid =
                (((section[cursor + 1] & 0x1f) as u16) << 8) | section[cursor + 2] as u16;
            let es_info_length =
                (((section[cursor + 3] & 0x0f) as usize) << 8) | section[cursor + 4] as usize;
            let desc_start = cursor + 5;
            let Some(desc_end) = checked_end(desc_start, es_info_length, body_end) else {
                break;
            };
            let mut stream = DiscoveredElementaryStream {
                codec_facts: Default::default(),
                elementary_pid,
                stream_type,
                component_tag: None,
                stream_content: None,
                component_type: None,
                data_component_id: None,
                caption_dmf: None,
                caption_timing: None,
                automatic_presentation_on_reception: None,
                language_codes: Vec::new(),
                is_caption: false,
                is_superimpose: false,
            };
            let descriptor_bytes = &section[desc_start..desc_end];
            apply_es_descriptors(&mut stream, descriptor_bytes);
            let es_ca_result = parse_ca_descriptors_with_diagnostics(
                descriptor_bytes,
                CaDescriptorParseContext {
                    pid,
                    table_id: 0x02,
                    table_id_extension: Some(service_id),
                    service_id: Some(service_id),
                    elementary_pid: Some(elementary_pid),
                    scope: "PMT_ES",
                },
            );
            self.malformed_ca_descriptor_diagnostics
                .extend(es_ca_result.diagnostics);
            let es_ca = es_ca_result.descriptors;
            if !es_ca.is_empty() {
                service_es_ca_descriptors.push(EsCaMetadata {
                    elementary_pid,
                    descriptors: es_ca,
                });
            }
            streams.push(stream);
            cursor = cursor.saturating_add(5 + es_info_length);
        }
        dedup_malformed_ca_diagnostics(&mut self.malformed_ca_descriptor_diagnostics);
        let pending = PendingPmtInfo {
            pmt_pid: pid,
            pmt_parsed,
            pcr_pid: if pmt_parsed { pcr_pid } else { None },
            streams: if pmt_parsed { streams } else { Vec::new() },
            program_ca_descriptors: if pmt_parsed {
                program_ca_descriptors
            } else {
                Vec::new()
            },
            es_ca_descriptors: if pmt_parsed {
                service_es_ca_descriptors
            } else {
                Vec::new()
            },
        };
        let candidate_tsids: Vec<u16> = self
            .pat_programs
            .iter()
            .filter_map(|((tsid, pat_service_id), pmt_pid)| {
                (*pat_service_id == service_id
                    && *pmt_pid == pid
                    && (!reacquire_only
                        || self
                            .pmts_invalidated_by_pat
                            .contains(&(*tsid, service_id, pid))))
                .then_some(*tsid)
            })
            .collect();
        for tsid in &candidate_tsids {
            self.pmts_invalidated_by_pat
                .remove(&(*tsid, service_id, pid));
            self.unresolved_pmts_by_pat
                .insert((*tsid, service_id, pid), pending.clone());
        }
        for tsid in candidate_tsids {
            let Some(onid) = self.resolved_onid_for_pat_program(tsid, service_id) else {
                continue;
            };
            self.pending_pmts
                .insert((onid, tsid, service_id, pid), pending.clone());
            self.apply_pmt_to_resolved_service(tsid, onid, service_id);
        }
    }

    fn suppress_network_partial_reception(&mut self, subtable: NitSubtable) {
        let nit = self.nit_members.entry(subtable).or_default();
        if std::mem::replace(&mut nit.satellite_network, true) {
            return;
        }
        let retired: Vec<_> = nit
            .transport_facts
            .iter_mut()
            .flat_map(|(&(tsid, _), facts)| {
                std::mem::take(&mut facts.partial_services)
                    .into_iter()
                    .map(move |sid| (tsid, sid))
            })
            .collect();
        for (tsid, sid) in retired {
            self.refresh_pat_pmt_mapping(tsid, sid);
        }
    }

    fn reproject_terrestrial_nit<'a>(
        &mut self,
        subtable: NitSubtable,
        sections: impl Iterator<Item = &'a [u8]>,
        has_sdt_scope: impl Fn((u16, u16)) -> bool,
    ) {
        let Some(nit) = self.nit_members.get(&subtable) else {
            return;
        };
        // 未完成時の所属を一旦退役し、既存のPMT対応再評価を通して完成表から構成し直す。
        let previous_transports: Vec<_> = nit.transport_facts.keys().copied().collect();
        self.invalidate_table(0x10, subtable.0, subtable.1);
        for section in sections {
            self.parse_nit(section, true);
        }
        // NIT・SDTに根拠のないTSは退役する。BATの所属はsnapshotで別に投影する。
        for (tsid, onid) in previous_transports {
            if ![0x40, 0x41].into_iter().any(|table| {
                self.nit_members
                    .get(&(table, onid))
                    .is_some_and(|nit| nit.transport_facts.contains_key(&(tsid, onid)))
            }) && !has_sdt_scope((tsid, onid))
            {
                self.transports.remove(&(tsid, onid));
            }
        }
    }

    fn parse_nit(&mut self, section: &[u8], terrestrial_input: bool) {
        if section.len() < 10 {
            return;
        }
        let subtable = (section[0], u16::from_be_bytes([section[3], section[4]]));
        let body_end = 3 + section_len(section) - 4;
        let descriptors_length = (((section[8] & 0x0f) as usize) << 8) | section[9] as usize;
        let Some(network_desc_end) = checked_end(10, descriptors_length, body_end) else {
            return;
        };
        let network_descriptors = &section[10..network_desc_end];
        let system_management = parse_system_management_descriptor(network_descriptors);
        let terrestrial =
            terrestrial_input || system_management.broadcast_system == Some(BroadcastSystem::IsdbT);
        let satellite_system = matches!(
            system_management.broadcast_system,
            Some(BroadcastSystem::IsdbSBs | BroadcastSystem::IsdbS110Cs)
        );
        let mut cursor = 10usize + descriptors_length;
        if cursor + 2 > body_end {
            return;
        }
        let transport_loop_length =
            (((section[cursor] & 0x0f) as usize) << 8) | section[cursor + 1] as usize;
        cursor += 2;
        let Some(transport_end) = checked_end(cursor, transport_loop_length, body_end) else {
            return;
        };
        self.nit_members
            .entry(subtable)
            .or_default()
            .observe_network_descriptors(network_descriptors, &system_management);
        if satellite_system || is_satellite_original_network(subtable.1) {
            self.suppress_network_partial_reception(subtable);
        }
        let satellite_network = self
            .nit_members
            .get(&subtable)
            .is_some_and(|nit| nit.satellite_network);
        while cursor + 6 <= transport_end {
            let tsid = u16::from_be_bytes([section[cursor], section[cursor + 1]]);
            let onid = u16::from_be_bytes([section[cursor + 2], section[cursor + 3]]);
            let desc_len =
                (((section[cursor + 4] & 0x0f) as usize) << 8) | section[cursor + 5] as usize;
            let desc_start = cursor + 6;
            let Some(desc_end) = checked_end(desc_start, desc_len, transport_end) else {
                break;
            };
            if !nit_scope_applies(subtable, (tsid, onid), terrestrial) {
                break;
            }
            if onid != subtable.1 {
                if terrestrial {
                    break;
                }
                cursor = desc_end;
                continue;
            }
            self.transport_entry_mut(tsid, onid);
            let facts = self
                .nit_members
                .entry(subtable)
                .or_default()
                .transport_facts
                .entry((tsid, onid))
                .or_insert_with(|| NitTransportFacts {
                    metadata: DiscoveredTransport {
                        transport_stream_id: tsid,
                        original_network_id: onid,
                        ..DiscoveredTransport::default()
                    },
                    ..NitTransportFacts::default()
                });
            let metadata = parse_nit_transport_metadata(
                &section[desc_start..desc_end],
                satellite_network || is_satellite_original_network(onid),
                &mut facts.satellite_network_name,
            );
            let transport = &mut facts.metadata;
            if transport.ts_name.is_none() {
                transport.ts_name = metadata
                    .ts_name
                    .as_ref()
                    .map(|decoded| decoded.value.clone());
            }
            if transport.remote_control_key_id.is_none() {
                transport.remote_control_key_id = metadata.remote_control_key_id;
            }
            retain_text_decode_diagnostic(
                &mut transport.text_decode_diagnostics,
                metadata.ts_name.and_then(|decoded| decoded.diagnostic),
            );
            facts.satellite_delivery |= metadata.satellite_delivery;
            let accepts_partial = !satellite_network && !facts.satellite_delivery;
            let changed_services = if accepts_partial {
                facts
                    .partial_services
                    .extend(metadata.partial_reception_services.iter().copied());
                metadata.partial_reception_services
            } else {
                std::mem::take(&mut facts.partial_services)
            };
            for service_id in changed_services {
                if accepts_partial {
                    self.transport_entry_mut(tsid, onid)
                        .services
                        .insert(service_id);
                    self.service_entry_mut(tsid, onid, service_id);
                }
                self.refresh_pat_pmt_mapping(tsid, service_id);
            }
            self.parse_service_list_descriptor(
                subtable,
                tsid,
                onid,
                &section[desc_start..desc_end],
            );
            if let Some(entry) = self.transports.get_mut(&(tsid, onid)) {
                entry.services.extend(
                    self.services
                        .keys()
                        .filter(|(t, o, _)| *t == tsid && *o == onid)
                        .map(|(_, _, sid)| *sid),
                );
            }
            // 地上NITは先頭TS項だけを採用する。
            if terrestrial {
                break;
            }
            cursor = desc_end;
        }
    }

    fn parse_bat(&mut self, section: &[u8]) {
        if section.len() < 10 {
            return;
        }
        let body_end = 3 + section_len(section) - 4;
        let bouquet_desc_len = (((section[8] & 0x0f) as usize) << 8) | section[9] as usize;
        let Some(bouquet_desc_end) = checked_end(10, bouquet_desc_len, body_end) else {
            return;
        };
        let bouquet_id = u16::from_be_bytes([section[3], section[4]]);
        let bouquet_name = parse_bouquet_name(&section[10..bouquet_desc_end]);
        let mut cursor = 10usize + bouquet_desc_len;
        if cursor + 2 > body_end {
            return;
        }
        let transport_loop_length =
            (((section[cursor] & 0x0f) as usize) << 8) | section[cursor + 1] as usize;
        cursor += 2;
        let Some(transport_end) = checked_end(cursor, transport_loop_length, body_end) else {
            return;
        };
        let bouquet = self.bouquets.entry(bouquet_id).or_default();
        if bouquet
            .name
            .as_ref()
            .map_or(true, |name| name.value.is_empty())
            && bouquet_name.is_some()
        {
            bouquet.name = bouquet_name;
        }
        while cursor + 6 <= transport_end {
            let tsid = u16::from_be_bytes([section[cursor], section[cursor + 1]]);
            let onid = u16::from_be_bytes([section[cursor + 2], section[cursor + 3]]);
            let desc_len =
                (((section[cursor + 4] & 0x0f) as usize) << 8) | section[cursor + 5] as usize;
            let desc_start = cursor + 6;
            let Some(desc_end) = checked_end(desc_start, desc_len, transport_end) else {
                break;
            };
            let services = parse_service_ids_from_descriptors(&section[desc_start..desc_end]);
            for service_id in services {
                self.service_entry_mut(tsid, onid, service_id);
                self.bouquets
                    .entry(bouquet_id)
                    .or_default()
                    .services
                    .insert((tsid, onid, service_id));
                self.refresh_pat_pmt_mapping(tsid, service_id);
            }
            cursor = desc_end;
        }
    }

    fn parse_service_list_descriptor(
        &mut self,
        subtable: (u8, u16),
        tsid: u16,
        onid: u16,
        descriptors: &[u8],
    ) {
        let Some(services) = parse_service_list(descriptors) else {
            return;
        };
        self.nit_members
            .entry(subtable)
            .or_default()
            .listed_transports
            .insert((tsid, onid));
        for (service_id, service_type) in services {
            let evidence = self
                .nit_members
                .entry(subtable)
                .or_default()
                .entries
                .entry((tsid, onid, service_id))
                .or_default();
            evidence.observe(service_type);
            self.service_entry_mut(tsid, onid, service_id);
            self.transport_entry_mut(tsid, onid)
                .services
                .insert(service_id);
            self.refresh_pat_pmt_mapping(tsid, service_id);
        }
    }

    fn parse_sdt(&mut self, section: &[u8]) {
        if section.len() < 11 {
            return;
        }
        let tsid = u16::from_be_bytes([section[3], section[4]]);
        let onid = u16::from_be_bytes([section[8], section[9]]);
        let body_end = 3 + section_len(section) - 4;
        let mut cursor = 11usize;
        // 局のない正常sectionでも、固定欄で観測したTSを保持する。
        if body_end == cursor {
            self.transport_entry_mut(tsid, onid);
        }
        while cursor + 5 <= body_end {
            let service_id = u16::from_be_bytes([section[cursor], section[cursor + 1]]);
            let running_status = (section[cursor + 3] >> 5) & 0x07;
            let free_ca_mode = ((section[cursor + 3] >> 4) & 0x01) != 0;
            let descriptors_loop_length =
                (((section[cursor + 3] & 0x0f) as usize) << 8) | section[cursor + 4] as usize;
            let desc_start = cursor + 5;
            let Some(desc_end) = checked_end(desc_start, descriptors_loop_length, body_end) else {
                break;
            };
            self.transport_entry_mut(tsid, onid)
                .services
                .insert(service_id);
            {
                let entry = self.service_entry_mut(tsid, onid, service_id);
                if section[0] == 0x42 {
                    if !entry.actual_sdt_eit_flags.is_observed() && entry.other_sdt_member {
                        entry.service_name = None;
                        entry.provider_name = None;
                        entry.satellite_sdt_names = None;
                        entry.text_decode_diagnostics.retain(|diagnostic| {
                            !matches!(
                                diagnostic.field,
                                SiTextField::Service | SiTextField::Provider
                            )
                        });
                    }
                    entry
                        .actual_sdt_eit_flags
                        .observe(section[cursor + 2] & 0x1f);
                } else {
                    entry.other_sdt_member = true;
                }
                let metadata_applies =
                    section[0] == 0x42 || !entry.actual_sdt_eit_flags.is_observed();
                if metadata_applies {
                    entry.running_status = Some(running_status);
                    entry.free_ca_mode = Some(free_ca_mode);
                }
                let mut dc = desc_start;
                while dc + 2 <= desc_end {
                    let tag = section[dc];
                    let len = section[dc + 1] as usize;
                    let body_start = dc + 2;
                    let Some(body_end) = checked_end(body_start, len, desc_end) else {
                        break;
                    };
                    if tag == 0x48 && body_end >= body_start + 3 {
                        let service_type = section[body_start];
                        let satellite = is_satellite_original_network(onid);
                        if !valid_service_type(service_type, true) {
                            dc = body_end;
                            continue;
                        }
                        let provider_len = section[body_start + 1] as usize;
                        let provider_start = body_start + 2;
                        let Some(provider_end) =
                            checked_end(provider_start, provider_len, body_end)
                        else {
                            dc = body_end;
                            continue;
                        };
                        let name_len_idx = provider_end;
                        if name_len_idx < body_end {
                            let name_len = section[name_len_idx] as usize;
                            let name_start = name_len_idx + 1;
                            if checked_end(name_start, name_len, body_end) != Some(body_end) {
                                dc = body_end;
                                continue;
                            }
                            if section[0] == 0x42 {
                                entry.actual_sdt_service_type.observe(service_type);
                            } else {
                                entry.other_sdt_service_type.observe(service_type);
                            }
                            if !metadata_applies {
                                dc = body_end;
                                continue;
                            }
                            entry.record_sdt_names(
                                satellite,
                                valid_service_type(service_type, false),
                                &section[provider_start..provider_end],
                                &section[name_start..body_end],
                            );
                        }
                    }
                    dc = body_end;
                }
            }
            self.refresh_pat_pmt_mapping(tsid, service_id);
            cursor = desc_end;
        }
    }
}

/// 取り込み直後のPATに対する、先行PMT Filterの更新根拠。
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum CurrentPatPmtPid {
    IgnoredOlderVersion,
    IgnoredNonConformingPat,
    Current { pid: Option<i32> },
}

pub fn valid_arib_pat(section: &[u8]) -> bool {
    // PATはlong section形式の0/0の1セクション。program loopは4バイト単位。
    section.len() >= 12
        && section[1] & 0x80 != 0
        && section.len() == 3 + section_len(section)
        && section[6..8] == [0, 0]
        && (section.len() - 12) % 4 == 0
}

fn pat_program_associations(section: &[u8]) -> impl Iterator<Item = (u16, u16)> {
    let mut programs = BTreeMap::new();
    let body_end = 3 + section_len(section) - 4;
    if let Some(loop_bytes) = section.get(8..body_end) {
        for program in loop_bytes.chunks_exact(4) {
            let sid = u16::from_be_bytes([program[0], program[1]]);
            if sid == 0 {
                continue;
            }
            let pid = u16::from_be_bytes([program[2] & 0x1f, program[3]]);
            let candidate = (0x0010..=0x1ffe).contains(&pid).then_some(pid);
            programs
                .entry(sid)
                .and_modify(|old| {
                    if *old != candidate {
                        *old = None;
                    }
                })
                .or_insert(candidate);
        }
    }
    programs
        .into_iter()
        .filter_map(|(sid, pid)| pid.map(|pid| (sid, pid)))
}

impl ServiceDiscoveryCollector {
    /// 既存の表trackerから保持量を算出し、同版反復や版の置換で累積課金しない。
    pub fn admits_section_at(
        &self,
        pid: u16,
        section: &[u8],
        now: std::time::Instant,
        limits: (usize, usize),
    ) -> bool {
        let (old, new) = self.section_storage_change_at(pid, section, now);
        // 同版反復・矛盾検出など保持を増やさない入力で全表を走査しない。
        if new.0 <= old.0 && new.1 <= old.1 {
            return true;
        }
        let total = self.section_storage();
        let projected = (total.0 - old.0 + new.0, total.1 - old.1 + new.1);
        if projected.0 <= limits.0 && projected.1 <= limits.1 {
            return true;
        }
        // 採用するPAT改版で退役するPMTは、置換後の保持量に含めない。
        let Some(header) = parse_section_header(section) else {
            return false;
        };
        if pid != 0
            || header.table_id != 0
            || !valid_arib_pat(section)
            || !valid_current_section(section)
            || !self.accepts_section_version(pid, section, now)
            || !self.section_version_changed(pid, section, now)
        {
            return false;
        }
        let Some(tsid) = header.table_id_extension else {
            return false;
        };
        let retained = self.retained_pmts_after_pat(tsid, section);
        let retired = self
            .section_trackers
            .iter()
            .filter(|((pmt_pid, table_id, sid, _), _)| {
                *table_id == 0x02 && !retained.contains(&(*sid, *pmt_pid))
            })
            .map(|(_, tracker)| tracker.storage())
            .fold((0, 0), |sum, value| (sum.0 + value.0, sum.1 + value.1));
        projected.0 - retired.0 <= limits.0 && projected.1 - retired.1 <= limits.1
    }

    pub fn section_storage(&self) -> (usize, usize) {
        self.section_trackers
            .values()
            .map(SectionTracker::storage)
            .fold((0, 0), |sum, value| (sum.0 + value.0, sum.1 + value.1))
    }

    fn section_storage_change_at(
        &self,
        pid: u16,
        section: &[u8],
        now: std::time::Instant,
    ) -> ((usize, usize), (usize, usize)) {
        let Some(header) = parse_section_header(section) else {
            return ((0, 0), (0, 0));
        };
        let (Some(extension), Some(version), Some(number), Some(last)) = (
            header.table_id_extension,
            header.version,
            header.section_number,
            header.last_section_number,
        ) else {
            return ((0, 0), (0, 0));
        };
        let Some(scope) = tracker_scope_extension(&header, section) else {
            return ((0, 0), (0, 0));
        };
        let tracker = self
            .section_trackers
            .get(&(pid, header.table_id, extension, scope));
        let old = tracker.map_or((0, 0), SectionTracker::storage);
        let new = tracker.map_or_else(
            || SectionTracker::default().projected_storage_at(version, number, last, section, now),
            |tracker| tracker.projected_storage_at(version, number, last, section, now),
        );
        (old, new)
    }

    pub fn reset_collection(&mut self) {
        *self = Self {
            discovery_profile: self.discovery_profile,
            terrestrial_input: self.terrestrial_input,
            ..Self::default()
        };
    }

    pub fn discovery_profile(&self) -> DiscoveryProfile {
        self.discovery_profile
    }

    pub fn set_discovery_profile(&mut self, profile: DiscoveryProfile) {
        self.discovery_profile = profile;
        self.terrestrial_input = profile == DiscoveryProfile::IsdbT;
    }

    /// サービスが r51 視聴可能になる前に PMTセクションフィルター を開く必要がある。
    /// サービス の公開可否や視聴可否に依存せず、PAT 由来の PMT PID を返す。
    pub fn pmt_pids_for_section_filters(&self) -> Vec<u16> {
        let mut pids: Vec<u16> = self.engine.pat_programs.values().copied().collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }
}

impl ServiceDiscoveryCollector {
    #[cfg(test)]
    fn push_section(&mut self, pid: u16, section: &[u8]) {
        self.push_section_at(pid, section, std::time::Instant::now());
    }

    #[cfg(test)]
    fn push_section_at(&mut self, pid: u16, section: &[u8], now: std::time::Instant) -> bool {
        self.push_section_at_with_diagnostics(pid, section, now).0
    }

    /// 版採用の有無とdescriptor loopの構造不正を返す。不正NITは版採用前に拒否する。
    pub fn push_section_at_with_diagnostics(
        &mut self,
        pid: u16,
        section: &[u8],
        now: std::time::Instant,
    ) -> (bool, bool) {
        let Some(&table_id) = section.first() else {
            return (false, true);
        };
        let malformed = section_has_malformed_descriptor_loop(
            pid,
            table_id,
            section,
            self.is_known_pmt_pid(pid),
        );
        (
            self.push_section_at_validating_nit(pid, section, now, malformed),
            malformed,
        )
    }

    fn push_section_at_validating_nit(
        &mut self,
        pid: u16,
        section: &[u8],
        now: std::time::Instant,
        malformed: bool,
    ) -> bool {
        if !valid_current_section(section)
            || (pid == 0 && section[0] == 0 && !valid_arib_pat(section))
        {
            return false;
        }
        match (pid, section[0]) {
            (0x10, 0x40 | 0x41) if malformed => return false,
            (0x11, 0x42 | 0x46) if !sdt_service_loop_complete(section) => return false,
            _ => {}
        }
        // 期限境界を跨いでも版判定・派生fact失効・証拠置換を一致させる。
        if !self.accepts_section_version(pid, section, now) {
            return false;
        }
        if self.section_version_changed(pid, section, now) {
            self.invalidate_changed_table(pid, section);
        }
        if !self.track_section(pid, section, now) {
            if let Some(header) = parse_section_header(section) {
                if let Some(extension) = header.table_id_extension {
                    if header.table_id == 0x02 {
                        if self
                            .section_trackers
                            .get(&(pid, 0x02, extension, TRACKER_GLOBAL_SCOPE))
                            .is_some_and(|tracker| tracker.inconsistent)
                        {
                            self.engine.invalidate_table(pid, 0x02, extension);
                        } else if !malformed
                            && self.engine.has_pmt_recovery_target(pid, extension)
                            && self.has_complete_pmt_section(pid, extension, section)
                        {
                            // PAT改版でPMTの意味factだけが失効した場合は、現PATで対応する
                            // 同一完成版の再送から再構築する。版・同版矛盾のtracker証拠は保持する。
                            self.engine.parse_pmt(pid, section, true);
                            return true;
                        }
                    }
                }
            }
            return false;
        }
        self.track_transport_scopes(section);
        if pid == 0x10 && matches!(section[0], 0x40 | 0x41) {
            self.engine.parse_nit(section, self.terrestrial_input);
            let subtable = (section[0], u16::from_be_bytes([section[3], section[4]]));
            // 未完成表の仮の所属は維持し、完成時に第1ループの媒体が地上と
            // 確定した場合だけ、全sectionに同じTS採用規則を適用する。
            if !self.terrestrial_input
                && section[7] != 0
                && self.engine.nit_members.get(&subtable).is_some_and(|nit| {
                    nit.system_management.broadcast_system == Some(BroadcastSystem::IsdbT)
                })
            {
                if let Some(sections) = self
                    .section_trackers
                    .get(&(pid, subtable.0, subtable.1, TRACKER_GLOBAL_SCOPE))
                    .and_then(SectionTracker::complete_payloads)
                {
                    self.engine
                        .reproject_terrestrial_nit(subtable, sections, |scope| {
                            self.sdt_actual_transport_scopes.contains(&scope)
                                || self.sdt_other_transport_scopes.contains(&scope)
                        });
                }
            }
        } else {
            self.engine.push_section(pid, section);
            if pid == 0 && section[0] == 0 {
                let tsid = u16::from_be_bytes([section[3], section[4]]);
                if self.table_complete_for_extension(0, 0, tsid) {
                    self.engine.retain_current_pmt_recovery_targets(tsid);
                }
            }
        }
        true
    }

    /// 診断用。受理したactualが属する現行版の全sectionが揃ったかを同じtrackerで確認する。
    pub fn has_complete_actual_section(&self, pid: u16, section: &[u8]) -> bool {
        let Some(header) = parse_section_header(section) else {
            return false;
        };
        let (Some(extension), Some(version), Some(number)) = (
            header.table_id_extension,
            header.version,
            header.section_number,
        ) else {
            return false;
        };
        let Some(scope) = tracker_scope_extension(&header, section) else {
            return false;
        };
        matches!((pid, header.table_id), (0x10, 0x40) | (0x11, 0x42))
            && self
                .section_trackers
                .get(&(pid, header.table_id, extension, scope))
                .is_some_and(|tracker| tracker.has_complete_payload(version, number, section))
    }

    /// 現在のSDT actualが完成したTSについて、宣言を持つ局だけを返す。
    pub fn confirmed_sdt_eit_flags(
        &self,
        section: &[u8],
    ) -> Option<(u16, u16, impl Iterator<Item = (u16, u8)> + '_)> {
        let (tsid, onid) = sdt_transport_scope_from_section(section)?;
        if !self.sdt_actual_complete_for_transport(onid, tsid) {
            return None;
        }
        let flags = self
            .engine
            .services
            .range((tsid, onid, u16::MIN)..=(tsid, onid, u16::MAX))
            .filter_map(|((_, _, sid), service)| {
                service
                    .actual_sdt_eit_flags
                    .resolved(self.discovery_profile == DiscoveryProfile::IsdbT)
                    .map(|flags| (*sid, flags))
            });
        Some((tsid, onid, flags))
    }

    pub fn is_known_pmt_pid(&self, pid: u16) -> bool {
        self.engine.is_known_pmt_pid(pid)
    }

    pub fn pmt_pid_from_current_pat(
        &self,
        tsid: u16,
        service_id: u16,
        section: &[u8],
    ) -> CurrentPatPmtPid {
        let Some(header) = parse_section_header(section) else {
            return CurrentPatPmtPid::Current { pid: None };
        };
        if header.table_id == 0x00 && (!valid_current_section(section) || !valid_arib_pat(section))
        {
            return CurrentPatPmtPid::IgnoredNonConformingPat;
        }
        if header.table_id != 0x00 || header.table_id_extension != Some(tsid) {
            return CurrentPatPmtPid::Current { pid: None };
        }
        let (Some(version), Some(number), Some(tracker)) = (
            header.version,
            header.section_number,
            self.section_trackers
                .get(&(0, 0x00, tsid, TRACKER_GLOBAL_SCOPE)),
        ) else {
            return CurrentPatPmtPid::Current { pid: None };
        };
        // 取り込みで採用した改版は、不完全でもtrackerの版を更新済み。
        if tracker.version.is_some_and(|current| current != version) {
            return CurrentPatPmtPid::IgnoredOlderVersion;
        }
        if !tracker.has_complete_payload(version, number, section) {
            return CurrentPatPmtPid::Current { pid: None };
        }
        CurrentPatPmtPid::Current {
            pid: self
                .engine
                .pat_pmt_pid_candidate_for_service(tsid, service_id)
                .map(i32::from),
        }
    }

    pub fn has_complete_pmt_section(&self, pid: u16, service_id: u16, section: &[u8]) -> bool {
        let Some(header) = parse_section_header(section) else {
            return false;
        };
        let (Some(service), Some(version), Some(number)) = (
            header.table_id_extension,
            header.version,
            header.section_number,
        ) else {
            return false;
        };
        header.table_id == 0x02
            && service == service_id
            && self
                .section_trackers
                .get(&(pid, 0x02, service, TRACKER_GLOBAL_SCOPE))
                .is_some_and(|tracker| tracker.has_complete_payload(version, number, section))
    }

    fn is_current_transport(
        actual_onids: &BTreeMap<u16, Option<u16>>,
        tsid: u16,
        onid: u16,
    ) -> bool {
        actual_onids.get(&tsid).is_some_and(|resolved| {
            // 所属未確定のPATについては同一TSIDの候補をotherと断定しない。
            resolved.map_or(true, |resolved| resolved == onid)
        })
    }

    fn applicable_nit(
        &self,
        tsid: u16,
        onid: u16,
        actual_onids: &BTreeMap<u16, Option<u16>>,
    ) -> Option<&NitServices> {
        let is_other =
            !actual_onids.is_empty() && !Self::is_current_transport(actual_onids, tsid, onid);
        [0x40, 0x41]
            .into_iter()
            .filter(|table| *table == 0x40 || is_other)
            .filter(|table| self.nit_complete_for_transport(*table, onid, tsid))
            .find_map(|table| self.engine.nit_members.get(&(table, onid)))
    }

    fn project_current_si(
        &self,
        snapshot: &mut DiscoverySnapshot,
        actual_onids: &BTreeMap<u16, Option<u16>>,
    ) {
        let tables: BTreeMap<_, _> = snapshot
            .transports
            .iter_mut()
            .filter_map(|transport| {
                let key = (transport.transport_stream_id, transport.original_network_id);
                let nit = self.applicable_nit(key.0, key.1, actual_onids)?;
                if let Some(facts) = nit.transport_facts.get(&key) {
                    transport.network_name = nit
                        .transport_network_name(facts, key.1)
                        .map(|name| name.value.clone());
                    transport.ts_name.clone_from(&facts.metadata.ts_name);
                    transport.remote_control_key_id = facts.metadata.remote_control_key_id;
                    transport
                        .system_management
                        .clone_from(&nit.system_management);
                    transport
                        .text_decode_diagnostics
                        .clone_from(&facts.metadata.text_decode_diagnostics);
                    for diagnostic in &nit.network_name.diagnostics {
                        retain_text_decode_diagnostic(
                            &mut transport.text_decode_diagnostics,
                            Some(diagnostic.clone()),
                        );
                    }
                    if nit.confirmed_satellite_network(key.1) {
                        for diagnostic in &facts.satellite_network_name.diagnostics {
                            retain_text_decode_diagnostic(
                                &mut transport.text_decode_diagnostics,
                                Some(diagnostic.clone()),
                            );
                        }
                    }
                }
                Some((key, nit))
            })
            .collect();

        for service in &mut snapshot.services {
            let tsid = service.transport_stream_id;
            let onid = service.original_network_id;
            let sid = service.service_id;
            let nit = tables.get(&(tsid, onid));
            let facts = nit.and_then(|nit| nit.transport_facts.get(&(tsid, onid)));
            let satellite = is_satellite_original_network(onid)
                || nit.is_some_and(|nit| nit.confirmed_satellite_network(onid))
                || facts.is_some_and(|facts| facts.satellite_delivery);
            if let (Some(nit), Some(facts)) = (nit, facts) {
                service.network_name = nit
                    .transport_network_name(facts, onid)
                    .map(|name| name.value.clone());
                service.ts_name.clone_from(&facts.metadata.ts_name);
                service.remote_control_key_id = facts.metadata.remote_control_key_id;
                service.system_management.clone_from(&nit.system_management);
                service.partial_reception = facts.partial_services.contains(&sid);
            }
            if let Some(names) = service.satellite_sdt_names.take().filter(|_| satellite) {
                names.apply_to(service);
            }
            if let Some(nit) = nit {
                match nit.entries.get(&(tsid, onid, sid)) {
                    Some(evidence) => {
                        service.service_type = evidence.resolved(satellite);
                        if service.service_type.is_some() {
                            continue;
                        }
                    }
                    None if self.terrestrial_input
                        || service.system_management.broadcast_system
                            == Some(BroadcastSystem::IsdbT)
                        || nit.listed_transports.contains(&(tsid, onid)) =>
                    {
                        continue;
                    }
                    _ => {}
                }
            }
            let current_ts = Self::is_current_transport(actual_onids, tsid, onid);
            if (current_ts || actual_onids.is_empty())
                && self.sdt_actual_complete_for_transport(onid, tsid)
            {
                service.service_type = service.actual_sdt_service_type.resolved(satellite);
            } else if !current_ts && self.sdt_other_complete_for_transport(onid, tsid) {
                service.service_type = service.other_sdt_service_type.resolved(satellite);
            }
        }
    }

    pub fn state(&self) -> DiscoveryCollectionState {
        let pat_complete = self.all_tables_complete(0x0000, 0x00);
        let actual_tsids: BTreeSet<_> = self
            .section_trackers
            .keys()
            .filter(|(pid, table, _, _)| *pid == 0 && *table == 0)
            .map(|(_, _, tsid, _)| *tsid)
            .collect();
        let mut snapshot = self.engine.snapshot();
        // PMT対応と同じactual所属根拠を使い、補完表による所属は現在TSの根拠にしない。
        let actual_onids: BTreeMap<_, _> = actual_tsids
            .iter()
            .map(|&tsid| {
                let mut onids = self
                    .engine
                    .services
                    .range((tsid, 0, 0)..=(tsid, u16::MAX, u16::MAX))
                    .filter(|(key, service)| {
                        self.engine.pat_programs.contains_key(&(tsid, key.2))
                            && self.engine.has_actual_membership(key, service)
                    })
                    .map(|(key, _)| key.1);
                let resolved = onids
                    .next()
                    .filter(|first| onids.all(|onid| onid == *first));
                (tsid, resolved)
            })
            .collect();
        self.project_current_si(&mut snapshot, &actual_onids);
        let actual_transports: BTreeSet<_> = snapshot
            .transports
            .iter()
            .filter(|transport| {
                Self::is_current_transport(
                    &actual_onids,
                    transport.transport_stream_id,
                    transport.original_network_id,
                )
            })
            .map(|transport| (transport.transport_stream_id, transport.original_network_id))
            .collect();
        let other_transports: BTreeSet<_> = snapshot
            .transports
            .iter()
            .map(|transport| (transport.transport_stream_id, transport.original_network_id))
            .filter(|scope| !actual_transports.contains(scope))
            .collect();
        let req = optional_table_requirement(self.discovery_profile);
        let bat_complete = self.table_complete(0x0011, 0x4a);
        let mut table_requirements = vec![TableRequirementStatus {
            component: TableComponent::Pat,
            original_network_id: None,
            transport_stream_id: None,
            service_id: None,
            required: true,
            complete: pat_complete,
        }];
        if actual_transports.is_empty() {
            for component in [TableComponent::SdtActual, TableComponent::NitActual] {
                table_requirements.push(TableRequirementStatus {
                    component,
                    original_network_id: None,
                    transport_stream_id: None,
                    service_id: None,
                    required: true,
                    complete: false,
                });
            }
        }
        // 複数のPAT programの所属が競合すると、個別表が完成していても現在TSは未確定。
        for (&tsid, _) in actual_onids.iter().filter(|(_, onid)| onid.is_none()) {
            table_requirements.push(TableRequirementStatus {
                component: TableComponent::SdtActual,
                original_network_id: None,
                transport_stream_id: Some(tsid),
                service_id: None,
                required: true,
                complete: false,
            });
        }
        for &(tsid, onid) in &actual_transports {
            for (component, complete) in [
                (
                    TableComponent::SdtActual,
                    self.sdt_actual_complete_for_transport(onid, tsid),
                ),
                (
                    TableComponent::NitActual,
                    self.nit_complete_for_transport(0x40, onid, tsid),
                ),
            ] {
                table_requirements.push(TableRequirementStatus {
                    component,
                    original_network_id: Some(onid),
                    transport_stream_id: Some(tsid),
                    service_id: None,
                    required: true,
                    complete,
                });
            }
        }
        // SDT-otherの必要集合は観測した他TS。現在TSを他TS表へ要求しない。
        if other_transports.is_empty() {
            table_requirements.push(TableRequirementStatus {
                component: TableComponent::SdtOther,
                original_network_id: None,
                transport_stream_id: None,
                service_id: None,
                required: req.require_sdt_other,
                complete: false,
            });
        }
        for &(tsid, onid) in &other_transports {
            table_requirements.push(TableRequirementStatus {
                component: TableComponent::SdtOther,
                original_network_id: Some(onid),
                transport_stream_id: Some(tsid),
                service_id: None,
                required: req.require_sdt_other,
                complete: self.sdt_other_complete_for_transport(onid, tsid),
            });
        }
        // NIT-otherは他networkの表であり、actual TSを含むことを条件にしない。
        table_requirements.push(TableRequirementStatus {
            component: TableComponent::NitOther,
            original_network_id: None,
            transport_stream_id: None,
            service_id: None,
            required: req.require_nit_other,
            complete: self.all_tables_complete(0x0010, 0x41),
        });
        let bat_scopes: BTreeSet<_> = self
            .bat_transport_scopes
            .values()
            .flatten()
            .copied()
            .collect();
        if bat_scopes.is_empty() {
            table_requirements.push(TableRequirementStatus {
                component: TableComponent::Bat,
                original_network_id: None,
                transport_stream_id: None,
                service_id: None,
                required: false,
                complete: bat_complete,
            });
        } else {
            for (tsid, onid) in bat_scopes {
                table_requirements.push(TableRequirementStatus {
                    component: TableComponent::Bat,
                    original_network_id: Some(onid),
                    transport_stream_id: Some(tsid),
                    service_id: None,
                    required: false,
                    complete: self.bat_complete_for_transport(onid, tsid),
                });
            }
        }
        if snapshot.services.is_empty() && snapshot.pmt_pids_by_service.is_empty() {
            table_requirements.push(TableRequirementStatus {
                component: TableComponent::Pmt,
                original_network_id: None,
                transport_stream_id: None,
                service_id: None,
                required: true,
                complete: false,
            });
        }
        // 未解決のPAT programを既知の別局によるPMT完成で隠さない。
        for &(tsid, sid) in self.engine.pat_programs.keys() {
            if !snapshot.pmt_pids_by_service.iter().any(|mapping| {
                mapping.transport_stream_id == tsid
                    && mapping.service_id == sid
                    && Self::is_current_transport(&actual_onids, tsid, mapping.original_network_id)
            }) {
                table_requirements.push(TableRequirementStatus {
                    component: TableComponent::Pmt,
                    original_network_id: None,
                    transport_stream_id: Some(tsid),
                    service_id: Some(sid),
                    required: true,
                    complete: false,
                });
            }
        }
        for service in &snapshot.services {
            table_requirements.push(TableRequirementStatus {
                component: TableComponent::Pmt,
                original_network_id: Some(service.original_network_id),
                transport_stream_id: Some(service.transport_stream_id),
                service_id: Some(service.service_id),
                required: actual_transports
                    .contains(&(service.transport_stream_id, service.original_network_id)),
                complete: service.pmt_parsed
                    && service.pmt_pid.is_some_and(|pid| {
                        self.table_complete_for_extension(pid, 0x02, service.service_id)
                    }),
            });
        }
        for mapping in &snapshot.pmt_pids_by_service {
            if !snapshot.services.iter().any(|service| {
                service.original_network_id == mapping.original_network_id
                    && service.transport_stream_id == mapping.transport_stream_id
                    && service.service_id == mapping.service_id
            }) {
                table_requirements.push(TableRequirementStatus {
                    component: TableComponent::Pmt,
                    original_network_id: Some(mapping.original_network_id),
                    transport_stream_id: Some(mapping.transport_stream_id),
                    service_id: Some(mapping.service_id),
                    required: true,
                    complete: false,
                });
            }
        }
        table_requirements.sort_by_key(|status| {
            (
                status.component,
                status.original_network_id,
                status.transport_stream_id,
                status.service_id,
            )
        });

        let mut semantic_facts_by_service = Vec::new();
        for service in &snapshot.services {
            let mut missing_for_service = table_requirements
                .iter()
                .filter(|status| {
                    // other network/transportの完成はcollection全体の条件。
                    // 現在TSの単独service登録にまで他networkの未受信を波及させない。
                    status.required
                        && !status.complete
                        && !matches!(
                            status.component,
                            TableComponent::SdtOther | TableComponent::NitOther
                        )
                        && status
                            .original_network_id
                            .map(|value| value == service.original_network_id)
                            .unwrap_or(true)
                        && status
                            .transport_stream_id
                            .map(|value| value == service.transport_stream_id)
                            .unwrap_or(true)
                        && status
                            .service_id
                            .map(|value| value == service.service_id)
                            .unwrap_or(true)
                })
                .map(|status| status.component)
                .collect::<Vec<_>>();
            if !service.actual_sdt_eit_flags.is_observed()
                && Self::is_current_transport(
                    &actual_onids,
                    service.transport_stream_id,
                    service.original_network_id,
                )
                && self.sdt_actual_complete_for_transport(
                    service.original_network_id,
                    service.transport_stream_id,
                )
            {
                missing_for_service.push(TableComponent::SdtActual);
            }
            missing_for_service.sort_unstable();
            missing_for_service.dedup();
            let semantic_requires_cas = effective_ca_bindings(
                &service.streams,
                &service.program_ca_descriptors,
                &service.es_ca_descriptors,
            )
            .iter()
            .any(|(_, pid)| {
                pid.is_some_and(|pid| {
                    service
                        .streams
                        .iter()
                        .any(|stream| stream.elementary_pid == pid)
                })
            });
            // free_CA_modeの整合診断はPMTのraw CA descriptor有無を見る。
            // 復号対象ESの有無を表すrequires_casとは別の放送事実。
            let has_raw_ca_descriptor = !service.program_ca_descriptors.is_empty()
                || service
                    .es_ca_descriptors
                    .iter()
                    .any(|metadata| !metadata.descriptors.is_empty());
            let pmt_pid_resolved = service.pmt_pid.is_some();
            let ca_descriptors_resolved = service.pmt_parsed
                && !snapshot
                    .malformed_ca_descriptor_diagnostics
                    .iter()
                    .any(|diagnostic| {
                        diagnostic.table_id == 0x02
                            && Some(diagnostic.pid) == service.pmt_pid
                            && diagnostic.service_id == Some(service.service_id)
                    });
            let mut semantic_diagnostics = Vec::new();
            if service.pmt_parsed && !ca_descriptors_resolved {
                semantic_diagnostics.push("CA_DESCRIPTOR_UNRESOLVED");
            }
            if service
                .streams
                .iter()
                .any(|stream| stream.caption_timing == Some(3))
            {
                semantic_diagnostics.push("RESERVED_DATA_COMPONENT_TIMING");
            }
            if service.pmt_parsed && service.free_ca_mode == Some(true) && !has_raw_ca_descriptor {
                semantic_diagnostics.push("FREE_CA_MODE_WITHOUT_CA_DESCRIPTOR");
            }
            if service.service_type.is_none() {
                semantic_diagnostics.push("SERVICE_TYPE_UNRESOLVED");
            }
            if !service.pmt_parsed {
                semantic_diagnostics.push("PMT_NOT_PARSED");
            }
            if service.pcr_pid.is_none() {
                semantic_diagnostics.push("PCR_PID_UNRESOLVED");
            }
            if let Some(diagnostic) = service.system_management.diagnostic {
                semantic_diagnostics.push(diagnostic);
            }
            semantic_diagnostics.sort_unstable();
            semantic_diagnostics.dedup();
            let eit_flags = service
                .actual_sdt_eit_flags
                .resolved(self.discovery_profile == DiscoveryProfile::IsdbT)
                .filter(|_| {
                    self.sdt_actual_complete_for_transport(
                        service.original_network_id,
                        service.transport_stream_id,
                    )
                });
            semantic_facts_by_service.push(ServiceSemanticFacts {
                eit_present_following: eit_flags.map(|flags| flags & 1 != 0),
                eit_schedule: eit_flags.map(|flags| flags & 2 != 0),
                eit_layer_flags: eit_flags
                    .filter(|_| self.discovery_profile == DiscoveryProfile::IsdbT)
                    .map(|flags| flags >> 2),
                original_network_id: service.original_network_id,
                transport_stream_id: service.transport_stream_id,
                service_id: service.service_id,
                service_type: service.service_type,
                partial_reception: service.partial_reception,
                pmt_pid_resolved,
                pmt_parsed: service.pmt_parsed,
                pcr_pid_resolved: service.pcr_pid.is_some(),
                elementary_streams: service.streams.clone(),
                requires_cas: semantic_requires_cas,
                ca_descriptors_resolved,
                free_ca_mode: service.free_ca_mode,
                system_management: service.system_management.clone(),
                only_sdt_actual_missing: missing_for_service == [TableComponent::SdtActual]
                    // PATのTSとactualの所属網が一意でなければ、登録前の早期開始には使えない。
                    && actual_tsids.len() == 1
                    && actual_onids.get(&service.transport_stream_id)
                        == Some(&Some(service.original_network_id))
                    && !self.sdt_actual_complete_for_transport(
                        service.original_network_id,
                        service.transport_stream_id,
                    )
                    && service.service_type.is_some(),
                missing_components: missing_for_service
                    .into_iter()
                    .map(TableComponent::label)
                    .collect(),
                semantic_diagnostics,
                name: service.service_name.clone(),
                provider_name: service.provider_name.clone(),
                pmt_pid: service.pmt_pid,
                pcr_pid: service.pcr_pid,
                program_ca_descriptors: service.program_ca_descriptors.clone(),
                es_ca_descriptors: service.es_ca_descriptors.clone(),
            });
        }

        DiscoveryCollectionState {
            snapshot,
            table_requirements,
            semantic_facts_by_service,
        }
    }

    pub fn sdt_actual_transport_keys(&self) -> Vec<(u16, u16)> {
        self.sdt_actual_transport_scopes.iter().cloned().collect()
    }

    fn retained_pmts_after_pat(&self, tsid: u16, section: &[u8]) -> BTreeSet<(u16, u16)> {
        self.engine
            .pat_programs
            .iter()
            .filter_map(|(&(other_tsid, sid), &pid)| (other_tsid != tsid).then_some((sid, pid)))
            .chain(
                pat_program_associations(section)
                    .filter(|(sid, pid)| self.engine.pat_programs.get(&(tsid, *sid)) == Some(pid)),
            )
            .collect()
    }

    fn invalidate_changed_table(&mut self, pid: u16, section: &[u8]) {
        let Some(header) = parse_section_header(section) else {
            return;
        };
        let Some(table_extension) = header.table_id_extension else {
            return;
        };
        let Some(scope_extension) = tracker_scope_extension(&header, section) else {
            return;
        };
        self.section_trackers
            .remove(&(pid, header.table_id, table_extension, scope_extension));
        match (pid, header.table_id) {
            (0x0000, 0x00) => {
                // 別TSの参照と、改版TSで継続するSID・PIDだけがPMTの証拠を所有する。
                let retained = self.retained_pmts_after_pat(table_extension, section);
                self.section_trackers.retain(|(pid, table, sid, _), _| {
                    *table != 0x02 || retained.contains(&(*sid, *pid))
                });
                self.engine
                    .malformed_ca_descriptor_diagnostics
                    .retain(|diagnostic| {
                        diagnostic.table_id != 0x02
                            || diagnostic
                                .service_id
                                .is_some_and(|sid| retained.contains(&(sid, diagnostic.pid)))
                    });
            }
            (0x0011, 0x42 | 0x46) => {
                let tsid = table_extension;
                let onid = scope_extension;
                self.engine
                    .invalidate_sdt_service_metadata(tsid, onid, header.table_id == 0x42);
                if header.table_id == 0x42 {
                    self.sdt_actual_transport_scopes.remove(&(tsid, onid));
                } else {
                    self.sdt_other_transport_scopes.remove(&(tsid, onid));
                }
            }
            (0x0011, 0x4a) => {
                self.bat_transport_scopes.remove(&table_extension);
            }
            _ => {}
        }
        self.engine
            .invalidate_table(pid, header.table_id, table_extension);
    }

    fn section_version_changed(&self, pid: u16, section: &[u8], now: std::time::Instant) -> bool {
        let Some(header) = parse_section_header(section) else {
            return false;
        };
        if header.current_next_indicator != Some(true) {
            return false;
        }
        let Some(table_extension) = header.table_id_extension else {
            return false;
        };
        let Some(version) = header.version else {
            return false;
        };
        let Some(scope_extension) = tracker_scope_extension(&header, section) else {
            return false;
        };
        self.section_trackers
            .get(&(pid, header.table_id, table_extension, scope_extension))
            .is_some_and(|tracker| {
                tracker.version != Some(version)
                    || header.section_number.is_some_and(|number| {
                        tracker.needs_reacquisition_at(version, number, section, now)
                    })
            })
    }

    fn accepts_section_version(&self, pid: u16, section: &[u8], now: std::time::Instant) -> bool {
        let Some(header) = parse_section_header(section) else {
            return false;
        };
        let (Some(extension), Some(version)) = (header.table_id_extension, header.version) else {
            return false;
        };
        let Some(scope) = tracker_scope_extension(&header, section) else {
            return false;
        };
        self.section_trackers
            .get(&(pid, header.table_id, extension, scope))
            .map_or(true, |tracker| tracker.accepts_version_at(version, now))
    }

    fn track_section(&mut self, pid: u16, section: &[u8], now: std::time::Instant) -> bool {
        let Some(header) = parse_section_header(section) else {
            return false;
        };
        let (Some(extension), Some(version), Some(number), Some(last)) = (
            header.table_id_extension,
            header.version,
            header.section_number,
            header.last_section_number,
        ) else {
            return false;
        };
        let Some(scope) = tracker_scope_extension(&header, section) else {
            return false;
        };
        self.section_trackers
            .entry((pid, header.table_id, extension, scope))
            .or_default()
            .observe_at(version, number, last, section, now)
    }

    fn track_transport_scopes(&mut self, section: &[u8]) {
        let Some(header) = parse_section_header(section) else {
            return;
        };
        if header.current_next_indicator != Some(true) {
            return;
        }
        let Some(table_extension) = header.table_id_extension else {
            return;
        };
        match header.table_id {
            0x4a => {
                if let Some(scopes) = bat_transport_scopes_from_section(section) {
                    self.bat_transport_scopes
                        .entry(table_extension)
                        .or_default()
                        .extend(scopes);
                }
            }
            0x42 | 0x46 => {
                if let Some(scope) = sdt_transport_scope_from_section(section) {
                    if header.table_id == 0x42 {
                        self.sdt_actual_transport_scopes.insert(scope);
                    } else {
                        self.sdt_other_transport_scopes.insert(scope);
                    }
                }
            }
            _ => {}
        }
    }

    fn table_complete_for_extension(&self, pid: u16, table_id: u8, table_extension: u16) -> bool {
        self.table_complete_for_extension_scope(
            pid,
            table_id,
            table_extension,
            TRACKER_GLOBAL_SCOPE,
        )
    }

    fn table_complete_for_extension_scope(
        &self,
        pid: u16,
        table_id: u8,
        table_extension: u16,
        scope_extension: u16,
    ) -> bool {
        self.section_trackers
            .get(&(pid, table_id, table_extension, scope_extension))
            .is_some_and(|tracker| tracker.is_complete())
    }

    fn sdt_actual_complete_for_transport(
        &self,
        original_network_id: u16,
        transport_stream_id: u16,
    ) -> bool {
        self.table_complete_for_extension_scope(
            0x0011,
            0x42,
            transport_stream_id,
            original_network_id,
        ) && self
            .sdt_actual_transport_scopes
            .contains(&(transport_stream_id, original_network_id))
    }

    fn sdt_other_complete_for_transport(
        &self,
        original_network_id: u16,
        transport_stream_id: u16,
    ) -> bool {
        self.table_complete_for_extension_scope(
            0x0011,
            0x46,
            transport_stream_id,
            original_network_id,
        ) && self
            .sdt_other_transport_scopes
            .contains(&(transport_stream_id, original_network_id))
    }

    fn nit_complete_for_transport(
        &self,
        table_id: u8,
        original_network_id: u16,
        transport_stream_id: u16,
    ) -> bool {
        let network_id = original_network_id;
        self.table_complete_for_extension(0x0010, table_id, network_id)
            && self
                .engine
                .nit_members
                .get(&(table_id, network_id))
                .is_some_and(|nit| {
                    nit.transport_facts
                        .contains_key(&(transport_stream_id, original_network_id))
                })
    }

    fn bat_complete_for_transport(
        &self,
        original_network_id: u16,
        transport_stream_id: u16,
    ) -> bool {
        self.bat_transport_scopes
            .iter()
            .any(|(bouquet_id, transports)| {
                self.table_complete_for_extension(0x0011, 0x4a, *bouquet_id)
                    && transports.contains(&(transport_stream_id, original_network_id))
            })
    }

    fn all_tables_complete(&self, pid: u16, table_id: u8) -> bool {
        let mut matching = self
            .section_trackers
            .iter()
            .filter(|((tracked_pid, tracked_table, _, _), _)| {
                *tracked_pid == pid && *tracked_table == table_id
            })
            .peekable();
        matching.peek().is_some() && matching.all(|(_, tracker)| tracker.is_complete())
    }

    fn table_complete(&self, pid: u16, table_id: u8) -> bool {
        self.section_trackers
            .iter()
            .any(|((tracked_pid, tracked_table_id, _, _), tracker)| {
                *tracked_pid == pid && *tracked_table_id == table_id && tracker.is_complete()
            })
    }
}

fn checked_end(start: usize, len: usize, limit: usize) -> Option<usize> {
    start.checked_add(len).filter(|end| *end <= limit)
}

fn section_len(section: &[u8]) -> usize {
    parse_section_header(section)
        .map(|header| header.section_length)
        .unwrap_or_default()
}

fn valid_current_section(section: &[u8]) -> bool {
    let Some(header) = parse_section_header(section) else {
        return false;
    };
    if header.current_next_indicator == Some(false) {
        return false;
    }
    section_crc_valid(section)
}

const TRACKER_GLOBAL_SCOPE: u16 = 0xffff;

fn tracker_scope_extension(header: &SectionHeader, section: &[u8]) -> Option<u16> {
    match header.table_id {
        0x42 | 0x46 => sdt_transport_scope(header, section).map(|(_, onid)| onid),
        _ => Some(TRACKER_GLOBAL_SCOPE),
    }
}

pub fn sdt_transport_scope_from_section(section: &[u8]) -> Option<(u16, u16)> {
    sdt_transport_scope(&parse_section_header(section)?, section)
}

fn sdt_transport_scope(header: &SectionHeader, section: &[u8]) -> Option<(u16, u16)> {
    let tsid = header.table_id_extension?;
    // TSの識別に使う2バイトはCRC前に必要。後続の予約欄は識別に使わない。
    if !matches!(header.table_id, 0x42 | 0x46) || header.total_length < 14 {
        return None;
    }
    let onid = u16::from_be_bytes([section[8], section[9]]);
    Some((tsid, onid))
}

fn sdt_service_loop_complete(section: &[u8]) -> bool {
    let Some(body_end) = section.len().checked_sub(4) else {
        return false;
    };
    let mut cursor = 11;
    while cursor + 5 <= body_end {
        let length = usize::from(u16::from_be_bytes([
            section[cursor + 3] & 0x0f,
            section[cursor + 4],
        ]));
        let Some(end) = checked_end(cursor + 5, length, body_end) else {
            return false;
        };
        cursor = end;
    }
    cursor == body_end
}

fn nit_scope_applies(subtable: (u8, u16), scope: (u16, u16), terrestrial: bool) -> bool {
    subtable.0 != 0x40 || !terrestrial || scope == (subtable.1, subtable.1)
}

fn bat_transport_scopes_from_section(section: &[u8]) -> Option<BTreeSet<(u16, u16)>> {
    if section.len() < 10 {
        return None;
    }
    let body_end = 3 + section_len(section) - 4;
    let bouquet_desc_len = (((section[8] & 0x0f) as usize) << 8) | section[9] as usize;
    let mut cursor = checked_end(10, bouquet_desc_len, body_end)?;
    if cursor + 2 > body_end {
        return Some(BTreeSet::new());
    }
    let transport_loop_length =
        (((section[cursor] & 0x0f) as usize) << 8) | section[cursor + 1] as usize;
    cursor += 2;
    let transport_end = checked_end(cursor, transport_loop_length, body_end)?;
    let mut scopes = BTreeSet::new();
    while cursor + 6 <= transport_end {
        let tsid = u16::from_be_bytes([section[cursor], section[cursor + 1]]);
        let onid = u16::from_be_bytes([section[cursor + 2], section[cursor + 3]]);
        let desc_len =
            (((section[cursor + 4] & 0x0f) as usize) << 8) | section[cursor + 5] as usize;
        let desc_start = cursor + 6;
        let desc_end = checked_end(desc_start, desc_len, transport_end)?;
        scopes.insert((tsid, onid));
        cursor = desc_end;
    }
    Some(scopes)
}

fn parse_network_names(descriptors: &[u8], names: &mut NitNetworkName) {
    let mut cursor = 0usize;
    while cursor + 2 <= descriptors.len() {
        let tag = descriptors[cursor];
        let len = descriptors[cursor + 1] as usize;
        let body_start = cursor + 2;
        let Some(body_end) = checked_end(body_start, len, descriptors.len()) else {
            break;
        };
        if tag == 0x40 {
            names.observe(&descriptors[body_start..body_end]);
        }
        cursor = body_end;
    }
}

fn parse_system_management_descriptor(descriptors: &[u8]) -> SystemManagementFacts {
    let mut cursor = 0usize;
    let mut parsed: Option<SystemManagementFacts> = None;
    while cursor + 2 <= descriptors.len() {
        let tag = descriptors[cursor];
        let len = descriptors[cursor + 1] as usize;
        let body_start = cursor + 2;
        let Some(body_end) = checked_end(body_start, len, descriptors.len()) else {
            return SystemManagementFacts {
                descriptor_present: tag == 0xfe || parsed.is_some(),
                diagnostic: Some("SMD_DESCRIPTOR_LENGTH_INVALID"),
                ..SystemManagementFacts::default()
            };
        };
        if tag == 0xfe {
            if parsed.is_some() {
                return SystemManagementFacts {
                    descriptor_present: true,
                    diagnostic: Some("SMD_DESCRIPTOR_DUPLICATE"),
                    ..SystemManagementFacts::default()
                };
            }
            if len < 2 {
                return SystemManagementFacts {
                    descriptor_present: true,
                    diagnostic: Some("SMD_DESCRIPTOR_TOO_SHORT"),
                    ..SystemManagementFacts::default()
                };
            }
            let system_management_id =
                u16::from_be_bytes([descriptors[body_start], descriptors[body_start + 1]]);
            let broadcasting_flag = ((system_management_id >> 14) & 0x03) as u8;
            let broadcasting_identifier = ((system_management_id >> 8) & 0x3f) as u8;
            let broadcast_system = match (broadcasting_flag, broadcasting_identifier) {
                (0, 0b000010) => Some(BroadcastSystem::IsdbSBs),
                (0, 0b000011) => Some(BroadcastSystem::IsdbT),
                (0, 0b000100) => Some(BroadcastSystem::IsdbS110Cs),
                _ => None,
            };
            let semantic_state = match broadcasting_flag {
                0 if broadcast_system.is_some() => SmdSemanticState::SupportedBroadcast,
                0 => SmdSemanticState::UnsupportedBroadcastSystem,
                1 | 2 => SmdSemanticState::NonBroadcast,
                _ => SmdSemanticState::UndefinedBroadcastClass,
            };
            parsed = Some(SystemManagementFacts {
                descriptor_present: true,
                syntax_valid: true,
                system_management_id: Some(system_management_id),
                broadcasting_flag: Some(broadcasting_flag),
                broadcasting_identifier: Some(broadcasting_identifier),
                broadcast_system,
                additional_broadcasting_identification: Some(system_management_id as u8),
                additional_identification_info: descriptors[body_start + 2..body_end].to_vec(),
                semantic_state,
                diagnostic: None,
            });
        }
        cursor = body_end;
    }
    parsed.unwrap_or(SystemManagementFacts {
        diagnostic: Some("SMD_DESCRIPTOR_MISSING"),
        ..SystemManagementFacts::default()
    })
}

#[derive(Default)]
struct NitTransportMetadata {
    ts_name: Option<DecodedSiText>,
    remote_control_key_id: Option<u8>,
    partial_reception_services: BTreeSet<u16>,
    satellite_delivery: bool,
}

fn parse_nit_transport_metadata(
    descriptors: &[u8],
    satellite: bool,
    network_name: &mut NitNetworkName,
) -> NitTransportMetadata {
    let mut metadata = NitTransportMetadata::default();
    let mut cursor = 0usize;
    while cursor + 2 <= descriptors.len() {
        let tag = descriptors[cursor];
        let len = descriptors[cursor + 1] as usize;
        let body_start = cursor + 2;
        let Some(body_end) = checked_end(body_start, len, descriptors.len()) else {
            break;
        };
        match tag {
            0x40 => network_name.observe(&descriptors[body_start..body_end]),
            0xcd if len >= 2 => {
                let control = descriptors[body_start + 1];
                let type_count = control & 0x03;
                let ts_name_len = usize::from(control >> 2);
                let ts_name_start = body_start + 2;
                let ts_name_end = ts_name_start + ts_name_len;
                if type_count != 0
                    && descriptors
                        .get(ts_name_end..body_end)
                        .is_some_and(|entries| ts_information_entries_fit(entries, type_count))
                {
                    metadata.remote_control_key_id = Some(descriptors[body_start]);
                    metadata.ts_name = Some(decode_si_text_lossy(
                        SiTextField::TransportStream,
                        &descriptors[ts_name_start..ts_name_end],
                    ));
                }
            }
            0x43 if len == 11 => metadata.satellite_delivery = true,
            0xfb if !satellite && len % 2 == 0 => {
                for service in descriptors[body_start..body_end].chunks_exact(2) {
                    metadata
                        .partial_reception_services
                        .insert(u16::from_be_bytes([service[0], service[1]]));
                }
            }
            _ => {}
        }
        cursor = body_end;
    }
    metadata
}

// TR-B14 表30-4-3-13。予約領域の前に、全伝送種別のサービス一覧が収まる。
fn ts_information_entries_fit(mut entries: &[u8], type_count: u8) -> bool {
    for _ in 0..type_count {
        let Some(&service_count) = entries.get(1) else {
            return false;
        };
        let Some(remaining) = entries.get(2 + 2 * usize::from(service_count)..) else {
            return false;
        };
        entries = remaining;
    }
    true
}

fn apply_es_descriptors(stream: &mut DiscoveredElementaryStream, descriptors: &[u8]) {
    let mut cursor = 0usize;
    while cursor + 2 <= descriptors.len() {
        let tag = descriptors[cursor];
        let len = descriptors[cursor + 1] as usize;
        let body_start = cursor + 2;
        let Some(body_end) = checked_end(body_start, len, descriptors.len()) else {
            break;
        };
        let body = &descriptors[body_start..body_end];
        stream.codec_facts.observe(tag, body);
        match tag {
            0x52 if !body.is_empty() => stream.component_tag = Some(body[0]),
            0x50 if body.len() >= 5 => {
                stream.stream_content = Some(body[0] & 0x0f);
                stream.component_type = Some(body[1]);
                stream.component_tag = Some(body[2]);
                if body.len() >= 6 {
                    let lang = String::from_utf8_lossy(&body[3..6]).to_string();
                    if !lang.is_empty() {
                        stream.language_codes.push(lang);
                    }
                }
            }
            0xc4 if body.len() >= 9 => {
                stream.stream_content = Some(body[0] & 0x0f);
                stream.component_type = Some(body[1]);
                stream.component_tag = Some(body[2]);
                let lang = String::from_utf8_lossy(&body[6..9]).to_string();
                if !lang.is_empty() {
                    stream.language_codes.push(lang);
                }
                if body.len() >= 12 && (body[5] & 0x80) != 0 {
                    let lang2 = String::from_utf8_lossy(&body[9..12]).to_string();
                    if !lang2.is_empty() {
                        stream.language_codes.push(lang2);
                    }
                }
            }
            0x0a => {
                let mut lc = 0usize;
                while lc + 4 <= body.len() {
                    let lang = String::from_utf8_lossy(&body[lc..lc + 3]).to_string();
                    if !lang.is_empty() {
                        stream.language_codes.push(lang);
                    }
                    lc += 4;
                }
            }
            0xfd if body.len() >= 2 => {
                let data_component_id = u16::from_be_bytes([body[0], body[1]]);
                stream.data_component_id = Some(data_component_id);
                match data_component_id {
                    0x0008 => apply_arib_caption_data_component_info(stream, body),
                    0x0012 => stream.is_caption = true,
                    _ => {}
                }
            }
            _ => {}
        }
        cursor = body_end;
    }
    let mut seen = BTreeSet::new();
    stream
        .language_codes
        .retain(|lang| seen.insert(lang.clone()));
}

fn apply_arib_caption_data_component_info(stream: &mut DiscoveredElementaryStream, body: &[u8]) {
    let Some(additional_info) = body.get(2).copied() else {
        return;
    };
    let dmf = additional_info >> 4;
    let timing = additional_info & 0x03;
    stream.caption_dmf = Some(dmf);
    stream.caption_timing = Some(timing);
    stream.automatic_presentation_on_reception = match dmf {
        0x03 => Some(true),
        0x0f => None,
        _ => Some(false),
    };
    match timing {
        0x01 => stream.is_caption = true,
        0x00 | 0x02 => stream.is_superimpose = true,
        _ => {}
    }
}

#[cfg(test)]
mod caption_data_component_tests {
    use super::*;

    fn classify(additional_info: u8) -> DiscoveredElementaryStream {
        let mut stream = DiscoveredElementaryStream::default();
        apply_es_descriptors(&mut stream, &[0xfd, 0x03, 0x00, 0x08, additional_info]);
        stream
    }

    #[test]
    fn timing_classifies_profile_a_caption_and_superimpose() {
        let caption = classify(0x31);
        assert_eq!(caption.caption_dmf, Some(0x03));
        assert_eq!(caption.caption_timing, Some(0x01));
        assert_eq!(caption.automatic_presentation_on_reception, Some(true));
        assert!(caption.is_caption);
        assert!(!caption.is_superimpose);

        for info in [0x30, 0x32] {
            let superimpose = classify(info);
            assert!(!superimpose.is_caption);
            assert!(superimpose.is_superimpose);
        }

        let reserved = classify(0x33);
        assert!(!reserved.is_caption);
        assert!(!reserved.is_superimpose);
    }

    #[test]
    fn missing_profile_a_additional_info_is_not_guessed() {
        let mut stream = DiscoveredElementaryStream::default();
        apply_es_descriptors(&mut stream, &[0xfd, 0x02, 0x00, 0x08]);
        assert_eq!(stream.data_component_id, Some(0x0008));
        assert_eq!(stream.caption_timing, None);
        assert!(!stream.is_caption);
        assert!(!stream.is_superimpose);
    }
}

fn parse_service_list(descriptors: &[u8]) -> Option<Vec<(u16, u8)>> {
    let mut out = None;
    let mut cursor = 0usize;
    while cursor + 2 <= descriptors.len() {
        let tag = descriptors[cursor];
        let len = descriptors[cursor + 1] as usize;
        let body_start = cursor + 2;
        let Some(body_end) = checked_end(body_start, len, descriptors.len()) else {
            break;
        };
        if tag == 0x41 && len % 3 == 0 {
            out.get_or_insert_with(Vec::new).extend(
                descriptors[body_start..body_end]
                    .chunks_exact(3)
                    .map(|bytes| (u16::from_be_bytes([bytes[0], bytes[1]]), bytes[2])),
            );
        }
        cursor = body_end;
    }
    out
}

fn parse_service_ids_from_descriptors(descriptors: &[u8]) -> Vec<u16> {
    parse_service_list(descriptors)
        .unwrap_or_default()
        .into_iter()
        .map(|(sid, _)| sid)
        .collect()
}

// TR-B14 6.5-E1 表30-4-3-3・31-33とTR-B15 4.6-E1 表31-16・31-56の受信規定。
fn valid_service_type(service_type: u8, satellite: bool) -> bool {
    matches!(service_type, 0x01 | 0x02 | 0xa1..=0xa4 | 0xaa | 0xc0)
        || (satellite && service_type == 0xa8)
}

fn parse_bouquet_name(descriptors: &[u8]) -> Option<DecodedSiText> {
    let mut cursor = 0usize;
    while cursor + 2 <= descriptors.len() {
        let tag = descriptors[cursor];
        let len = descriptors[cursor + 1] as usize;
        let body_start = cursor + 2;
        let Some(body_end) = checked_end(body_start, len, descriptors.len()) else {
            break;
        };
        if tag == 0x47 {
            return Some(decode_si_text_lossy(
                SiTextField::Bouquet,
                &descriptors[body_start..body_end],
            ));
        }
        cursor = body_end;
    }
    None
}

fn dedup_ca_descriptors(descriptors: &mut Vec<CaDescriptor>) {
    let mut seen = BTreeSet::new();
    descriptors.retain(|d| seen.insert((d.ca_system_id, d.ca_pid, d.private_data.clone())));
}

fn dedup_malformed_ca_diagnostics(diagnostics: &mut Vec<MalformedCaDescriptorDiagnostic>) {
    let mut seen = BTreeSet::new();
    diagnostics.retain(|d| {
        seen.insert((
            d.pid,
            d.table_id,
            d.table_id_extension,
            d.service_id,
            d.elementary_pid,
            d.scope,
            d.offset,
            d.declared_length,
            d.reason,
        ))
    });
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SiTextField {
    Network,
    TransportStream,
    Bouquet,
    Service,
    Provider,
}

impl SiTextField {
    fn as_str(self) -> &'static str {
        match self {
            Self::Network => "networkName",
            Self::TransportStream => "transportStreamName",
            Self::Bouquet => "bouquetName",
            Self::Service => "serviceName",
            Self::Provider => "serviceProviderName",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SiTextDiagnostic {
    field: SiTextField,
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DecodedSiText {
    value: String,
    diagnostic: Option<SiTextDiagnostic>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct SdtNames {
    provider: Option<DecodedSiText>,
    service: Option<DecodedSiText>,
}

impl SdtNames {
    fn apply_to(self, service: &mut DiscoveredService) {
        if let Some(value) = self.provider {
            service.provider_name = Some(value.value);
            retain_text_decode_diagnostic(&mut service.text_decode_diagnostics, value.diagnostic);
        }
        if let Some(value) = self.service {
            service.service_name = Some(value.value);
            retain_text_decode_diagnostic(&mut service.text_decode_diagnostics, value.diagnostic);
        }
    }
}

impl DiscoveredService {
    fn record_sdt_names(
        &mut self,
        known_satellite: bool,
        common_type: bool,
        provider: &[u8],
        name: &[u8],
    ) {
        let mut names = SdtNames {
            provider: (provider.len() <= 20)
                .then(|| decode_si_text_lossy(SiTextField::Provider, provider)),
            service: (name.len() <= 20).then(|| decode_si_text_lossy(SiTextField::Service, name)),
        };
        if !known_satellite {
            // NITの媒体情報が後着しても、同じSDTの復号結果を公開できるようにする。
            let satellite_provider = !common_type || !provider.is_empty();
            if (satellite_provider && names.provider.is_some())
                || (!common_type && names.service.is_some())
                || self.satellite_sdt_names.is_some()
            {
                let candidate = self.satellite_sdt_names.get_or_insert_with(Box::default);
                if names.provider.is_some() {
                    candidate.provider = if satellite_provider {
                        names.provider.take()
                    } else {
                        None
                    };
                }
                if names.service.is_some() {
                    candidate.service = if common_type {
                        None
                    } else {
                        names.service.take()
                    };
                }
            }
        }
        names.apply_to(self);
    }
}

fn decode_si_text_lossy(field: SiTextField, bytes: &[u8]) -> DecodedSiText {
    let (value, diagnostic) = decode_arib_string_lossy(bytes);
    DecodedSiText {
        value,
        diagnostic: (!diagnostic.entries.is_empty()).then(|| SiTextDiagnostic {
            field,
            message: format!(
                "文字列を代替復号しました field={}: {}",
                field.as_str(),
                diagnostic.summary(),
            ),
        }),
    }
}

fn retain_text_decode_diagnostic(
    diagnostics: &mut Vec<SiTextDiagnostic>,
    diagnostic: Option<SiTextDiagnostic>,
) {
    let Some(diagnostic) = diagnostic else {
        return;
    };
    if diagnostics.contains(&diagnostic) {
        return;
    }
    const MAX_TEXT_DECODE_DIAGNOSTICS_PER_OWNER: usize = 32;
    if diagnostics.len() >= MAX_TEXT_DECODE_DIAGNOSTICS_PER_OWNER {
        diagnostics.remove(0);
    }
    diagnostics.push(diagnostic);
}

#[cfg(test)]
mod tests {
    use super::{
        DiscoveryCollectionState, DiscoveryPublishStage, ServiceDiscoveryCollector,
        ServiceDiscoveryEngine, TableComponent, TableRequirementStatus,
    };
    use crate::discovery_requirements::DiscoveryProfile;
    use crate::sections::crc32_mpeg;

    #[test]
    fn partial_stage_is_derived_from_required_tables_without_services() {
        let mut state = DiscoveryCollectionState {
            table_requirements: vec![
                TableRequirementStatus {
                    component: TableComponent::Pat,
                    original_network_id: None,
                    transport_stream_id: None,
                    service_id: None,
                    required: true,
                    complete: true,
                },
                TableRequirementStatus {
                    component: TableComponent::Pmt,
                    original_network_id: None,
                    transport_stream_id: None,
                    service_id: None,
                    required: true,
                    complete: false,
                },
            ],
            ..DiscoveryCollectionState::default()
        };
        assert_eq!(state.publish_stage(), DiscoveryPublishStage::Partial);
        state.table_requirements[0].required = false;
        assert_eq!(state.publish_stage(), DiscoveryPublishStage::Incomplete);
    }

    #[test]
    fn scoped_table_completeness_does_not_mix_transport_scopes() {
        let mut collector = ServiceDiscoveryCollector::default();
        let mut nit_tracker = super::SectionTracker::default();
        nit_tracker.mark_seen(1, 0, 0);
        collector.section_trackers.insert(
            (0x0010, 0x41, 0x0004, super::TRACKER_GLOBAL_SCOPE),
            nit_tracker,
        );
        collector
            .engine
            .nit_members
            .entry((0x41, 0x0004))
            .or_default()
            .transport_facts
            .insert((0x4010, 0x0004), super::NitTransportFacts::default());
        assert!(collector.nit_complete_for_transport(0x41, 0x0004, 0x4010));
        assert!(!collector.nit_complete_for_transport(0x41, 0x0004, 0x4020));

        let mut bat_tracker = super::SectionTracker::default();
        bat_tracker.mark_seen(1, 0, 0);
        collector.section_trackers.insert(
            (0x0011, 0x4a, 0x0004, super::TRACKER_GLOBAL_SCOPE),
            bat_tracker,
        );
        collector
            .bat_transport_scopes
            .insert(0x0004, std::collections::BTreeSet::from([(0x4010, 0x0004)]));
        assert!(collector.bat_complete_for_transport(0x0004, 0x4010));
        assert!(!collector.bat_complete_for_transport(0x0004, 0x4020));
        let state = collector.state();
        let bat = state
            .table_requirements
            .iter()
            .find(|status| status.component == TableComponent::Bat)
            .unwrap();
        assert_eq!(bat.original_network_id, Some(0x0004));
        assert_eq!(bat.transport_stream_id, Some(0x4010));
        assert!(bat.complete);
        assert!(!bat.required);
    }

    #[test]
    fn actual_completion_tracks_out_of_order_sections_and_version_replacement() {
        let mut collector = ServiceDiscoveryCollector::default();
        let nit = |table, version, number, last| {
            section_with_crc(vec![
                table, 0xf0, 0x0d, 0, 4, version, number, last, 0xf0, 0, 0xf0, 0,
            ])
        };
        let other = nit(0x41, 0xc1, 0, 0);
        let last = nit(0x40, 0xc1, 1, 1);
        let first = nit(0x40, 0xc1, 0, 1);
        collector.push_section(0x10, &other);
        assert!(!collector.has_complete_actual_section(0x10, &other));
        collector.push_section(0x10, &last);
        assert!(!collector.has_complete_actual_section(0x10, &last));
        collector.push_section(0x10, &first);
        assert!(collector.has_complete_actual_section(0x10, &first));
        collector.push_section(0x10, &nit(0x40, 0xc3, 0, 1));
        assert!(!collector.has_complete_actual_section(0x10, &first));
    }

    #[test]
    fn sdt_scope_rejects_a_crc_valid_nit() {
        let nit = section_with_crc(vec![0x40, 0xf0, 0x0d, 0, 4, 0xc1, 0, 0, 0xf0, 0, 0xf0, 0]);
        assert_eq!(super::sdt_transport_scope_from_section(&nit), None);
    }

    #[test]
    fn sdt_completeness_is_scoped_by_onid_and_tsid() {
        let mut collector = ServiceDiscoveryCollector::default();
        let mut sdt_tracker = super::SectionTracker::default();
        sdt_tracker.mark_seen(1, 0, 0);
        collector
            .section_trackers
            .insert((0x0011, 0x42, 0x4010, 0x0004), sdt_tracker);
        collector
            .sdt_actual_transport_scopes
            .insert((0x4010, 0x0004));
        assert!(collector.sdt_actual_complete_for_transport(0x0004, 0x4010));
        assert!(!collector.sdt_actual_complete_for_transport(0x7fe0, 0x4010));
    }

    #[test]
    fn short_sdt_does_not_complete_or_invalidate_transport_state() {
        let short = |onid, version, number, last| {
            section_with_crc(vec![
                0x42, 0xf0, 0x0b, 0x40, 0x10, version, number, last, 0, onid,
            ])
        };
        let mut collector = ServiceDiscoveryCollector::default();
        let now = std::time::Instant::now();
        for section in [short(4, 0xc1, 0, 1), short(5, 0xc1, 1, 1)] {
            assert!(!collector.push_section_at(0x11, &section, now));
            assert!(!collector.has_complete_actual_section(0x11, &section));
        }
        for number in [0, 1] {
            let unidentified =
                section_with_crc(vec![0x42, 0xf0, 0x0a, 0x40, 0x10, 0xc1, number, 1, 0]);
            assert!(!collector.push_section_at(0x11, &unidentified, now));
            assert!(!collector.has_complete_actual_section(0x11, &unidentified));
        }
        let mut collector = ServiceDiscoveryCollector::default();
        let complete = section_with_crc(vec![
            0x42, 0xf0, 0x11, 0x40, 0x10, 0xc1, 0, 0, 0, 4, 0xff, 0, 1, 0xe5, 0x80, 0,
        ]);
        assert!(collector.push_section_at(0x11, &complete, now));
        assert_eq!(
            collector.state().semantic_facts_by_service[0].eit_layer_flags,
            Some(1)
        );
        for onid in [5, 4] {
            assert!(!collector.push_section_at(0x11, &short(onid, 0xc3, 0, 0), now));
            assert!(collector.has_complete_actual_section(0x11, &complete));
            assert_eq!(
                collector.state().semantic_facts_by_service[0].eit_layer_flags,
                Some(1)
            );
        }
        let replacement =
            section_with_crc(vec![0x42, 0xf0, 0x0c, 0x40, 0x10, 0xc3, 0, 0, 0, 4, 0xff]);
        assert!(collector.push_section_at(0x11, &replacement, now));
        assert!(!collector.has_complete_actual_section(0x11, &complete));
        assert!(collector
            .state()
            .semantic_facts_by_service
            .iter()
            .all(|facts| facts.eit_layer_flags.is_none()));
    }

    #[test]
    fn terrestrial_sdt_layer_flags_preserve_announced_eit_pids() {
        let mut collector = ServiceDiscoveryCollector::default();
        for (version, layers) in [1, 2, 4, 3, 7].into_iter().enumerate() {
            let flags = 0xe1 | (layers << 2);
            let section = section_with_crc(vec![
                0x42,
                0xf0,
                0x11,
                0,
                0x11,
                0xc1 | (version as u8) << 1,
                0,
                0,
                0,
                0x22,
                0xff,
                0,
                1,
                flags,
                0x80,
                0,
            ]);
            collector.push_section(0x11, &section);
            assert_eq!(
                collector.state().semantic_facts_by_service[0].eit_layer_flags,
                Some(layers)
            );
        }
        collector.set_discovery_profile(DiscoveryProfile::Bs);
        assert_eq!(
            collector.state().semantic_facts_by_service[0].eit_layer_flags,
            None
        );
    }

    #[test]
    fn eit_flags_require_the_current_complete_actual_sdt_for_the_service() {
        let mut collector = ServiceDiscoveryCollector::default();
        let section = |table, version, number, last, sid, flags| {
            section_with_crc(vec![
                table, 0xf0, 0x11, 0, 0x11, version, number, last, 0, 0x22, 0xff, 0, sid, flags,
                0x80, 0,
            ])
        };
        let flags = |c: &ServiceDiscoveryCollector, sid| {
            let state = c.state();
            let f = state
                .semantic_facts_by_service
                .iter()
                .find(|f| f.service_id == sid)
                .unwrap();
            (f.eit_present_following, f.eit_schedule)
        };
        collector.push_section(0x11, &section(0x46, 0xc1, 0, 0, 1, 0xfc));
        assert_eq!(flags(&collector, 1), (None, None));
        collector.push_section(0x11, &section(0x42, 0xc1, 0, 1, 1, 0xe5));
        assert_eq!(flags(&collector, 1), (None, None));
        let last = section(0x42, 0xc1, 1, 1, 2, 0xf3);
        assert!(!collector.has_complete_actual_section(0x11, &last));
        collector.push_section(0x11, &last);
        assert!(collector.has_complete_actual_section(0x11, &last));
        assert_eq!(flags(&collector, 1), (Some(true), Some(false)));
        assert_eq!(flags(&collector, 2), (Some(true), Some(true)));
        collector.push_section(0x11, &section(0x46, 0xc3, 0, 0, 1, 0xfc));
        collector.push_section(0x11, &section(0x42, 0xc2, 0, 0, 1, 0xfc));
        assert_eq!(flags(&collector, 1), (Some(true), Some(false)));
        collector.push_section(0x11, &section(0x42, 0xc3, 0, 0, 2, 0xfc));
        assert_eq!(flags(&collector, 1), (None, None));
        assert_eq!(flags(&collector, 2), (Some(false), Some(false)));
        collector.push_section(0x11, &section(0x42, 0xc3, 0, 0, 2, 0xfe));
        assert_eq!(flags(&collector, 2), (None, None));
    }

    fn section_with_crc(mut body: Vec<u8>) -> Vec<u8> {
        let crc = crc32_mpeg(&body);
        body.extend_from_slice(&crc.to_be_bytes());
        body
    }

    fn collector_with_pmt(
        program_descriptors: &[u8],
        es_bytes: &[u8],
        pcr_pid: u16,
    ) -> ServiceDiscoveryCollector {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let mut pmt = vec![
            0x02,
            0xb0,
            0,
            0,
            1,
            0xc1,
            0,
            0,
            0xe0 | ((pcr_pid >> 8) as u8),
            pcr_pid as u8,
            0xf0,
            program_descriptors.len() as u8,
        ];
        pmt.extend_from_slice(program_descriptors);
        pmt.extend_from_slice(es_bytes);
        let len = pmt.len() + 1;
        pmt[1] |= (len >> 8) as u8;
        pmt[2] = len as u8;
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0, &pat);
        collector.push_section(0x11, &sdt);
        collector.push_section(0x100, &section_with_crc(pmt));
        collector
    }

    #[test]
    fn pmt_syntax_completion_is_independent_of_pcr_availability() {
        let state = collector_with_pmt(&[], &[], 0x1fff).state();
        let facts = &state.semantic_facts_by_service[0];
        assert!(facts.pmt_parsed);
        assert!(!facts.pcr_pid_resolved);
        assert!(facts.ca_descriptors_resolved);
        assert!(state
            .table_requirements
            .iter()
            .any(|status| status.component == TableComponent::Pmt && status.complete));
    }

    #[test]
    fn same_tsid_other_network_does_not_expand_the_current_required_scope() {
        for (profile, tsid, local, other) in [
            (DiscoveryProfile::IsdbT, 0x7fe0u16, 0x7fe0u16, 0x7fe1u16),
            (DiscoveryProfile::Bs, 0x11, 4, 6),
            (DiscoveryProfile::Cs110, 0x11, 6, 4),
        ] {
            let [th, tl] = tsid.to_be_bytes();
            let pat = section_with_crc(vec![0, 0xb0, 13, th, tl, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
            let pmt = section_with_crc(vec![
                0x02, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
            ]);
            let sdt = |table: u8, onid: u16, version: u8, present: bool| {
                let [nh, nl] = onid.to_be_bytes();
                let mut body = vec![
                    table,
                    0xf0,
                    0,
                    th,
                    tl,
                    0xc1 | (version << 1),
                    0,
                    0,
                    nh,
                    nl,
                    0xff,
                ];
                if present {
                    body.extend_from_slice(b"\x00\x01\xfc\xe0\x07\x48\x05\x01\x00\x02?M");
                }
                body[2] = (body.len() + 1) as u8;
                section_with_crc(body)
            };
            let nit = |table, onid| {
                let mut body = nit_with_transport_descriptors(onid, b"\x41\x03\x00\x01\x01");
                body.truncate(body.len() - 4);
                body[0] = table;
                body[12..14].copy_from_slice(&tsid.to_be_bytes());
                section_with_crc(body)
            };
            let verify = |collector: &ServiceDiscoveryCollector| {
                let state = collector.state();
                let required_actual: Vec<_> = state
                    .table_requirements
                    .iter()
                    .filter(|row| {
                        row.required
                            && matches!(
                                row.component,
                                TableComponent::SdtActual
                                    | TableComponent::NitActual
                                    | TableComponent::Pmt
                            )
                    })
                    .collect();
                assert_eq!(required_actual.len(), 3);
                assert!(required_actual.iter().all(|row| {
                    row.original_network_id == Some(local)
                        && row.transport_stream_id == Some(tsid)
                        && row.complete
                }));
                let current = state
                    .semantic_facts_by_service
                    .iter()
                    .find(|f| f.original_network_id == local)
                    .unwrap();
                assert!(current.pmt_parsed && current.missing_components.is_empty());
            };
            for other_first in [false, true] {
                let mut collector = ServiceDiscoveryCollector::default();
                collector.set_discovery_profile(profile);
                collector.push_section(0, &pat);
                collector.push_section(0x100, &pmt);
                if other_first {
                    collector.push_section(0x11, &sdt(0x46, other, 0, true));
                    assert!(!collector.state().is_complete());
                }
                collector.push_section(0x11, &sdt(0x42, local, 0, true));
                assert!(!collector.state().is_complete());
                collector.push_section(0x10, &nit(0x40, local));
                verify(&collector);
                if profile == DiscoveryProfile::IsdbT {
                    assert!(collector.state().is_complete());
                }
                if !other_first {
                    collector.push_section(0x11, &sdt(0x46, other, 0, true));
                }
                // SDT-otherだけの掲載でも補完し、全削除で局が消えてもactualに影響しない。
                let foreign = collector
                    .state()
                    .semantic_facts_by_service
                    .into_iter()
                    .find(|f| f.original_network_id == other)
                    .unwrap();
                assert_eq!(foreign.service_type, Some(1));
                assert!(!foreign.pmt_pid_resolved);
                collector.push_section(0x11, &sdt(0x46, other, 1, false));
                verify(&collector);
                assert!(!collector
                    .state()
                    .snapshot
                    .services
                    .iter()
                    .any(|service| service.original_network_id == other));
                if profile != DiscoveryProfile::Cs110 {
                    assert!(collector.state().is_complete());
                }
                collector.push_section(0x10, &nit(0x41, other));
                for (version, present) in [(2, true), (3, false), (4, true)] {
                    collector.push_section(0x11, &sdt(0x46, other, version, present));
                    verify(&collector);
                    let state = collector.state();
                    assert!(
                        state.is_complete(),
                        "{:?}",
                        state.missing_components_by_scope()
                    );
                    assert!(state.table_requirements.iter().any(|row| {
                        row.component == TableComponent::SdtOther
                            && row.original_network_id == Some(other)
                            && row.transport_stream_id == Some(tsid)
                            && row.complete
                    }));
                    let foreign = state
                        .semantic_facts_by_service
                        .iter()
                        .find(|f| f.original_network_id == other)
                        .unwrap();
                    // NIT-otherに掲載された他TSの種別補完は維持し、現在TSのPMTは移さない。
                    assert_eq!(foreign.service_type, Some(1));
                    assert!(!foreign.pmt_pid_resolved);
                }
                collector.push_section(0x11, &sdt(0x42, other, 0, true));
                assert!(!collector.state().is_complete());
                collector.push_section(0x11, &sdt(0x42, other, 1, false));
                verify(&collector);
                assert!(collector.state().is_complete());
            }
        }
    }

    #[test]
    fn pat_program_with_unresolved_membership_keeps_collection_pending() {
        let mut collector = collector_with_pmt(&[], &[], 0x101);
        let nit = nit_with_transport_descriptors(0x22, b"\x41\x03\x00\x01\x01");
        collector.push_section(0x10, &nit);
        assert!(collector.state().is_complete());
        let pat = section_with_crc(vec![
            0, 0xb0, 17, 0, 0x11, 0xc3, 0, 0, 0, 1, 0xe1, 0, 0, 2, 0xe1, 2,
        ]);
        collector.push_section(0, &pat);
        let pmt = section_with_crc(vec![0x02, 0xb0, 0x0d, 0, 1, 0xc3, 0, 0, 0xe1, 1, 0xf0, 0]);
        collector.push_section(0x100, &pmt);
        let state = collector.state();
        assert!(!state.is_complete());
        assert!(state
            .table_requirements
            .iter()
            .any(|row| row.component == TableComponent::Pmt
                && row.original_network_id.is_none()
                && row.transport_stream_id == Some(0x11)
                && row.service_id == Some(2)
                && row.required
                && !row.complete));
        assert!(state.semantic_facts_by_service[0]
            .missing_components
            .is_empty());

        // 補完表だけでは、別SIDの所属を解決しても現在TSの必須表を増やせない。
        for (pid, section) in [
            (0x11, {
                let mut sdt = sdt_with_service_names(0x23, 0, 2, b"", b"\x0eB");
                sdt.truncate(sdt.len() - 4);
                sdt[0] = 0x46;
                section_with_crc(sdt)
            }),
            (0x10, {
                let mut nit = nit_with_transport_descriptors(0x23, b"\x41\x03\x00\x02\x01");
                nit.truncate(nit.len() - 4);
                nit[0] = 0x41;
                section_with_crc(nit)
            }),
            (0x11, {
                let mut bat = bat_with_services(1, 0, &[2], b"");
                bat.truncate(bat.len() - 4);
                bat[16..18].copy_from_slice(&0x23u16.to_be_bytes());
                section_with_crc(bat)
            }),
        ] {
            let mut collector = collector_with_pmt(&[], &[], 0x101);
            collector.push_section(0x10, &nit);
            collector.push_section(0, &pat);
            collector.push_section(0x100, &pmt);
            collector.push_section(pid, &section);
            collector.push_section(
                0x102,
                &section_with_crc(vec![0x02, 0xb0, 0x0d, 0, 2, 0xc1, 0, 0, 0xe1, 3, 0xf0, 0]),
            );
            let state = collector.state();
            assert_eq!(state.snapshot.pmt_pids_by_service.len(), 2);
            assert!(!state.is_complete());
            assert!(state.component_complete(TableComponent::SdtActual));
            assert!(state.component_complete(TableComponent::NitActual));
            assert!(!state.component_complete(TableComponent::Pmt));
            assert!(state.table_requirements.iter().any(|row| {
                row.component == TableComponent::Pmt
                    && row.original_network_id.is_none()
                    && row.service_id == Some(2)
                    && row.required
                    && !row.complete
            }));
            assert!(!state
                .table_requirements
                .iter()
                .any(|row| { row.required && row.original_network_id == Some(0x23) }));
            let current = state
                .semantic_facts_by_service
                .iter()
                .find(|facts| facts.original_network_id == 0x22 && facts.service_id == 1)
                .unwrap();
            assert!(current.missing_components.is_empty());
        }

        // 各programのPMTが個別に完成しても、actual同士でONIDが分かれた状態は完成ではない。
        let foreign_sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0, 0x11, 0xc1, 0, 0, 0, 0x23, 0, 0, 2, 0xfc, 0xe0, 7, 0x48, 5, 1, 0,
            2, b'T', b'2',
        ]);
        let foreign_nit = nit_with_transport_descriptors(0x23, b"\x41\x03\x00\x02\x01");
        let foreign_pmt =
            section_with_crc(vec![0x02, 0xb0, 0x0d, 0, 2, 0xc1, 0, 0, 0xe1, 3, 0xf0, 0]);
        collector.push_section(0x11, &foreign_sdt);
        collector.push_section(0x10, &foreign_nit);
        collector.push_section(0x102, &foreign_pmt);
        let state = collector.state();
        assert_eq!(state.snapshot.pmt_pids_by_service.len(), 2);
        assert!(state.component_complete(TableComponent::Pmt));
        assert!(state.component_complete(TableComponent::NitActual));
        assert!(!state.component_complete(TableComponent::SdtActual));
        assert!(!state.is_complete());
    }

    #[test]
    fn actual_tables_and_other_tables_have_distinct_required_scopes() {
        let mut collector = collector_with_pmt(&[], &[], 0x101);
        collector.set_discovery_profile(DiscoveryProfile::Bs);
        collector.push_section(
            0x10,
            &section_with_crc(vec![
                0x40, 0xf0, 0x19, 0, 0x22, 0xc1, 0, 0, 0xf0, 0, 0xf0, 12, 0, 0x11, 0, 0x22, 0xf0,
                0, 0, 0x12, 0, 0x22, 0xf0, 0,
            ]),
        );
        assert!(!collector.state().is_complete());
        collector.push_section(
            0x11,
            &section_with_crc(vec![
                0x46, 0xf0, 0x18, 0, 0x12, 0xc1, 0, 0, 0, 0x22, 0, 0, 2, 0xfc, 0xe0, 7, 0x48, 5, 1,
                0, 2, b'T', b'2',
            ]),
        );
        let state = collector.state();
        assert!(
            state.is_complete(),
            "{:?}",
            state.missing_components_by_scope()
        );
        assert!(!state
            .table_requirements
            .iter()
            .any(|row| row.component == TableComponent::SdtOther
                && row.transport_stream_id == Some(0x11)));
        assert!(!state
            .table_requirements
            .iter()
            .any(|row| row.component == TableComponent::SdtActual
                && row.transport_stream_id == Some(0x12)));
        assert!(state
            .table_requirements
            .iter()
            .any(|row| row.component == TableComponent::Pmt
                && row.transport_stream_id == Some(0x12)
                && !row.required));
        collector.set_discovery_profile(DiscoveryProfile::Cs110);
        assert!(!collector.state().is_complete());
        // 他networkのNITに現在TSの収録を要求しない。
        collector.push_section(
            0x10,
            &section_with_crc(vec![0x41, 0xf0, 0x0d, 0, 2, 0xc1, 0, 0, 0xf0, 0, 0xf0, 0]),
        );
        assert!(collector.state().is_complete());
        collector.push_section(
            0x10,
            &section_with_crc(vec![0x41, 0xf0, 0x0d, 0, 3, 0xc1, 0, 1, 0xf0, 0, 0xf0, 0]),
        );
        assert!(!collector.state().is_complete());
    }

    #[test]
    fn satellite_other_tables_still_gate_collection_but_not_current_service_facts() {
        // PAT/PMT/SDT actualとNIT actualは完成。他TS/他networkのテーブルを故意に未受信にする。
        // collection完全性と現在サービスの登録準備は別の契約である。
        for profile in [DiscoveryProfile::Bs, DiscoveryProfile::Cs110] {
            let mut collector = collector_with_pmt(&[], &[0x1b, 0xe1, 0x01, 0xf0, 0], 0x101);
            collector.set_discovery_profile(profile);
            collector.push_section(
                0x10,
                &section_with_crc(vec![
                    0x40, 0xf0, 0x19, 0, 0x22, 0xc1, 0, 0, 0xf0, 0, 0xf0, 12, 0, 0x11, 0, 0x22,
                    0xf0, 0, 0, 0x12, 0, 0x22, 0xf0, 0,
                ]),
            );
            let state = collector.state();
            assert!(
                !state.is_complete(),
                "satellite completion must still require other tables"
            );
            assert!(state.table_requirements.iter().any(|status| {
                status.component == TableComponent::SdtOther && status.required && !status.complete
            }));
            if profile == DiscoveryProfile::Cs110 {
                assert!(state.table_requirements.iter().any(|status| {
                    status.component == TableComponent::NitOther
                        && status.required
                        && !status.complete
                }));
            }
            let current = state
                .semantic_facts_by_service
                .iter()
                .find(|facts| facts.transport_stream_id == 0x11 && facts.service_id == 1)
                .expect("current transport service");
            assert!(
                current.missing_components.is_empty(),
                "unrelated satellite other tables must not block actual service: {:?}",
                current.missing_components
            );
            assert!(current.pmt_parsed && current.pmt_pid_resolved && current.pcr_pid_resolved);
        }
    }

    // 同じTSを指すactual/otherを別の版としてcollectorへ通す。
    fn nit_for_smd(table_id: u8, version: u8, tsid: u8, descriptors: &[u8]) -> Vec<u8> {
        let mut section = vec![
            table_id,
            0xf0,
            0,
            0,
            0x22,
            0xc1 | (version << 1),
            0,
            0,
            0xf0,
            descriptors.len() as u8,
        ];
        section.extend_from_slice(descriptors);
        section.extend_from_slice(&[0xf0, 6, 0, tsid, 0, 0x22, 0xf0, 0]);
        section[2] = (section.len() + 1) as u8;
        section_with_crc(section)
    }

    #[test]
    fn early_start_requires_unambiguous_service_membership_in_the_applicable_nit() {
        let pat = section_with_crc(vec![0, 0xb0, 13, 0x7f, 0xe0, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        for (network, list, verified) in [
            (0xe0, b"\x41\x03\x00\x01\x01".as_slice(), true),
            (0xe1, b"\x41\x03\x00\x01\x01", false),
            (0xe0, b"\x41\x04\x00\x01\x01\x00", false),
            (0xe0, b"\x41\x06\x00\x01\x02\x00\x01\x01", false),
        ] {
            let mut nit = vec![
                0x40, 0xb0, 0, 0x7f, network, 0xc1, 0, 0, 0xf0, 4, 0xfe, 2, 3, 0,
            ];
            nit.extend([
                0xf0,
                6 + list.len() as u8,
                0x7f,
                0xe0,
                0x7f,
                0xe0,
                0xf0,
                list.len() as u8,
            ]);
            nit.extend(list);
            nit[2] = (nit.len() + 1) as u8;
            let mut collector = ServiceDiscoveryCollector::default();
            collector.set_discovery_profile(DiscoveryProfile::IsdbT);
            collector.push_section(0, &pat);
            collector.push_section(0x100, &pmt);
            collector.push_section(0x10, &section_with_crc(nit));
            assert_eq!(
                collector
                    .state()
                    .semantic_facts_by_service
                    .iter()
                    .any(|facts| facts.only_sdt_actual_missing),
                verified,
            );
        }
    }

    #[test]
    fn early_start_requires_one_actual_onid_across_pat_programs() {
        let pat = section_with_crc(vec![
            0, 0xb0, 17, 0x30, 0x10, 0xc1, 0, 0, 0, 1, 0xe1, 1, 0, 2, 0xe1, 2,
        ]);
        let pmt = |sid| {
            section_with_crc(vec![
                2, 0xb0, 0x12, 0, sid, 0xc1, 0, 0, 0xe1, sid, 0xf0, 0, 0x1b, 0xe1, sid, 0xf0, 0,
            ])
        };
        let nit = |table, onid, version: u8, sids: &[u8]| {
            let mut body = vec![
                table,
                0xf0,
                0,
                0,
                onid,
                0xc1 | version << 1,
                0,
                0,
                0xf0,
                4,
                0xfe,
                2,
                4,
                0,
                0xf0,
                6,
                0x30,
                0x10,
                0,
                onid,
                0xf0,
                0,
            ];
            if !sids.is_empty() {
                let len = 3 * sids.len() as u8;
                body[15] += len + 2;
                body[21] = len + 2;
                body.extend([0x41, len]);
                for sid in sids {
                    body.extend([0, *sid, 1]);
                }
            }
            body[2] = (body.len() + 1) as u8;
            section_with_crc(body)
        };
        for (first_onid, first_sid, second_onid, second_sid) in [(6, 1, 7, 2), (7, 2, 6, 1)] {
            let mut collector = ServiceDiscoveryCollector::default();
            collector.set_discovery_profile(DiscoveryProfile::Cs110);
            collector.push_section(0, &pat);
            collector.push_section(0x101, &pmt(1));
            collector.push_section(0x102, &pmt(2));
            let verify = |collector: &ServiceDiscoveryCollector, expected: &[(u16, u16)]| {
                let state = collector.state();
                let mut early: Vec<_> = state
                    .semantic_facts_by_service
                    .iter()
                    .filter(|f| f.only_sdt_actual_missing)
                    .map(|f| (f.original_network_id, f.service_id))
                    .collect();
                early.sort_unstable();
                assert_eq!(early, expected);
            };
            collector.push_section(0x10, &nit(0x40, first_onid, 0, &[first_sid]));
            verify(&collector, &[(u16::from(first_onid), u16::from(first_sid))]);
            // 補完表はactual網の競合を作らない。
            collector.push_section(0x10, &nit(0x41, second_onid, 0, &[second_sid]));
            verify(&collector, &[(u16::from(first_onid), u16::from(first_sid))]);
            collector.push_section(0x10, &nit(0x40, second_onid, 0, &[second_sid]));
            let state = collector.state();
            assert_eq!(
                state
                    .semantic_facts_by_service
                    .iter()
                    .filter(|f| f.pmt_parsed)
                    .count(),
                2
            );
            assert!(!state.is_complete());
            verify(&collector, &[]);
            // 新版でactual所属を一つの網へ戻せば両局が早期開始可能になる。
            collector.push_section(0x10, &nit(0x40, second_onid, 1, &[]));
            collector.push_section(0x10, &nit(0x40, first_onid, 1, &[1, 2]));
            verify(
                &collector,
                &[(u16::from(first_onid), 1), (u16::from(first_onid), 2)],
            );
        }
    }

    #[test]
    fn early_start_rejects_ambiguous_pat_transport_and_distinguishes_service_type() {
        let pat = |tsid| section_with_crc(vec![0, 0xb0, 13, 0x7f, tsid, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let nit = |tsid, service_type| {
            section_with_crc(vec![
                0x40,
                0xb0,
                0x1c,
                0x7f,
                tsid,
                0xc1,
                0,
                0,
                0xf0,
                4,
                0xfe,
                2,
                3,
                0,
                0xf0,
                11,
                0x7f,
                tsid,
                0x7f,
                tsid,
                0xf0,
                5,
                0x41,
                3,
                0,
                1,
                service_type,
            ])
        };
        let pmt = section_with_crc(vec![
            2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.set_discovery_profile(DiscoveryProfile::IsdbT);
        collector.push_section(0, &pat(0xe0));
        collector.push_section(0x10, &nit(0xe0, 1));
        collector.push_section(0x100, &pmt);
        assert!(collector
            .state()
            .semantic_facts_by_service
            .iter()
            .any(|f| f.only_sdt_actual_missing));
        collector.push_section(0, &pat(0xe1));
        collector.push_section(0x100, &pmt);
        assert!(collector
            .state()
            .semantic_facts_by_service
            .iter()
            .all(|f| !f.only_sdt_actual_missing));
        collector.push_section(0x10, &nit(0xe1, 1));
        assert!(collector
            .state()
            .semantic_facts_by_service
            .iter()
            .all(|f| !f.only_sdt_actual_missing));

        for service_type in [1, 0xff] {
            collector.reset_collection();
            collector.push_section(0, &pat(0xe0));
            collector.push_section(0x100, &pmt);
            collector.push_section(0x10, &nit(0xe0, service_type));
            let state = collector.state();
            let facts = state
                .semantic_facts_by_service
                .iter()
                .find(|f| f.service_id == 1)
                .unwrap();
            assert!(state
                .table_requirements
                .iter()
                .any(|r| r.component == TableComponent::NitActual && r.complete));
            assert_eq!(facts.missing_components, ["SDT"]);
            assert_eq!(facts.only_sdt_actual_missing, service_type == 1);
            assert_eq!(
                facts
                    .semantic_diagnostics
                    .contains(&"SERVICE_TYPE_UNRESOLVED"),
                service_type == 0xff
            );
        }
    }

    #[test]
    fn truncated_nit_descriptor_does_not_poison_a_valid_same_version_retransmission() {
        let pat = section_with_crc(vec![0, 0xb0, 13, 0x7f, 0xe0, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x02, 0xe1, 1, 0xf0, 0,
        ]);
        let nit = |descriptors: &[u8], transport_suffix: &[u8]| {
            let mut body = vec![
                0x40,
                0xb0,
                0,
                0x7f,
                0xe0,
                0xc1,
                0,
                0,
                0xf0,
                descriptors.len() as u8,
            ];
            body.extend_from_slice(descriptors);
            body.extend([
                0xf0,
                11 + transport_suffix.len() as u8,
                0x7f,
                0xe0,
                0x7f,
                0xe0,
                0xf0,
                5 + transport_suffix.len() as u8,
                0x41,
                3,
                0,
                1,
                1,
            ]);
            body.extend_from_slice(transport_suffix);
            body[2] = (body.len() + 1) as u8;
            section_with_crc(body)
        };
        let ready = |collector: &ServiceDiscoveryCollector| {
            collector
                .state()
                .semantic_facts_by_service
                .iter()
                .any(|facts| {
                    facts.only_sdt_actual_missing
                        && facts.system_management.broadcast_system
                            == Some(super::BroadcastSystem::IsdbT)
                })
        };
        for (descriptors, transport_suffix) in [
            (b"\xfe".as_slice(), b"".as_slice()),
            (b"\xfe\x02\x03\x00\xfe", b""),
            (b"\xfe\x02\x03\x00\xfe\x02", b""),
            (b"\xfe\x02\x03\x00", b"\x40"),
            (b"\xfe\x02\x03\x00", b"\x40\x02"),
        ] {
            let mut collector = ServiceDiscoveryCollector::default();
            collector.set_discovery_profile(DiscoveryProfile::IsdbT);
            collector.push_section(0, &pat);
            collector.push_section(0x100, &pmt);
            let rejected = nit(descriptors, transport_suffix);
            assert!(!collector.push_section_at(0x10, &rejected, std::time::Instant::now()));
            assert!(!collector.has_complete_actual_section(0x10, &rejected));
            assert!(!ready(&collector));
            let retransmitted = nit(&[0xfe, 2, 3, 0], &[]);
            assert!(collector.push_section_at(0x10, &retransmitted, std::time::Instant::now()));
            assert!(collector.has_complete_actual_section(0x10, &retransmitted));
            assert!(ready(&collector));
        }
        let mut collector = ServiceDiscoveryCollector::default();
        collector.set_discovery_profile(DiscoveryProfile::IsdbT);
        collector.push_section(0, &pat);
        collector.push_section(0x100, &pmt);
        let mut trailing = nit(&[0xfe, 2, 3, 0], &[]);
        trailing.push(0);
        let (changed, malformed) =
            collector.push_section_at_with_diagnostics(0x10, &trailing, std::time::Instant::now());
        assert!(!changed && malformed);
        assert!(!ready(&collector));
        let no_smd = nit(&[], &[]);
        assert!(collector.push_section_at(0x10, &no_smd, std::time::Instant::now()));
        assert!(collector.has_complete_actual_section(0x10, &no_smd));
        assert!(!ready(&collector));
    }

    #[test]
    fn foreign_nit_actual_cannot_complete_or_invalidate_local_nit() {
        for (profile, tsid, onid, foreign, smd) in [
            (DiscoveryProfile::Bs, 0x4010u16, 4u16, 5u16, 2),
            (DiscoveryProfile::IsdbT, 0x7fe0, 0x7fe0, 0x7fe1, 3),
        ] {
            let nit = |network: u16, version: u8, number, last, has_service| {
                let [ts_hi, ts_lo] = tsid.to_be_bytes();
                let [on_hi, on_lo] = onid.to_be_bytes();
                let [net_hi, net_lo] = network.to_be_bytes();
                let mut section = vec![
                    0x40,
                    0xf0,
                    0,
                    net_hi,
                    net_lo,
                    0xc1 | (version << 1),
                    number,
                    last,
                    0xf0,
                    4,
                    0xfe,
                    2,
                    smd,
                    0,
                ];
                if has_service {
                    section.extend([
                        0xf0, 11, ts_hi, ts_lo, on_hi, on_lo, 0xf0, 5, 0x41, 3, 0, 1, 1,
                    ]);
                } else {
                    section.extend([0xf0, 0]);
                }
                section[2] = (section.len() + 1) as u8;
                section_with_crc(section)
            };
            let [ts_hi, ts_lo] = tsid.to_be_bytes();
            let pat = section_with_crc(vec![0, 0xb0, 13, ts_hi, ts_lo, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
            let pmt = section_with_crc(vec![
                2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x02, 0xe1, 1, 0xf0, 0,
            ]);
            let ready = |collector: &ServiceDiscoveryCollector| {
                collector
                    .state()
                    .semantic_facts_by_service
                    .iter()
                    .any(|facts| facts.only_sdt_actual_missing)
            };
            let mut collector = ServiceDiscoveryCollector::default();
            collector.set_discovery_profile(profile);
            collector.push_section(0, &pat);
            collector.push_section(0x100, &pmt);
            collector.push_section(0x10, &nit(onid, 1, 0, 1, true));
            assert!(!ready(&collector));
            collector.push_section(0x10, &nit(foreign, 0, 0, 0, true));
            assert!(!ready(&collector));
            collector.push_section(0x10, &nit(onid, 1, 1, 1, false));
            assert!(ready(&collector));
            collector.push_section(0x10, &nit(foreign, 1, 0, 0, true));
            assert!(ready(&collector));
            collector.push_section(0x10, &nit(onid, 2, 0, 1, true));
            assert!(!ready(&collector));
            collector.push_section(0x10, &nit(onid, 2, 1, 1, false));
            assert!(ready(&collector));
        }
    }

    #[test]
    fn terrestrial_early_start_uses_only_the_first_transport_of_a_valid_nit() {
        let pat = section_with_crc(vec![0, 0xb0, 13, 0x7f, 0xe0, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        let nit = |entries: &[(u8, u8)], extra_inside, extra_outside| {
            let mut section = vec![
                0x40,
                0xf0,
                0,
                0x7f,
                0xe0,
                0xc1,
                0,
                0,
                0xf0,
                4,
                0xfe,
                2,
                3,
                0,
                0xf0,
                (entries.len() * 11 + usize::from(extra_inside)) as u8,
            ];
            for &(sid, service_type) in entries {
                section.extend([
                    0x7f,
                    0xe0,
                    0x7f,
                    0xe0,
                    0xf0,
                    5,
                    0x41,
                    3,
                    0,
                    sid,
                    service_type,
                ]);
            }
            if extra_inside || extra_outside {
                section.push(0);
            }
            section[2] = (section.len() + 1) as u8;
            section_with_crc(section)
        };
        for (entries, inside, outside, ready) in [
            (&[(2, 1), (1, 1), (2, 1)][..], false, false, false),
            (&[(1, 1), (1, 2), (1, 1)][..], false, false, true),
            (&[(1, 1)][..], true, false, false),
            (&[(1, 1)][..], false, true, false),
        ] {
            let mut collector = ServiceDiscoveryCollector::default();
            collector.set_discovery_profile(DiscoveryProfile::IsdbT);
            collector.push_section(0, &pat);
            collector.push_section(0x100, &pmt);
            assert_eq!(
                collector.push_section_at(
                    0x10,
                    &nit(entries, inside, outside),
                    std::time::Instant::now()
                ),
                !inside && !outside
            );
            assert_eq!(
                collector
                    .state()
                    .semantic_facts_by_service
                    .iter()
                    .any(|facts| facts.only_sdt_actual_missing),
                ready
            );
            if inside || outside {
                assert!(collector.push_section_at(
                    0x10,
                    &nit(&[(1, 1)], false, false),
                    std::time::Instant::now()
                ));
                assert!(collector
                    .state()
                    .semantic_facts_by_service
                    .iter()
                    .any(|facts| facts.only_sdt_actual_missing));
            }
        }
    }

    #[test]
    fn actual_nit_owns_smd_even_when_missing_or_malformed() {
        let other = [0xfe, 2, 2, 1];
        for (actual, expected) in [
            (
                &[0xfe, 2, 4, 1][..],
                Some(super::BroadcastSystem::IsdbS110Cs),
            ),
            (&[][..], None),
            (&[0xfe, 1, 3][..], None),
        ] {
            for actual_first in [false, true] {
                let mut collector = collector_with_pmt(&[], &[], 0x101);
                let actual_section = nit_for_smd(0x40, 0, 0x11, actual);
                let other_section = nit_for_smd(0x41, 0, 0x11, &other);
                let order = if actual_first {
                    [&actual_section, &other_section]
                } else {
                    [&other_section, &actual_section]
                };
                for section in order {
                    collector.push_section(0x10, section);
                }
                collector.push_section(0x10, &nit_for_smd(0x41, 1, 0x11, &other));
                let state = collector.state();
                let smd = &state.semantic_facts_by_service[0].system_management;
                assert_eq!(smd.broadcast_system, expected);
                assert_eq!(smd.descriptor_present, !actual.is_empty());
                assert_eq!(smd.syntax_valid, expected.is_some());
            }
        }
    }

    #[test]
    fn replacing_actual_nit_retires_the_old_transport_smd() {
        let mut collector = collector_with_pmt(&[], &[], 0x101);
        let prior = [0xfe, 2, 4, 1];
        let satellite = [0xfe, 2, 2, 1];
        collector.push_section(0x10, &nit_for_smd(0x40, 0, 0x11, &prior));
        collector.push_section(0x10, &nit_for_smd(0x40, 1, 0x12, &prior));
        let state = collector.state();
        assert_eq!(
            state.semantic_facts_by_service[0].system_management,
            super::SystemManagementFacts::default()
        );
        collector.push_section(0x10, &nit_for_smd(0x41, 0, 0x11, &satellite));
        assert_eq!(
            collector.state().semantic_facts_by_service[0]
                .system_management
                .broadcast_system,
            None
        );
    }

    #[test]
    fn satellite_actual_nit_is_still_required_for_current_service() {
        let mut collector = collector_with_pmt(&[], &[0x1b, 0xe1, 0x01, 0xf0, 0], 0x101);
        collector.set_discovery_profile(DiscoveryProfile::Cs110);
        let state = collector.state();
        let service = state
            .semantic_facts_by_service
            .iter()
            .find(|facts| facts.service_id == 1)
            .expect("service from current SDT");
        assert!(
            service.missing_components.contains(&"NIT"),
            "missing NIT actual must remain a registration blocker"
        );
        assert!(
            !service.missing_components.contains(&"NIT-other"),
            "other-network table absence is collection-level, not service-level"
        );
    }

    #[test]
    fn conflicting_pmt_retires_old_streams_until_a_new_complete_version() {
        let mut collector = collector_with_pmt(&[], &[0x1b, 0xe1, 1, 0xf0, 0], 0x101);
        let body = vec![
            0x02, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ];
        let current = section_with_crc(body.clone());
        collector.push_section(0x100, &current);
        assert!(collector.has_complete_pmt_section(0x100, 1, &current));
        assert!(!collector.has_complete_pmt_section(0x101, 1, &current));
        assert!(!collector.has_complete_pmt_section(0x100, 2, &current));
        let mut stale = body.clone();
        stale[5] = 0xff;
        let stale = section_with_crc(stale);
        collector.push_section(0x100, &stale);
        assert!(!collector.has_complete_pmt_section(0x100, 1, &stale));
        for number in 0..=1 {
            let mut invalid = body.clone();
            invalid[5] = 0xc3;
            invalid[6] = number;
            invalid[7] = 1;
            invalid[14] = 0x10;
            let invalid = section_with_crc(invalid);
            assert!(super::parse_section_header(&invalid).is_none());
            collector.push_section(0x100, &invalid);
            assert!(!collector.has_complete_pmt_section(0x100, 1, &invalid));
        }
        assert!(collector.has_complete_pmt_section(0x100, 1, &current));
        let first_pid = collector.state().snapshot.services[0].streams[0].elementary_pid;
        assert_eq!(first_pid, 0x101);
        let mut conflicting = body.clone();
        conflicting[9] = 2;
        collector.push_section(0x100, &section_with_crc(conflicting));
        assert!(!collector.has_complete_pmt_section(0x100, 1, &current));
        let state = collector.state();
        assert!(state.snapshot.services[0].streams.is_empty());
        assert!(!state.semantic_facts_by_service[0].pmt_parsed);
        assert!(state.missing_components().contains(&"PMT"));
        collector.push_section(0x100, &section_with_crc(body.clone()));
        assert!(collector.state().snapshot.services[0].streams.is_empty());
        let mut next = body;
        next[5] = 0xc3;
        let next = section_with_crc(next);
        collector.push_section(0x100, &next);
        assert!(collector.has_complete_pmt_section(0x100, 1, &next));
        assert!(!collector.has_complete_pmt_section(0x100, 1, &current));
        assert!(collector.state().semantic_facts_by_service[0].pmt_parsed);
        assert!(!collector.state().missing_components().contains(&"PMT"));
    }

    #[test]
    fn malformed_pmt_loops_never_publish_a_partial_stream_list() {
        let good_es = [0x1b, 0xe1, 0x01, 0xf0, 0];
        for (program, suffix) in [
            (vec![0x52], vec![]),
            (vec![0x52, 2, 1], vec![]),
            (vec![], vec![0x0f, 0xe1]),
            (vec![], vec![0x0f, 0xe1, 2, 0xf0, 4, 0x52, 1, 1]),
            (vec![], vec![0x0f, 0xe1, 2, 0xf0, 1, 0x52]),
        ] {
            let mut es = good_es.to_vec();
            es.extend(suffix);
            let state = collector_with_pmt(&program, &es, 0x101).state();
            let facts = &state.semantic_facts_by_service[0];
            assert!(!facts.pmt_parsed);
            assert!(!facts.ca_descriptors_resolved);
            assert!(facts.elementary_streams.is_empty());
            assert!(state
                .table_requirements
                .iter()
                .any(|status| status.component == TableComponent::Pmt && !status.complete));
        }
    }

    #[test]
    fn malformed_ca_is_unresolved_even_when_the_pmt_loop_is_well_formed() {
        for (program, es) in [
            (vec![0x09, 3, 0, 5, 0xe1], vec![]),
            (vec![], vec![0x1b, 0xe1, 1, 0xf0, 5, 0x09, 3, 0, 5, 0xe1]),
        ] {
            let state = collector_with_pmt(&program, &es, 0x101).state();
            let facts = &state.semantic_facts_by_service[0];
            assert!(facts.pmt_parsed);
            assert!(!facts.ca_descriptors_resolved);
            assert!(!facts.requires_cas);
            assert!(facts
                .semantic_diagnostics
                .contains(&"CA_DESCRIPTOR_UNRESOLVED"));
            assert_eq!(state.snapshot.malformed_ca_descriptor_diagnostics.len(), 1);
        }
    }

    #[test]
    fn reserved_data_component_timing_retains_raw_value_and_diagnostic() {
        let state =
            collector_with_pmt(&[], &[6, 0xe1, 1, 0xf0, 5, 0xfd, 3, 0, 8, 0x33], 0x101).state();
        let facts = &state.semantic_facts_by_service[0];
        assert_eq!(facts.elementary_streams[0].caption_timing, Some(3));
        assert!(!facts.elementary_streams[0].is_caption);
        assert!(!facts.elementary_streams[0].is_superimpose);
        assert!(facts
            .semantic_diagnostics
            .contains(&"RESERVED_DATA_COMPONENT_TIMING"));
    }

    #[test]
    fn pat_version_change_accepts_a_fresh_copy_of_the_same_pmt_version() {
        let pat = |version, secondary_pid, primary_pid| {
            section_with_crc(vec![
                0,
                0xb0,
                17,
                0,
                0x11,
                version,
                0,
                0,
                0,
                1,
                0xe1,
                primary_pid,
                0,
                2,
                0xe1,
                secondary_pid,
            ])
        };
        let make_pmt = |version: u8, pcr| {
            section_with_crc(vec![
                2,
                0xb0,
                0x12,
                0,
                1,
                0xc1 | (version << 1),
                0,
                0,
                0xe1,
                pcr,
                0xf0,
                0,
                0x1b,
                0xe1,
                pcr,
                0xf0,
                0,
            ])
        };
        let pmt = make_pmt(10, 1);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0, 0x11, 0xc1, 0, 0, 0, 4, 0, 0, 1, 0xfc, 0xe0, 7, 0x48, 5, 1, 0, 2,
            b'T', b'1',
        ]);
        let now = std::time::Instant::now();
        let mut collector = ServiceDiscoveryCollector::default();
        assert!(collector.push_section_at(0, &pat(0xc1, 3, 0), now));
        assert!(collector.push_section_at(0x100, &pmt, now));
        assert!(collector.push_section_at(0, &pat(0xc3, 4, 0), now));
        assert!(collector.push_section_at(0x11, &sdt, now));
        assert!(!collector.state().snapshot.services[0].pmt_parsed);
        for version in [9, 26] {
            assert!(!collector.push_section_at(0x100, &make_pmt(version, 0x11), now));
            assert!(!collector.state().snapshot.services[0].pmt_parsed);
        }
        assert!(collector.push_section_at(0x100, &pmt, now));
        assert!(collector.state().snapshot.services[0].pmt_parsed);
        assert!(!collector.push_section_at(0x100, &pmt, now));
        assert!(!collector.push_section_at(0x100, &make_pmt(10, 0x11), now));
        assert!(!collector.state().snapshot.services[0].pmt_parsed);
        assert!(collector.push_section_at(0x100, &make_pmt(11, 0x12), now));
        assert_eq!(collector.state().snapshot.services[0].pcr_pid, Some(0x112));
        assert!(collector.push_section_at(0, &pat(0xc5, 4, 2), now));
        collector.push_section_at(0x100, &pmt, now);
        let snapshot = collector.state().snapshot;
        assert_eq!(snapshot.services[0].pmt_pid, Some(0x102));
        assert!(!snapshot.services[0].pmt_parsed);
    }

    #[test]
    fn pat_replacement_admission_accounts_for_only_retired_pmts() {
        let initial_pat = section_with_crc(vec![0, 0xb0, 13, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        let now = std::time::Instant::now();
        for (primary_pid, expected) in [(2, (20, 1)), (0, (41, 2))] {
            let mut collector = ServiceDiscoveryCollector::default();
            assert!(collector.push_section_at(0, &initial_pat, now));
            assert!(collector.push_section_at(0x100, &pmt, now));
            assert_eq!(collector.section_storage(), (37, 2));
            let replacement = section_with_crc(vec![
                0,
                0xb0,
                17,
                0,
                0x11,
                0xc3,
                0,
                0,
                0,
                1,
                0xe1,
                primary_pid,
                0,
                2,
                0xe1,
                3,
            ]);
            assert_eq!(
                collector.admits_section_at(0, &replacement, now, (37, 2)),
                primary_pid == 2,
            );
            assert!(collector.admits_section_at(0, &replacement, now, expected));
            assert!(!collector.admits_section_at(
                0,
                &replacement,
                now,
                (expected.0 - 1, expected.1),
            ));
            assert!(!collector.admits_section_at(
                0,
                &replacement,
                now,
                (expected.0, expected.1 - 1),
            ));
            assert!(collector.push_section_at(0, &replacement, now));
            assert_eq!(collector.section_storage(), expected);
        }
    }

    #[test]
    fn pat_replacement_keeps_other_transport_pmt_evidence_and_storage() {
        let now = std::time::Instant::now();
        let pat = |tsid: u16, version: u8, pairs: &[(u8, u8)]| {
            let [hi, lo] = tsid.to_be_bytes();
            let mut data = vec![0, 0xb0, 0, hi, lo, 0xc1 | version << 1, 0, 0];
            for &(sid, pid) in pairs {
                data.extend([0, sid, 0xe1, pid]);
            }
            data[2] = (data.len() + 1) as u8;
            section_with_crc(data)
        };
        let pmt = |sid: u8, version: u8, malformed_ca: bool| {
            let mut data = vec![
                2,
                0xb0,
                0x12,
                0,
                sid,
                0xc1 | version << 1,
                0,
                0,
                0xe1,
                sid,
                0xf0,
                0,
                0x1b,
                0xe1,
                sid,
                0xf0,
                0,
            ];
            if malformed_ca {
                data[2] += 5;
                data[11] = 5;
                data.splice(12..12, [9, 3, 0, 5, 0xe1]);
            }
            section_with_crc(data)
        };
        let sdt = |tsid: u16, sid| {
            let [hi, lo] = tsid.to_be_bytes();
            section_with_crc(vec![
                0x42, 0xf0, 0x18, hi, lo, 0xc1, 0, 0, hi, lo, 0xff, 0, sid, 0xfc, 0xe0, 7, 0x48, 5,
                1, 0, 2, b'T', b'1',
            ])
        };
        for (a, b) in [(0x7fe0, 0x7fe1), (0x7fe1, 0x7fe0)] {
            for malformed_ca in [false, true] {
                let mut collector = ServiceDiscoveryCollector::default();
                let a_current = pmt(1, 1, malformed_ca);
                let b_current = pmt(2, 1, false);
                assert!(collector.push_section_at(0, &pat(a, 0, &[(1, 1)]), now));
                assert!(collector.push_section_at(0, &pat(b, 0, &[(2, 2)]), now));
                assert!(collector.push_section_at(0x11, &sdt(a, 1), now));
                assert!(collector.push_section_at(0x11, &sdt(b, 2), now));
                assert!(collector.push_section_at(0x101, &a_current, now));
                assert!(collector.push_section_at(0x102, &b_current, now));
                let storage = collector.section_storage();
                let revised_b = pat(b, 1, &[(2, 2), (3, 3)]);
                let expected = (storage.0 + 4, storage.1);
                assert!(collector.admits_section_at(0, &revised_b, now, expected));
                assert!(!collector.admits_section_at(
                    0,
                    &revised_b,
                    now,
                    (expected.0 - 1, expected.1)
                ));
                assert!(collector.push_section_at(0, &revised_b, now));
                assert_eq!(collector.section_storage(), expected);
                assert_eq!(collector.engine.pat_programs.get(&(a, 1)), Some(&0x101));
                assert!(collector.has_complete_pmt_section(0x101, 1, &a_current));
                let snapshot = collector.state().snapshot;
                let unaffected = snapshot
                    .services
                    .iter()
                    .find(|service| service.transport_stream_id == a && service.service_id == 1)
                    .unwrap();
                assert_eq!(unaffected.pmt_pid, Some(0x101));
                assert!(unaffected.pmt_parsed);
                assert_eq!(unaffected.pcr_pid, Some(0x101));
                assert_eq!(
                    collector
                        .state()
                        .snapshot
                        .malformed_ca_descriptor_diagnostics
                        .len(),
                    usize::from(malformed_ca)
                );
                // AのPATも対応不変で改版した後に旧PMTを受理してはならない。
                assert!(collector.push_section_at(0, &pat(a, 1, &[(1, 1)]), now));
                assert!(!collector.push_section_at(0x101, &pmt(1, 0, false), now));
                assert!(collector.push_section_at(0, &pat(a, 2, &[(1, 4)]), now));
                assert!(collector
                    .state()
                    .snapshot
                    .malformed_ca_descriptor_diagnostics
                    .is_empty());
                assert!(collector.has_complete_pmt_section(0x102, 2, &b_current));

                // trackerはSID/PID共有。片方のPATから外れても他方が所有する証拠・診断を保持する。
                let mut shared = ServiceDiscoveryCollector::default();
                assert!(shared.push_section_at(0, &pat(a, 0, &[(1, 1)]), now));
                assert!(shared.push_section_at(0, &pat(b, 0, &[(1, 1)]), now));
                assert!(shared.push_section_at(0x101, &a_current, now));
                assert!(shared.push_section_at(0, &pat(b, 1, &[(1, 2)]), now));
                assert!(shared.has_complete_pmt_section(0x101, 1, &a_current));
                assert_eq!(
                    shared
                        .state()
                        .snapshot
                        .malformed_ca_descriptor_diagnostics
                        .len(),
                    usize::from(malformed_ca)
                );
                assert!(shared.push_section_at(0, &pat(a, 1, &[(1, 3)]), now));
                assert!(!shared.has_complete_pmt_section(0x101, 1, &a_current));
                assert!(shared
                    .state()
                    .snapshot
                    .malformed_ca_descriptor_diagnostics
                    .is_empty());
            }
        }
    }

    #[test]
    fn complete_pat_rejects_ambiguous_and_null_pmt_pids() {
        let pat = |version, pids: &[u16]| {
            let mut bytes = vec![0, 0xb0, 0, 0, 0x11, version, 0, 0, 0, 0, 0xe0, 0x10];
            for &pid in pids {
                let [high, low] = pid.to_be_bytes();
                bytes.extend([0, 1, 0xe0 | high, low]);
            }
            bytes[2] = (bytes.len() + 1) as u8;
            section_with_crc(bytes)
        };
        for profile in [
            DiscoveryProfile::IsdbT,
            DiscoveryProfile::Bs,
            DiscoveryProfile::Cs110,
        ] {
            for bad in [&[0x100, 0x103][..], &[0x103, 0x100], &[0x1fff]] {
                let mut collector = ServiceDiscoveryCollector::default();
                collector.set_discovery_profile(profile);
                for (version, pids, expected) in [
                    (0xc1, &[0x120][..], Some(0x120)),
                    (0xc3, bad, None),
                    (0xc5, &[0x100][..], Some(0x100)),
                ] {
                    let section = pat(version, pids);
                    assert!(collector.push_section_at(0, &section, std::time::Instant::now()));
                    assert_eq!(
                        collector.pmt_pid_from_current_pat(0x11, 1, &section),
                        super::CurrentPatPmtPid::Current { pid: expected },
                    );
                }
            }
        }
    }

    #[test]
    fn corrected_pmt_retires_malformed_ca_before_sdt_membership() {
        let pat = section_with_crc(vec![0, 0xb0, 13, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let clean = section_with_crc(vec![
            2, 0xb0, 0x12, 0, 1, 0xc3, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        for (count_index, insert_at) in [(11, 12), (16, 17)] {
            let mut broken = clean[..clean.len() - 4].to_vec();
            broken[5] = 0xc1;
            broken[2] += 5;
            broken[count_index] = 5;
            broken.splice(insert_at..insert_at, [9, 3, 0, 5, 0xe1]);
            let mut collector = ServiceDiscoveryCollector::default();
            collector.push_section(0, &pat);
            collector.push_section(0x100, &section_with_crc(broken));
            assert_eq!(
                collector
                    .state()
                    .snapshot
                    .malformed_ca_descriptor_diagnostics
                    .len(),
                1
            );
            collector.push_section(0x100, &clean);
            assert!(collector
                .state()
                .snapshot
                .malformed_ca_descriptor_diagnostics
                .is_empty());
        }
    }

    #[test]
    fn pmt_arriving_before_sdt_is_applied_later() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00, 0x1b, 0xe1,
            0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let mut eng = ServiceDiscoveryEngine::default();
        eng.push_section(0x0000, &pat);
        eng.push_section(0x0100, &pmt);
        eng.push_section(0x0011, &sdt);
        let snap = eng.snapshot();
        assert_eq!(snap.services.len(), 1);
        assert_eq!(snap.services[0].pcr_pid, Some(0x0101));
        assert_eq!(snap.services[0].streams.len(), 2);
    }

    #[test]
    fn sdt_lossy_service_name_diagnostic_is_retained_with_input_prefix() {
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x19, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x08, 0x48, 0x06, 0x01, 0x00, 0x03, 0x1b, b'$', b'X',
        ]);
        let mut engine = ServiceDiscoveryEngine::default();
        engine.push_section(0x0011, &sdt);
        let snapshot = engine.snapshot();
        let service = snapshot.services.first().expect("SDT service");
        assert_eq!(service.service_name.as_deref(), Some("�"));
        assert!(service.text_decode_diagnostics.iter().any(|diagnostic| {
            diagnostic.message.contains("field=serviceName")
                && diagnostic.message.contains("replacement_count=1")
                && diagnostic.message.contains("input_prefix_hex:1b2458")
        }));
    }

    fn sdt_with_service_names(
        onid: u16,
        version: u8,
        service_type: u8,
        provider: &[u8],
        name: &[u8],
    ) -> Vec<u8> {
        let mut descriptor = vec![
            0x48,
            (3 + provider.len() + name.len()) as u8,
            service_type,
            provider.len() as u8,
        ];
        descriptor.extend(provider);
        descriptor.push(name.len() as u8);
        descriptor.extend(name);
        sdt_with_service_descriptor(onid, version, &descriptor)
    }

    fn sdt_with_service_descriptor(onid: u16, version: u8, descriptor: &[u8]) -> Vec<u8> {
        let mut body = vec![0x42, 0xf0, 0, 0, 0x11, 0xc1 | (version << 1), 0, 0];
        body.extend(onid.to_be_bytes());
        body.extend([0, 0, 1, 0xfc, 0xe0, descriptor.len() as u8]);
        body.extend(descriptor);
        body.extend_from_slice(b"\x00\x02\xfc\xe0\x07\x48\x05\x01\x00\x02?M");
        body[2] = (body.len() + 1) as u8;
        section_with_crc(body)
    }

    #[test]
    fn sdt_names_follow_their_network_limits_without_losing_other_services() {
        let valid = b"?M".repeat(10);
        let mut oversized = valid.clone();
        oversized.push(0xf4);
        let expected = "人".repeat(10);
        for onid in [0x0004, 0x0006, 0x0007, 0x7fe0] {
            for (provider, name) in [
                (valid.as_slice(), valid.as_slice()),
                (oversized.as_slice(), valid.as_slice()),
                (valid.as_slice(), oversized.as_slice()),
                (&b"\xf4"[..], valid.as_slice()),
            ] {
                let mut collector = ServiceDiscoveryCollector::default();
                collector.push_section(0x0011, &sdt_with_service_names(onid, 0, 1, provider, name));
                let snapshot = collector.state().snapshot;
                assert_eq!(snapshot.services.len(), 2);
                let service = snapshot
                    .services
                    .iter()
                    .find(|service| service.service_id == 1)
                    .unwrap();
                let following = snapshot
                    .services
                    .iter()
                    .find(|service| service.service_id == 2)
                    .unwrap();
                let expected_name = (name.len() <= 20).then_some(expected.as_str());
                let expected_provider =
                    (onid != 0x7fe0 && provider.len() == 20).then_some(expected.as_str());
                if provider.len() == 1 && onid != 0x7fe0 {
                    assert_eq!(service.provider_name.as_deref(), Some("�"));
                    assert_eq!(service.text_decode_diagnostics.len(), 1);
                } else {
                    assert_eq!(service.provider_name.as_deref(), expected_provider);
                    assert!(service.text_decode_diagnostics.is_empty());
                }
                assert_eq!(service.service_name.as_deref(), expected_name);
                assert_eq!(service.service_type, Some(1));
                assert_eq!(following.service_name.as_deref(), Some("人"));
            }
        }
    }

    fn nit_with_transport_descriptors(onid: u16, descriptors: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x40, 0xb0, 0, 0, 1, 0xc1, 0, 0, 0xf0, 0, 0xf0, 0, 0, 0x11];
        bytes[3..5].copy_from_slice(&onid.to_be_bytes());
        bytes[11] = 6 + descriptors.len() as u8;
        bytes.extend(onid.to_be_bytes());
        bytes.extend([0xf0, descriptors.len() as u8]);
        bytes.extend(descriptors);
        bytes[2] = (bytes.len() + 1) as u8;
        section_with_crc(bytes)
    }

    // 同一subtable/versionの第1ループとTS項を別sectionに置く。
    fn split_nit_section(
        network: u16,
        version: u8,
        number: u8,
        last: u8,
        network_descriptors: &[u8],
        transport_descriptors: Option<&[u8]>,
    ) -> Vec<u8> {
        let [hi, lo] = network.to_be_bytes();
        let mut body = vec![
            0x40,
            0xf0,
            0,
            hi,
            lo,
            0xc1 | (version << 1),
            number,
            last,
            0xf0,
            network_descriptors.len() as u8,
        ];
        body.extend(network_descriptors);
        if let Some(descriptors) = transport_descriptors {
            body.extend([
                0xf0,
                6 + descriptors.len() as u8,
                hi,
                lo,
                hi,
                lo,
                0xf0,
                descriptors.len() as u8,
            ]);
            body.extend(descriptors);
        } else {
            body.extend([0xf0, 0]);
        }
        body[2] = (body.len() + 1) as u8;
        section_with_crc(body)
    }

    #[test]
    fn split_nit_retains_smd_syntax_reason_in_both_orders() {
        let n = 0x7fe0;
        let malformed = [0xfe, 1, 0];
        let ts = b"\x41\x03\0\x01\x01";
        for (prefix, expected_system, expected_diagnostic) in [
            (&[][..], None, Some("SMD_DESCRIPTOR_TOO_SHORT")),
            (&[0xfe, 2, 3, 0][..], None, Some("SMD_DESCRIPTOR_CONFLICT")),
        ] {
            let a = split_nit_section(n, 0, 0, 1, prefix, None);
            let b = split_nit_section(n, 0, 1, 1, &malformed, Some(ts));
            for pair in [[&a, &b], [&b, &a]] {
                let mut collector = ServiceDiscoveryCollector::default();
                collector.set_discovery_profile(DiscoveryProfile::IsdbT);
                for section in pair {
                    collector.push_section(0x10, section);
                }
                let state = collector.state();
                let smd = &state.snapshot.transports[0].system_management;
                assert_eq!(smd.broadcast_system, expected_system);
                assert_eq!(smd.diagnostic, expected_diagnostic);
                assert_eq!(state.snapshot.services[0].system_management, *smd);
            }
        }
    }

    #[test]
    fn malformed_network_descriptor_loop_retains_length_diagnostic() {
        let malformed = super::parse_system_management_descriptor(&[0x40, 5, 0x0e]);
        assert!(!malformed.descriptor_present);
        assert_eq!(malformed.diagnostic, Some("SMD_DESCRIPTOR_LENGTH_INVALID"));
        for valid in [&[][..], &[0xfe, 2, 3, 0][..]] {
            let parsed = super::parse_system_management_descriptor(valid);
            for first in [false, true] {
                let mut nit = super::NitServices::default();
                if first {
                    nit.observe_network_descriptors(valid, &parsed);
                    nit.observe_network_descriptors(&[0x40, 5, 0x0e], &malformed);
                } else {
                    nit.observe_network_descriptors(&[0x40, 5, 0x0e], &malformed);
                    nit.observe_network_descriptors(valid, &parsed);
                }
                let expected = if valid.is_empty() {
                    &malformed
                } else {
                    &parsed
                };
                assert_eq!(nit.system_management, *expected);
            }
        }
    }

    #[test]
    fn conflicting_smd_cannot_select_satellite_transport_name_or_diagnostic() {
        for (onid, expected_satellite) in [(0x7fe0, false), (4, true)] {
            for name in [&b"\x40\x02\x0eX"[..], &b"\x40\x03\x1b$X"[..]] {
                let mut ts = b"\x41\x03\0\x01\x01".to_vec();
                ts.extend(name);
                let first =
                    split_nit_section(onid, 0, 0, 1, b"\x40\x02\x0eN\xfe\x02\x03\0", Some(&ts));
                let second = split_nit_section(onid, 0, 1, 1, &[0xfe, 2, 2, 0], None);
                for pair in [[&first, &second], [&second, &first]] {
                    let mut collector = ServiceDiscoveryCollector::default();
                    for section in pair {
                        collector.push_section(0x10, section);
                    }
                    let snapshot = collector.state().snapshot;
                    let transport = &snapshot.transports[0];
                    assert_eq!(
                        transport.system_management.diagnostic,
                        Some("SMD_DESCRIPTOR_CONFLICT")
                    );
                    if expected_satellite {
                        assert_ne!(transport.network_name.as_deref(), Some("N"));
                    } else {
                        assert_eq!(transport.network_name.as_deref(), Some("N"));
                    }
                    assert_eq!(
                        transport.text_decode_diagnostics.len(),
                        usize::from(expected_satellite && name.len() == 5)
                    );
                    assert_eq!(snapshot.services[0].network_name, transport.network_name);
                }
            }
        }
    }

    #[test]
    fn split_satellite_transport_name_conflict_falls_back_until_new_version() {
        let n = 0x22;
        let network = b"\x40\x02\x0eN\xfe\x02\x02\0";
        let a = split_nit_section(n, 0, 0, 2, network, None);
        let x = b"\x40\x02\x0eX\x41\x03\0\x01\x01";
        let b = split_nit_section(n, 0, 1, 2, &[], Some(x));
        for (candidate, expected) in [
            (&b"\x40\x02\x0eY\x41\x03\0\x01\x01"[..], "N"),
            (&x[..], "X"),
        ] {
            let c = split_nit_section(n, 0, 2, 2, &[], Some(candidate));
            for sections in [[&a, &b, &c], [&a, &c, &b], [&c, &b, &a]] {
                let mut collector = ServiceDiscoveryCollector::default();
                for section in sections {
                    collector.push_section(0x10, section);
                }
                let snapshot = collector.state().snapshot;
                assert_eq!(
                    snapshot.transports[0].network_name.as_deref(),
                    Some(expected)
                );
                assert_eq!(snapshot.services[0].network_name.as_deref(), Some(expected));
                let next = split_nit_section(n, 1, 0, 0, network, Some(x));
                collector.push_section(0x10, &next);
                let snapshot = collector.state().snapshot;
                assert_eq!(snapshot.transports[0].network_name.as_deref(), Some("X"));
                assert_eq!(snapshot.services[0].network_name.as_deref(), Some("X"));
            }
        }
    }

    #[test]
    fn repeated_network_names_in_one_loop_use_same_conflict_rule() {
        let service = b"\x41\x03\0\x01\x01";
        let first_name = b"\x40\x02\x0eX";
        for (onid, identifier) in [(4, 2), (0x22, 2), (0x7fe0, 3)] {
            for second_loop in [false, true] {
                for candidate in [
                    &first_name[..],
                    &b"\x40\x02\x0eY"[..],
                    &b"\x40\x03\x1b$X"[..],
                ] {
                    for names in [
                        [first_name.as_slice(), candidate],
                        [candidate, first_name.as_slice()],
                    ] {
                        let smd = [0xfe, 2, identifier, 0];
                        let mut first = Vec::new();
                        let mut second = service.to_vec();
                        let mut later = smd.to_vec();
                        if second_loop {
                            later.extend(b"\x40\x02\x0eN");
                            second.extend(names.concat());
                        } else {
                            first.extend(names.concat());
                        }
                        let a = split_nit_section(onid, 0, 0, 1, &first, Some(&second));
                        let b = split_nit_section(onid, 0, 1, 1, &later, None);
                        for sections in [[&a, &b], [&b, &a]] {
                            let mut collector = ServiceDiscoveryCollector::default();
                            for section in sections {
                                collector.push_section(0x10, section);
                            }
                            let snapshot = collector.state().snapshot;
                            let expected =
                                if second_loop && (identifier == 3 || candidate != first_name) {
                                    Some("N")
                                } else if candidate == first_name {
                                    Some("X")
                                } else {
                                    None
                                };
                            assert_eq!(snapshot.transports[0].network_name.as_deref(), expected);
                            assert_eq!(snapshot.services[0].network_name.as_deref(), expected);
                            assert_eq!(
                                snapshot.transports[0].text_decode_diagnostics.len(),
                                usize::from(
                                    candidate.len() == 5 && (!second_loop || identifier == 2)
                                )
                            );
                            let next = split_nit_section(
                                onid,
                                1,
                                0,
                                0,
                                &[smd.as_slice(), first_name].concat(),
                                Some(service),
                            );
                            collector.push_section(0x10, &next);
                            let snapshot = collector.state().snapshot;
                            assert_eq!(snapshot.transports[0].network_name.as_deref(), Some("X"));
                            assert_eq!(snapshot.services[0].network_name.as_deref(), Some("X"));
                            assert!(snapshot.transports[0].text_decode_diagnostics.is_empty());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn split_nit_keeps_name_diagnostics_independent_of_selected_name() {
        let ts = b"\x41\x03\0\x01\x01";
        for (identifier, onid) in [(3, 0x7fe0), (2, 4), (2, 0x22)] {
            for second_loop in [false, true] {
                let first_name = b"\x40\x02\x0eN";
                let invalid_name = b"\x40\x03\x1b$X";
                let smd = [0xfe, 2, identifier, 0];
                let mut first_descriptors = smd.to_vec();
                let mut second_descriptors = Vec::new();
                let mut first_ts = ts.to_vec();
                let mut second_ts = ts.to_vec();
                if second_loop {
                    first_ts.extend(first_name);
                    second_ts.extend(invalid_name);
                } else {
                    first_descriptors.extend(first_name);
                    second_descriptors.extend(invalid_name);
                }
                let first = split_nit_section(onid, 0, 0, 1, &first_descriptors, Some(&first_ts));
                let second =
                    split_nit_section(onid, 0, 1, 1, &second_descriptors, Some(&second_ts));
                for pair in [[&first, &second], [&second, &first]] {
                    let mut collector = ServiceDiscoveryCollector::default();
                    for section in pair {
                        collector.push_section(0x10, section);
                    }
                    let snapshot = collector.state().snapshot;
                    let diagnostics = &snapshot.transports[0].text_decode_diagnostics;
                    assert_eq!(
                        diagnostics.len(),
                        usize::from(identifier == 2 || !second_loop)
                    );
                    let valid_network = [smd.as_slice(), first_name].concat();
                    let next = split_nit_section(onid, 1, 0, 0, &valid_network, Some(ts));
                    collector.push_section(0x10, &next);
                    assert!(collector.state().snapshot.transports[0]
                        .text_decode_diagnostics
                        .is_empty());
                }
            }
        }
    }

    #[test]
    fn split_nit_network_metadata_is_scoped_to_the_complete_current_subtable() {
        let network = 0x7fe0;
        let network_facts = b"\x40\x02\x0eN\xfe\x02\x03\0";
        let ts_facts = b"\xcd\x08\x01\x09\x0eA\x0f\x01\0\x01\x41\x03\0\x01\x01";
        let pat = section_with_crc(vec![0, 0xb0, 13, 0x7f, 0xe0, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x02, 0xe1, 1, 0xf0, 0,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x7f, 0xe0, 0xc1, 0, 0, 0x7f, 0xe0, 0, 0, 1, 0xfc, 0xe0, 7, 0x48, 5,
            1, 0, 2, b'?', b'M',
        ]);
        for (explicit_profile, reversed) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let mut collector = ServiceDiscoveryCollector::default();
            if explicit_profile {
                collector.set_discovery_profile(DiscoveryProfile::IsdbT);
            }
            collector.push_section(0, &pat);
            collector.push_section(0x100, &pmt);
            collector.push_section(0x11, &sdt);

            let check = |collector: &ServiceDiscoveryCollector, name, smd, diagnostic| {
                let state = collector.state();
                let service = state
                    .snapshot
                    .services
                    .iter()
                    .find(|service| {
                        service.original_network_id == network && service.service_id == 1
                    })
                    .unwrap();
                let transport = state
                    .snapshot
                    .transports
                    .iter()
                    .find(|transport| {
                        transport.original_network_id == network
                            && transport.transport_stream_id == network
                    })
                    .unwrap();
                assert_eq!(service.network_name.as_deref(), name);
                assert_eq!(transport.network_name.as_deref(), name);
                assert_eq!(service.system_management.broadcast_system, smd);
                assert_eq!(transport.system_management, service.system_management);
                assert_eq!(service.system_management.diagnostic, diagnostic);
            };

            // 外部網の同じ版に有効なSMDがあっても、対象網の未完成・欠落は補わない。
            collector.push_section(
                0x10,
                &split_nit_section(
                    0x7fe1,
                    0,
                    0,
                    0,
                    b"\x40\x02\x0eX\xfe\x02\x02\0",
                    Some(ts_facts),
                ),
            );
            let first = split_nit_section(network, 0, 0, 1, network_facts, None);
            let second = split_nit_section(network, 0, 1, 1, &[], Some(ts_facts));
            let order = if reversed {
                [&second, &first]
            } else {
                [&first, &second]
            };
            collector.push_section(0x10, order[0]);
            check(&collector, None, None, None);
            collector.push_section(0x10, order[1]);
            check(
                &collector,
                Some("N"),
                Some(super::BroadcastSystem::IsdbT),
                None,
            );
            let ready = collector.state();
            let facts = ready
                .semantic_facts_by_service
                .iter()
                .find(|facts| facts.original_network_id == network)
                .unwrap();
            assert!(facts.missing_components.is_empty() && facts.pmt_parsed);
            assert_eq!(facts.service_type, Some(1));

            // 新版のTS項だけでは旧版の第1ループを再利用しない。
            collector.push_section(
                0x10,
                &split_nit_section(network, 1, 1, 1, &[], Some(ts_facts)),
            );
            check(&collector, None, None, None);
            collector.push_section(0x10, &split_nit_section(network, 1, 0, 1, &[], None));
            check(&collector, None, None, Some("SMD_DESCRIPTOR_MISSING"));

            // 同じSMDと名前の反復は許容し、互いに矛盾する場合は確定しない。
            for (version, repeated, expected_name, expected_system, diagnostic) in [
                (
                    2,
                    network_facts.as_slice(),
                    Some("N"),
                    Some(super::BroadcastSystem::IsdbT),
                    None,
                ),
                (
                    3,
                    b"\x40\x02\x0eX\xfe\x02\x02\0",
                    None,
                    None,
                    Some("SMD_DESCRIPTOR_CONFLICT"),
                ),
                (
                    4,
                    b"\x40\x02\x0eN\xfe\x01\x03",
                    Some("N"),
                    None,
                    Some("SMD_DESCRIPTOR_CONFLICT"),
                ),
            ] {
                let first = split_nit_section(network, version, 0, 1, network_facts, None);
                let second = split_nit_section(network, version, 1, 1, repeated, Some(ts_facts));
                let order = if reversed {
                    [&second, &first]
                } else {
                    [&first, &second]
                };
                collector.push_section(0x10, order[0]);
                collector.push_section(0x10, order[1]);
                check(&collector, expected_name, expected_system, diagnostic);
            }
        }
    }

    #[test]
    fn split_nit_uses_the_same_terrestrial_scope_for_all_sections() {
        let network = 0x7fe0u16;
        let [hi, lo] = network.to_be_bytes();
        let first_desc = b"\x41\x03\0\x01\x01\xfb\x02\0\x01";
        let extra_desc = b"\x41\x03\0\x01\xc0\x43\x0b\0\0\0\0\0\0\0\0\0\0\0";
        for (identifier, profile) in [
            (3, None),
            (3, Some(DiscoveryProfile::IsdbT)),
            (2, None),
            (2, Some(DiscoveryProfile::Bs)),
            (4, Some(DiscoveryProfile::Cs110)),
        ] {
            let terrestrial = identifier == 3;
            let first = split_nit_section(network, 0, 0, 1, &[0xfe, 2, identifier, 0], None);
            let mut second = split_nit_section(network, 0, 1, 1, &[], Some(first_desc));
            second.truncate(second.len() - 4);
            // 同一TSの余分な項は地上の先頭TSの種別・部分受信を変更してはならない。
            // 衛星では別TSの項を追加して、先頭以外の正当な所属を保持する。
            if terrestrial {
                second.extend([hi, lo, hi, lo, 0xf0, extra_desc.len() as u8]);
                second.extend(extra_desc);
            }
            second.extend([hi, lo + 1, hi, lo, 0xf0, 5, 0x41, 3, 0, 2, 1]);
            second[11] = (second.len() - 12) as u8;
            second[2] = (second.len() + 1) as u8;
            let second = section_with_crc(second);
            for order in [[&first, &second], [&second, &first]] {
                let mut collector = ServiceDiscoveryCollector::default();
                if let Some(profile) = profile {
                    collector.set_discovery_profile(profile);
                }
                for section in order {
                    collector.push_section(0x10, section);
                }
                let snapshot = collector.state().snapshot;
                assert_eq!(snapshot.transports.len(), if terrestrial { 1 } else { 2 });
                assert_eq!(snapshot.services.len(), if terrestrial { 1 } else { 2 });
                assert_eq!(snapshot.services[0].service_type, Some(1));
                assert_eq!(snapshot.services[0].partial_reception, terrestrial);
                assert_eq!(
                    snapshot.services[0].system_management.broadcast_system,
                    Some(match identifier {
                        3 => super::BroadcastSystem::IsdbT,
                        2 => super::BroadcastSystem::IsdbSBs,
                        _ => super::BroadcastSystem::IsdbS110Cs,
                    }),
                );
                if !terrestrial {
                    assert_eq!(snapshot.services[1].transport_stream_id, network + 1);
                    assert_eq!(snapshot.services[1].service_type, Some(1));
                    assert!(!snapshot.services[1].partial_reception);
                }
            }
        }
    }

    #[test]
    fn completed_terrestrial_nit_retires_only_out_of_scope_membership_and_keeps_pmt_bootstrap() {
        use std::time::{Duration, Instant};

        let network = 0x7fe0;
        let first = split_nit_section(network, 0, 0, 1, &[0xfe, 2, 3, 0], None);
        let transports = |version: u8| {
            let mut section =
                split_nit_section(network, version, 1, 1, &[], Some(b"\x41\x03\0\x01\x01"));
            section.truncate(section.len() - 4);
            section.extend([0x7f, 0xe0, 0x7f, 0xe0, 0xf0, 5, 0x41, 3, 0, 2, 1]);
            section.extend([0x7f, 0xe1, 0x7f, 0xe0, 0xf0, 5, 0x41, 3, 0, 3, 1]);
            section.extend([0x7f, 0xe2, 0x7f, 0xe0, 0xf0, 5, 0x41, 3, 0, 4, 1]);
            section[11] = (section.len() - 12) as u8;
            section[2] = (section.len() + 1) as u8;
            section_with_crc(section)
        };
        let pat = section_with_crc(vec![
            0, 0xb0, 17, 0x7f, 0xe0, 0xc1, 0, 0, 0, 1, 0xe1, 0, 0, 2, 0xe1, 1,
        ]);
        let pmt = |sid| {
            section_with_crc(vec![
                2, 0xb0, 0x12, 0, sid, 0xc1, 0, 0, 0xe1, 2, 0xf0, 0, 0x02, 0xe1, 2, 0xf0, 0,
            ])
        };
        let sdt_other = section_with_crc(vec![
            0x46, 0xf0, 0x18, 0x7f, 0xe1, 0xc1, 0, 0, 0x7f, 0xe0, 0, 0, 3, 0xfc, 0xe0, 7, 0x48, 5,
            1, 0, 2, b'?', b'M',
        ]);
        let mut bat = bat_with_services(1, 0, &[4], b"");
        bat.truncate(bat.len() - 4);
        bat[14..18].copy_from_slice(&[0x7f, 0xe2, 0x7f, 0xe0]);
        let bat = section_with_crc(bat);
        let now = Instant::now();
        for sdt_first in [false, true] {
            for bat_first in [false, true] {
                let mut collector = ServiceDiscoveryCollector::default();
                for (pid, section) in [(0, &pat), (0x100, &pmt(1)), (0x101, &pmt(2))] {
                    assert!(collector.push_section_at(pid, section, now));
                }
                if sdt_first {
                    assert!(collector.push_section_at(0x11, &sdt_other, now));
                }
                if bat_first {
                    assert!(collector.push_section_at(0x11, &bat, now));
                }
                assert!(collector.push_section_at(0x10, &transports(0), now));
                let provisional = collector.state().snapshot;
                assert_eq!(provisional.pmt_pids_by_service.len(), 2);
                assert!(collector.push_section_at(0x10, &first, now));
                if !sdt_first {
                    assert!(collector.push_section_at(0x11, &sdt_other, now));
                }
                if !bat_first {
                    assert!(collector.push_section_at(0x11, &bat, now));
                }
                let check = |collector: &ServiceDiscoveryCollector| {
                    let snapshot = collector.state().snapshot;
                    assert_eq!(snapshot.pmt_pids_by_service.len(), 1);
                    assert_eq!(snapshot.pmt_pids_by_service[0].service_id, 1);
                    assert_eq!(collector.pmt_pids_for_section_filters(), [0x100, 0x101]);
                    assert_eq!(snapshot.transports.len(), 3);
                    for (transport, tsid, sid) in [
                        (&snapshot.transports[1], network + 1, 3),
                        (&snapshot.transports[2], network + 2, 4),
                    ] {
                        assert_eq!(transport.transport_stream_id, tsid);
                        assert_eq!(
                            transport.services.iter().copied().collect::<Vec<_>>(),
                            [sid]
                        );
                        assert_eq!(transport.system_management.broadcast_system, None);
                        assert!(transport.network_name.is_none());
                        assert!(transport.ts_name.is_none());
                    }
                    for tsid in [network + 1, network + 2] {
                        assert!(collector
                            .state()
                            .table_requirements
                            .iter()
                            .any(|status| status.component == TableComponent::SdtOther
                                && status.transport_stream_id == Some(tsid)));
                    }
                    assert_eq!(snapshot.services.len(), 3);
                    assert_eq!(snapshot.services[0].service_id, 1);
                    assert!(snapshot.services[0].pmt_parsed);
                    for (service, tsid, sid) in [
                        (&snapshot.services[1], network + 1, 3),
                        (&snapshot.services[2], network + 2, 4),
                    ] {
                        assert_eq!(service.transport_stream_id, tsid);
                        assert_eq!(service.service_id, sid);
                        assert_eq!(service.system_management.broadcast_system, None);
                    }
                };
                check(&collector);
                // 同版同番号の矛盾では完成根拠を失い、再取得時に既存trackerから正しく再投影する。
                let conflicting = split_nit_section(network, 0, 0, 1, &[0xfe, 2, 2, 0], None);
                assert!(!collector.push_section_at(0x10, &conflicting, now));
                assert!(!collector.nit_complete_for_transport(0x40, network, network));
                let later = now + Duration::from_secs(60);
                assert!(collector.push_section_at(0x10, &transports(0), later));
                assert!(collector.push_section_at(0x10, &first, later));
                check(&collector);
                // 新版の完成時にも仮の所属を再評価し、旧版の媒体を引き継がない。
                assert!(collector.push_section_at(0x10, &transports(1), later));
                assert!(!collector.nit_complete_for_transport(0x40, network, network));
                let new_first = split_nit_section(network, 1, 0, 1, &[0xfe, 2, 3, 0], None);
                assert!(collector.push_section_at(0x10, &new_first, later));
                check(&collector);
                let mut empty_bat = bat_with_services(1, 1, &[], b"");
                empty_bat.truncate(empty_bat.len() - 4);
                empty_bat[14..18].copy_from_slice(&[0x7f, 0xe2, 0x7f, 0xe0]);
                assert!(collector.push_section_at(0x11, &section_with_crc(empty_bat), later));
                let retired = collector.state().snapshot;
                assert!(retired
                    .transports
                    .iter()
                    .all(|ts| ts.transport_stream_id != network + 2));
                assert!(retired
                    .services
                    .iter()
                    .all(|service| service.service_id != 4));
            }
        }
    }

    #[test]
    fn terrestrial_nit_reprojection_preserves_updating_sdt_other_scope() {
        let pat = section_with_crc(vec![0, 0xb0, 13, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        let actual_nit = section_with_crc(vec![
            0x40, 0xf0, 0x18, 0, 4, 0xc1, 0, 0, 0xf0, 0, 0xf0, 0x0b, 0, 0x11, 0, 4, 0xf0, 5, 0x41,
            3, 0, 1, 1,
        ]);
        let sdt = |table: u8,
                   tsid: u16,
                   onid: u16,
                   version: u8,
                   number: u8,
                   last: u8,
                   sid: Option<u8>| {
            let [th, tl] = tsid.to_be_bytes();
            let [nh, nl] = onid.to_be_bytes();
            let mut body = vec![
                table,
                0xf0,
                0,
                th,
                tl,
                0xc1 | (version << 1),
                number,
                last,
                nh,
                nl,
                0xff,
            ];
            if let Some(sid) = sid {
                body.extend([0, sid, 0xfc, 0xe0, 7, 0x48, 5, 1, 0, 2, b'?', b'M']);
            }
            body[2] = (body.len() + 1) as u8;
            section_with_crc(body)
        };
        let actual_sdt = sdt(0x42, 0x11, 4, 0, 0, 0, Some(1));
        let other0 = sdt(0x46, 0x7fe0, 0x7fe0, 0, 0, 0, Some(2));
        let other1 = sdt(0x46, 0x7fe1, 0x7fe0, 0, 0, 0, Some(3));
        let empty_new = sdt(0x46, 0x7fe1, 0x7fe0, 1, 0, 1, None);
        let final_new = sdt(0x46, 0x7fe1, 0x7fe0, 1, 1, 1, Some(3));
        let mut first = split_nit_section(0x7fe0, 0, 0, 1, &[0xfe, 2, 3, 0], None);
        first.truncate(first.len() - 4);
        first[0] = 0x41;
        let first = section_with_crc(first);
        let mut second = split_nit_section(0x7fe0, 0, 1, 1, &[], Some(b"\x41\x03\0\x02\x01"));
        second.truncate(second.len() - 4);
        second[0] = 0x41;
        second.extend([0x7f, 0xe1, 0x7f, 0xe0, 0xf0, 5, 0x41, 3, 0, 3, 1]);
        second[11] = (second.len() - 12) as u8;
        second[2] = (second.len() + 1) as u8;
        let second = section_with_crc(second);
        for previously_observed in [false, true] {
            for empty_first in [false, true] {
                let mut collector = ServiceDiscoveryCollector::default();
                collector.set_discovery_profile(DiscoveryProfile::Bs);
                for (pid, section) in [
                    (0, &pat),
                    (0x100, &pmt),
                    (0x10, &actual_nit),
                    (0x11, &actual_sdt),
                    (0x11, &other0),
                ] {
                    collector.push_section(pid, section);
                }
                if previously_observed {
                    collector.push_section(0x11, &other1);
                }
                collector.push_section(0x10, &second);
                if empty_first {
                    collector.push_section(0x11, &empty_new);
                }
                collector.push_section(0x10, &first);
                if !empty_first {
                    collector.push_section(0x11, &empty_new);
                }
                let state = collector.state();
                assert!(
                    !state.is_complete(),
                    "previous={previously_observed} empty_first={empty_first}"
                );
                assert!(state.table_requirements.iter().any(|row| {
                    row.component == TableComponent::SdtOther
                        && row.original_network_id == Some(0x7fe0)
                        && row.transport_stream_id == Some(0x7fe1)
                        && row.required
                        && !row.complete
                }));
                assert!(state.snapshot.transports.iter().any(|ts| {
                    ts.original_network_id == 0x7fe0
                        && ts.transport_stream_id == 0x7fe1
                        && ts.services.is_empty()
                }));
                collector.push_section(0x11, &final_new);
                assert!(
                    collector.state().is_complete(),
                    "previous={previously_observed} empty_first={empty_first}"
                );
            }
        }
    }

    #[test]
    fn empty_sdt_observes_transport_without_inventing_services() {
        let now = std::time::Instant::now();
        for table_id in [0x42, 0x46] {
            let make = |version: u8, number, last| {
                section_with_crc(vec![
                    table_id,
                    0xf0,
                    0x0c,
                    0,
                    0x11,
                    0xc1 | (version << 1),
                    number,
                    last,
                    0,
                    4,
                    0xff,
                ])
            };
            let first = make(1, 0, 1);
            let mut malformed = first[..first.len() - 4].to_vec();
            malformed[2] = 0x0d;
            malformed.push(0);
            let malformed = section_with_crc(malformed);
            let mut collector = ServiceDiscoveryCollector::default();
            assert!(!collector.push_section_at(0x11, &malformed, now));
            assert!(collector.state().snapshot.transports.is_empty());
            assert!(collector.push_section_at(0x11, &first, now));
            assert!(!collector.push_section_at(0x11, &first, now));
            assert!(!collector.push_section_at(0x11, &make(0, 0, 0), now));
            let state = collector.state();
            assert_eq!(state.snapshot.transports.len(), 1);
            let transport = &state.snapshot.transports[0];
            assert_eq!(
                (transport.transport_stream_id, transport.original_network_id),
                (0x11, 4)
            );
            assert!(transport.services.is_empty());
            assert!(state.snapshot.services.is_empty());
            assert!(!collector.table_complete_for_extension_scope(0x11, table_id, 0x11, 4));
            assert!(collector.push_section_at(0x11, &make(1, 1, 1), now));
            assert!(collector.table_complete_for_extension_scope(0x11, table_id, 0x11, 4));
            assert!(collector.state().snapshot.services.is_empty());
        }
    }

    #[test]
    fn split_nit_preserves_satellite_transport_network_name_precedence() {
        for (identifier, expected) in [(2, "X"), (3, "N")] {
            let network = 0x22;
            let first = split_nit_section(
                network,
                0,
                0,
                1,
                &[0x40, 2, 0x0e, b'N', 0xfe, 2, identifier, 0],
                None,
            );
            let second = split_nit_section(
                network,
                0,
                1,
                1,
                &[],
                Some(b"\x40\x02\x0eX\x41\x03\0\x01\x01"),
            );
            for sections in [[&first, &second], [&second, &first]] {
                let mut collector = ServiceDiscoveryCollector::default();
                for section in sections {
                    collector.push_section(0x10, section);
                }
                let snapshot = collector.state().snapshot;
                assert_eq!(
                    snapshot.transports[0].network_name.as_deref(),
                    Some(expected)
                );
                assert_eq!(snapshot.services[0].network_name.as_deref(), Some(expected));
            }
        }
    }

    #[test]
    fn only_complete_applicable_si_can_set_service_kind_or_withdraw_membership() {
        let revise = |mut bytes: Vec<u8>, f: fn(&mut Vec<u8>)| {
            bytes.truncate(bytes.len() - 4);
            f(&mut bytes);
            bytes[2] = (bytes.len() + 1) as u8;
            section_with_crc(bytes)
        };
        for onid in [4, 0x7fe0] {
            let sdt = sdt_with_service_names(onid, 0, 1, b"", b"?M");
            let nit = nit_with_transport_descriptors(onid, b"\x41\x03\x00\x01\xc0");
            let wrong_network = revise(nit.clone(), |bytes| bytes[4] ^= 1);
            let partial = revise(nit.clone(), |bytes| bytes[7] = 1);
            let malformed = revise(nit.clone(), |bytes| bytes.push(0xff));
            let invalid_list = nit_with_transport_descriptors(onid, b"\x41\x04\x00\x01\xc0\x00");
            let omitted = revise(
                nit_with_transport_descriptors(onid, b"\x41\x03\x00\x02\x01\xfb\x02\x00\x01"),
                |bytes| bytes[5] = 0xc3,
            );
            let mut collector = ServiceDiscoveryCollector::default();
            let kind = |collector: &ServiceDiscoveryCollector| {
                collector.state().snapshot.services[0].service_type
            };
            collector.push_section(0x11, &sdt);
            assert_eq!(kind(&collector), Some(1));
            for ignored in [wrong_network, malformed] {
                collector.push_section(0x10, &ignored);
                assert_eq!(kind(&collector), Some(1));
            }
            collector.push_section(0x10, &partial);
            assert_eq!(kind(&collector), Some(1));
            collector.push_section(0x10, &nit);
            assert_eq!(kind(&collector), Some(1));
            let complete = revise(nit, |bytes| bytes[5] = 0xc3);
            collector.push_section(0x10, &complete);
            assert_eq!(kind(&collector), Some(0xc0));
            collector.push_section(0x10, &omitted);
            assert_eq!(kind(&collector), Some(1));
            let omitted = revise(omitted, |bytes| bytes[5] = 0xc5);
            collector.push_section(0x10, &omitted);
            assert_eq!(kind(&collector), None);
            let restored = revise(invalid_list, |bytes| bytes[5] = 0xc7);
            collector.push_section(0x10, &restored);
            assert_eq!(kind(&collector), Some(1));
        }
    }

    #[test]
    fn other_sdt_type_only_applies_to_a_different_transport_and_expires() {
        let mut other = sdt_with_service_names(4, 0, 1, b"", b"?M");
        other.truncate(other.len() - 4);
        other[0] = 0x46;
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x11, &section_with_crc(other.clone()));
        assert_eq!(collector.state().snapshot.services[0].service_type, Some(1));
        collector.push_section(
            0,
            &section_with_crc(vec![0, 0xb0, 13, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]),
        );
        assert_eq!(collector.state().snapshot.services[0].service_type, None);
        other[4] = 0x12;
        collector.push_section(0x11, &section_with_crc(other.clone()));
        assert_eq!(
            collector
                .state()
                .snapshot
                .services
                .iter()
                .find(|s| s.transport_stream_id == 0x12)
                .unwrap()
                .service_type,
            Some(1)
        );
        other[5] = 0xc3;
        other[18] = 2;
        collector.push_section(0x11, &section_with_crc(other));
        assert_eq!(
            collector
                .state()
                .snapshot
                .services
                .iter()
                .find(|s| s.transport_stream_id == 0x12)
                .unwrap()
                .service_type,
            Some(2)
        );
    }

    #[test]
    fn duplicate_service_types_agree_or_fall_back_and_partial_reception_is_terrestrial() {
        for onid in [4, 0x7fe0] {
            let sdt = sdt_with_service_names(onid, 0, 1, b"", b"?M");
            for (entries, expected) in [([0x01, 0xc0], 1), ([0xc0, 0x01], 1), ([0xc0, 0xc0], 0xc0)]
            {
                let nit = nit_with_transport_descriptors(
                    onid,
                    &[0x41, 6, 0, 1, entries[0], 0, 1, entries[1], 0xfb, 2, 0, 1],
                );
                let mut collector = ServiceDiscoveryCollector::default();
                collector.push_section(0x10, &nit);
                collector.push_section(0x11, &sdt);
                let state = collector.state();
                assert_eq!(state.snapshot.services[0].service_type, Some(expected));
                assert_eq!(state.snapshot.services[0].partial_reception, onid == 0x7fe0);

                let mut next = nit_with_transport_descriptors(onid, b"\x41\x03\x00\x01\xc0");
                next.truncate(next.len() - 4);
                next[5] = 0xc3;
                collector.push_section(0x10, &section_with_crc(next));
                assert_eq!(
                    collector.state().snapshot.services[0].service_type,
                    Some(0xc0)
                );
            }

            let sdt = sdt_with_service_descriptor(
                onid,
                0,
                b"\x48\x05\x01\x00\x02?M\x48\x05\xc0\x00\x02?M",
            );
            let mut collector = ServiceDiscoveryCollector::default();
            collector.push_section(0x11, &sdt);
            assert_eq!(collector.state().snapshot.services[0].service_type, None);
        }
    }

    #[test]
    fn satellite_delivery_or_broadcast_system_disables_partial_reception_with_an_unrecognized_onid()
    {
        for (delivery, identifier) in [
            (true, None),
            (false, Some(2)),
            (false, Some(4)),
            (false, Some(3)),
        ] {
            let mut descriptors = b"\x41\x03\x00\x01\xc0\xfb\x02\x00\x01".to_vec();
            if delivery {
                descriptors.extend([0x43, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            }
            let mut nit = nit_with_transport_descriptors(0x11, &descriptors);
            if let Some(identifier) = identifier {
                nit.truncate(nit.len() - 4);
                nit[9] = 4;
                nit.splice(10..10, [0xfe, 2, identifier, 0]);
                nit[2] = (nit.len() + 1) as u8;
                nit = section_with_crc(nit);
            }
            let mut collector = ServiceDiscoveryCollector::default();
            collector.push_section(0x10, &nit);
            let snapshot = collector.state().snapshot;
            assert_eq!(snapshot.services[0].service_type, Some(0xc0));
            assert_eq!(
                snapshot.services[0].partial_reception,
                identifier == Some(3)
            );
        }
    }

    fn with_nit_network_descriptors(
        mut nit: Vec<u8>,
        network_id: u16,
        descriptors: &[u8],
    ) -> Vec<u8> {
        nit.truncate(nit.len() - 4);
        nit[3..5].copy_from_slice(&network_id.to_be_bytes());
        nit[9] = descriptors.len() as u8;
        nit.splice(10..10, descriptors.iter().copied());
        nit[2] = (nit.len() + 1) as u8;
        section_with_crc(nit)
    }

    #[test]
    fn satellite_evidence_suppresses_partial_services_across_nit_sections() {
        let onid = 0x11;
        let with_numbers = |mut section: Vec<u8>, number, last, version: u8| {
            section.truncate(section.len() - 4);
            section[5] = 0xc1 | (version << 1);
            section[6] = number;
            section[7] = last;
            section_with_crc(section)
        };
        let partial = with_numbers(
            nit_with_transport_descriptors(onid, b"\x41\x03\0\x01\xc0\xfb\x04\0\x01\0\x02"),
            1,
            1,
            0,
        );
        let pat = section_with_crc(vec![
            0, 0xb0, 17, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0, 0, 2, 0xe1, 1,
        ]);
        for (identifier, delivery) in [
            (Some(2), false),
            (Some(4), false),
            (None, true),
            (Some(3), false),
        ] {
            let descriptors: &[u8] = if delivery {
                &[0x43, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
            } else {
                &[]
            };
            let mut first = nit_with_transport_descriptors(onid, descriptors);
            if let Some(identifier) = identifier {
                first = with_nit_network_descriptors(first, onid, &[0xfe, 2, identifier, 0]);
            }
            let first = with_numbers(first, 0, 1, 0);
            let terrestrial = identifier == Some(3);
            for sections in [[&first, &partial], [&partial, &first]] {
                let mut collector = ServiceDiscoveryCollector::default();
                collector.push_section(0, &pat);
                for section in sections {
                    assert!(collector.push_section_at(0x10, section, std::time::Instant::now()));
                }
                let snapshot = collector.state().snapshot;
                assert_eq!(snapshot.services[0].service_type, Some(0xc0));
                assert_eq!(snapshot.services[0].partial_reception, terrestrial);
                assert_eq!(snapshot.services.len(), if terrestrial { 2 } else { 1 });
                assert_eq!(
                    snapshot.pmt_pids_by_service.len(),
                    if terrestrial { 2 } else { 1 }
                );
                assert_eq!(collector.pmt_pids_for_section_filters(), [0x100, 0x101]);
                collector.push_section(0x10, &with_numbers(partial.clone(), 0, 0, 1));
                assert!(collector.state().snapshot.services[0].partial_reception);
            }
        }
    }

    #[test]
    fn terrestrial_nit_metadata_does_not_confirm_unlisted_services() {
        let onid = 0x7fe0;
        let mut sdt = sdt_with_service_names(onid, 0, 1, b"", b"?M");
        sdt.truncate(sdt.len() - 4);
        sdt[3..5].copy_from_slice(&onid.to_be_bytes());
        let sdt = section_with_crc(sdt);
        let wrong = with_nit_network_descriptors(
            nit_with_transport_descriptors(onid, b"\x41\x03\x00\x01\xc0\xfb\x02\x00\x01"),
            0x7ff0,
            b"\x40\x02\x0eX\xfe\x02\x02\x00",
        );
        for (list, expected) in [
            (b"".as_slice(), None),
            (b"\x41\x04\x00\x01\xc0\x00", None),
            (b"\x41\x05\x00\x01\xc0\x00\x00", None),
            (b"\x41\x03\x00\x02\x01", None),
            (b"\x41\x03\x00\x01\xff", Some(1)),
        ] {
            let descriptors = [
                b"\xcd\x08\x01\x09\x0eA\x0f\x01\x00\x01\xfb\x02\x00\x01".as_slice(),
                list,
            ]
            .concat();
            let mut ts = nit_with_transport_descriptors(onid, &descriptors);
            ts[12..14].copy_from_slice(&onid.to_be_bytes());
            for (network_descriptors, system) in [
                (
                    b"\x40\x02\x0eN\xfe\x02\x03\x00".as_slice(),
                    Some(super::BroadcastSystem::IsdbT),
                ),
                (b"\x40\x02\x0eN".as_slice(), None),
                (b"\x40\x02\x0eN\xfe\x01\x03".as_slice(), None),
                (b"\x40\x02\x0eN\xfe\x02\x3f\x00".as_slice(), None),
            ] {
                let correct = with_nit_network_descriptors(ts.clone(), onid, network_descriptors);
                for inputs in [
                    [(0x10, &wrong), (0x10, &correct), (0x11, &sdt)],
                    [(0x11, &sdt), (0x10, &correct), (0x10, &wrong)],
                ] {
                    let mut collector = ServiceDiscoveryCollector::default();
                    if system.is_none() {
                        collector.set_discovery_profile(DiscoveryProfile::IsdbT);
                    }
                    for (pid, section) in inputs {
                        collector.push_section(pid, section);
                    }
                    let state = collector.state();
                    let service = &state.snapshot.services[0];
                    assert_eq!(service.service_type, expected);
                    assert_eq!(service.system_management.broadcast_system, system);
                    assert_eq!(service.network_name.as_deref(), Some("N"));
                    assert_eq!(service.ts_name.as_deref(), Some("A"));
                    assert_eq!(service.remote_control_key_id, Some(1));
                    assert!(service.partial_reception);
                }
            }
        }
    }

    #[test]
    fn terrestrial_nit_uses_the_first_ts_entry_and_satellite_keeps_multiple_ts() {
        let nit = |onid, identifier, entries: &[(u16, &[u8])]| {
            let mut bytes = nit_with_transport_descriptors(onid, b"");
            bytes.truncate(12);
            for &(tsid, descriptors) in entries {
                bytes.extend(tsid.to_be_bytes());
                bytes.extend(onid.to_be_bytes());
                bytes.extend([0xf0, descriptors.len() as u8]);
                bytes.extend(descriptors);
            }
            bytes[11] = (bytes.len() - 12) as u8;
            with_nit_network_descriptors(section_with_crc(bytes), onid, &[0xfe, 2, identifier, 0])
        };
        let onid = 0x7fe0;
        let mut sdt = sdt_with_service_names(onid, 0, 0xc0, b"", b"?M");
        sdt.truncate(sdt.len() - 4);
        sdt[3..5].copy_from_slice(&onid.to_be_bytes());
        let sdt = section_with_crc(sdt);
        let first = b"\x41\x03\x00\x01\x01\xfb\x02\x00\x01";
        let later = b"\x41\x03\x00\x01\xc0\x43\x0b\0\0\0\0\0\0\0\0\0\0\0";
        let clean = nit(onid, 3, &[(onid, first)]);
        let extra = nit(onid, 3, &[(onid, first), (onid, later), (onid, first)]);
        for input in [&clean, &extra] {
            for order in [[(0x10, input), (0x11, &sdt)], [(0x11, &sdt), (0x10, input)]] {
                let mut collector = ServiceDiscoveryCollector::default();
                for (pid, section) in order {
                    collector.push_section(pid, section);
                }
                let state = collector.state();
                let service = &state.snapshot.services[0];
                assert_eq!(service.service_type, Some(1));
                assert!(service.partial_reception);
            }
        }
        let mut satellite = ServiceDiscoveryCollector::default();
        satellite.push_section(0x10, &nit(4, 2, &[(0x11, first), (0x12, later)]));
        let state = satellite.state();
        assert_eq!(
            state
                .snapshot
                .services
                .iter()
                .map(|service| (
                    service.transport_stream_id,
                    service.service_type,
                    service.partial_reception,
                ))
                .collect::<Vec<_>>(),
            [(0x11, Some(1), false), (0x12, Some(0xc0), false)]
        );
    }

    #[test]
    fn completed_sdt_membership_and_eit_flags_do_not_use_an_ambiguous_section_order() {
        let onid = 0x7fe0;
        let pat = section_with_crc(vec![0, 0xb0, 13, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let nit = nit_with_transport_descriptors(onid, b"\x41\x03\x00\x01\x01");
        let section = |number, last, version: u8, flags| {
            let mut section = sdt_with_service_names(onid, 0, 1, b"", b"?M");
            section.truncate(section.len() - 4);
            section[5] = 0xc1 | (version << 1);
            section[6] = number;
            section[7] = last;
            section[13] = flags;
            section_with_crc(section)
        };
        let first = section(0, 1, 0, 0xff);
        let second = section(1, 1, 0, 0xe0);
        for order in [[&first, &second], [&second, &first]] {
            let mut collector = ServiceDiscoveryCollector::default();
            collector.push_section(0, &pat);
            collector.push_section(0x10, &nit);
            for section in order {
                collector.push_section(0x11, section);
            }
            let (_, _, mut flags) = collector
                .confirmed_sdt_eit_flags(order[1])
                .expect("完成したSDT");
            assert!(!flags.any(|(sid, _)| sid == 1));
            drop(flags);
            let next = section(0, 0, 1, 0xe0);
            collector.push_section(0x11, &next);
            let (_, _, mut flags) = collector
                .confirmed_sdt_eit_flags(&next)
                .expect("正常な新版");
            assert!(flags.any(|(sid, flags)| sid == 1 && flags == 0));
            drop(flags);
            let empty =
                section_with_crc(vec![0x42, 0xf0, 12, 0, 0x11, 0xc5, 0, 0, 0x7f, 0xe0, 0xff]);
            collector.push_section(0x11, &empty);
            let state = collector.state();
            let service = state
                .semantic_facts_by_service
                .iter()
                .find(|service| service.service_id == 1)
                .unwrap();
            assert_eq!(service.service_type, Some(1));
            assert!(service.missing_components.contains(&"SDT"));
        }
    }

    #[test]
    fn completed_nit_medium_controls_type_selection_for_nit_and_sdt() {
        let onid = 0x11;
        for (system, delivery, satellite) in [
            (2, false, true),
            (4, false, true),
            (3, true, true),
            (3, false, false),
        ] {
            for (nit_kind, sdt_kind) in [(0xa8, 1), (0xff, 0xa8)] {
                let mut descriptors = vec![0x41, 3, 0, 1, nit_kind];
                if delivery {
                    descriptors.extend([0x43, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                }
                let nit = with_nit_network_descriptors(
                    nit_with_transport_descriptors(onid, &descriptors),
                    onid,
                    &[0xfe, 2, system, 0],
                );
                let sdt = sdt_with_service_names(onid, 0, sdt_kind, b"", b"?M");
                for order in [[(0x10, &nit), (0x11, &sdt)], [(0x11, &sdt), (0x10, &nit)]] {
                    let mut collector = ServiceDiscoveryCollector::default();
                    for (pid, section) in order {
                        collector.push_section(pid, section);
                    }
                    let service = &collector.state().snapshot.services[0];
                    let expected = if satellite {
                        Some(0xa8)
                    } else {
                        (sdt_kind == 1).then_some(1)
                    };
                    assert_eq!(service.service_type, expected);
                }
            }
        }
        let mut evidence = super::ServiceTypeEvidence::default();
        for kind in [1, 0xa8] {
            evidence.observe(kind);
        }
        assert_eq!(evidence.resolved(false), Some(1));
        assert_eq!(evidence.resolved(true), None);
    }

    #[test]
    fn completed_nit_medium_releases_satellite_sdt_names_and_diagnostics() {
        let pat = section_with_crc(vec![0, 0xb0, 13, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        let onid = 0x11;
        let make_nit = |system, delivery, service_type| {
            let mut descriptors = vec![0x41, 3, 0, 1, service_type];
            if delivery {
                descriptors.extend([0x43, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            }
            with_nit_network_descriptors(
                nit_with_transport_descriptors(onid, &descriptors),
                onid,
                &[0xfe, 2, system, 0],
            )
        };
        let check = |collector: &ServiceDiscoveryCollector,
                     satellite: bool,
                     nit_type,
                     name,
                     diagnostics| {
            let state = collector.state();
            let service = &state.snapshot.services[0];
            assert_eq!(service.service_type, nit_type);
            assert_eq!(service.service_name.as_deref(), name);
            assert_eq!(service.provider_name.as_deref(), satellite.then_some("P"));
            assert_eq!(service.text_decode_diagnostics.len(), diagnostics);
            let semantic = &state.semantic_facts_by_service[0];
            assert_eq!(semantic.name.as_deref(), name);
            assert!(semantic.missing_components.is_empty());
        };
        for (system, delivery, satellite) in [
            (2, true, true),
            (4, true, true),
            (3, true, true),
            (2, false, true),
            (4, false, true),
            (3, false, false),
        ] {
            for (value, first_name, had_diagnostic) in
                [(&b"\x0eA"[..], "A", false), (&b"\xf4"[..], "�", true)]
            {
                for nit_type in [1, 0xff] {
                    let nit = make_nit(system, delivery, nit_type);
                    let sdt = sdt_with_service_names(onid, 0, 0xa8, b"\x0eP", value);
                    for tables in [[(0x10, &nit), (0x11, &sdt)], [(0x11, &sdt), (0x10, &nit)]] {
                        let mut collector = ServiceDiscoveryCollector::default();
                        collector.push_section(0, &pat);
                        collector.push_section(0x100, &pmt);
                        for (pid, section) in tables {
                            collector.push_section(pid, section);
                        }
                        check(
                            &collector,
                            satellite,
                            if nit_type == 1 {
                                Some(1)
                            } else {
                                satellite.then_some(0xa8)
                            },
                            satellite.then_some(first_name),
                            usize::from(satellite && had_diagnostic),
                        );
                    }
                }
            }
        }

        let sdt = sdt_with_service_names(onid, 0, 0xa8, b"\x0eP", b"\xf4");
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0, &pat);
        collector.push_section(0x100, &pmt);
        collector.push_section(0x11, &sdt);
        collector.push_section(0x10, &make_nit(2, true, 1));
        check(&collector, true, Some(1), Some("�"), 1);
        let mut terrestrial = make_nit(3, false, 1);
        terrestrial.truncate(terrestrial.len() - 4);
        terrestrial[5] = 0xc3;
        collector.push_section(0x10, &section_with_crc(terrestrial));
        check(&collector, false, Some(1), None, 0);
        let mut satellite = make_nit(4, true, 1);
        satellite.truncate(satellite.len() - 4);
        satellite[5] = 0xc5;
        collector.push_section(0x10, &section_with_crc(satellite));
        check(&collector, true, Some(1), Some("�"), 1);
        let next_sdt = sdt_with_service_names(onid, 1, 1, b"", b"\x0eB");
        collector.push_section(0x11, &next_sdt);
        let state = collector.state();
        assert_eq!(
            state.snapshot.services[0].service_name.as_deref(),
            Some("B")
        );
        assert_eq!(
            state.snapshot.services[0].provider_name.as_deref(),
            Some("")
        );
        assert!(state.snapshot.services[0]
            .text_decode_diagnostics
            .is_empty());
    }

    #[test]
    fn conflicting_completed_smd_does_not_establish_satellite_service_attributes() {
        for onid in [0x11u16, 4] {
            for delivery in [false, true] {
                for name in [&b"\x0eA"[..], &b"\xf4"[..]] {
                    let mut descriptors = vec![0x41, 3, 0, 1, 0xa8];
                    if delivery {
                        descriptors.extend([0x43, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                    }
                    let a = split_nit_section(onid, 0, 0, 1, &[0xfe, 2, 2, 0], Some(&descriptors));
                    let b = split_nit_section(onid, 0, 1, 1, &[0xfe, 2, 3, 0], None);
                    let mut sdt = sdt_with_service_names(onid, 0, 0xa8, b"\x0eP", name);
                    sdt.truncate(sdt.len() - 4);
                    sdt[3..5].copy_from_slice(&onid.to_be_bytes());
                    let sdt = section_with_crc(sdt);
                    let satellite = onid == 4 || delivery;
                    let expected_name = if name.len() == 2 { "A" } else { "�" };
                    for inputs in [
                        [(0x10, &a), (0x10, &b), (0x11, &sdt)],
                        [(0x10, &b), (0x10, &a), (0x11, &sdt)],
                        [(0x11, &sdt), (0x10, &a), (0x10, &b)],
                        [(0x11, &sdt), (0x10, &b), (0x10, &a)],
                    ] {
                        let mut collector = ServiceDiscoveryCollector::default();
                        for (pid, section) in inputs {
                            collector.push_section(pid, section);
                        }
                        let snapshot = collector.state().snapshot;
                        let service = &snapshot.services[0];
                        assert_eq!(
                            service.system_management.diagnostic,
                            Some("SMD_DESCRIPTOR_CONFLICT")
                        );
                        assert_eq!(service.system_management.broadcast_system, None);
                        assert_eq!(service.service_type, satellite.then_some(0xa8));
                        assert_eq!(
                            service.service_name.as_deref(),
                            satellite.then_some(expected_name)
                        );
                        assert_eq!(service.provider_name.as_deref(), satellite.then_some("P"));
                        assert_eq!(
                            service.text_decode_diagnostics.len(),
                            usize::from(satellite && name.len() == 1)
                        );
                        let next =
                            split_nit_section(onid, 1, 0, 0, &[0xfe, 2, 4, 0], Some(&descriptors));
                        collector.push_section(0x10, &next);
                        let snapshot = collector.state().snapshot;
                        let service = &snapshot.services[0];
                        assert_eq!(service.service_type, Some(0xa8));
                        assert_eq!(service.service_name.as_deref(), Some(expected_name));
                        assert_eq!(service.provider_name.as_deref(), Some("P"));
                    }
                }
            }
        }
    }

    #[test]
    fn satellite_sdt_sending_evidence_ignores_terrestrial_layer_bits() {
        use super::DiscoveryProfile;
        for (profile, onid) in [(DiscoveryProfile::Bs, 4), (DiscoveryProfile::Cs110, 6)] {
            let sdt = |number, flags| {
                let mut section = sdt_with_service_names(onid, 0, 1, b"", b"?M");
                section.truncate(section.len() - 4);
                section[6] = number;
                section[7] = 1;
                section[13] = flags;
                section_with_crc(section)
            };
            for (first, next, expected) in [(0xfc, 0xe0, false), (0xff, 0xe3, true)] {
                let first = sdt(0, first);
                let next = sdt(1, next);
                for order in [[&first, &next], [&next, &first]] {
                    let mut collector = ServiceDiscoveryCollector::default();
                    collector.set_discovery_profile(profile);
                    for section in order {
                        collector.push_section(0x11, section);
                    }
                    let (_, _, mut flags) = collector.confirmed_sdt_eit_flags(order[1]).unwrap();
                    assert_eq!(
                        flags.find(|(sid, _)| *sid == 1).map(|(_, value)| value),
                        Some(if expected { 0x1f } else { 0x1c })
                    );
                    let state = collector.state();
                    let service = &state.semantic_facts_by_service[0];
                    assert_eq!(service.eit_present_following, Some(expected));
                    assert_eq!(service.eit_schedule, Some(expected));
                    assert_eq!(service.eit_layer_flags, None);
                }
            }
        }
    }

    #[test]
    fn invalid_sdt_service_type_does_not_replace_nit_type_or_decode_name() {
        for onid in [0x0004, 0x0006, 0x0007, 0x7fe0] {
            let nit = nit_with_transport_descriptors(onid, b"\x41\x03\x00\x01\x01");
            for (service_type, expected_name, diagnostics) in [(0xff, None, 0), (1, Some("�"), 1)]
            {
                let sdt = sdt_with_service_names(onid, 0, service_type, b"", b"\xf4");
                for inputs in [[(0x10, &nit), (0x11, &sdt)], [(0x11, &sdt), (0x10, &nit)]] {
                    let mut collector = ServiceDiscoveryCollector::default();
                    for (pid, section) in inputs {
                        collector.push_section(pid, section);
                    }
                    let snapshot = collector.state().snapshot;
                    assert_eq!(snapshot.services[0].service_type, Some(1));
                    assert_eq!(snapshot.services[0].service_name.as_deref(), expected_name);
                    assert_eq!(
                        snapshot.services[0].text_decode_diagnostics.len(),
                        diagnostics
                    );
                    assert_eq!(snapshot.services[1].service_name.as_deref(), Some("人"));
                }
            }
            for (nit_type, sdt_type, expected) in [
                (0xff, 1, Some(1)),
                (0xff, 0xff, None),
                (0xaa, 0xaa, Some(0xaa)),
                (0xa8, 0xa8, (onid != 0x7fe0).then_some(0xa8)),
                (0xa8, 0xff, (onid != 0x7fe0).then_some(0xa8)),
                (0xc1, 0xc1, None),
            ] {
                let nit = nit_with_transport_descriptors(onid, &[0x41, 3, 0, 1, nit_type]);
                let sdt = sdt_with_service_names(onid, 0, sdt_type, b"", b"\xf4");
                for inputs in [[(0x10, &nit), (0x11, &sdt)], [(0x11, &sdt), (0x10, &nit)]] {
                    let mut collector = ServiceDiscoveryCollector::default();
                    for (pid, section) in inputs {
                        collector.push_section(pid, section);
                    }
                    let snapshot = collector.state().snapshot;
                    let service = &snapshot.services[0];
                    assert_eq!(service.service_type, expected);
                    assert_eq!(
                        service.service_name.as_deref(),
                        expected.filter(|_| sdt_type != 0xff).map(|_| "�")
                    );
                    assert_eq!(
                        service.text_decode_diagnostics.len(),
                        usize::from(sdt_type != 0xff && expected.is_some())
                    );
                }
            }

            for (descriptor, expected) in [
                (&b"\x48\x06\x02\x00\x02?M\xf4"[..], None),
                (&b"\x48\x05\x02\x00\x01\xf4\xa2"[..], None),
                (&b"\x48\x05\x02\x00\x02?M"[..], Some("人")),
            ] {
                let sdt = sdt_with_service_descriptor(onid, 0, descriptor);
                let mut collector = ServiceDiscoveryCollector::default();
                collector.push_section(0x10, &nit);
                collector.push_section(0x11, &sdt);
                let snapshot = collector.state().snapshot;
                assert_eq!(snapshot.services[0].service_type, Some(1));
                assert_eq!(snapshot.services[0].service_name.as_deref(), expected);
                assert!(snapshot.services[0].text_decode_diagnostics.is_empty());
                assert_eq!(snapshot.services[1].service_name.as_deref(), Some("人"));

                let mut sdt_only = ServiceDiscoveryCollector::default();
                sdt_only.push_section(0x11, &sdt);
                assert_eq!(
                    sdt_only.state().snapshot.services[0].service_type,
                    expected.map(|_| 2)
                );
            }
            let first = sdt_with_service_names(onid, 0, 2, b"", b"?M");
            let invalid = sdt_with_service_names(onid, 1, 0xff, b"", b"\xf4");
            for (inputs, expected) in [
                (vec![(0x10, &nit), (0x11, &first)], Some(1)),
                (vec![(0x11, &first), (0x10, &nit)], Some(1)),
                (vec![(0x11, &first)], None),
            ] {
                let mut collector = ServiceDiscoveryCollector::default();
                for (pid, section) in inputs {
                    collector.push_section(pid, section);
                }
                assert_eq!(
                    collector.state().snapshot.services[0].service_type,
                    expected.or(Some(2))
                );
                collector.push_section(0x11, &invalid);
                let snapshot = collector.state().snapshot;
                assert_eq!(snapshot.services[0].service_type, expected);
                assert!(snapshot.services[0].service_name.is_none());
                assert!(snapshot.services[0].text_decode_diagnostics.is_empty());
                if expected.is_some() {
                    collector.push_section(0x10, &nit);
                    assert_eq!(
                        collector.state().snapshot.services[0].service_type,
                        expected
                    );
                    let mut invalid_nit =
                        nit_with_transport_descriptors(onid, b"\x41\x03\x00\x01\xff");
                    invalid_nit.truncate(invalid_nit.len() - 4);
                    invalid_nit[5] = 0xc3;
                    collector.push_section(0x10, &section_with_crc(invalid_nit));
                    assert_eq!(collector.state().snapshot.services[0].service_type, None);
                }
            }
        }
    }

    #[test]
    fn nit_uses_name_and_key_only_when_transmission_types_fit() {
        for (descriptor, expected, key, diagnostics) in [
            (&b"\xcd\x03\x04\x04\xf4"[..], None, None, 0),
            (&b"\xcd\x04\x04\x08?M"[..], None, None, 0),
            (&b"\xcd\x03\x04\x05\xf4"[..], None, None, 0),
            (&b"\xcd\x07\x04\x05\xf4\x0f\x02\x00\x01"[..], None, None, 0),
            (&b"\xcd\x07\x04\x06\xf4\x0f\x01\x00\x01"[..], None, None, 0),
            (
                &b"\xcd\x07\x04\x05\xf4\x0f\x01\x00\x01"[..],
                Some("�"),
                Some(4),
                1,
            ),
            (
                &b"\xcd\x08\x04\x05\xf4\x0f\x01\x00\x01\xff"[..],
                Some("�"),
                Some(4),
                1,
            ),
            (
                &b"\xcd\x08\x04\x09?M\x0f\x01\x00\x01"[..],
                Some("人"),
                Some(4),
                0,
            ),
            (&b"\xcd\x03\x04\x09\xf4"[..], None, None, 0),
            (
                &b"\xcd\x0c\x04\x0a?M\x0f\x01\x00\x01\x6f\x01\x00\x02"[..],
                Some("人"),
                Some(4),
                0,
            ),
            (
                &b"\xcd\x10\x04\x0b?M\x0f\x01\x00\x01\x6f\x01\x00\x02\x8f\x01\x00\x03"[..],
                Some("人"),
                Some(4),
                0,
            ),
        ] {
            let descriptors = [descriptor, b"\x41\x03\x00\x01\x01"].concat();
            let mut collector = ServiceDiscoveryCollector::default();
            collector.push_section(0x10, &nit_with_transport_descriptors(0x7fe0, &descriptors));
            let snapshot = collector.state().snapshot;
            let transport = &snapshot.transports[0];
            let service = &snapshot.services[0];
            assert_eq!(transport.ts_name.as_deref(), expected);
            assert_eq!(transport.remote_control_key_id, key);
            assert_eq!(transport.text_decode_diagnostics.len(), diagnostics);
            assert_eq!(service.ts_name.as_deref(), expected);
            assert_eq!(service.remote_control_key_id, key);
            assert_eq!(service.service_type, Some(1));
        }
    }

    fn bat_with_services(bouquet_id: u8, version: u8, sids: &[u8], name: &[u8]) -> Vec<u8> {
        let mut bytes = vec![
            0x4a,
            0xf0,
            0,
            0,
            bouquet_id,
            0xc1 | (version << 1),
            0,
            0,
            0xf0,
            (name.len() + 2) as u8,
            0x47,
            name.len() as u8,
        ];
        bytes.extend(name);
        let list_length = 3 * sids.len() as u8;
        bytes.extend([
            0xf0,
            8 + list_length,
            0,
            0x11,
            0,
            4,
            0xf0,
            2 + list_length,
            0x41,
            list_length,
        ]);
        for sid in sids {
            bytes.extend([0, *sid, 1]);
        }
        bytes[2] = (bytes.len() + 1) as u8;
        section_with_crc(bytes)
    }

    #[test]
    fn bat_replacement_releases_only_retired_membership_and_keeps_pat_bootstrap() {
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x11, &bat_with_services(1, 0, &[1], b""));
        collector.push_section(0x11, &bat_with_services(2, 0, &[1], b"\x0eA"));
        assert_eq!(
            collector.state().snapshot.services[0]
                .bouquet_name
                .as_deref(),
            Some("A")
        );
        collector.push_section(0x11, &bat_with_services(1, 1, &[2], b""));
        collector.push_section(
            0,
            &section_with_crc(vec![0x00, 0xb0, 13, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]),
        );
        assert_eq!(
            collector.state().snapshot.pmt_pids_by_service[0].original_network_id,
            4
        );
        collector.push_section(0x11, &bat_with_services(2, 1, &[2], b""));
        let retired = collector.state();
        assert!(retired.snapshot.pmt_pids_by_service.is_empty());
        assert!(retired
            .snapshot
            .services
            .iter()
            .all(|service| service.service_id != 1));
        assert!(retired
            .table_requirements
            .iter()
            .all(|status| status.service_id != Some(1) || status.original_network_id.is_none()));
        assert_eq!(collector.pmt_pids_for_section_filters(), vec![0x100]);
        collector.push_section(0x11, &sdt_with_service_names(6, 0, 1, b"", b"\x0eA"));
        assert_eq!(
            collector.state().snapshot.pmt_pids_by_service[0].original_network_id,
            6
        );
    }

    #[test]
    fn terrestrial_nit_actual_for_another_network_cannot_claim_the_current_pmt() {
        let pat = section_with_crc(vec![0, 0xb0, 13, 0x7f, 0xe0, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        let mut sdt = sdt_with_service_names(0x7fe0, 0, 1, b"", b"\x0eA");
        sdt.truncate(sdt.len() - 4);
        sdt[3..5].copy_from_slice(&0x7fe0u16.to_be_bytes());
        let sdt = section_with_crc(sdt);
        let nit = |onid, network, version, smd: &[u8]| {
            let mut bytes = nit_with_transport_descriptors(onid, b"\x41\x03\x00\x01\x01");
            bytes.truncate(bytes.len() - 4);
            bytes[12..14].copy_from_slice(&0x7fe0u16.to_be_bytes());
            bytes[3..5].copy_from_slice(&u16::to_be_bytes(network));
            bytes[5] = version;
            bytes[9] = smd.len() as u8;
            bytes.splice(10..10, smd.iter().copied());
            bytes[2] = (bytes.len() + 1) as u8;
            section_with_crc(bytes)
        };
        let local = nit(0x7fe0, 0x7fe0, 0xc1, b"\xfe\x02\x03\x01");
        for smd in [b"".as_slice(), b"\xfe\x01\x03", b"\xfe\x02\x03\x01"] {
            let conflicting = nit(0x7fe1, 0x7fe1, 0xc1, smd);
            let sections = [
                (0, &pat),
                (0x100, &pmt),
                (0x11, &sdt),
                (0x10, &local),
                (0x10, &conflicting),
            ];
            for order in [
                sections,
                [
                    sections[4],
                    sections[3],
                    sections[2],
                    sections[0],
                    sections[1],
                ],
            ] {
                for reset in [false, true] {
                    let mut collector = ServiceDiscoveryCollector::default();
                    collector.set_discovery_profile(DiscoveryProfile::IsdbT);
                    if reset {
                        collector.reset_collection();
                    }
                    for (pid, section) in order {
                        collector.push_section(pid, section);
                    }
                    for version in [0xc1, 0xc3] {
                        // 別網を称しながら現TSへの所属を記述する改版でも、採用済みのSMDを消さない。
                        let same_transport = nit(0x7fe0, 0x7fe2, version, smd);
                        collector.push_section(0x10, &same_transport);
                    }
                    let state = collector.state();
                    assert_eq!(state.snapshot.pmt_pids_by_service.len(), 1);
                    assert_eq!(
                        state.snapshot.pmt_pids_by_service[0].original_network_id,
                        0x7fe0
                    );
                    let service = state
                        .semantic_facts_by_service
                        .iter()
                        .find(|service| service.service_id == 1)
                        .unwrap();
                    assert!(service.pmt_parsed && service.missing_components.is_empty());
                    assert_eq!(
                        service.system_management.broadcast_system,
                        Some(super::BroadcastSystem::IsdbT)
                    );
                }
            }
        }
    }

    #[test]
    fn nit_other_and_sdt_other_compete_for_pmt_until_an_actual_service_is_found() {
        let pat = section_with_crc(vec![0, 0xb0, 13, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        let revise = |mut section: Vec<u8>, table, version: u8| {
            section.truncate(section.len() - 4);
            section[0] = table;
            section[5] = 0xc1 | (version << 1);
            section_with_crc(section)
        };
        let list = b"\x41\x03\x00\x01\x01";
        let nit_other = revise(nit_with_transport_descriptors(4, list), 0x41, 0);
        let sdt_other = revise(sdt_with_service_names(6, 0, 1, b"", b"\x0eA"), 0x46, 0);
        let nit_actual = nit_with_transport_descriptors(7, list);
        let retired_actual = revise(
            nit_with_transport_descriptors(7, b"\x41\x03\x00\x02\x01"),
            0x40,
            1,
        );
        let verify = |collector: &ServiceDiscoveryCollector, onid: Option<u16>| {
            let snapshot = collector.state().snapshot;
            assert_eq!(
                snapshot
                    .pmt_pids_by_service
                    .iter()
                    .filter(|mapping| mapping.service_id == 1)
                    .map(|mapping| (mapping.original_network_id, mapping.pmt_pid))
                    .collect::<Vec<_>>(),
                onid.map(|onid| (onid, 0x100))
                    .into_iter()
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                snapshot
                    .services
                    .iter()
                    .filter(|service| service.service_id == 1 && service.pmt_parsed)
                    .map(|service| (service.original_network_id, service.pcr_pid))
                    .collect::<Vec<_>>(),
                onid.map(|onid| (onid, Some(0x101)))
                    .into_iter()
                    .collect::<Vec<_>>()
            );
        };
        for ((first_pid, first), (second_pid, second), initial_onid) in [
            ((0x10, &nit_other), (0x11, &sdt_other), 4),
            ((0x11, &sdt_other), (0x10, &nit_other), 6),
        ] {
            let mut collector = ServiceDiscoveryCollector::default();
            collector.push_section(0, &pat);
            collector.push_section(0x100, &pmt);
            collector.push_section(first_pid, first);
            verify(&collector, Some(initial_onid));
            collector.push_section(second_pid, second);
            verify(&collector, None);
            collector.push_section(0x10, &nit_actual);
            verify(&collector, Some(7));
            collector.push_section(0x10, &retired_actual);
            verify(&collector, None);
        }
    }

    #[test]
    fn current_pat_pmt_survives_other_network_membership_in_either_order() {
        let pat = section_with_crc(vec![0, 0xb0, 13, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
        ]);
        let sdt = |onid: u16, table, version, present| {
            if present {
                let mut bytes = sdt_with_service_names(onid, version, 1, b"", b"\x0eA");
                bytes.truncate(bytes.len() - 4);
                bytes[0] = table;
                section_with_crc(bytes)
            } else {
                let [hi, lo] = onid.to_be_bytes();
                section_with_crc(vec![
                    table,
                    0xf0,
                    12,
                    0,
                    0x11,
                    0xc1 | (version << 1),
                    0,
                    0,
                    hi,
                    lo,
                    0xff,
                ])
            }
        };
        let nit = |onid, table, version: u8, descriptors: &[u8]| {
            let mut bytes = nit_with_transport_descriptors(onid, descriptors);
            bytes.truncate(bytes.len() - 4);
            bytes[0] = table;
            bytes[5] = 0xc1 | (version << 1);
            section_with_crc(bytes)
        };
        let bat = |version, sids: &[u8]| {
            let mut bytes = bat_with_services(1, version, sids, b"");
            bytes.truncate(bytes.len() - 4);
            bytes[16..18].copy_from_slice(&0x7fe1u16.to_be_bytes());
            section_with_crc(bytes)
        };
        let list = b"\x41\x03\x00\x01\x01";
        let local = [
            (0x11, sdt(0x7fe0, 0x42, 0, true)),
            (0x10, nit(0x7fe0, 0x40, 0, list)),
        ];
        let supplemental = [
            (0x11, sdt(0x7fe1, 0x46, 0, true)),
            (0x10, nit(0x7fe1, 0x41, 0, list)),
            (0x11, bat(0, &[1])),
        ];
        let verify_local = |collector: &ServiceDiscoveryCollector| {
            let state = collector.state();
            let mappings = &state.snapshot.pmt_pids_by_service;
            assert_eq!(mappings.len(), 1);
            assert_eq!(mappings[0].original_network_id, 0x7fe0);
            assert_eq!(mappings[0].pmt_pid, 0x100);
            let service = state
                .semantic_facts_by_service
                .iter()
                .find(|service| service.original_network_id == 0x7fe0 && service.service_id == 1)
                .unwrap();
            assert!(service.pmt_parsed && service.missing_components.is_empty());
        };
        for (other, retired) in supplemental.iter().zip([
            (0x11, sdt(0x7fe1, 0x46, 1, false)),
            (0x10, nit(0x7fe1, 0x41, 1, b"")),
            (0x11, bat(1, &[2])),
        ]) {
            for first in [true, false] {
                let mut collector = ServiceDiscoveryCollector::default();
                collector.push_section(0, &pat);
                collector.push_section(0x100, &pmt);
                if first {
                    collector.push_section(other.0, &other.1);
                }
                for (pid, section) in &local {
                    collector.push_section(*pid, section);
                }
                verify_local(&collector);
                if !first {
                    collector.push_section(other.0, &other.1);
                }
                verify_local(&collector);
                collector.push_section(0x11, &sdt(0x7fe1, 0x42, 0, true));
                let snapshot = collector.state().snapshot;
                assert!(snapshot.pmt_pids_by_service.is_empty());
                assert_eq!(
                    snapshot
                        .services
                        .iter()
                        .filter(|service| service.service_id == 1)
                        .map(|service| (
                            service.original_network_id,
                            service.pmt_pid,
                            service.pmt_parsed
                        ))
                        .collect::<Vec<_>>(),
                    [(0x7fe0, None, false), (0x7fe1, None, false)]
                );
                collector.push_section(0x11, &sdt(0x7fe1, 0x42, 1, false));
                verify_local(&collector);
                collector.push_section(retired.0, &retired.1);
                collector.push_section(0x11, &sdt(0x7fe0, 0x42, 1, false));
                collector.push_section(0x10, &nit(0x7fe0, 0x40, 1, b""));
                assert!(collector.state().snapshot.pmt_pids_by_service.is_empty());
                assert_eq!(collector.pmt_pids_for_section_filters(), vec![0x100]);
            }
        }
    }

    #[test]
    fn nit_replacement_removes_the_last_membership_and_accepts_its_return() {
        let mut collector = ServiceDiscoveryCollector::default();
        for (version, sid) in [(0, 2), (1, 1), (2, 2)] {
            let mut nit = nit_with_transport_descriptors(4, &[0x41, 3, 0, sid, 1]);
            nit.truncate(nit.len() - 4);
            nit[5] = 0xc1 | (version << 1);
            collector.push_section(0x10, &section_with_crc(nit));
            let snapshot = collector.state().snapshot;
            assert_eq!(snapshot.services.len(), 1);
            assert_eq!(snapshot.services[0].service_id, sid as u16);
            assert_eq!(
                snapshot.transports[0].services,
                [sid as u16].into_iter().collect()
            );
        }
    }

    #[test]
    fn sdt_and_bat_versions_discard_only_diagnostics_from_the_updated_table() {
        use super::SiTextField;

        let mut oversized = b"?M".repeat(10);
        oversized.push(0xf4);
        let mut collector = ServiceDiscoveryCollector::default();
        let first_bat = bat_with_services(1, 0, &[1], b"?M");
        let second_bat = bat_with_services(2, 0, &[2], b"\x1b$X");
        let sdt = sdt_with_service_names(4, 0, 1, b"", b"\xf4");
        collector.push_section(0x11, &first_bat);
        collector.push_section(0x11, &second_bat);
        collector.push_section(0x11, &sdt);
        let check = |collector: &ServiceDiscoveryCollector, first, second, second_diagnostics| {
            let snapshot = collector.state().snapshot;
            let first_service = &snapshot.services[0];
            let second_service = &snapshot.services[1];
            assert_eq!(first_service.bouquet_name.as_deref(), Some(first));
            assert_eq!(first_service.text_decode_diagnostics.len(), 1);
            assert_eq!(
                first_service.text_decode_diagnostics[0].field,
                SiTextField::Service
            );
            assert_eq!(second_service.bouquet_name.as_deref(), Some(second));
            assert_eq!(
                second_service.text_decode_diagnostics.len(),
                second_diagnostics
            );
            if second_diagnostics != 0 {
                assert_eq!(
                    second_service.text_decode_diagnostics[0].field,
                    SiTextField::Bouquet
                );
            }
        };
        check(&collector, "人", "�", 1);
        collector.push_section(0x11, &bat_with_services(1, 1, &[1], b"\x0eA"));
        check(&collector, "A", "�", 1);
        collector.push_section(0x11, &second_bat);
        check(&collector, "A", "�", 1);
        collector.push_section(0x11, &bat_with_services(2, 1, &[2], b"?M"));
        check(&collector, "A", "人", 0);
        let third_bat = bat_with_services(3, 0, &[1], b"\x1b$X");
        collector.push_section(0x11, &third_bat);
        for (version, name, expected) in
            [(1, oversized.as_slice(), None), (2, &b"?M"[..], Some("人"))]
        {
            collector.push_section(0x11, &sdt_with_service_names(4, version, 1, b"", name));
            let snapshot = collector.state().snapshot;
            let first_service = &snapshot.services[0];
            assert_eq!(first_service.service_name.as_deref(), expected);
            assert_eq!(first_service.bouquet_name.as_deref(), Some("A"));
            assert_eq!(first_service.text_decode_diagnostics.len(), 1);
            assert_eq!(
                first_service.text_decode_diagnostics[0].field,
                SiTextField::Bouquet
            );
        }
        for (bouquet, version, sids, name) in [
            (1, 2, &[1, 3][..], b"\x0eA".as_slice()),
            (3, 1, &[1, 4][..], b"\x1b$X".as_slice()),
        ] {
            collector.push_section(0x11, &bat_with_services(bouquet, version, sids, name));
            let snapshot = collector.state().snapshot;
            assert_eq!(snapshot.services[0].bouquet_name.as_deref(), Some("A"));
            assert_eq!(snapshot.services[0].text_decode_diagnostics.len(), 1);
        }
        collector.push_section(0x11, &bat_with_services(1, 3, &[2], b"\x0eA"));
        let snapshot = collector.state().snapshot;
        assert_eq!(snapshot.services[0].bouquet_name.as_deref(), Some("�"));
        assert_eq!(snapshot.services[0].text_decode_diagnostics.len(), 1);
    }

    #[test]
    fn pmt_with_null_packet_pcr_pid_is_not_claimable() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xff, 0xff, 0xf0, 0x00, 0x1b, 0xe1,
            0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat);
        collector.push_section(0x0100, &pmt);
        collector.push_section(0x0011, &sdt);
        let state = collector.state();
        let service = state
            .snapshot
            .services
            .iter()
            .find(|s| s.service_id == 1)
            .expect("service");
        assert_eq!(service.pcr_pid, None);
        let facts = state
            .semantic_facts_by_service
            .iter()
            .find(|p| p.service_id == 1)
            .expect("semantic facts");
        assert!(!facts.pcr_pid_resolved);
        assert!(facts.semantic_diagnostics.contains(&"PCR_PID_UNRESOLVED"));
    }

    #[test]
    fn pmt_is_not_applied_to_same_service_id_on_other_transport() {
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00, 0x1b, 0xe1,
            0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let mut eng = ServiceDiscoveryEngine::default();
        eng.pat_programs.insert((0x0011, 0x0001), 0x0100);
        eng.service_entry_mut(0x0011, 0x0022, 0x0001)
            .actual_sdt_eit_flags
            .observe(0);
        eng.service_entry_mut(0x0033, 0x0044, 0x0001)
            .actual_sdt_eit_flags
            .observe(0);
        eng.push_section(0x0100, &pmt);
        let snap = eng.snapshot();
        let target = snap
            .services
            .iter()
            .find(|s| s.transport_stream_id == 0x0011 && s.original_network_id == 0x0022)
            .unwrap();
        let other = snap
            .services
            .iter()
            .find(|s| s.transport_stream_id == 0x0033 && s.original_network_id == 0x0044)
            .unwrap();
        assert_eq!(target.pmt_pid, Some(0x0100));
        assert_eq!(target.pcr_pid, Some(0x0101));
        assert_eq!(other.pmt_pid, None);
        assert_eq!(other.pcr_pid, None);
    }

    #[test]
    fn pmt_is_not_applied_when_same_tsid_service_id_has_multiple_onids() {
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00, 0x1b, 0xe1,
            0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let mut eng = ServiceDiscoveryEngine::default();
        eng.pat_programs.insert((0x0011, 0x0001), 0x0100);
        eng.service_entry_mut(0x0011, 0x0022, 0x0001)
            .actual_sdt_eit_flags
            .observe(0);
        eng.service_entry_mut(0x0011, 0x0033, 0x0001)
            .actual_sdt_eit_flags
            .observe(0);
        eng.push_section(0x0100, &pmt);
        let snap = eng.snapshot();
        for service in snap
            .services
            .iter()
            .filter(|s| s.transport_stream_id == 0x0011 && s.service_id == 0x0001)
        {
            assert_eq!(service.pcr_pid, None);
            assert!(service.streams.is_empty());
        }
    }

    #[test]
    fn satellite_missing_components_are_scoped_to_satellite_transport() {
        let mut collector = ServiceDiscoveryCollector::default();
        collector.set_discovery_profile(DiscoveryProfile::Bs);
        collector.engine.transport_entry_mut(0x4010, 0x0004);
        collector.engine.transport_entry_mut(0x7fe0, 0x7fe0);
        let state = collector.state();
        assert!(state
            .missing_components_by_scope()
            .iter()
            .any(|m| m.component == TableComponent::SdtOther
                && m.original_network_id == Some(0x0004)
                && m.transport_stream_id == Some(0x4010)));
        assert!(state
            .missing_components_by_scope()
            .iter()
            .all(|m| m.component != TableComponent::Bat));
    }

    #[test]
    fn explicit_profile_controls_only_optional_satellite_tables() {
        let mut collector = ServiceDiscoveryCollector::default();
        collector.engine.transport_entry_mut(0x4010, 0x0004);

        let terrestrial = collector.state();
        assert!(terrestrial
            .table_requirements
            .iter()
            .filter(|status| matches!(
                status.component,
                TableComponent::SdtOther | TableComponent::NitOther | TableComponent::Bat
            ))
            .all(|status| !status.required));

        collector.set_discovery_profile(DiscoveryProfile::Bs);
        let bs = collector.state();
        assert!(bs
            .table_requirements
            .iter()
            .any(|status| status.component == TableComponent::SdtOther && status.required));
        assert!(bs
            .table_requirements
            .iter()
            .any(|status| status.component == TableComponent::NitOther && !status.required));
        assert!(bs
            .table_requirements
            .iter()
            .any(|status| status.component == TableComponent::Bat && !status.required));

        collector.set_discovery_profile(DiscoveryProfile::Cs110);
        let cs110 = collector.state();
        assert!(cs110
            .table_requirements
            .iter()
            .filter(|status| matches!(
                status.component,
                TableComponent::SdtOther | TableComponent::NitOther
            ))
            .all(|status| status.required));
        assert!(cs110
            .table_requirements
            .iter()
            .any(|status| status.component == TableComponent::Bat && !status.required));
    }

    #[test]
    fn collector_exposes_partial_snapshot_before_full_nit() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00, 0x1b, 0xe1,
            0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat);
        collector.push_section(0x0100, &pmt);
        collector.push_section(0x0011, &sdt);
        let state = collector.state();
        assert_eq!(state.publish_stage(), DiscoveryPublishStage::Partial);
        assert!(state.complete_snapshot().is_none());
        assert!(state.partial_snapshot().is_some());
    }

    #[test]
    fn collector_complete_snapshot_supersedes_partial_snapshot() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let nit = section_with_crc(vec![
            0x40, 0xf0, 0x18, 0x00, 0x22, 0xc1, 0x00, 0x00, 0xf0, 0x00, 0xf0, 0x0b, 0x00, 0x11,
            0x00, 0x22, 0xf0, 0x05, 0x41, 0x03, 0x00, 0x01, 0x01,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00, 0x1b, 0xe1,
            0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat);
        collector.push_section(0x0100, &pmt);
        collector.push_section(0x0011, &sdt);
        assert_eq!(
            collector.state().publish_stage(),
            DiscoveryPublishStage::Partial
        );
        collector.push_section(0x0010, &nit);
        assert_eq!(
            collector.state().publish_stage(),
            DiscoveryPublishStage::Complete
        );
        assert!(collector.state().complete_snapshot().is_some());
    }

    #[test]
    fn collector_reports_raw_partial_snapshot_until_complete() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat);
        collector.push_section(0x0011, &sdt);
        let state = collector.state();
        assert!(!state.is_complete());
        assert_eq!(state.publish_stage(), DiscoveryPublishStage::Partial);
        assert_eq!(state.snapshot.services.len(), 1);
        assert_eq!(state.semantic_facts_by_service.len(), 1);
        assert_eq!(state.missing_components(), vec!["NIT", "PMT"]);
    }

    #[test]
    fn pmt_mapping_uses_full_service_identity() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let nit = section_with_crc(vec![
            0x40, 0xf0, 0x18, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xf0, 0x00, 0xf0, 0x0a, 0x00, 0x11,
            0x00, 0x22, 0xf0, 0x04, 0x41, 0x03, 0x00, 0x01, 0x01,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00, 0x1b, 0xe1,
            0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat);
        collector.push_section(0x0010, &nit);
        collector.push_section(0x0011, &sdt);
        collector.push_section(0x0100, &pmt);
        let mappings = &collector.state().snapshot.pmt_pids_by_service;
        assert_eq!(mappings.len(), 1);
        assert_eq!(mappings[0].original_network_id, 0x0022);
        assert_eq!(mappings[0].transport_stream_id, 0x0011);
        assert_eq!(mappings[0].service_id, 0x0001);
        assert_eq!(mappings[0].pmt_pid, 0x0100);
    }

    #[test]
    fn bat_only_other_network_same_tsid_does_not_expand_required_tables() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let nit = section_with_crc(vec![
            0x40, 0xf0, 0x18, 0x00, 0x22, 0xc1, 0x00, 0x00, 0xf0, 0x00, 0xf0, 0x0b, 0x00, 0x11,
            0x00, 0x22, 0xf0, 0x05, 0x41, 0x03, 0x00, 0x01, 0x01,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00, 0x1b, 0xe1,
            0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let sections = [(0, &pat), (0x10, &nit), (0x11, &sdt), (0x100, &pmt)];
        for sid in [1, 4] {
            let bat = section_with_crc(vec![
                0x4a, 0xf0, 0x18, 0, 1, 0xc1, 0, 0, 0xf0, 0, 0xf0, 0x0b, 0, 0x11, 0, 0x23, 0xf0,
                0x05, 0x41, 0x03, 0, sid, 0x01,
            ]);
            for position in 0..=sections.len() {
                let mut collector = ServiceDiscoveryCollector::default();
                for (index, (pid, section)) in sections.iter().enumerate() {
                    if index == position {
                        assert!(collector.push_section_at(0x11, &bat, std::time::Instant::now()));
                    }
                    collector.push_section(*pid, section);
                }
                if position == sections.len() {
                    assert!(collector.state().is_complete());
                    assert!(collector.push_section_at(0x11, &bat, std::time::Instant::now()));
                }
                let state = collector.state();
                assert!(state.is_complete(), "SID={sid} position={position}");
                assert!(state
                    .table_requirements
                    .iter()
                    .all(|row| { !row.required || row.original_network_id != Some(0x23) }));
                assert!(state.snapshot.services.iter().any(|service| {
                    service.original_network_id == 0x23
                        && service.transport_stream_id == 0x11
                        && service.service_id == u16::from(sid)
                }));
            }
        }
    }

    #[test]
    fn collector_reports_complete_only_after_pat_nit_sdt_and_required_pmts() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let nit = section_with_crc(vec![
            0x40, 0xf0, 0x18, 0x00, 0x22, 0xc1, 0x00, 0x00, 0xf0, 0x00, 0xf0, 0x0b, 0x00, 0x11,
            0x00, 0x22, 0xf0, 0x05, 0x41, 0x03, 0x00, 0x01, 0x01,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00, 0x1b, 0xe1,
            0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat);
        let state = collector.state();
        assert!(state.component_complete(TableComponent::Pat));
        assert!(!state.is_complete());

        collector.push_section(0x0010, &nit);
        collector.push_section(0x0011, &sdt);
        let state = collector.state();
        assert!(state.component_complete(TableComponent::NitActual));
        assert!(state.component_complete(TableComponent::SdtActual));
        assert!(!state.component_complete(TableComponent::Pmt));
        assert!(!state.is_complete());

        collector.push_section(0x0100, &pmt);
        let state = collector.state();
        assert!(state.component_complete(TableComponent::Pmt));
        assert!(state.is_complete());
    }
}

#[cfg(test)]
mod staged_tests {
    use super::*;

    fn required_status(component: TableComponent, complete: bool) -> TableRequirementStatus {
        TableRequirementStatus {
            component,
            original_network_id: None,
            transport_stream_id: None,
            service_id: None,
            required: true,
            complete,
        }
    }

    #[test]
    fn last_discovery_retains_publish_stage() {
        let mut state = DiscoveryCollectionState::default();
        state.snapshot.services.push(DiscoveredService {
            original_network_id: 0x0022,
            transport_stream_id: 0x0011,
            service_id: 1,
            pmt_pid: Some(0x0100),
            ..DiscoveredService::default()
        });
        state.snapshot.pmt_pids_by_service.push(PmtPidMapping {
            original_network_id: 0x0022,
            transport_stream_id: 0x0011,
            service_id: 1,
            pmt_pid: 0x0100,
        });
        state.table_requirements = vec![
            required_status(TableComponent::Pat, true),
            required_status(TableComponent::Pmt, true),
            required_status(TableComponent::SdtActual, false),
            required_status(TableComponent::NitActual, false),
        ];
        let env = state.best_available_snapshot().expect("partial env");
        assert_eq!(env.stage, DiscoveryPublishStage::Partial);
    }

    #[test]
    fn complete_snapshot_replaces_partial_snapshot_with_stage_update() {
        let mut state = DiscoveryCollectionState::default();
        state.snapshot.services.push(DiscoveredService {
            original_network_id: 0x0022,
            transport_stream_id: 0x0011,
            service_id: 1,
            pmt_pid: Some(0x0100),
            ..DiscoveredService::default()
        });
        state.snapshot.pmt_pids_by_service.push(PmtPidMapping {
            original_network_id: 0x0022,
            transport_stream_id: 0x0011,
            service_id: 1,
            pmt_pid: 0x0100,
        });
        state.table_requirements = vec![
            required_status(TableComponent::Pat, true),
            required_status(TableComponent::Pmt, true),
            required_status(TableComponent::SdtActual, false),
            required_status(TableComponent::NitActual, false),
        ];
        assert_eq!(
            state.best_available_snapshot().unwrap().stage,
            DiscoveryPublishStage::Partial
        );
        state
            .table_requirements
            .iter_mut()
            .filter(|status| {
                matches!(
                    status.component,
                    TableComponent::SdtActual | TableComponent::NitActual
                )
            })
            .for_each(|status| status.complete = true);
        assert_eq!(
            state.best_available_snapshot().unwrap().stage,
            DiscoveryPublishStage::Complete
        );
    }
}

#[cfg(test)]
mod semantic_facts_coverage_tests {
    use super::*;
    use crate::ca_descriptor::CaDescriptor;

    fn complete_tracker() -> SectionTracker {
        let mut tracker = SectionTracker::default();
        tracker.mark_seen(1, 0, 0);
        tracker
    }

    fn base_service(streams: Vec<DiscoveredElementaryStream>) -> DiscoveredService {
        DiscoveredService {
            original_network_id: 0x0022,
            transport_stream_id: 0x0011,
            service_id: 1,
            actual_sdt_service_type: ServiceTypeEvidence {
                common: ObservedByte::Known(0x01),
                ..ServiceTypeEvidence::default()
            },
            actual_sdt_eit_flags: SdtEitFlags {
                sending: ObservedByte::Known(3),
                layers: ObservedByte::Known(0x1c),
            },
            free_ca_mode: Some(false),
            pmt_pid: Some(0x0100),
            pcr_pid: Some(0x0101),
            streams,
            ..DiscoveredService::default()
        }
    }

    fn stream(pid: u16, stream_type: u8) -> DiscoveredElementaryStream {
        DiscoveredElementaryStream {
            elementary_pid: pid,
            stream_type,
            ..DiscoveredElementaryStream::default()
        }
    }

    fn semantic_facts_for(service: DiscoveredService) -> ServiceSemanticFacts {
        let mut collector = ServiceDiscoveryCollector::default();
        let key = (
            service.transport_stream_id,
            service.original_network_id,
            service.service_id,
        );
        collector.engine.transports.insert(
            (key.0, key.1),
            DiscoveredTransport {
                transport_stream_id: key.0,
                original_network_id: key.1,
                services: BTreeSet::from([key.2]),
                ..DiscoveredTransport::default()
            },
        );
        collector.engine.services.insert(key, service);
        collector.section_trackers.insert(
            (0x0000, 0x00, 0x0011, super::TRACKER_GLOBAL_SCOPE),
            complete_tracker(),
        );
        collector
            .section_trackers
            .insert((0x0011, 0x42, 0x0011, 0x0022), complete_tracker());
        collector
            .sdt_actual_transport_scopes
            .insert((0x0011, 0x0022));
        collector.section_trackers.insert(
            (0x0010, 0x40, key.1, super::TRACKER_GLOBAL_SCOPE),
            complete_tracker(),
        );
        collector
            .engine
            .nit_members
            .entry((0x40, key.1))
            .or_default()
            .transport_facts
            .insert((key.0, key.1), NitTransportFacts::default());
        collector
            .state()
            .semantic_facts_by_service
            .into_iter()
            .next()
            .expect("service semantic facts")
    }

    #[test]
    fn semantic_facts_preserve_mpeg2_video_without_product_policy() {
        let facts = semantic_facts_for(base_service(vec![stream(0x0101, 0x02)]));
        assert_eq!(facts.service_type, Some(0x01));
        assert_eq!(facts.elementary_streams.len(), 1);
        assert_eq!(facts.elementary_streams[0].stream_type, 0x02);
        assert!(!facts.requires_cas);
        assert!(!facts.missing_components.contains(&"NIT"));
    }

    fn assert_provider_data_accepts_cas_facts(facts: &ServiceSemanticFacts, accepted: bool) {
        use crate::provider_data::{
            build_channel_provider_data, build_program_provider_data, decode_channel_provider_data,
            extract_program_key_result, CasFactsV1,
        };

        let canonical = serde_json::to_string(&CasFactsV1::from(facts)).unwrap();
        let mut program: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/program_provider_data_v1/minimal_clear_program.json"
        ))
        .unwrap();
        program["schema"] = serde_json::json!("maleicacid.tv.programRequest");
        program.as_object_mut().unwrap().remove("casFacts");
        program["casFactsCanonicalJson"] = serde_json::json!(canonical);
        program["cas"]["requiresCas"] = serde_json::json!(facts.requires_cas);
        program["diagnostics"] = serde_json::json!({
            "descriptorDiagnosticsCanonicalJson": "[]",
            "publishDiagnostics": [],
            "parserDiagnostics": [],
        });
        program["malformedCaDescriptorCount"] = serde_json::json!(0);
        let channel = serde_json::json!({
            "schema": "maleicacid.tv.channelRequest",
            "schemaVersion": 1,
            "serviceKey": {
                "originalNetworkId": facts.original_network_id,
                "transportStreamId": facts.transport_stream_id,
                "serviceId": facts.service_id,
            },
            "tune": {
                "deliverySystem": "ISDB_S", "frequencyHz": 1049480000,
                "streamId": facts.transport_stream_id, "streamIdType": "TSID",
                "physicalChannel": null, "satelliteBand": "BS", "remoteControlKeyId": null,
            },
            "cas": {"requiresCas": facts.requires_cas},
            "casFactsCanonicalJson": canonical,
            "diagnostics": {},
        });
        for (result, is_program) in [
            (
                build_program_provider_data(&program.to_string(), None),
                true,
            ),
            (build_channel_provider_data(&channel.to_string()), false),
        ] {
            assert_eq!(result.success, accepted, "{}", result.error_message);
            if !accepted {
                assert_eq!(
                    result.error_code,
                    if is_program {
                        "PROGRAM_REQUEST_INVALID"
                    } else {
                        "CHANNEL_REQUEST_INVALID"
                    }
                );
                continue;
            }
            let saved: serde_json::Value = serde_json::from_str(&result.json).unwrap();
            assert_eq!(saved["cas"]["requiresCas"], facts.requires_cas);
            assert_eq!(
                saved["casFacts"],
                serde_json::from_str::<serde_json::Value>(&canonical).unwrap()
            );
            if is_program {
                assert!(extract_program_key_result(result.json.as_bytes()).is_some());
            } else {
                assert!(!decode_channel_provider_data(result.json.as_bytes()).is_empty());
            }
        }
    }

    #[test]
    fn effective_cas_facts_survive_program_and_channel_provider_data() {
        let cases = [
            ("記述子なし", None, vec![None, None], false),
            (
                "PROGRAM非スクランブル",
                Some(0x1fff),
                vec![None, None],
                false,
            ),
            (
                "ES非スクランブル",
                None,
                vec![Some(0x1fff), Some(0x1fff)],
                false,
            ),
            (
                "全ES上書き",
                Some(0x0031),
                vec![Some(0x1fff), Some(0x1fff)],
                false,
            ),
            ("一部ES上書き", Some(0x0031), vec![Some(0x1fff), None], true),
            ("ESの実ECM", None, vec![Some(0x0032), None], true),
            ("ESなし", Some(0x0031), vec![], false),
        ];
        for (name, program_pid, es_pids, expected) in cases {
            let ca = |pid: u16| CaDescriptor {
                ca_system_id: 5,
                ca_pid: pid,
                private_data: Vec::new(),
                raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xe0 | ((pid >> 8) as u8), pid as u8],
            };
            let mut service = base_service(
                es_pids
                    .iter()
                    .enumerate()
                    .map(|(index, _)| stream(0x0101 + index as u16, 0x02))
                    .collect(),
            );
            service.pmt_parsed = true;
            if let Some(pid) = program_pid {
                service.program_ca_descriptors.push(ca(pid));
            }
            for (index, pid) in es_pids.into_iter().enumerate() {
                if let Some(pid) = pid {
                    service.es_ca_descriptors.push(EsCaMetadata {
                        elementary_pid: 0x0101 + index as u16,
                        descriptors: vec![ca(pid)],
                    });
                }
            }
            let facts = semantic_facts_for(service);
            assert_eq!(facts.requires_cas, expected, "{name}");
            assert_provider_data_accepts_cas_facts(&facts, true);
        }
    }

    #[test]
    fn effective_ca_metadata_matches_requires_cas_without_rewriting_raw_descriptors() {
        use crate::runtime_snapshot_build::service_semantic_facts;
        use crate::runtime_snapshot_dto::CaMetadataSourceDto;

        let ca = |pid| CaDescriptor {
            ca_system_id: 5,
            ca_pid: pid,
            private_data: vec![pid as u8],
            raw_descriptor: Vec::new(),
        };
        let mut service = base_service(vec![
            stream(0x0101, 0x02),
            stream(0x0102, 0x0f),
            stream(0x0103, 0x0d),
        ]);
        service.program_ca_descriptors.push(ca(0x0031));
        service.es_ca_descriptors.push(EsCaMetadata {
            elementary_pid: 0x0101,
            descriptors: vec![ca(0x1fff)],
        });
        service.es_ca_descriptors.push(EsCaMetadata {
            elementary_pid: 0x0103,
            descriptors: vec![ca(0x0032)],
        });
        let facts = semantic_facts_for(service.clone());
        let dto = service_semantic_facts(&facts);
        assert!(facts.requires_cas);
        assert_eq!(dto.service_scoped_ca_descriptors.len(), 3);
        assert_eq!(dto.effective_ca_metadata.len(), 3);
        assert!(dto.effective_ca_metadata.iter().any(|entry| {
            entry.source == CaMetadataSourceDto::ElementaryStream
                && entry.elementary_pid == Some(0x0102)
                && entry.ecm_pid == Some(0x0031)
        }));
        assert!(dto.effective_ca_metadata.iter().any(|entry| {
            entry.source == CaMetadataSourceDto::ElementaryStream
                && entry.elementary_pid == Some(0x0103)
                && entry.ecm_pid == Some(0x0032)
        }));
        assert!(dto
            .effective_ca_metadata
            .iter()
            .all(|entry| entry.ecm_pid != Some(0x1fff)));
        service.es_ca_descriptors.push(EsCaMetadata {
            elementary_pid: 0x0102,
            descriptors: vec![ca(0x1fff)],
        });
        service.es_ca_descriptors[1].descriptors = vec![ca(0x1fff)];
        let clear = semantic_facts_for(service);
        assert!(!clear.requires_cas);
        assert!(service_semantic_facts(&clear)
            .effective_ca_metadata
            .is_empty());
        assert_eq!(clear.program_ca_descriptors.len(), 1);
        assert_eq!(clear.es_ca_descriptors.len(), 3);
    }

    #[test]
    fn provider_data_rejects_cas_requirement_without_ecm_and_clear_with_es_ecm() {
        let mut facts = semantic_facts_for(base_service(vec![stream(0x0101, 0x02)]));
        facts.requires_cas = true;
        assert_provider_data_accepts_cas_facts(&facts, false);
        facts.program_ca_descriptors.push(CaDescriptor {
            ca_system_id: 5,
            ca_pid: 0x1fff,
            private_data: Vec::new(),
            raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xff, 0xff],
        });
        assert_provider_data_accepts_cas_facts(&facts, false);
        facts.requires_cas = false;
        facts.es_ca_descriptors.push(EsCaMetadata {
            elementary_pid: 0x0101,
            descriptors: vec![CaDescriptor {
                ca_system_id: 5,
                ca_pid: 0x0032,
                private_data: Vec::new(),
                raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xe0, 0x32],
            }],
        });
        assert_provider_data_accepts_cas_facts(&facts, false);
    }

    #[test]
    fn semantic_facts_preserve_avc_video_without_product_policy() {
        let facts = semantic_facts_for(base_service(vec![stream(0x0101, 0x1b)]));
        assert_eq!(facts.elementary_streams[0].stream_type, 0x1b);
        assert_eq!(facts.free_ca_mode, Some(false));
        assert!(!facts.requires_cas);
    }

    #[test]
    fn semantic_facts_report_transport_level_nit_incompleteness() {
        let mut collector = ServiceDiscoveryCollector::default();
        let service = base_service(vec![stream(0x0101, 0x1b)]);
        let key = (
            service.transport_stream_id,
            service.original_network_id,
            service.service_id,
        );
        collector.engine.transports.insert(
            (key.0, key.1),
            DiscoveredTransport {
                transport_stream_id: key.0,
                original_network_id: key.1,
                services: BTreeSet::from([key.2]),
                ..DiscoveredTransport::default()
            },
        );
        collector.engine.services.insert(key, service);
        collector.section_trackers.insert(
            (0x0000, 0x00, 0x0011, super::TRACKER_GLOBAL_SCOPE),
            complete_tracker(),
        );
        collector
            .section_trackers
            .insert((0x0011, 0x42, 0x0011, 0x0022), complete_tracker());
        collector
            .sdt_actual_transport_scopes
            .insert((0x0011, 0x0022));

        let state = collector.state();
        let facts = state
            .semantic_facts_by_service
            .first()
            .expect("service semantic facts");

        assert!(facts.missing_components.contains(&"NIT"));
        assert_eq!(facts.elementary_streams[0].stream_type, 0x1b);
        assert_eq!(state.publish_stage(), DiscoveryPublishStage::Partial);
    }

    #[test]
    fn semantic_facts_preserve_audio_data_and_hevc_stream_types() {
        for stream_type in [0x0f, 0x0d, 0x24] {
            let facts = semantic_facts_for(base_service(vec![stream(0x0101, stream_type)]));
            assert_eq!(facts.elementary_streams.len(), 1);
            assert_eq!(facts.elementary_streams[0].stream_type, stream_type);
            assert!(!facts.requires_cas);
        }
    }

    #[test]
    fn semantic_cas_fact_comes_only_from_ca_descriptors() {
        let mut sdt_scrambled = base_service(vec![stream(0x0101, 0x1b)]);
        sdt_scrambled.free_ca_mode = Some(true);
        let facts = semantic_facts_for(sdt_scrambled);
        assert_eq!(facts.free_ca_mode, Some(true));
        assert!(!facts.requires_cas);

        let mut program_ca = base_service(vec![stream(0x0101, 0x1b)]);
        program_ca.program_ca_descriptors.push(CaDescriptor {
            ca_system_id: 0x0005,
            ca_pid: 0x0123,
            private_data: Vec::new(),
            raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xe1, 0x23],
        });
        let facts = semantic_facts_for(program_ca);
        assert!(facts.requires_cas);

        let mut es_ca = base_service(vec![stream(0x0101, 0x1b)]);
        es_ca.es_ca_descriptors.push(EsCaMetadata {
            elementary_pid: 0x0101,
            descriptors: vec![CaDescriptor {
                ca_system_id: 0x0005,
                ca_pid: 0x0124,
                private_data: Vec::new(),
                raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xe1, 0x24],
            }],
        });
        let facts = semantic_facts_for(es_ca);
        assert!(facts.requires_cas);

        let mut null_program = base_service(vec![stream(0x0101, 0x1b)]);
        null_program.program_ca_descriptors.push(CaDescriptor {
            ca_system_id: 0x0005,
            ca_pid: 0x1fff,
            private_data: Vec::new(),
            raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xff, 0xff],
        });
        assert!(!semantic_facts_for(null_program).requires_cas);

        let mut null_es = base_service(vec![stream(0x0101, 0x1b)]);
        null_es.es_ca_descriptors.push(EsCaMetadata {
            elementary_pid: 0x0101,
            descriptors: vec![CaDescriptor {
                ca_system_id: 0x0005,
                ca_pid: 0x1fff,
                private_data: Vec::new(),
                raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xff, 0xff],
            }],
        });
        assert!(!semantic_facts_for(null_es).requires_cas);

        // PROGRAM ECMがあっても全ESが同方式のclearを明示すればCAS不要。
        let mut all_clear = base_service(vec![stream(0x0101, 0x1b), stream(0x0102, 0x0f)]);
        all_clear.program_ca_descriptors.push(CaDescriptor {
            ca_system_id: 0x0005,
            ca_pid: 0x0031,
            private_data: Vec::new(),
            raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xe0, 0x31],
        });
        let null_descriptor = CaDescriptor {
            ca_system_id: 0x0005,
            ca_pid: 0x1fff,
            private_data: Vec::new(),
            raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xff, 0xff],
        };
        all_clear.es_ca_descriptors = vec![
            EsCaMetadata {
                elementary_pid: 0x0101,
                descriptors: vec![null_descriptor.clone()],
            },
            EsCaMetadata {
                elementary_pid: 0x0102,
                descriptors: vec![null_descriptor],
            },
        ];
        let facts = semantic_facts_for(all_clear.clone());
        assert!(!facts.requires_cas);
        assert_eq!(facts.program_ca_descriptors.len(), 1);
        assert_eq!(facts.es_ca_descriptors.len(), 2);

        // 一部のESだけclearであれば、残るESにはPROGRAM ECMを適用する。
        all_clear.es_ca_descriptors.pop();
        assert!(semantic_facts_for(all_clear.clone()).requires_cas);
        all_clear.es_ca_descriptors.push(EsCaMetadata {
            elementary_pid: 0x0102,
            descriptors: vec![CaDescriptor {
                ca_system_id: 0x0005,
                ca_pid: 0x0032,
                private_data: Vec::new(),
                raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xe0, 0x32],
            }],
        });
        assert!(semantic_facts_for(all_clear).requires_cas);
    }

    #[test]
    fn free_ca_mode_diagnostic_uses_raw_descriptor_presence_not_effective_cas() {
        let mut without_ca = base_service(vec![stream(0x0101, 0x1b)]);
        without_ca.pmt_parsed = true;
        without_ca.free_ca_mode = Some(true);
        let missing = semantic_facts_for(without_ca);
        assert!(!missing.requires_cas);
        assert!(missing.program_ca_descriptors.is_empty());
        assert!(missing.es_ca_descriptors.is_empty());
        assert!(missing
            .semantic_diagnostics
            .contains(&"FREE_CA_MODE_WITHOUT_CA_DESCRIPTOR"));

        // PROGRAM ECMは全ESの0x1FFF明示で無効でもraw descriptorは残る。
        let mut all_clear = base_service(vec![stream(0x0101, 0x1b), stream(0x0102, 0x0f)]);
        all_clear.pmt_parsed = true;
        all_clear.free_ca_mode = Some(true);
        all_clear.program_ca_descriptors.push(CaDescriptor {
            ca_system_id: 0x0005,
            ca_pid: 0x0031,
            private_data: Vec::new(),
            raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xe0, 0x31],
        });
        let clear = CaDescriptor {
            ca_system_id: 0x0005,
            ca_pid: 0x1fff,
            private_data: Vec::new(),
            raw_descriptor: vec![0x09, 0x04, 0x00, 0x05, 0xff, 0xff],
        };
        all_clear.es_ca_descriptors = vec![
            EsCaMetadata {
                elementary_pid: 0x0101,
                descriptors: vec![clear.clone()],
            },
            EsCaMetadata {
                elementary_pid: 0x0102,
                descriptors: vec![clear],
            },
        ];
        let overridden = semantic_facts_for(all_clear);
        assert_eq!(overridden.free_ca_mode, Some(true));
        assert!(!overridden.requires_cas);
        assert_eq!(overridden.program_ca_descriptors.len(), 1);
        assert_eq!(overridden.program_ca_descriptors[0].ca_pid, 0x0031);
        assert_eq!(overridden.es_ca_descriptors.len(), 2);
        assert!(overridden.es_ca_descriptors.iter().all(|group| {
            group.descriptors.len() == 1 && group.descriptors[0].ca_pid == 0x1fff
        }));
        assert!(!overridden
            .semantic_diagnostics
            .contains(&"FREE_CA_MODE_WITHOUT_CA_DESCRIPTOR"));
    }

    #[test]
    fn semantic_facts_do_not_filter_services_by_product_codec_support() {
        let video = semantic_facts_for(base_service(vec![stream(0x0101, 0x1b)]));
        let mut audio_service = base_service(vec![stream(0x0201, 0x0f)]);
        audio_service.service_id = 2;
        audio_service.actual_sdt_service_type.common = ObservedByte::Known(0x02);
        let audio = semantic_facts_for(audio_service);

        assert_eq!(video.service_id, 1);
        assert_eq!(video.elementary_streams[0].stream_type, 0x1b);
        assert_eq!(audio.service_id, 2);
        assert_eq!(audio.service_type, Some(0x02));
        assert_eq!(audio.elementary_streams[0].stream_type, 0x0f);
    }
}

#[cfg(test)]
mod current_version_tests {
    use super::{CurrentPatPmtPid, ServiceDiscoveryCollector, TableComponent};
    use crate::sections::crc32_mpeg;

    fn section_with_crc(mut body: Vec<u8>) -> Vec<u8> {
        let crc = crc32_mpeg(&body);
        body.extend_from_slice(&crc.to_be_bytes());
        body
    }

    #[test]
    fn silent_table_reacquires_ambiguous_version_without_resetting_other_tables() {
        let mut collector = ServiceDiscoveryCollector::default();
        let pat = section_with_crc(vec![0, 0xb0, 0x0d, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        let cat = section_with_crc(vec![1, 0xb0, 9, 0, 1, 0xc1, 0, 0]);
        collector.push_section(0, &pat);
        collector.push_section(1, &cat);
        let mut next = pat[..pat.len() - 4].to_vec();
        next[5] = 0xe1;
        next[11] = 1;
        let next = section_with_crc(next);
        collector.push_section(0, &next);
        assert_eq!(collector.pmt_pids_for_section_filters(), vec![0x100]);
        collector
            .section_trackers
            .get_mut(&(0, 0, 0x11, super::TRACKER_GLOBAL_SCOPE))
            .unwrap()
            .last_observed_at =
            Some(std::time::Instant::now() - crate::sections::TABLE_REACQUISITION_AGE);
        collector.push_section(0, &next);
        assert_eq!(collector.pmt_pids_for_section_filters(), vec![0x101]);
        let mut same_version = next[..next.len() - 4].to_vec();
        same_version[11] = 2;
        collector
            .section_trackers
            .get_mut(&(0, 0, 0x11, super::TRACKER_GLOBAL_SCOPE))
            .unwrap()
            .last_observed_at =
            Some(std::time::Instant::now() - crate::sections::TABLE_REACQUISITION_AGE);
        collector.push_section(0, &section_with_crc(same_version));
        assert_eq!(collector.pmt_pids_for_section_filters(), vec![0x102]);
        assert!(collector.table_complete(1, 1));
    }

    #[test]
    fn next_section_is_not_used_for_current_discovery() {
        let pat_next = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc0, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat_next);
        assert!(!collector.state().component_complete(TableComponent::Pat));
    }

    #[test]
    fn section_filter_pmt_pids_are_available_from_pat_before_viewable_snapshot() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat);
        assert_eq!(collector.pmt_pids_for_section_filters(), vec![0x0100]);
        assert!(collector.state().snapshot.pmt_pids_by_service.is_empty());
        assert!(collector.state().semantic_facts_by_service.is_empty());
    }

    #[test]
    fn complete_pat_identifies_pmt_by_transport_and_service() {
        let pat = |tsid: u8, version: u8, number: u8, last: u8, sid: u8| {
            section_with_crc(vec![
                0x00,
                0xb0,
                0x0d,
                0,
                tsid,
                0xc1 | (version << 1),
                number,
                last,
                0,
                sid,
                0xe1,
                0x00,
            ])
        };
        let mut collector = ServiceDiscoveryCollector::default();
        let reassigned = pat(0x11, 0, 0, 0, 2);
        collector.push_section(0, &reassigned);
        assert_eq!(
            collector.pmt_pid_from_current_pat(0x11, 1, &reassigned),
            CurrentPatPmtPid::Current { pid: None }
        );
        assert_eq!(
            collector.pmt_pid_from_current_pat(0x11, 2, &reassigned),
            CurrentPatPmtPid::Current { pid: Some(0x100) }
        );

        let now = std::time::Instant::now();
        let first = pat(0x11, 1, 0, 1, 2);
        let second = pat(0x11, 1, 1, 1, 1);
        for invalid in [first, second] {
            assert!(!collector.push_section_at(0, &invalid, now));
            assert_eq!(
                collector.pmt_pid_from_current_pat(0x11, 1, &invalid),
                CurrentPatPmtPid::IgnoredNonConformingPat
            );
        }
        let valid = pat(0x11, 1, 0, 0, 1);
        let mut invalid_syntax = valid[..valid.len() - 4].to_vec();
        invalid_syntax[1] &= 0x7f;
        let invalid_syntax = section_with_crc(invalid_syntax);
        assert!(!collector.push_section_at(0, &invalid_syntax, now));
        assert_eq!(
            collector.pmt_pid_from_current_pat(0x11, 2, &invalid_syntax),
            CurrentPatPmtPid::IgnoredNonConformingPat
        );
        for bytes in 1..=3 {
            let mut invalid = valid[..valid.len() - 4].to_vec();
            invalid[2] += bytes;
            invalid.extend(std::iter::repeat(0).take(usize::from(bytes)));
            let invalid = section_with_crc(invalid);
            assert!(!collector.push_section_at(0, &invalid, now));
            assert_eq!(
                collector.pmt_pid_from_current_pat(0x11, 2, &invalid),
                CurrentPatPmtPid::IgnoredNonConformingPat
            );
        }
        assert_eq!(
            collector.pmt_pid_from_current_pat(0x11, 2, &reassigned),
            CurrentPatPmtPid::Current { pid: Some(0x100) }
        );
        assert!(collector.push_section_at(0, &valid, now));
        assert!(!collector.push_section_at(0, &reassigned, now));
        assert_eq!(
            collector.pmt_pid_from_current_pat(0x11, 1, &reassigned),
            CurrentPatPmtPid::IgnoredOlderVersion
        );
        assert_eq!(
            collector.pmt_pid_from_current_pat(0x11, 1, &valid),
            CurrentPatPmtPid::Current { pid: Some(0x100) }
        );
        let other = pat(0x12, 1, 0, 0, 1);
        collector.push_section(0, &other);
        assert_eq!(
            collector.pmt_pid_from_current_pat(0x11, 1, &other),
            CurrentPatPmtPid::Current { pid: None }
        );
    }

    #[test]
    fn pat_before_sdt_exposes_pmt_pid_before_pmt_is_received() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xf0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);

        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat);
        collector.push_section(0x0011, &sdt);

        let state = collector.state();
        let facts = state
            .semantic_facts_by_service
            .iter()
            .find(|facts| facts.service_id == 1)
            .expect("サービス情報");

        assert_eq!(facts.pmt_pid, Some(0x0100));
        assert!(facts.pmt_pid_resolved);
        assert!(!facts.pmt_parsed);
        assert_eq!(collector.pmt_pids_for_section_filters(), vec![0x0100]);
        assert_eq!(
            state
                .snapshot
                .pmt_pids_by_service
                .iter()
                .find(|mapping| mapping.service_id == 1)
                .map(|mapping| mapping.pmt_pid),
            Some(0x0100)
        );
    }

    #[test]
    fn malformed_pmt_retransmission_never_replays_an_unparsed_program() {
        let pat =
            |version| section_with_crc(vec![0, 0xb0, 13, 0, 0x11, version, 0, 0, 0, 1, 0xe1, 0]);
        let broken = section_with_crc(vec![
            2, 0xb0, 0x12, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 6, 0x02, 0xe1, 1, 0xf0, 0,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        let now = std::time::Instant::now();
        assert!(collector.push_section_at(0, &pat(0xc1), now));
        assert!(collector.push_section_at(0x100, &broken, now));
        assert!(!collector.push_section_at(0x100, &broken, now));
        assert!(collector.push_section_at(0, &pat(0xc3), now));
        assert!(!collector.push_section_at(0x100, &broken, now));
    }

    #[test]
    fn pat_revision_reacquires_only_identical_current_pmt() {
        // 同じPMT PIDを使う別programの存在と、版更新後の同じPMT再送を対照する。
        let pat = |version, pid| {
            section_with_crc(vec![
                0, 0xb0, 0x11, 0, 0x11, version, 0, 0, 0, 1, 0xe1, pid, 0, 2, 0xe1, 0,
            ])
        };
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0, 0x11, 0xc1, 0, 0, 0, 0x11, 0, 0, 1, 0xfc, 0x80, 7, 0x48, 5, 2, 0,
            2, b'T', b'1',
        ]);
        let pmt = |version, last_pid| {
            section_with_crc(vec![
                2, 0xb0, 0x2c, 0, 1, version, 0, 0, 0xe1, 1, 0xf0, 0, 3, 0xe1, 1, 0xf0, 0, 6, 0xe1,
                0x14, 0xf0, 8, 0x52, 1, 0x31, 0xfd, 3, 0, 8, 1, 6, 0xe1, last_pid, 0xf0, 8, 0x52,
                1, 0x32, 0xfd, 3, 0, 8, 1,
            ])
        };
        let mut collector = ServiceDiscoveryCollector::default();
        let parsed = |collector: &ServiceDiscoveryCollector| {
            let state = collector.state();
            state
                .semantic_facts_by_service
                .iter()
                .find(|facts| facts.service_id == 1)
                .unwrap()
                .pmt_parsed
        };
        collector.push_section(0, &pat(0xc1, 0));
        collector.push_section(0x11, &sdt);
        collector.push_section(0x100, &pmt(0xc3, 0x15));
        assert!(parsed(&collector));
        collector.push_section(0, &pat(0xc3, 0));
        assert!(!parsed(&collector));
        collector.push_section(0x100, &pmt(0xc1, 0x15));
        assert!(!parsed(&collector), "旧PMTを採用しない");
        let storage = collector.section_storage();
        assert!(collector.push_section_at(0x100, &pmt(0xc3, 0x15), std::time::Instant::now()));
        assert!(parsed(&collector), "PAT改版後も現行PMTを再構築する");
        assert_eq!(collector.section_storage(), storage);
        assert!(!collector.push_section_at(0x100, &pmt(0xc3, 0x15), std::time::Instant::now()));
        collector.push_section(0, &pat(0xc5, 0));
        collector.push_section(0x100, &pmt(0xc3, 0x16));
        assert!(!parsed(&collector), "同版矛盾は採用しない");
        collector.push_section(0x100, &pmt(0xc3, 0x15));
        assert!(!parsed(&collector), "矛盾した同版は再送しても採用しない");
        collector.push_section(0x100, &pmt(0xc5, 0x15));
        assert!(parsed(&collector), "正常新版で回復");

        // SID 2によって旧PMT PIDは引き続き受信するが、SID 1の新所属へ読み替えない。
        collector.push_section(0, &pat(0xc7, 1));
        collector.push_section(0x100, &pmt(0xc5, 0x15));
        assert!(!parsed(&collector));
        collector.push_section(0x101, &pmt(0xc5, 0x15));
        assert!(parsed(&collector));
    }

    #[test]
    fn identical_pmt_recovery_is_limited_to_previously_parsed_pat_correspondence() {
        let pat = |tsid: u16, version, pid| {
            let [hi, lo] = tsid.to_be_bytes();
            section_with_crc(vec![0, 0xb0, 13, hi, lo, version, 0, 0, 0, 1, 0xe1, pid])
        };
        let sdt = |tsid: u16| {
            let [hi, lo] = tsid.to_be_bytes();
            section_with_crc(vec![
                0x42, 0xf0, 0x18, hi, lo, 0xc1, 0, 0, hi, lo, 0, 0, 1, 0xfc, 0x80, 7, 0x48, 5, 2,
                0, 2, b'T', b'1',
            ])
        };
        let pmt = |pcr| section_with_crc(vec![2, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0xe1, pcr, 0xf0, 0]);
        let pcr = |collector: &ServiceDiscoveryCollector, tsid| {
            let state = collector.state();
            let service = state
                .snapshot
                .services
                .iter()
                .find(|service| service.transport_stream_id == tsid)
                .unwrap();
            assert_eq!(service.pmt_parsed, service.pcr_pid.is_some());
            service.pcr_pid
        };
        for (a, b) in [(0x7fe0, 0x7fe1), (0x7fe1, 0x7fe0)] {
            let mut collector = ServiceDiscoveryCollector::default();
            collector.push_section(0, &pat(a, 0xc1, 1));
            collector.push_section(0x11, &sdt(a));
            collector.push_section(0x101, &pmt(2));
            assert_eq!(pcr(&collector, a), Some(0x102));
            collector.push_section(0, &pat(b, 0xc1, 1));
            collector.push_section(0x11, &sdt(b));
            assert_eq!(pcr(&collector, b), None);
            assert!(!collector.push_section_at(0x101, &pmt(2), std::time::Instant::now()));
            assert_eq!(pcr(&collector, b), None);

            collector.push_section(0, &pat(a, 0xc3, 1));
            assert_eq!(pcr(&collector, a), None);
            assert!(collector.push_section_at(0x101, &pmt(2), std::time::Instant::now()));
            assert_eq!(pcr(&collector, a), Some(0x102));
            assert_eq!(pcr(&collector, b), None);

            // 未取得のBを改版しても、Aの同版再送はBの根拠にならない。
            collector.push_section(0, &pat(b, 0xc3, 1));
            assert!(!collector.push_section_at(0x101, &pmt(2), std::time::Instant::now()));
            assert_eq!(pcr(&collector, a), Some(0x102));
            assert_eq!(pcr(&collector, b), None);

            // Bが旧PMT trackerを参照し続ける場合も、Aの対応が完成PATから
            // 消えた後に戻ったら、旧同版の再送を復元しない。
            collector.push_section(0, &pat(a, 0xc5, 5));
            collector.push_section(0, &pat(a, 0xc7, 1));
            assert!(!collector.push_section_at(0x101, &pmt(2), std::time::Instant::now()));
            assert_eq!(pcr(&collector, a), None);
            assert_eq!(pcr(&collector, b), None);

            // BのPIDが異なればB自身のPMTを採用できる。
            collector.push_section(0, &pat(b, 0xc5, 3));
            collector.push_section(0x103, &pmt(4));
            assert_eq!(pcr(&collector, a), None);
            assert_eq!(pcr(&collector, b), Some(0x104));
        }
    }

    #[test]
    fn version_change_replaces_changed_pat_state() {
        let mut collector = ServiceDiscoveryCollector::default();
        let pat_v1 = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc3, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let pat_v2 = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc5, 0x00, 0x00, 0x00, 0x02, 0xe2, 0x00,
        ]);
        collector.push_section(0x0000, &pat_v1);
        assert!(collector.state().snapshot.pmt_pids_by_service.is_empty());
        assert!(collector.state().component_complete(TableComponent::Pat));

        collector.push_section(0x0000, &pat_v2);
        let state = collector.state();
        assert!(state.component_complete(TableComponent::Pat));
        assert!(state
            .snapshot
            .pmt_pids_by_service
            .iter()
            .all(|m| m.service_id != 1));
        assert_eq!(
            state
                .snapshot
                .pmt_pids_by_service
                .iter()
                .find(|m| m.service_id == 2)
                .map(|m| m.pmt_pid),
            None
        );
    }

    #[test]
    fn tracker_does_not_mix_versions() {
        let mut collector = ServiceDiscoveryCollector::default();
        let pat_v1_sec0 = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc3, 0x00, 0x01, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let pat_v2_sec1 = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc5, 0x01, 0x01, 0x00, 0x01, 0xe1, 0x00,
        ]);
        collector.push_section(0x0000, &pat_v1_sec0);
        collector.push_section(0x0000, &pat_v2_sec1);
        assert!(!collector.state().component_complete(TableComponent::Pat));
    }
}

#[cfg(test)]
mod ca_metadata_tests {
    use super::*;

    fn section_with_crc(mut body: Vec<u8>) -> Vec<u8> {
        let crc = crate::sections::crc32_mpeg(&body);
        body.extend_from_slice(&crc.to_be_bytes());
        body
    }

    #[test]
    fn cat_ca_descriptor_is_preserved() {
        let cat = section_with_crc(vec![
            0x01, 0xb0, 0x0f, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x09, 0x04, 0x00, 0x05, 0xe1, 0x23,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0001, &cat);
        let state = collector.state();
        assert_eq!(state.snapshot.cat_ca.descriptors.len(), 1);
        assert_eq!(state.snapshot.cat_ca.descriptors[0].ca_pid, 0x0123);
    }

    #[test]
    fn cat_version_change_replaces_removed_ca_descriptor() {
        let cat_v1 = section_with_crc(vec![
            0x01, 0xb0, 0x0f, 0x00, 0x01, 0xc3, 0x00, 0x00, 0x09, 0x04, 0x00, 0x05, 0xe1, 0x23,
        ]);
        let cat_v2 = section_with_crc(vec![
            0x01, 0xb0, 0x0f, 0x00, 0x01, 0xc5, 0x00, 0x00, 0x09, 0x04, 0x00, 0x05, 0xe1, 0x24,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0001, &cat_v1);
        assert_eq!(
            collector.state().snapshot.cat_ca.descriptors[0].ca_pid,
            0x0123
        );
        collector.push_section(0x0001, &cat_v2);
        let descriptors = &collector.state().snapshot.cat_ca.descriptors;
        assert_eq!(descriptors.len(), 1);
        assert_eq!(descriptors[0].ca_pid, 0x0124);
    }

    #[test]
    fn cat_nonzero_section_numbers_do_not_merge_or_replace_valid_state() {
        let valid = section_with_crc(vec![
            0x01, 0xb0, 0x0f, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x09, 0x04, 0x00, 0x05, 0xe1, 0x20,
        ]);
        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0001, &valid);
        assert_eq!(
            collector.state().snapshot.cat_ca.descriptors[0].ca_pid,
            0x0120
        );
        for (number, last_number) in [(0, 1), (1, 0), (1, 1)] {
            let invalid = section_with_crc(vec![
                0x01,
                0xb0,
                0x0f,
                0x00,
                0x01,
                0xc3,
                number,
                last_number,
                0x09,
                0x04,
                0x00,
                0x05,
                0xe1,
                0x23 + number,
            ]);
            collector.push_section(0x0001, &invalid);
            let descriptors = &collector.state().snapshot.cat_ca.descriptors;
            assert_eq!(descriptors.len(), 1);
            assert_eq!(descriptors[0].ca_pid, 0x0120);
        }
        let replacement = section_with_crc(vec![
            0x01, 0xb0, 0x0f, 0x00, 0x01, 0xc3, 0x00, 0x00, 0x09, 0x04, 0x00, 0x05, 0xe1, 0x25,
        ]);
        collector.push_section(0x0001, &replacement);
        let descriptors = &collector.state().snapshot.cat_ca.descriptors;
        assert_eq!(descriptors.len(), 1);
        assert_eq!(descriptors[0].ca_pid, 0x0125);
    }

    #[test]
    fn ca_metadata_is_preserved_in_raw_service_and_semantic_facts() {
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let sdt_scrambled = section_with_crc(vec![
            0x42, 0xf0, 0x18, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xf0, 0x07, 0x48, 0x05, 0x01, 0x00, 0x02, b'T', b'1',
        ]);
        let pmt_with_ca = section_with_crc(vec![
            0x02, 0xb0, 0x23, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x06, 0x09, 0x04,
            0x00, 0x05, 0xe1, 0x23, 0x1b, 0xe1, 0x01, 0xf0, 0x06, 0x09, 0x04, 0x00, 0x05, 0xe1,
            0x24, 0x0f, 0xe1, 0x02, 0xf0, 0x00,
        ]);
        let cat = section_with_crc(vec![
            0x01, 0xb0, 0x0f, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x09, 0x04, 0x00, 0x05, 0xe1, 0x00,
        ]);

        let mut collector = ServiceDiscoveryCollector::default();
        collector.push_section(0x0000, &pat);
        collector.push_section(0x0011, &sdt_scrambled);
        collector.push_section(0x0100, &pmt_with_ca);
        collector.push_section(0x0001, &cat);

        let state = collector.state();
        let service = state
            .snapshot
            .services
            .iter()
            .find(|s| s.service_id == 1)
            .expect("raw service");
        assert_eq!(service.program_ca_descriptors.len(), 1);
        assert_eq!(service.program_ca_descriptors[0].ca_pid, 0x0123);
        let video_ca = service
            .es_ca_descriptors
            .iter()
            .find(|m| m.elementary_pid == 0x0101)
            .expect("video ES CA情報");
        assert_eq!(video_ca.descriptors[0].ca_pid, 0x0124);
        assert_eq!(state.snapshot.cat_ca.descriptors[0].ca_pid, 0x0100);

        let facts = state
            .semantic_facts_by_service
            .iter()
            .find(|p| p.service_id == 1)
            .expect("semantic facts");
        assert_eq!(facts.free_ca_mode, Some(true));
        assert!(facts.requires_cas);
        assert_eq!(facts.elementary_streams.len(), 2);
    }
}

#[cfg(test)]
mod service_scoped_ca_metadata_tests {
    use super::*;
    use crate::ca_descriptor::CaDescriptor;

    #[test]
    fn cat_only_does_not_make_service_scoped_ca() {
        let service = DiscoveredService {
            service_id: 101,
            transport_stream_id: 16625,
            original_network_id: 4,
            ..Default::default()
        };
        assert!(service.program_ca_descriptors.is_empty());
        assert!(service.es_ca_descriptors.is_empty());
    }

    #[test]
    fn pmt_program_or_es_ca_is_service_scoped() {
        let ca = CaDescriptor {
            ca_system_id: 0x0005,
            ca_pid: 0x0100,
            private_data: vec![1, 2, 3],
            raw_descriptor: vec![0x09, 0x07, 0x00, 0x05, 0xe1, 0x00, 1, 2, 3],
        };
        let service = DiscoveredService {
            service_id: 101,
            transport_stream_id: 16625,
            original_network_id: 4,
            program_ca_descriptors: vec![ca.clone()],
            es_ca_descriptors: vec![EsCaMetadata {
                elementary_pid: 0x0200,
                descriptors: vec![ca],
            }],
            ..Default::default()
        };
        assert!(!service.program_ca_descriptors.is_empty());
        assert!(!service.es_ca_descriptors.is_empty());
        assert_eq!(service.es_ca_descriptors[0].elementary_pid, 0x0200);
    }
}

#[cfg(test)]
mod section_tracker_consistency_tests {
    use super::{parse_nit_transport_metadata, NitNetworkName, SectionTracker};

    #[test]
    fn partial_reception_descriptor_exposes_only_listed_service_ids() {
        let descriptors = [0xfb, 4, 0x01, 0x01, 0x01, 0x02];
        let metadata =
            parse_nit_transport_metadata(&descriptors, false, &mut NitNetworkName::default());
        assert_eq!(
            metadata
                .partial_reception_services
                .into_iter()
                .collect::<Vec<_>>(),
            vec![0x0101, 0x0102],
        );

        let malformed = [0xfb, 3, 0x01, 0x01, 0xff];
        assert!(
            parse_nit_transport_metadata(&malformed, false, &mut NitNetworkName::default())
                .partial_reception_services
                .is_empty()
        );
    }

    #[test]
    fn conflicting_last_section_number_never_becomes_complete() {
        let mut tracker = SectionTracker::default();
        tracker.mark_seen(3, 0, 1);
        tracker.mark_seen(3, 1, 0);
        assert!(!tracker.is_complete());
    }

    #[test]
    fn section_number_above_last_section_number_is_inconsistent() {
        let mut tracker = SectionTracker::default();
        tracker.mark_seen(3, 2, 1);
        assert!(!tracker.is_complete());
    }

    #[test]
    fn consistent_version_completes_normally() {
        let mut tracker = SectionTracker::default();
        tracker.mark_seen(3, 0, 1);
        tracker.mark_seen(3, 1, 1);
        assert!(tracker.is_complete());
    }
}
