mod arib_string;
mod broadcast_clock;
mod ca_descriptor;
mod descriptors;
mod discovery_requirements;
mod eit;
mod jni_logging;
mod jvm_snapshot_generated;
pub(crate) mod provider_data;
mod sections;
mod service_discovery;

use broadcast_clock::{parse_broadcast_clock, BroadcastClockFact};
use ca_descriptor::MalformedCaDescriptorDiagnostic;
use descriptors::json_escape;
use discovery_requirements::DiscoveryProfile;
use eit::{EitEvent, H_EIT_PID, L_EIT_PID, M_EIT_PID};
use jni::objects::{JByteArray, JClass, JObject, JString, JThrowable, JValue};
use jni::sys::{jint, jintArray, jlong, jobject, jstring};
use jni::JNIEnv;
use maleicacid_arib_si_engine_core::codec_probe_dto::AacConfigurationProbeDto;
use maleicacid_arib_si_engine_core::eit_instances::{EitInstanceState, EitInstances};
use maleicacid_arib_si_engine_core::runtime_snapshot_build;
use maleicacid_arib_si_engine_core::runtime_snapshot_dto::{
    BroadcastClockDto, BulkSnapshotDto, EitInstanceDto, MalformedCaDescriptorCountDto,
    ParserDiagnosticDto, ServiceSemanticFactsDto, SiCollectionSnapshotDto, TableRequirementDto,
    TransportSemanticFactsDto,
};
use provider_data as provider_data_api;
use sections::{parse_section_header, section_crc_valid_with_header, SectionHeader};
use service_discovery::{
    CurrentPatPmtPid, DiscoveryCollectionState, DiscoveryPublishStage, ServiceDiscoveryCollector,
};
use std::collections::BTreeMap;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::Instant;

const STATUS_OK: jint = 0;
const STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE: jint = 1;
const STATUS_INVALID_HANDLE: jint = -1;
const STATUS_INVALID_PID: jint = -2;
const STATUS_INVALID_SECTION: jint = -3;
const STATUS_MALFORMED_DESCRIPTOR: jint = -4;
const STATUS_JNI_ERROR: jint = -6;
const STATUS_INTERNAL_ERROR: jint = -7;
const STATUS_INVALID_DISCOVERY_PROFILE: jint = -8;
const STATUS_COLLECTION_LIMIT_EXCEEDED: jint = -9;
const MAX_RETAINED_SECTION_BYTES: usize = 4 * 1024 * 1024;
const MAX_RETAINED_SECTIONS: usize = 8192;

const DISCOVERY_STAGE_INCOMPLETE: jint = 0;
const DISCOVERY_STAGE_PARTIAL: jint = 1;
const DISCOVERY_STAGE_COMPLETE: jint = 2;

const SI_REGISTRY_LOCK_NAME: &str = "arib_si_registry";
const SI_PARSER_LOCK_NAME: &str = "arib_si_parser_state";
static SI_MODULE_ABNORMAL: AtomicBool = AtomicBool::new(false);
static SI_MUTEX_POISON_COUNT: AtomicU64 = AtomicU64::new(0);

fn record_si_mutex_poison(lock_name: &'static str) {
    let count = SI_MUTEX_POISON_COUNT
        .fetch_add(1, Ordering::Relaxed)
        .saturating_add(1);
    SI_MODULE_ABNORMAL.store(true, Ordering::Release);
    eprintln!("ARIB SI mutex汚染: lock={lock_name} poison_count={count}");
}

fn si_module_is_healthy() -> bool {
    !SI_MODULE_ABNORMAL.load(Ordering::Acquire)
}

struct ParserState {
    identity_exhausted: bool,
    collector: ServiceDiscoveryCollector,
    eit_instances: EitInstances,
    sections_seen: i64,
    last_status: jint,
    invalid_section_reason: Option<InvalidSectionReason>,
    latest_broadcast_clock: Option<BroadcastClockFact>,
}

#[derive(Clone, Copy)]
enum InvalidSectionReason {
    Header,
    Length,
    Clock,
    Crc,
    PatShape,
}

impl InvalidSectionReason {
    fn diagnostic(self) -> ParserDiagnosticDto {
        let (code, message) = match self {
            Self::Header => (
                "SECTION_HEADER_INVALID",
                "section headerが不正または途中で切れています",
            ),
            Self::Length => ("SECTION_LENGTH_MISMATCH", "section長が入力長と一致しません"),
            Self::Clock => ("BROADCAST_CLOCK_INVALID", "放送時刻sectionが不正です"),
            Self::Crc => ("SECTION_CRC_MISMATCH", "section CRCが一致しません"),
            Self::PatShape => (
                "PAT_STRUCTURE_INVALID",
                "PATの単一section形式またはprogram loop長が不正です",
            ),
        };
        ParserDiagnosticDto {
            code: code.to_string(),
            message: message.to_string(),
            severity: Some("error".to_string()),
        }
    }
}

impl Default for ParserState {
    fn default() -> Self {
        Self {
            identity_exhausted: false,
            eit_instances: EitInstances::default(),
            collector: ServiceDiscoveryCollector::default(),
            sections_seen: 0,
            last_status: STATUS_OK,
            invalid_section_reason: None,
            latest_broadcast_clock: None,
        }
    }
}

impl ParserState {
    fn mark_identity_exhausted(&mut self) {
        self.identity_exhausted = true;
        self.collector.reset_collection();
        self.eit_instances = EitInstances::default();
        self.latest_broadcast_clock = None;
        self.invalid_section_reason = None;
        self.last_status = STATUS_INTERNAL_ERROR;
    }

    fn maintain_at(&mut self, now: Instant) {
        self.eit_instances.expire_at(now);
    }

    fn is_section_for_discovery(&self, pid: u16, table_id: u8) -> bool {
        is_fixed_pid_si_table_for_discovery(pid, table_id)
            || (table_id == 0x02 && self.collector.is_known_pmt_pid(pid))
    }

    #[cfg(test)]
    fn ingest_section(&mut self, pid: u16, section: &[u8]) -> jint {
        self.ingest_section_with_completion(pid, section, &mut None)
    }

    fn ingest_section_with_completion(
        &mut self,
        pid: u16,
        section: &[u8],
        completion: &mut Option<(SectionHeader, Option<u16>)>,
    ) -> jint {
        let now = Instant::now();
        self.maintain_at(now);
        if self.identity_exhausted {
            return STATUS_INTERNAL_ERROR;
        }
        self.invalid_section_reason = None;
        let Some(header) = parse_section_header(section) else {
            self.last_status = STATUS_INVALID_SECTION;
            self.invalid_section_reason = Some(InvalidSectionReason::Header);
            return STATUS_INVALID_SECTION;
        };
        if header.total_length != section.len() {
            self.last_status = STATUS_INVALID_SECTION;
            self.invalid_section_reason = Some(InvalidSectionReason::Length);
            return STATUS_INVALID_SECTION;
        }

        let is_eit = matches!((pid, header.table_id), (H_EIT_PID, 0x4e..=0x6f))
            || (matches!(pid, M_EIT_PID | L_EIT_PID)
                && header.table_id == 0x4e
                && self.collector.discovery_profile() == DiscoveryProfile::IsdbT);
        if is_eit {
            if !section_crc_valid_with_header(section, &header) {
                self.last_status = STATUS_INVALID_SECTION;
                self.invalid_section_reason = Some(InvalidSectionReason::Crc);
                return self.last_status;
            }
            if self.eit_instances.is_section_announced(pid, section) {
                if !self.eit_instances.admits_section_at(
                    pid,
                    section,
                    now,
                    (MAX_RETAINED_SECTION_BYTES, MAX_RETAINED_SECTIONS),
                ) {
                    self.last_status = STATUS_COLLECTION_LIMIT_EXCEEDED;
                    return self.last_status;
                }
                self.eit_instances
                    .ingest_at(pid, section, now, self.sections_seen);
            }
        }
        let Some(next_sections_seen) = self.sections_seen.checked_add(1) else {
            self.mark_identity_exhausted();
            return STATUS_INTERNAL_ERROR;
        };
        self.sections_seen = next_sections_seen;
        let table_id = header.table_id;
        if pid == 0x0014 && matches!(table_id, 0x70 | 0x73) {
            let Some(clock) = parse_broadcast_clock(section, &header) else {
                self.last_status = STATUS_INVALID_SECTION;
                self.invalid_section_reason = Some(InvalidSectionReason::Clock);
                return STATUS_INVALID_SECTION;
            };
            self.latest_broadcast_clock = Some(clock);
            self.last_status = STATUS_OK;
            return STATUS_OK;
        }
        if is_eit {
            self.last_status = if header.current_next_indicator == Some(true) {
                STATUS_OK
            } else {
                STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE
            };
            return self.last_status;
        }
        if self.is_section_for_discovery(pid, table_id) {
            if header.current_next_indicator == Some(false) {
                self.last_status = STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE;
                return STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE;
            }
            if header.syntax && !section_crc_valid_with_header(section, &header) {
                self.last_status = STATUS_INVALID_SECTION;
                self.invalid_section_reason = Some(InvalidSectionReason::Crc);
                return STATUS_INVALID_SECTION;
            }
            if pid == 0 && table_id == 0 && !service_discovery::valid_arib_pat(section) {
                self.last_status = STATUS_INVALID_SECTION;
                self.invalid_section_reason = Some(InvalidSectionReason::PatShape);
                return STATUS_INVALID_SECTION;
            }
            // 不正descriptor loopは診断付き入力として扱い、意味解析前に
            // section全体を破棄する理由にはしない。復旧不能なsection length / CRC errorは上で拒否する。
            if !self.collector.admits_section_at(
                pid,
                section,
                now,
                (MAX_RETAINED_SECTION_BYTES, MAX_RETAINED_SECTIONS),
            ) {
                self.last_status = STATUS_COLLECTION_LIMIT_EXCEEDED;
                return self.last_status;
            }
            let (changed, malformed_descriptor_loop) = self
                .collector
                .push_section_at_with_diagnostics(pid, section, now);
            // 新規sectionで完成した時だけ記録する。同じ版の再送にもSTATUS_OKを返す。
            if changed
                && matches!(table_id, 0x40 | 0x42)
                && self.collector.has_complete_actual_section(pid, section)
            {
                // ログのONID表示には予約欄を含む固定部全体が必要。
                let onid = if table_id == 0x42 && header.total_length >= 15 {
                    service_discovery::sdt_transport_scope_from_section(section)
                        .map(|(_, onid)| onid)
                } else {
                    None
                };
                *completion = Some((header, onid));
            }
            if changed && table_id == 0x42 {
                if let Some((tsid, onid, flags)) = self.collector.confirmed_sdt_eit_flags(section) {
                    self.eit_instances.apply_sdt_eit_flags(tsid, onid, flags);
                }
            }
            self.last_status = if malformed_descriptor_loop {
                STATUS_MALFORMED_DESCRIPTOR
            } else {
                STATUS_OK
            };
            self.last_status
        } else {
            self.last_status = STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE;
            STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE
        }
    }

    #[cfg(test)]
    fn snapshot(&self) -> service_discovery::DiscoverySnapshot {
        self.collector.state().snapshot
    }

    #[cfg(test)]
    fn services(&self) -> Vec<service_discovery::DiscoveredService> {
        self.snapshot().services
    }

    fn sdt_actual_transport_keys(&self) -> Vec<(u16, u16)> {
        self.collector.sdt_actual_transport_keys()
    }
}

fn json_string(value: &str) -> String {
    format!("\"{}\"", json_escape(value))
}

fn malformed_ca_descriptor_counts(
    diagnostics: &[MalformedCaDescriptorDiagnostic],
) -> Vec<MalformedCaDescriptorCountDto> {
    let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
    for diagnostic in diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.service_id.is_some())
    {
        if let Some(service_id) = diagnostic.service_id {
            *counts.entry(service_id).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .map(|(service_id, count)| MalformedCaDescriptorCountDto {
            service_id: i32::from(service_id),
            count: i32::try_from(count).unwrap_or(i32::MAX),
        })
        .collect()
}

struct CollectionProjectionFacts {
    discovery_stage: i32,
    table_requirements: Vec<TableRequirementDto>,
    transport_semantic_facts: Vec<TransportSemanticFactsDto>,
    eit_instances: Vec<EitInstanceDto>,
    service_semantic_facts: Vec<ServiceSemanticFactsDto>,
    parser_diagnostics: Vec<ParserDiagnosticDto>,
}

// 同じparser lockで確定した所有値だけを渡す。DTO投影はparser stateを参照しない。
struct CollectionSnapshotFacts {
    collection: DiscoveryCollectionState,
    eit_instances: Vec<EitInstanceState>,
    actual_transport_keys: Vec<(u16, u16)>,
    ingest_sequence: i64,
    last_status: jint,
    invalid_section_reason: Option<InvalidSectionReason>,
}

impl CollectionSnapshotFacts {
    fn capture(state: &mut ParserState) -> Self {
        state.maintain_at(Instant::now());
        Self {
            collection: state.collector.state(),
            eit_instances: state.eit_instances.states(),
            actual_transport_keys: state.sdt_actual_transport_keys(),
            ingest_sequence: state.sections_seen,
            last_status: state.last_status,
            invalid_section_reason: state.invalid_section_reason,
        }
    }

    fn project(&self) -> CollectionProjectionFacts {
        let discovery_stage = self.collection.publish_stage();
        let snapshot = &self.collection.snapshot;
        let mut parser_diagnostics =
            parser_diagnostics(self.ingest_sequence, self.last_status, snapshot);
        if let Some(reason) = self.invalid_section_reason {
            parser_diagnostics.push(reason.diagnostic());
        }
        CollectionProjectionFacts {
            discovery_stage: discovery_stage_to_jint(discovery_stage),
            table_requirements: self
                .collection
                .table_requirements
                .iter()
                .map(runtime_snapshot_build::table_requirement)
                .collect(),
            transport_semantic_facts: snapshot
                .transports
                .iter()
                .map(|transport| {
                    runtime_snapshot_build::transport(
                        transport,
                        self.actual_transport_keys.contains(&(
                            transport.transport_stream_id,
                            transport.original_network_id,
                        )),
                    )
                })
                .collect(),
            eit_instances: self
                .eit_instances
                .iter()
                .map(runtime_snapshot_build::eit_instance)
                .collect(),
            service_semantic_facts: self
                .collection
                .semantic_facts_by_service
                .iter()
                .map(runtime_snapshot_build::service_semantic_facts)
                .collect(),
            parser_diagnostics,
        }
    }

    fn into_dto(self) -> SiCollectionSnapshotDto {
        let facts = self.project();
        SiCollectionSnapshotDto {
            discovery_stage: facts.discovery_stage,
            table_requirements: facts.table_requirements,
            transport_semantic_facts: facts.transport_semantic_facts,
            eit_instances: facts.eit_instances,
            service_semantic_facts: facts.service_semantic_facts,
            parser_diagnostics: facts.parser_diagnostics,
        }
    }
}

struct BulkSnapshotFacts {
    collection: CollectionSnapshotFacts,
    events: Vec<EitEvent>,
    broadcast_clock: Option<BroadcastClockFact>,
}

impl BulkSnapshotFacts {
    #[cfg(test)]
    fn capture(state: &mut ParserState) -> Self {
        Self::capture_for_live(state, None)
    }

    fn capture_for_live(state: &mut ParserState, service: Option<(u16, u16, u16)>) -> Self {
        Self {
            collection: CollectionSnapshotFacts::capture(state),
            events: state.eit_instances.events_for_live(service),
            broadcast_clock: state.latest_broadcast_clock,
        }
    }

    fn into_dto(self) -> BulkSnapshotDto {
        let facts = self.collection.project();
        let snapshot = &self.collection.collection.snapshot;
        let events = self
            .events
            .iter()
            .map(|event| {
                let stable_identity = event.timing_state.has_stable_identity().then(|| {
                    provider_data_api::build_program_key(
                        i32::from(event.original_network_id),
                        i32::from(event.transport_stream_id),
                        i32::from(event.service_id),
                        i32::from(event.event_id),
                    )
                });
                runtime_snapshot_build::event(event, stable_identity)
            })
            .collect();

        BulkSnapshotDto {
            ingest_sequence: self.collection.ingest_sequence,
            discovery_stage: facts.discovery_stage,
            broadcast_clock: self.broadcast_clock.map(broadcast_clock_dto),
            table_requirements: facts.table_requirements,
            cat_ca_metadata: snapshot
                .cat_ca
                .descriptors
                .iter()
                .map(|ca| {
                    runtime_snapshot_build::ca_metadata(
                        None,
                        ca,
                        None,
                        Some(ca.ca_pid),
                        None,
                        "CAT",
                    )
                })
                .collect(),
            malformed_ca_descriptor_diagnostics: snapshot
                .malformed_ca_descriptor_diagnostics
                .iter()
                .map(runtime_snapshot_build::malformed_ca)
                .collect(),
            malformed_ca_descriptor_counts: malformed_ca_descriptor_counts(
                &snapshot.malformed_ca_descriptor_diagnostics,
            ),
            transport_semantic_facts: facts.transport_semantic_facts,
            events,
            eit_instances: facts.eit_instances,
            service_semantic_facts: facts.service_semantic_facts,
            parser_diagnostics: facts.parser_diagnostics,
        }
    }
}

fn broadcast_clock_dto(clock: BroadcastClockFact) -> BroadcastClockDto {
    BroadcastClockDto {
        table_id: i32::from(clock.table_id),
        mjd: i32::from(clock.mjd),
        millis_of_day: i64::from(clock.millis_of_day),
    }
}

#[cfg(test)]
fn build_si_collection_snapshot(state: &mut ParserState) -> SiCollectionSnapshotDto {
    CollectionSnapshotFacts::capture(state).into_dto()
}

#[cfg(test)]
fn build_bulk_snapshot(state: &mut ParserState) -> BulkSnapshotDto {
    BulkSnapshotFacts::capture(state).into_dto()
}

fn parser_diagnostics(
    sections_seen: i64,
    last_status: jint,
    snapshot: &service_discovery::DiscoverySnapshot,
) -> Vec<ParserDiagnosticDto> {
    let message = format!("sectionsSeen={} lastStatus={}", sections_seen, last_status);
    let mut diagnostics = vec![ParserDiagnosticDto {
        code: "PARSER_STATE".to_string(),
        message,
        severity: Some("info".to_string()),
    }];
    if last_status == STATUS_COLLECTION_LIMIT_EXCEEDED {
        diagnostics.push(ParserDiagnosticDto {
            code: "COLLECTION_LIMIT_EXCEEDED".to_string(),
            severity: Some("error".to_string()),
            message: "SI表の保持上限を超える入力を拒否しました。既存の事実は保持します".to_string(),
        });
    }
    let mut text_diagnostics = snapshot
        .services
        .iter()
        .flat_map(|service| {
            service.text_decode_diagnostics.iter().map(|diagnostic| {
                format!(
                    "service={}/{}/{} {}",
                    service.original_network_id,
                    service.transport_stream_id,
                    service.service_id,
                    diagnostic.message,
                )
            })
        })
        .chain(snapshot.transports.iter().flat_map(|transport| {
            transport.text_decode_diagnostics.iter().map(|diagnostic| {
                format!(
                    "transport={}/{} {}",
                    transport.original_network_id,
                    transport.transport_stream_id,
                    diagnostic.message,
                )
            })
        }))
        .collect::<Vec<_>>();
    text_diagnostics.sort();
    text_diagnostics.dedup();
    diagnostics.extend(
        text_diagnostics
            .into_iter()
            .map(|message| ParserDiagnosticDto {
                code: "ARIB_SI_TEXT_REPLACED".to_string(),
                message,
                severity: Some("warning".to_string()),
            }),
    );
    diagnostics
}

fn is_fixed_pid_si_table_for_discovery(pid: u16, table_id: u8) -> bool {
    matches!(
        (pid, table_id),
        (0x0000, 0x00)
            | (0x0001, 0x01)
            | (0x0010, 0x40 | 0x41)
            | (0x0011, 0x42 | 0x46 | 0x4a)
            | (0x0014, 0x70 | 0x73)
    )
}

#[derive(Default)]
struct ParserRegistry {
    next_handle: jlong,
    parsers: BTreeMap<jlong, Arc<Mutex<ParserState>>>,
}

impl ParserRegistry {
    fn create(&mut self) -> Option<jlong> {
        let mut candidate = self.next_handle;
        for _ in 0..=self.parsers.len() {
            candidate = if candidate == jlong::MAX {
                1
            } else {
                candidate + 1
            };
            if candidate > 0 && !self.parsers.contains_key(&candidate) {
                self.next_handle = candidate;
                self.parsers
                    .insert(candidate, Arc::new(Mutex::new(ParserState::default())));
                return Some(candidate);
            }
        }
        None
    }

    fn remove(&mut self, handle: jlong) -> bool {
        self.parsers.remove(&handle).is_some()
    }

    fn get(&self, handle: jlong) -> Option<Arc<Mutex<ParserState>>> {
        self.parsers.get(&handle).cloned()
    }
}

static REGISTRY: OnceLock<Mutex<ParserRegistry>> = OnceLock::new();

fn registry() -> &'static Mutex<ParserRegistry> {
    REGISTRY.get_or_init(|| Mutex::new(ParserRegistry::default()))
}

fn with_state_mut(
    handle: jlong,
    default_value: jint,
    f: impl FnOnce(&mut ParserState) -> jint,
) -> jint {
    if !si_module_is_healthy() {
        return STATUS_INTERNAL_ERROR;
    }
    let parser = match registry().lock() {
        Ok(guard) => guard.get(handle),
        Err(_) => {
            record_si_mutex_poison(SI_REGISTRY_LOCK_NAME);
            return STATUS_INTERNAL_ERROR;
        }
    };
    let Some(parser) = parser else {
        return default_value;
    };
    let result = match parser.lock() {
        Ok(mut guard) => {
            if guard.identity_exhausted {
                STATUS_INTERNAL_ERROR
            } else {
                f(&mut guard)
            }
        }
        Err(_) => {
            record_si_mutex_poison(SI_PARSER_LOCK_NAME);
            STATUS_INTERNAL_ERROR
        }
    };
    result
}

#[derive(Clone, Copy, Debug)]
enum SiJniFailureReason {
    ModuleAbnormal,
    RegistryPoisoned,
    ParserPoisoned,
    InvalidHandle,
    IdentityExhausted,
    JniInput,
    JniOutput,
}

impl SiJniFailureReason {
    fn code(self) -> &'static str {
        match self {
            Self::ModuleAbnormal => "MODULE_ABNORMAL",
            Self::RegistryPoisoned => "REGISTRY_POISONED",
            Self::ParserPoisoned => "PARSER_POISONED",
            Self::InvalidHandle => "INVALID_HANDLE",
            Self::IdentityExhausted => "IDENTITY_EXHAUSTED",
            Self::JniInput => "JNI_INPUT",
            Self::JniOutput => "JNI_OUTPUT",
        }
    }

    fn failure(self, detail: impl ToString) -> SiJniFailure {
        SiJniFailure {
            reason: self,
            detail: detail.to_string(),
        }
    }
}

#[derive(Debug)]
struct SiJniFailure {
    reason: SiJniFailureReason,
    detail: String,
}

fn throw_si_failure(env: &mut JNIEnv<'_>, failure: SiJniFailure) -> jstring {
    let thrown = (|| -> jni::errors::Result<()> {
        if env.exception_check()? {
            return Ok(());
        }
        let reason = JObject::from(env.new_string(failure.reason.code())?);
        let detail = JObject::from(env.new_string(&failure.detail)?);
        let exception = env.new_object(
            "com/maleicacid/tvinput/aribsi/NativeSiException",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            &[JValue::Object(&reason), JValue::Object(&detail)],
        )?;
        env.throw(JThrowable::from(exception))
    })();
    if let Err(error) = thrown {
        // VMの保留例外は消去しない。例外なしのnullもKotlinの受取入口が拒否する。
        eprintln!("SI JNI failure={failure:?}; exception delivery failure={error}");
    }
    ptr::null_mut()
}

fn java_string(env: &mut JNIEnv<'_>, value: Result<String, SiJniFailure>) -> jstring {
    let value = match value {
        Ok(value) => value,
        Err(failure) => return throw_si_failure(env, failure),
    };
    match env.new_string(value) {
        Ok(s) => s.into_raw(),
        Err(error) => throw_si_failure(env, SiJniFailureReason::JniOutput.failure(error)),
    }
}

fn discovery_stage_to_jint(stage: DiscoveryPublishStage) -> jint {
    match stage {
        DiscoveryPublishStage::Incomplete => DISCOVERY_STAGE_INCOMPLETE,
        DiscoveryPublishStage::Partial => DISCOVERY_STAGE_PARTIAL,
        DiscoveryPublishStage::Complete => DISCOVERY_STAGE_COMPLETE,
    }
}

fn snapshot_registry() -> Result<&'static Mutex<ParserRegistry>, SiJniFailure> {
    if !si_module_is_healthy() {
        return Err(SiJniFailureReason::ModuleAbnormal.failure("SI moduleが異常状態です"));
    }
    Ok(registry())
}

fn snapshot_registry_poisoned() -> SiJniFailure {
    record_si_mutex_poison(SI_REGISTRY_LOCK_NAME);
    SiJniFailureReason::RegistryPoisoned.failure(SI_REGISTRY_LOCK_NAME)
}

fn snapshot_parser_from_registry(
    handle: jlong,
    guard: MutexGuard<'_, ParserRegistry>,
) -> Result<Arc<Mutex<ParserState>>, SiJniFailure> {
    guard
        .get(handle)
        .ok_or_else(|| SiJniFailureReason::InvalidHandle.failure(handle))
}

fn snapshot_parser(handle: jlong) -> Result<Arc<Mutex<ParserState>>, SiJniFailure> {
    let guard = snapshot_registry()?
        .lock()
        .map_err(|_| snapshot_registry_poisoned())?;
    snapshot_parser_from_registry(handle, guard)
}

fn lock_snapshot_parser(
    parser: &Mutex<ParserState>,
) -> Result<MutexGuard<'_, ParserState>, SiJniFailure> {
    parser.lock().map_err(|_| {
        record_si_mutex_poison(SI_PARSER_LOCK_NAME);
        SiJniFailureReason::ParserPoisoned.failure(SI_PARSER_LOCK_NAME)
    })
}

fn try_lock_snapshot_parser(
    parser: &Mutex<ParserState>,
) -> Result<Option<MutexGuard<'_, ParserState>>, SiJniFailure> {
    match parser.try_lock() {
        Ok(guard) => Ok(Some(guard)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Poisoned(_)) => {
            record_si_mutex_poison(SI_PARSER_LOCK_NAME);
            Err(SiJniFailureReason::ParserPoisoned.failure(SI_PARSER_LOCK_NAME))
        }
    }
}

fn snapshot_si_collection_typed(handle: jlong) -> Result<SiCollectionSnapshotDto, SiJniFailure> {
    let parser = snapshot_parser(handle)?;
    let mut guard = lock_snapshot_parser(&parser)?;
    if guard.identity_exhausted {
        return Err(
            SiJniFailureReason::IdentityExhausted.failure("SI runtime identityが枯渇しました")
        );
    }
    let facts = CollectionSnapshotFacts::capture(&mut guard);
    if guard.identity_exhausted {
        return Err(
            SiJniFailureReason::IdentityExhausted.failure("SI runtime identityが枯渇しました")
        );
    }
    drop(guard);
    Ok(facts.into_dto())
}

fn try_snapshot_si_collection_typed(
    handle: jlong,
) -> Result<Option<SiCollectionSnapshotDto>, SiJniFailure> {
    let registry_guard = match snapshot_registry()?.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Poisoned(_)) => return Err(snapshot_registry_poisoned()),
    };
    let parser = snapshot_parser_from_registry(handle, registry_guard)?;
    let Some(mut guard) = try_lock_snapshot_parser(&parser)? else {
        return Ok(None);
    };
    if guard.identity_exhausted {
        return Err(
            SiJniFailureReason::IdentityExhausted.failure("SI runtime identityが枯渇しました")
        );
    }
    let facts = CollectionSnapshotFacts::capture(&mut guard);
    if guard.identity_exhausted {
        return Err(
            SiJniFailureReason::IdentityExhausted.failure("SI runtime identityが枯渇しました")
        );
    }
    drop(guard);
    Ok(Some(facts.into_dto()))
}

#[cfg(test)]
mod nonblocking_collection_snapshot_tests {
    use super::*;

    fn try_snapshot_does_not_wait_for_registry_owned_by_another_thread() {
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let owner = std::thread::spawn(move || {
            let guard = registry().lock().unwrap();
            held_tx.send(()).unwrap();
            release_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            drop(guard);
        });
        held_rx.recv().unwrap();
        let started = std::time::Instant::now();
        let result = try_snapshot_si_collection_typed(-1);
        let elapsed = started.elapsed();
        release_tx.send(()).unwrap();
        owner.join().unwrap();
        assert!(matches!(result, Ok(None)));
        assert!(elapsed < std::time::Duration::from_secs(1));
        assert!(snapshot_parser(-1).is_err());
    }

    #[test]
    fn try_snapshot_reports_busy_without_waiting_or_poisoning_parser() {
        let handle = registry().lock().unwrap().create().unwrap();
        let parser = registry().lock().unwrap().get(handle).unwrap();
        let guard = parser.lock().unwrap();

        assert!(matches!(try_snapshot_si_collection_typed(handle), Ok(None)));

        drop(guard);
        assert!(matches!(
            try_snapshot_si_collection_typed(handle),
            Ok(Some(_))
        ));
        assert!(registry().lock().unwrap().remove(handle));
        try_snapshot_does_not_wait_for_registry_owned_by_another_thread();
    }
}

fn snapshot_bulk_typed(
    handle: jlong,
    service: Option<(u16, u16, u16)>,
) -> Result<BulkSnapshotDto, SiJniFailure> {
    let parser = snapshot_parser(handle)?;
    let mut guard = lock_snapshot_parser(&parser)?;
    if guard.identity_exhausted {
        return Err(
            SiJniFailureReason::IdentityExhausted.failure("SI runtime identityが枯渇しました")
        );
    }
    let facts = BulkSnapshotFacts::capture_for_live(&mut guard, service);
    if guard.identity_exhausted {
        return Err(
            SiJniFailureReason::IdentityExhausted.failure("SI runtime identityが枯渇しました")
        );
    }
    drop(guard);
    Ok(facts.into_dto())
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeTrySiCollectionSnapshotTyped(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jobject {
    let snapshot = match try_snapshot_si_collection_typed(handle) {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return ptr::null_mut(),
        Err(failure) => return throw_si_failure(&mut env, failure) as jobject,
    };
    match jvm_snapshot_generated::si_collection_snapshot_to_java(&mut env, snapshot) {
        Ok(value) => value.into_raw(),
        Err(failure) => throw_si_failure(&mut env, failure) as jobject,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeSiCollectionSnapshotTyped(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jobject {
    let snapshot = match snapshot_si_collection_typed(handle) {
        Ok(snapshot) => snapshot,
        Err(failure) => return throw_si_failure(&mut env, failure) as jobject,
    };
    match jvm_snapshot_generated::si_collection_snapshot_to_java(&mut env, snapshot) {
        Ok(value) => value.into_raw(),
        Err(failure) => throw_si_failure(&mut env, failure) as jobject,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeSnapshotBulkTyped(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jobject {
    let snapshot = match snapshot_bulk_typed(handle, None) {
        Ok(snapshot) => snapshot,
        Err(failure) => return throw_si_failure(&mut env, failure) as jobject,
    };
    match jvm_snapshot_generated::snapshot_to_java(&mut env, snapshot) {
        Ok(value) => value.into_raw(),
        Err(failure) => throw_si_failure(&mut env, failure) as jobject,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeLiveControlSnapshotTyped(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    onid: jint,
    tsid: jint,
    sid: jint,
) -> jobject {
    let service = (|| {
        Ok::<_, SiJniFailure>((
            u16::try_from(onid).map_err(|error| SiJniFailureReason::JniInput.failure(error))?,
            u16::try_from(tsid).map_err(|error| SiJniFailureReason::JniInput.failure(error))?,
            u16::try_from(sid).map_err(|error| SiJniFailureReason::JniInput.failure(error))?,
        ))
    })();
    let snapshot = match service.and_then(|service| snapshot_bulk_typed(handle, Some(service))) {
        Ok(snapshot) => snapshot,
        Err(failure) => return throw_si_failure(&mut env, failure) as jobject,
    };
    match jvm_snapshot_generated::snapshot_to_java(&mut env, snapshot) {
        Ok(value) => value.into_raw(),
        Err(failure) => throw_si_failure(&mut env, failure) as jobject,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativePmtPidFromCurrentPat(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    tsid: jint,
    service_id: jint,
    section: JByteArray<'_>,
) -> jobject {
    let matched = (|| -> Result<CurrentPatPmtPid, SiJniFailure> {
        let tsid =
            u16::try_from(tsid).map_err(|error| SiJniFailureReason::JniInput.failure(error))?;
        let service_id = u16::try_from(service_id)
            .map_err(|error| SiJniFailureReason::JniInput.failure(error))?;
        let section = jbytearray_to_vec(&env, section)?;
        let parser = snapshot_parser(handle)?;
        let state = lock_snapshot_parser(&parser)?;
        if state.identity_exhausted {
            return Err(
                SiJniFailureReason::IdentityExhausted.failure("SI runtime identityが枯渇しました")
            );
        }
        Ok(state
            .collector
            .pmt_pid_from_current_pat(tsid, service_id, &section))
    })();
    match matched
        .and_then(|value| jvm_snapshot_generated::current_pat_pmt_pid_to_java(&mut env, value))
    {
        Ok(result) => result.into_raw(),
        Err(failure) => throw_si_failure(&mut env, failure) as jobject,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeSnapshotPmtPidsForSectionFilters(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jintArray {
    let values = match snapshot_pmt_pids_for_section_filters(handle) {
        Ok(values) => values,
        Err(failure) => return throw_si_failure(&mut env, failure) as jintArray,
    };
    let length = match i32::try_from(values.len()) {
        Ok(length) => length,
        Err(error) => {
            return throw_si_failure(&mut env, SiJniFailureReason::JniOutput.failure(error))
                as jintArray
        }
    };
    let array = match env.new_int_array(length) {
        Ok(array) => array,
        Err(error) => {
            return throw_si_failure(&mut env, SiJniFailureReason::JniOutput.failure(error))
                as jintArray
        }
    };
    if let Err(error) = env.set_int_array_region(&array, 0, &values) {
        return throw_si_failure(&mut env, SiJniFailureReason::JniOutput.failure(error))
            as jintArray;
    }
    array.into_raw()
}

fn snapshot_pmt_pids_for_section_filters(handle: jlong) -> Result<Vec<jint>, SiJniFailure> {
    if !si_module_is_healthy() {
        return Err(SiJniFailureReason::ModuleAbnormal.failure("SI moduleが異常状態です"));
    }
    let parser = match registry().lock() {
        Ok(guard) => guard.get(handle),
        Err(_) => {
            record_si_mutex_poison(SI_REGISTRY_LOCK_NAME);
            return Err(SiJniFailureReason::RegistryPoisoned.failure(SI_REGISTRY_LOCK_NAME));
        }
    };
    let Some(parser) = parser else {
        return Err(SiJniFailureReason::InvalidHandle.failure(handle));
    };
    let result = match parser.lock() {
        Ok(guard) if guard.identity_exhausted => {
            Err(SiJniFailureReason::IdentityExhausted.failure("SI runtime identityが枯渇しました"))
        }
        Ok(guard) => Ok(guard
            .collector
            .pmt_pids_for_section_filters()
            .into_iter()
            .map(i32::from)
            .collect()),
        Err(_) => {
            record_si_mutex_poison(SI_PARSER_LOCK_NAME);
            Err(SiJniFailureReason::ParserPoisoned.failure(SI_PARSER_LOCK_NAME))
        }
    };
    result
}

fn jbytearray_to_vec(env: &JNIEnv<'_>, value: JByteArray<'_>) -> Result<Vec<u8>, SiJniFailure> {
    env.convert_byte_array(value)
        .map_err(|error| SiJniFailureReason::JniInput.failure(error))
}

enum CodecInputFailure {
    TooLarge,
    Jni(jni::errors::Error),
}

fn bounded_codec_bytes(
    env: &mut JNIEnv<'_>,
    value: &JByteArray<'_>,
    maximum: i32,
) -> Result<Vec<u8>, CodecInputFailure> {
    let length = env
        .get_array_length(value)
        .map_err(CodecInputFailure::Jni)?;
    if length > maximum {
        return Err(CodecInputFailure::TooLarge);
    }
    env.convert_byte_array(value)
        .map_err(CodecInputFailure::Jni)
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeProbeAacConfiguration(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    adts: JByteArray<'_>,
    asc: JByteArray<'_>,
) -> jobject {
    use maleicacid_arib_si_engine_core::codec_signaling::{
        probe_adts_configuration, AacConfigurationProbe,
    };
    let input = bounded_codec_bytes(&mut env, &adts, 64 * 1024);
    let config = if asc.is_null() {
        Ok(None)
    } else {
        bounded_codec_bytes(&mut env, &asc, 255).map(Some)
    };
    let result = match (input, config) {
        (Ok(input), Ok(config)) => probe_adts_configuration(&input, config.as_deref()),
        (Err(CodecInputFailure::Jni(error)), _) | (_, Err(CodecInputFailure::Jni(error))) => {
            return throw_si_failure(&mut env, SiJniFailureReason::JniInput.failure(error))
                as jobject;
        }
        (Err(CodecInputFailure::TooLarge), _) | (_, Err(CodecInputFailure::TooLarge)) => {
            AacConfigurationProbe::Invalid {
                reason: "codec構成probeの入力上限を超過しました",
            }
        }
    };
    let transport = AacConfigurationProbeDto::from(result);
    match jvm_snapshot_generated::aac_probe_to_java(&mut env, &transport) {
        Ok(value) => value.into_raw(),
        Err(failure) => throw_si_failure(&mut env, failure) as jobject,
    }
}

fn provider_result_json(result: provider_data_api::ProviderDataResult) -> String {
    let description = result
        .description_merge
        .as_ref()
        .map(|facts| format!(",\"descriptionMerge\":{facts}"))
        .unwrap_or_default();
    format!(
        "{{\"success\":{},\"bytes\":{},\"schemaVersion\":{},\"truncated\":{},\"diagnosticsDroppedCount\":{},\"errorCode\":{},\"errorMessage\":{}{description}}}",
        if result.success { "true" } else { "false" },
        json_string(&result.json),
        result.schema_version,
        if result.truncated { "true" } else { "false" },
        result.diagnostics_dropped_count,
        json_string(&result.error_code),
        json_string(&result.error_message),
    )
}

fn provider_jni_failure(error: jni::errors::Error) -> provider_data_api::ProviderDataResult {
    provider_data_api::ProviderDataResult {
        success: false,
        description_merge: None,
        json: String::new(),
        schema_version: 1,
        truncated: false,
        diagnostics_dropped_count: 0,
        error_code: "JNI_ERROR".to_string(),
        error_message: error.to_string(),
    }
}

fn provider_input_failure(env: &mut JNIEnv<'_>, error: jni::errors::Error) -> jstring {
    // VMの保留例外がある場合は結果文字列を作らず、その例外を呼出元へ返す。
    if !matches!(env.exception_check(), Ok(false)) {
        return ptr::null_mut();
    }
    java_string(env, Ok(provider_result_json(provider_jni_failure(error))))
}

fn program_key_result_json(result: provider_data_api::ProgramKeyResult) -> String {
    format!(
        "{{\"originalNetworkId\":{},\"transportStreamId\":{},\"serviceId\":{},\"eventId\":{},\"tableId\":{},\"key\":{}}}",
        result.original_network_id,
        result.transport_stream_id,
        result.service_id,
        result.event_id,
        result.table_id,
        json_string(&result.key),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeBuildChannelProviderData(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    request_json: JString<'_>,
) -> jstring {
    let result = match env.get_string(&request_json) {
        Ok(request) => provider_data_api::build_channel_provider_data(&String::from(request)),
        Err(error) => return provider_input_failure(&mut env, error),
    };
    java_string(&mut env, Ok(provider_result_json(result)))
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeBuildProgramKey(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    onid: jint,
    tsid: jint,
    sid: jint,
    event_id: jint,
) -> jstring {
    java_string(
        &mut env,
        Ok(provider_data_api::build_program_key(
            onid, tsid, sid, event_id,
        )),
    )
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeBuildProgramProviderData(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    request_json: JString<'_>,
    existing: JByteArray<'_>,
) -> jstring {
    let request = match env.get_string(&request_json).map(String::from) {
        Ok(request) => request,
        Err(error) => return provider_input_failure(&mut env, error),
    };
    let existing = if existing.is_null() {
        None
    } else {
        match env.convert_byte_array(existing) {
            Ok(bytes) => Some(bytes),
            Err(error) => return provider_input_failure(&mut env, error),
        }
    };
    let result = provider_data_api::build_program_provider_data(&request, existing.as_deref());
    java_string(&mut env, Ok(provider_result_json(result)))
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeExtractProgramKeyResult(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    provider_data: JByteArray<'_>,
) -> jstring {
    let json = jbytearray_to_vec(&env, provider_data).map(|data| {
        // キー不在は正常な欠落表現を使い、JNI失敗はResultとして伝達する。
        provider_data_api::extract_program_key_result(&data)
            .map(program_key_result_json)
            .unwrap_or_default()
    });
    java_string(&mut env, json)
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeDecodeChannelProviderData(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    provider_data: JByteArray<'_>,
) -> jstring {
    let json = jbytearray_to_vec(&env, provider_data)
        .map(|data| provider_data_api::decode_channel_provider_data(&data));
    java_string(&mut env, json)
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeCreate(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
) -> jlong {
    if !si_module_is_healthy() {
        let _ = throw_si_failure(
            &mut env,
            SiJniFailureReason::ModuleAbnormal.failure("SI moduleが異常状態です"),
        );
        return 0;
    }
    let result = {
        // registryロック内ではRustの値だけを確定し、Java例外生成は解放後に行う。
        match registry().lock() {
            Ok(mut guard) => guard.create().ok_or_else(|| {
                SiJniFailureReason::IdentityExhausted.failure("SI parser handle空間が枯渇しました")
            }),
            Err(_) => {
                record_si_mutex_poison(SI_REGISTRY_LOCK_NAME);
                Err(SiJniFailureReason::RegistryPoisoned.failure(SI_REGISTRY_LOCK_NAME))
            }
        }
    };
    match result {
        Ok(handle) => handle,
        Err(failure) => {
            let _ = throw_si_failure(&mut env, failure);
            0
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeDestroy(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jint {
    if handle == 0 {
        return STATUS_INVALID_HANDLE;
    }
    match registry().lock() {
        Ok(mut guard) => {
            if guard.remove(handle) {
                STATUS_OK
            } else {
                STATUS_INVALID_HANDLE
            }
        }
        Err(_) => {
            record_si_mutex_poison(SI_REGISTRY_LOCK_NAME);
            STATUS_INTERNAL_ERROR
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeIngestSection(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    pid: jint,
    section: JByteArray<'_>,
) -> jint {
    if !(0..=0x1fff).contains(&pid) {
        return STATUS_INVALID_PID;
    }
    let section = match env.convert_byte_array(section) {
        Ok(v) => v,
        Err(_) => return STATUS_JNI_ERROR,
    };
    let mut completion = None;
    let status = with_state_mut(handle, STATUS_INVALID_HANDLE, |state| {
        state.ingest_section_with_completion(pid as u16, &section, &mut completion)
    });
    if let Some((header, onid)) = completion {
        log::debug!(
            target: "MaleicacidTIS",
            "SI_TABLE_COMPLETE pid={pid} tableId={} extension={:?} onid={onid:?} version={:?} section={:?}",
            header.table_id, header.table_id_extension, header.version, header.section_number,
        );
    }
    status
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeRegistrationForCompletePmt(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    pid: jint,
    service_id: jint,
    section: JByteArray<'_>,
) -> jobject {
    let captured =
        (|| -> Result<Option<CollectionSnapshotFacts>, SiJniFailure> {
            let pid = u16::try_from(pid)
                .ok()
                .filter(|&pid| pid <= 0x1fff)
                .ok_or_else(|| SiJniFailureReason::JniInput.failure("PMT PIDが範囲外です"))?;
            let service_id = u16::try_from(service_id)
                .map_err(|error| SiJniFailureReason::JniInput.failure(error))?;
            let section = jbytearray_to_vec(&env, section)?;
            let parser = snapshot_parser(handle)?;
            let mut state = lock_snapshot_parser(&parser)?;
            if state.identity_exhausted {
                return Err(SiJniFailureReason::IdentityExhausted
                    .failure("SI runtime identityが枯渇しました"));
            }
            if !state
                .collector
                .has_complete_pmt_section(pid, service_id, &section)
            {
                return Ok(None);
            }
            let facts = CollectionSnapshotFacts::capture(&mut state);
            if state.identity_exhausted {
                return Err(SiJniFailureReason::IdentityExhausted
                    .failure("SI runtime identityが枯渇しました"));
            }
            Ok(Some(facts))
        })();
    match captured {
        Ok(Some(facts)) => {
            match jvm_snapshot_generated::si_collection_snapshot_to_java(&mut env, facts.into_dto())
            {
                Ok(value) => value.into_raw(),
                Err(failure) => throw_si_failure(&mut env, failure) as jobject,
            }
        }
        Ok(None) => ptr::null_mut(),
        Err(failure) => throw_si_failure(&mut env, failure) as jobject,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeBroadcastClock(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jobject {
    let captured = (|| -> Result<Option<BroadcastClockFact>, SiJniFailure> {
        let parser = snapshot_parser(handle)?;
        let state = lock_snapshot_parser(&parser)?;
        if state.identity_exhausted {
            return Err(
                SiJniFailureReason::IdentityExhausted.failure("SI runtime identityが枯渇しました")
            );
        }
        Ok(state.latest_broadcast_clock)
    })();
    match captured {
        Ok(Some(clock)) => match jvm_snapshot_generated::build_broadcast_clock(
            &mut env,
            &broadcast_clock_dto(clock),
        ) {
            Ok(value) => value.into_raw(),
            Err(failure) => throw_si_failure(&mut env, failure) as jobject,
        },
        Ok(None) => ptr::null_mut(),
        Err(failure) => throw_si_failure(&mut env, failure) as jobject,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeSetDiscoveryProfile(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    profile: jint,
) -> jint {
    let profile = match profile {
        0 => DiscoveryProfile::IsdbT,
        1 => DiscoveryProfile::Bs,
        2 => DiscoveryProfile::Cs110,
        _ => return STATUS_INVALID_DISCOVERY_PROFILE,
    };
    with_state_mut(handle, STATUS_INVALID_HANDLE, |state| {
        state.collector.set_discovery_profile(profile);
        STATUS_OK
    })
}

#[no_mangle]
pub extern "system" fn Java_com_maleicacid_tvinput_aribsi_NativeAribSiParser_nativeDecodeAribString(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    bytes: JByteArray<'_>,
) -> jstring {
    let decoded =
        jbytearray_to_vec(&env, bytes).map(|bytes| arib_string::decode_arib_string_lossy(&bytes).0);
    java_string(&mut env, decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sections::crc32_mpeg;

    #[test]
    fn invalid_section_reason_uses_existing_snapshot_diagnostics() {
        let cases: &[(u16, &[u8], &str)] = &[
            (0, &[0], "SECTION_HEADER_INVALID"),
            (0x14, &[0x70, 0x70, 0, 0], "SECTION_LENGTH_MISMATCH"),
            (
                0x14,
                &[0x70, 0x70, 5, 0xff, 0xff, 0xff, 0xff, 0xff],
                "BROADCAST_CLOCK_INVALID",
            ),
            (
                0,
                &[0, 0xb0, 9, 0, 1, 0xc1, 0, 0, 0, 0, 0, 0],
                "SECTION_CRC_MISMATCH",
            ),
        ];
        for &(pid, bytes, code) in cases {
            let mut state = ParserState::default();
            assert_eq!(state.ingest_section(pid, bytes), STATUS_INVALID_SECTION);
            let snapshot = build_bulk_snapshot(&mut state);
            assert!(snapshot
                .parser_diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code));
            assert_eq!(
                state.ingest_section(0x10, &[0x7f, 0x30, 0]),
                STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE
            );
            let snapshot = build_bulk_snapshot(&mut state);
            assert!(!snapshot
                .parser_diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code));
        }
    }

    fn section_with_crc(mut body: Vec<u8>) -> Vec<u8> {
        let crc = crc32_mpeg(&body);
        body.extend_from_slice(&crc.to_be_bytes());
        body
    }

    #[test]
    fn sdt_completion_never_uses_crc_bytes_as_network_id() {
        for body in [
            &b"\x42\xf0\x09\x40\x10\xc1\0\0"[..],
            b"\x42\xf0\x0a\x40\x10\xc1\0\0\0",
            b"\x42\xf0\x0b\x40\x10\xc1\0\0\0\x04",
        ] {
            let section = section_with_crc(body.to_vec());
            let mut state = ParserState::default();
            let mut completion = None;
            assert_eq!(
                state.ingest_section_with_completion(0x11, &section, &mut completion),
                STATUS_MALFORMED_DESCRIPTOR
            );
            assert!(completion.is_none());
            assert!(state.sdt_actual_transport_keys().is_empty());

            let complete = section_with_crc(b"\x42\xf0\x0c\x40\x10\xc1\0\0\0\x04\xff".to_vec());
            completion = None;
            assert_eq!(
                state.ingest_section_with_completion(0x11, &complete, &mut completion),
                STATUS_OK
            );
            assert_eq!(completion.unwrap().1, Some(4));
        }
    }

    #[test]
    fn nit_actual_completion_is_reported_only_on_the_first_section() {
        let nit = section_with_crc(vec![0x40, 0xf0, 0x0d, 0, 4, 0xc1, 0, 0, 0xf0, 0, 0xf0, 0]);
        let mut state = ParserState::default();
        for expected in [true, false] {
            let mut completion = None;
            assert_eq!(
                state.ingest_section_with_completion(0x10, &nit, &mut completion),
                STATUS_OK
            );
            assert_eq!(completion.is_some(), expected);
        }
    }

    fn minimal_event_for_related_items(group_type: u8, event_id: u16) -> EitEvent {
        EitEvent {
            pid: H_EIT_PID,
            diagnostics: Vec::new(),
            table_id: 0x4e,
            version: 0,
            section_number: 0,
            last_section_number: 0,
            scope: crate::eit::EitScope::PresentFollowingActual,
            service_id: 101,
            transport_stream_id: 16625,
            original_network_id: 4,
            event_id: 300,
            timing_state: crate::eit::EitTimingState::Defined,
            raw_start_time: [0; 5],
            raw_duration: [0; 3],
            start_time_millis: 1,
            duration_millis: 1,
            free_ca_mode: false,
            descriptors: crate::descriptors::EventDescriptors {
                event_groups: vec![crate::descriptors::EventGroupDescriptor {
                    group_type,
                    events: vec![crate::descriptors::EventGroupReference {
                        service_id: 101,
                        event_id,
                    }],
                    other_network_events: Vec::new(),
                    private_data: vec![],
                }],
                ..crate::descriptors::EventDescriptors::default()
            },
        }
    }

    #[test]
    fn multiple_series_keeps_every_fact_without_selecting_a_primary() {
        let mut event = minimal_event_for_related_items(1, 0x100);
        let bytes = [
            0xd5, 8, 0, 1, 0, 0, 0, 0, 0x10, 2, 0xd5, 8, 0, 2, 0, 0, 0, 0, 0x30, 4,
        ];
        event.descriptors =
            crate::descriptors::parse_event_descriptors(&bytes, event.original_network_id);
        let dto = runtime_snapshot_build::event(&event, None);
        assert!(dto.descriptors.series.is_none());
        assert_eq!(dto.descriptors.series_candidates.len(), 2);
        assert_eq!(dto.descriptors.series_candidates[0].series_id, Some(1));
        assert_eq!(dto.descriptors.series_candidates[1].series_id, Some(2));
        let canonical: Vec<maleicacid_arib_si_engine_core::runtime_snapshot_dto::SeriesDto> =
            serde_json::from_str(
                dto.descriptors
                    .series_candidates_canonical_json
                    .as_deref()
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(canonical, dto.descriptors.series_candidates);
        event.descriptors.series.pop();
        let dto = runtime_snapshot_build::event(&event, None);
        assert_eq!(
            dto.descriptors
                .series
                .as_ref()
                .and_then(|series| series.series_id),
            Some(1)
        );
        assert!(dto.descriptors.series_candidates_canonical_json.is_none());
    }

    #[test]
    fn event_group_json_preserves_raw_group_type_without_derived_kind() {
        for group_type in 1u8..=5 {
            let event = minimal_event_for_related_items(group_type, 0x0100 + group_type as u16);
            let dto = runtime_snapshot_build::event(&event, None);
            let group = &dto.descriptors.event_groups[0];
            assert_eq!(group.group_type, i32::from(group_type));
            assert!(!group.events.is_empty());
        }
    }

    #[test]
    fn event_component_json_keeps_arib_descriptor_facts_without_release_policy() {
        let mut event = minimal_event_for_related_items(1, 0x0101);
        event.descriptors.components = vec![crate::descriptors::ComponentDescriptor {
            stream_content: 0x01,
            component_type: 0xb3,
            component_tag: 0x10,
            language_code: "jpn".to_string(),
            text: String::new(),
        }];
        event.descriptors.audio_components = vec![crate::descriptors::AudioComponentDescriptor {
            stream_content: 0x02,
            component_type: 0x02,
            component_tag: 0x20,
            stream_type: 0x0f,
            simulcast_group_tag: 0xff,
            es_multi_lingual_flag: true,
            main_component_flag: true,
            quality_indicator: 2,
            sampling_rate: 7,
            language_code: "jpn".to_string(),
            language_code_2: Some("eng".to_string()),
            text: String::new(),
        }];

        let dto = runtime_snapshot_build::event(&event, None);
        let video = &dto.descriptors.components.video[0];
        assert_eq!(video.resolution.as_deref(), Some("1080"));
        assert_eq!(video.scan.as_deref(), Some("interlaced"));
        assert_eq!(video.aspect.as_deref(), Some("16:9"));
        assert_eq!(
            video.source_descriptor.as_deref(),
            Some("component_descriptor")
        );
        let audio = &dto.descriptors.components.audio[0];
        assert_eq!(audio.channel_configuration.as_deref(), Some("1/0+1/0"));
        assert_eq!(audio.channel_count, Some(2));
        assert_eq!(audio.sampling_info.as_deref(), Some("48kHz"));
        assert_eq!(audio.sample_rate_hz, Some(48_000));
        assert_eq!(audio.audio_description, Some(false));
        assert_eq!(audio.hard_of_hearing, Some(false));
        assert_eq!(audio.dual_mono, Some(true));
        assert_eq!(
            audio.source_descriptor.as_deref(),
            Some("audio_component_descriptor"),
        );
    }

    #[test]
    fn timing_state_controls_diagnostic_and_bulk_stable_identity() {
        use crate::eit::{parse_eit_section, EitTimingState};
        for state in [
            EitTimingState::Defined,
            EitTimingState::UndefinedTime,
            EitTimingState::BothTimingUndefined,
            EitTimingState::MalformedTiming,
        ] {
            let mut body = vec![
                0x4e, 0xf0, 34, 0, 1, 0xc1, 0, 0, 0, 0x11, 0, 0x22, 0, 0x4e, 0x12, 0x34, 0xee, 0,
                0x12, 0, 0, 0, 0x30, 0, 0x80, 7, 0x55, 5, 0x4a, 0x50, 0x4e, 12, 0xaa,
            ];
            match state {
                EitTimingState::UndefinedTime => body[16..21].fill(0xff),
                EitTimingState::BothTimingUndefined => body[16..24].fill(0xff),
                EitTimingState::MalformedTiming => body[18] = 0xfa,
                EitTimingState::Defined => {}
            }
            let events = parse_eit_section(H_EIT_PID, &section_with_crc(body));
            assert_eq!(events.len(), 1);
            let event = &events[0];
            assert_eq!(event.timing_state, state);
            let expected = matches!(
                state,
                EitTimingState::Defined | EitTimingState::UndefinedTime
            );
            assert!(!event.diagnostics.is_empty());
            assert!(event
                .diagnostics
                .iter()
                .all(|d| d.event_identity.is_some() == expected));
            let stable_identity = expected.then(|| {
                provider_data_api::build_program_key(
                    i32::from(event.original_network_id),
                    i32::from(event.transport_stream_id),
                    i32::from(event.service_id),
                    i32::from(event.event_id),
                )
            });
            let value = runtime_snapshot_build::event(event, stable_identity);
            assert_eq!(value.stable_identity.is_some(), expected);
            assert_eq!(value.event_id, 0x1234);
            assert_eq!(value.service_key.service_id, 1);
            assert!(value
                .descriptors
                .diagnostics
                .descriptor_facts_canonical_json
                .is_some());
        }
    }

    #[test]
    fn si_collection_snapshot_matches_bulk_collection_facts_without_program_event_projection() {
        let mut state = ParserState::default();
        state.collector.set_discovery_profile(DiscoveryProfile::Bs);
        let section = section_with_crc(vec![
            0x4e, 0xf0, 0x0f, 0, 1, 0xff, 0, 0, 0, 0x11, 0, 0x22, 0, 0x4e,
        ]);
        assert_eq!(state.ingest_section(0x0012, &section), STATUS_OK);

        let bounded = build_si_collection_snapshot(&mut state);
        let full = build_bulk_snapshot(&mut state);

        assert_eq!(bounded.discovery_stage, full.discovery_stage);
        assert_eq!(bounded.table_requirements, full.table_requirements);
        assert_eq!(
            bounded.transport_semantic_facts,
            full.transport_semantic_facts
        );
        assert_eq!(bounded.eit_instances, full.eit_instances);
        assert_eq!(bounded.service_semantic_facts, full.service_semantic_facts);
        assert_eq!(bounded.parser_diagnostics, full.parser_diagnostics);
        assert_eq!(bounded.eit_instances.len(), 1);
    }

    #[test]
    fn captured_snapshot_projection_does_not_read_later_parser_state() {
        let mut state = populated_live_parser();
        let present = section_with_crc(vec![
            0x4e, 0xf0, 34, 0, 1, 0xc1, 0, 1, 0, 0x11, 0, 0x22, 1, 0x4e, 0x12, 0x34, 0xee, 0, 0x12,
            0, 0, 0, 0x30, 0, 0x80, 7, 0x55, 5, 0x4a, 0x50, 0x4e, 12, 0xaa,
        ]);
        assert_eq!(state.ingest_section(0x0012, &present), STATUS_OK);
        let initial = build_bulk_snapshot(&mut state);
        assert_eq!(initial.events.len(), 1);
        let full_facts = BulkSnapshotFacts::capture(&mut state);
        let collection_facts = CollectionSnapshotFacts::capture(&mut state);
        state = ParserState::default();
        let current = build_bulk_snapshot(&mut state);
        let captured = full_facts.into_dto();
        let bounded = collection_facts.into_dto();
        assert_ne!(current.ingest_sequence, initial.ingest_sequence);
        assert_eq!(captured, initial);
        assert_eq!(
            bounded.service_semantic_facts,
            initial.service_semantic_facts
        );
        assert_eq!(bounded.eit_instances, initial.eit_instances);
    }

    #[test]
    fn terrestrial_low_layer_pf_preserves_event_and_diagnostic_pid() {
        let mut state = ParserState::default();
        let mut body = vec![
            0x4e, 0xf0, 34, 0x05, 0x98, 0xc1, 0, 1, 0, 0x11, 0, 0x22, 1, 0x4e, 0x12, 0x34, 0xee, 0,
            0x12, 0, 0, 0, 0x30, 0, 0x80, 7, 0x55, 5, 0x4a, 0x50, 0x4e, 12, 0xaa,
        ];
        let present = section_with_crc(body.clone());
        assert_eq!(state.ingest_section(0x0027, &present), STATUS_OK);
        let event = build_bulk_snapshot(&mut state).events.remove(0);
        assert_eq!(event.source.pid, 0x0027);
        assert_eq!(event.service_key.service_id, 1432);
        assert_eq!(event.event_id, 0x1234);
        assert_eq!(
            event.descriptors.diagnostics.descriptor_diagnostics[0]
                .scope
                .pid,
            Some(0x0027)
        );
        let following = eit_section(1432, 0, 1, 1);
        assert_eq!(state.ingest_section(0x0012, &following), STATUS_OK);
        let instances = build_si_collection_snapshot(&mut state).eit_instances;
        assert_eq!(instances.len(), 2);
        assert!(instances.iter().all(|instance| !instance.complete));
        assert_eq!(
            (instances[0].pid, instances[0].received_sections.as_slice()),
            (0x12, &[1][..])
        );
        assert_eq!(
            (instances[1].pid, instances[1].received_sections.as_slice()),
            (0x27, &[0][..])
        );
        assert_eq!(state.ingest_section(0x0027, &following), STATUS_OK);

        // 不正な記述子を含むpresentへ完成根拠を与えない。H-EITに届いた別内容も矛盾扱いしない。
        let valid_present = eit_section(1432, 0, 0, 1);
        assert_eq!(state.ingest_section(0x0012, &valid_present), STATUS_OK);
        let snapshot = build_bulk_snapshot(&mut state);
        assert_eq!(snapshot.events.len(), 1);
        assert_eq!(snapshot.events[0].source.pid, 0x27);
        assert_eq!(snapshot.eit_instances.len(), 2);
        assert!(snapshot
            .eit_instances
            .iter()
            .all(|instance| instance.complete));
        assert_eq!(snapshot.eit_instances[0].safe_sections, [0, 1]);
        assert_eq!(snapshot.eit_instances[1].safe_sections, [1]);

        let mut medium = ParserState::default();
        assert_eq!(medium.ingest_section(0x26, &following), STATUS_OK);
        assert_eq!(medium.ingest_section(0x26, &valid_present), STATUS_OK);
        let table = build_si_collection_snapshot(&mut medium)
            .eit_instances
            .remove(0);
        assert_eq!(table.pid, 0x26);
        assert!(table.complete);

        for profile in [DiscoveryProfile::Bs, DiscoveryProfile::Cs110] {
            let mut satellite = ParserState::default();
            satellite.collector.set_discovery_profile(profile);
            assert_eq!(
                satellite.ingest_section(0x0027, &present),
                STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE
            );
        }
        body[0] = 0x50;
        assert_eq!(
            state.ingest_section(0x0027, &section_with_crc(body)),
            STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE
        );
    }

    #[test]
    fn ingest_tot_updates_typed_broadcast_clock_snapshot() {
        let mut state = ParserState::default();
        let tot = section_with_crc(vec![
            0x73, 0x70, 0x0b, 0xea, 0x60, 0x12, 0x34, 0x56, 0xf0, 0x00,
        ]);
        assert_eq!(state.ingest_section(0x0014, &tot), STATUS_OK);
        assert_eq!(
            state.latest_broadcast_clock,
            Some(BroadcastClockFact {
                table_id: 0x73,
                mjd: 0xea60,
                millis_of_day: (12 * 3_600 + 34 * 60 + 56) * 1_000,
            })
        );
        let snapshot = build_bulk_snapshot(&mut state);
        let clock = snapshot.broadcast_clock.expect("broadcast clock");
        assert_eq!(clock.table_id, 0x73);
        assert_eq!(clock.mjd, 0xea60);
    }

    fn populated_live_parser() -> ParserState {
        let mut state = ParserState::default();
        for (pid, bytes) in [
            (
                0,
                vec![0x00, 0xb0, 0x0d, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0],
            ),
            (
                0x100,
                vec![
                    0x02, 0xb0, 0x17, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x1b, 0xe1, 1, 0xf0, 0,
                    0x0f, 0xe1, 2, 0xf0, 0,
                ],
            ),
            (
                0x11,
                vec![
                    0x42, 0xf0, 0x18, 0, 0x11, 0xc1, 0, 0, 0, 0x22, 0, 0, 1, 0xff, 0xf0, 7, 0x48,
                    5, 1, 0, 2, b'T', b'1',
                ],
            ),
            (
                1,
                vec![0x01, 0xb0, 0x0f, 0, 1, 0xc1, 0, 0, 9, 4, 0, 5, 0xe1, 0x20],
            ),
            (
                0x14,
                vec![0x73, 0x70, 0x0b, 0xea, 0x60, 0x12, 0x34, 0x56, 0xf0, 0],
            ),
        ] {
            assert_eq!(
                state.ingest_section(pid, &section_with_crc(bytes)),
                STATUS_OK
            );
        }
        state
    }

    fn eit_section(service: u16, version: u8, number: u8, last: u8) -> Vec<u8> {
        let [high, low] = service.to_be_bytes();
        section_with_crc(vec![
            0x4e,
            0xf0,
            15,
            high,
            low,
            0xc1 | (version << 1),
            number,
            last,
            0,
            0x11,
            0,
            0x22,
            last,
            0x4e,
        ])
    }

    #[test]
    fn eit_stop_and_resume_requires_a_complete_sdt_after_a_short_section() {
        let ingest_sdt = |state: &mut ParserState, version: u8, flags, short_first, eit_count| {
            let version_field = 0xc1 | (version << 1);
            let service = section_with_crc(vec![
                0x42,
                0xf0,
                0x11,
                0,
                0x11,
                version_field,
                0,
                1,
                0,
                0x22,
                0xff,
                0,
                1,
                flags,
                0x80,
                0,
            ]);
            let short = section_with_crc(vec![
                0x42,
                0xf0,
                0x0b,
                0,
                0x11,
                version_field,
                1,
                1,
                0,
                0x22,
            ]);
            let service = (service, STATUS_OK);
            let short = (short, STATUS_MALFORMED_DESCRIPTOR);
            let sections = if short_first {
                [short, service]
            } else {
                [service, short]
            };
            for (section, status) in sections {
                assert_eq!(state.ingest_section(0x11, &section), status);
                assert_eq!(build_bulk_snapshot(state).eit_instances.len(), eit_count);
            }
            let complete = section_with_crc(vec![
                0x42,
                0xf0,
                0x0c,
                0,
                0x11,
                version_field,
                1,
                1,
                0,
                0x22,
                0xff,
            ]);
            assert_eq!(state.ingest_section(0x11, &complete), STATUS_OK);
        };

        for short_first in [false, true] {
            let mut state = ParserState::default();
            let eit = eit_section(1, 0, 0, 0);
            assert_eq!(state.ingest_section(0x12, &eit), STATUS_OK);
            assert_eq!(build_bulk_snapshot(&mut state).eit_instances.len(), 1);
            ingest_sdt(&mut state, 0, 0xfe, short_first, 1);
            assert!(build_bulk_snapshot(&mut state).eit_instances.is_empty());
            assert_eq!(state.ingest_section(0x12, &eit), STATUS_OK);
            assert!(build_bulk_snapshot(&mut state).eit_instances.is_empty());
            ingest_sdt(&mut state, 1, 0xff, short_first, 0);
            assert_eq!(state.ingest_section(0x12, &eit), STATUS_OK);
            assert_eq!(build_bulk_snapshot(&mut state).eit_instances.len(), 1);
        }
    }

    #[test]
    fn live_si_and_clock_survive_many_minute_boundaries_and_repeated_input() {
        let mut state = populated_live_parser();
        let before = build_bulk_snapshot(&mut state);
        assert_eq!(before.service_semantic_facts.len(), 1);
        assert!(before.service_semantic_facts[0].pmt_parsed);
        assert!(!before.cat_ca_metadata.is_empty());
        for minute in 1..=10 {
            state.maintain_at(Instant::now() + std::time::Duration::from_secs(minute * 60));
            let after = build_bulk_snapshot(&mut state);
            assert_eq!(after.service_semantic_facts, before.service_semantic_facts);
            assert_eq!(after.broadcast_clock, before.broadcast_clock);
            assert_eq!(after.cat_ca_metadata, before.cat_ca_metadata);
            let bounded = build_si_collection_snapshot(&mut state);
            assert_eq!(
                bounded.service_semantic_facts,
                before.service_semantic_facts
            );
        }
        let pat = section_with_crc(vec![0x00, 0xb0, 0x0d, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        // 旧累積byte・件数上限の両方を超えても、反復受信の保持量は増えない。
        for _ in 0..(4 * 1024 * 1024 / pat.len() + 1) {
            assert_eq!(state.ingest_section(0, &pat), STATUS_OK);
        }
        assert_eq!(
            build_bulk_snapshot(&mut state).service_semantic_facts,
            before.service_semantic_facts
        );
    }

    #[test]
    fn eit_retention_limit_rejects_only_growth_and_does_not_starve_si_or_updates() {
        let mut state = populated_live_parser();
        let before = build_bulk_snapshot(&mut state);
        for service in 0..8192 {
            assert_eq!(
                state.ingest_section(0x12, &eit_section(service, 0, 0, 0)),
                STATUS_OK
            );
        }
        assert_eq!(
            state.ingest_section(0x12, &eit_section(8192, 0, 0, 0)),
            STATUS_COLLECTION_LIMIT_EXCEEDED
        );
        let after = build_bulk_snapshot(&mut state);
        assert_eq!(after.eit_instances.len(), 8192);
        assert_eq!(after.service_semantic_facts, before.service_semantic_facts);
        assert_eq!(after.broadcast_clock, before.broadcast_clock);
        assert!(after
            .parser_diagnostics
            .iter()
            .any(|d| d.code == "COLLECTION_LIMIT_EXCEEDED"));
        assert_eq!(
            state.ingest_section(0x12, &eit_section(0, 1, 0, 0)),
            STATUS_OK
        );
        let pat = section_with_crc(vec![0, 0xb0, 0x0d, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        assert_eq!(state.ingest_section(0, &pat), STATUS_OK);
        state.maintain_at(Instant::now() + std::time::Duration::from_secs(61));
        assert_eq!(
            state.ingest_section(0x12, &eit_section(8192, 0, 0, 0)),
            STATUS_OK
        );
        assert_eq!(
            build_bulk_snapshot(&mut state).service_semantic_facts,
            before.service_semantic_facts
        );
    }

    #[test]
    fn si_retention_limit_preserves_current_service_and_allows_repetition() {
        let mut state = populated_live_parser();
        let before = build_bulk_snapshot(&mut state);
        let mut rejected = false;
        for transport_id in 100u16..=8291 {
            let status = state.ingest_section(0x11, &empty_other_sdt(transport_id, 0));
            if status == STATUS_COLLECTION_LIMIT_EXCEEDED {
                rejected = true;
                break;
            }
            assert_eq!(status, STATUS_OK);
        }
        assert!(rejected);
        let storage = state.collector.section_storage();
        assert_eq!(storage.1, 8192);
        assert!(storage.0 < 4 * 1024 * 1024);
        assert!(build_bulk_snapshot(&mut state)
            .parser_diagnostics
            .iter()
            .any(|d| d.code == "COLLECTION_LIMIT_EXCEEDED"));
        for version in [0, 1] {
            assert_eq!(
                state.ingest_section(0x11, &empty_other_sdt(100, version)),
                STATUS_OK
            );
            assert_eq!(state.collector.section_storage(), storage);
        }
        assert_eq!(
            build_bulk_snapshot(&mut state).service_semantic_facts,
            before.service_semantic_facts
        );
        let pat = section_with_crc(vec![0, 0xb0, 0x0d, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
        assert_eq!(state.ingest_section(0, &pat), STATUS_OK);
        assert_eq!(
            build_bulk_snapshot(&mut state).service_semantic_facts,
            before.service_semantic_facts
        );
    }

    // CATのreserved領域を識別子として変化させず、SDT-otherのTS識別子を使う。
    fn empty_other_sdt(transport_id: u16, version: u8) -> Vec<u8> {
        let [high, low] = transport_id.to_be_bytes();
        section_with_crc(vec![
            0x46,
            0xf0,
            0x0c,
            high,
            low,
            0xc1 | (version << 1),
            0,
            0,
            0,
            0x22,
            0xff,
        ])
    }

    fn unknown_descriptor_padding(mut size: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        while size > 0 {
            let payload = (size - 2).min(255);
            bytes.extend_from_slice(&[0x90, payload as u8]);
            bytes.resize(bytes.len() + payload, 0);
            size -= payload + 2;
        }
        bytes
    }

    fn large_eit_for_capacity_test(service: u16, version: u8) -> Vec<u8> {
        let mut bytes = eit_section(service, version, 0, 0)[..14].to_vec();
        bytes[1] = 0xff;
        bytes[2] = 0xfd;
        bytes.extend_from_slice(&[0, 1, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 1, 0, 0x8f, 0xe2]);
        bytes.extend(unknown_descriptor_padding(4066));
        section_with_crc(bytes)
    }

    #[test]
    fn capacity_conflict_eit_invalidates_old_authority_without_growing_storage() {
        let mut state = ParserState::default();
        for service in 0..1024 {
            assert_eq!(
                state.ingest_section(0x12, &large_eit_for_capacity_test(service, 0)),
                STATUS_OK
            );
        }
        assert_eq!(
            state.ingest_section(0x12, &eit_section(0, 1, 0, 0)),
            STATUS_OK
        );
        assert_eq!(
            state.ingest_section(0x12, &eit_section(1024, 0, 0, 0)),
            STATUS_OK
        );
        let stored = state.eit_instances.section_storage();
        assert!(
            state
                .eit_instances
                .states()
                .iter()
                .find(|s| s.service_id == 0)
                .unwrap()
                .complete
        );
        assert_eq!(
            state.ingest_section(0x12, &large_eit_for_capacity_test(0, 1)),
            STATUS_OK
        );
        let after = build_bulk_snapshot(&mut state);
        let target_state = after
            .eit_instances
            .iter()
            .find(|s| s.service_id == 0)
            .unwrap();
        assert!(target_state.inconsistent && !target_state.complete);
        assert_eq!(state.eit_instances.section_storage(), stored);
        assert_eq!(
            state.ingest_section(0x12, &eit_section(0, 2, 0, 0)),
            STATUS_OK
        );
        assert!(
            state
                .eit_instances
                .states()
                .iter()
                .find(|s| s.service_id == 0)
                .unwrap()
                .complete
        );
    }

    #[test]
    fn capacity_conflict_pmt_retires_old_stream_and_ca_facts() {
        let mut state = populated_live_parser();
        let initial_pmt = section_with_crc(vec![
            2, 0xb0, 0x1d, 0, 1, 0xc3, 0, 0, 0xe1, 1, 0xf0, 6, 9, 4, 0, 5, 0xe1, 0x20, 0x1b, 0xe1,
            1, 0xf0, 0, 0x0f, 0xe1, 2, 0xf0, 0,
        ]);
        assert_eq!(state.ingest_section(0x100, &initial_pmt), STATUS_OK);
        assert_eq!(
            state.collector.state().snapshot.services[0]
                .program_ca_descriptors
                .len(),
            1
        );
        let mut extension = 2u16;
        for large in [true, false] {
            loop {
                let [high, low] = extension.to_be_bytes();
                let mut cat = vec![1, 0xb0, 9, high, low, 0xc1, 0, 0];
                if large {
                    cat[1] = 0xb3;
                    cat[2] = 0xfd;
                    cat.extend(unknown_descriptor_padding(1012));
                }
                let status = state.ingest_section(1, &section_with_crc(cat));
                if status == STATUS_COLLECTION_LIMIT_EXCEEDED {
                    break;
                }
                assert_eq!(status, STATUS_OK);
                extension += 1;
            }
        }
        assert!(state.collector.state().semantic_facts_by_service[0].pmt_parsed);
        let mut pmt = vec![2, 0xb3, 0xfd, 0, 1, 0xc3, 0, 0, 0xe1, 1, 0xf3, 0xe6];
        pmt.extend(unknown_descriptor_padding(998));
        pmt.extend_from_slice(&[0x1b, 0xe1, 1, 0xf0, 0, 0x0f, 0xe1, 2, 0xf0, 0]);
        let pmt = section_with_crc(pmt);
        let stored = state.collector.section_storage();
        assert_eq!(state.ingest_section(0x100, &pmt), STATUS_OK);
        let facts = state.collector.state();
        assert!(!facts.semantic_facts_by_service[0].pmt_parsed);
        assert!(facts.snapshot.services[0].streams.is_empty());
        assert!(facts.snapshot.services[0].program_ca_descriptors.is_empty());
        assert_eq!(state.collector.section_storage(), stored);
    }

    #[test]
    fn retention_capacity_repeat_and_version_update_workload() {
        for (si_tables, eit_tables) in [(4usize, 1u16), (8192, 8192)] {
            let mut state = populated_live_parser();
            for offset in 0..(si_tables - 4) as u16 {
                assert_eq!(
                    state.ingest_section(0x11, &empty_other_sdt(100 + offset, 0)),
                    STATUS_OK
                );
            }
            for service in 0..eit_tables {
                assert_eq!(
                    state.ingest_section(0x12, &eit_section(service, 0, 0, 0)),
                    STATUS_OK
                );
            }
            let pat = section_with_crc(vec![0, 0xb0, 0x0d, 0, 0x11, 0xc1, 0, 0, 0, 1, 0xe1, 0]);
            let started = Instant::now();
            for index in 0..2000 {
                let version = (index / 100) as u8;
                let pmt = section_with_crc(vec![
                    2,
                    0xb0,
                    0x17,
                    0,
                    1,
                    0xc1 | (version << 1),
                    0,
                    0,
                    0xe1,
                    1,
                    0xf0,
                    0,
                    0x1b,
                    0xe1,
                    1,
                    0xf0,
                    0,
                    0x0f,
                    0xe1,
                    2,
                    0xf0,
                    0,
                ]);
                assert_eq!(state.ingest_section(0, &pat), STATUS_OK);
                assert_eq!(state.ingest_section(0x100, &pmt), STATUS_OK);
                assert_eq!(
                    state.ingest_section(0x12, &eit_section(0, version, 0, 0)),
                    STATUS_OK
                );
            }
            eprintln!("SI_RETENTION_WORKLOAD si={si_tables} eit={eit_tables} inputs=6000 updates=38 elapsed_us={}", started.elapsed().as_micros());
            assert!(state.collector.state().semantic_facts_by_service[0].pmt_parsed);
            assert_eq!(state.eit_instances.states().len(), usize::from(eit_tables));
            assert!(state
                .eit_instances
                .states()
                .iter()
                .all(|table| table.complete && !table.inconsistent));
        }
    }

    #[test]
    fn retained_byte_limit_preserves_old_eit_and_accepts_smaller_replacement() {
        let mut state = populated_live_parser();
        let before = build_bulk_snapshot(&mut state);
        let large = |service: u16| {
            let mut bytes = eit_section(service, 0, 0, 0)[..14].to_vec();
            bytes.resize(4092, 0xff);
            bytes[24] = 0x0f;
            bytes[25] = 0xff;
            bytes[1] = 0xff;
            bytes[2] = 0xfd;
            section_with_crc(bytes)
        };
        for service in 0..1024 {
            assert_eq!(state.ingest_section(0x12, &large(service)), STATUS_OK);
        }
        assert_eq!(
            state.ingest_section(0x12, &large(1024)),
            STATUS_COLLECTION_LIMIT_EXCEEDED
        );
        assert_eq!(
            build_bulk_snapshot(&mut state).service_semantic_facts,
            before.service_semantic_facts
        );
        assert_eq!(
            state.ingest_section(0x12, &eit_section(0, 1, 0, 0)),
            STATUS_OK
        );
        assert_eq!(
            state.ingest_section(0x12, &eit_section(1024, 0, 0, 0)),
            STATUS_OK
        );
    }

    #[test]
    fn eit_expiry_reacquires_only_the_retired_table() {
        let mut state = populated_live_parser();
        assert_eq!(
            state.ingest_section(0x12, &eit_section(1, 31, 0, 0)),
            STATUS_OK
        );
        assert_eq!(
            state.ingest_section(0x12, &eit_section(2, 31, 0, 0)),
            STATUS_OK
        );
        let before = build_bulk_snapshot(&mut state);
        let now = Instant::now();
        state.eit_instances.ingest_at(
            0x12,
            &eit_section(2, 31, 0, 0),
            now + std::time::Duration::from_secs(30),
            state.sections_seen,
        );
        state.maintain_at(now + std::time::Duration::from_secs(61));
        assert_eq!(
            state.ingest_section(0x12, &eit_section(1, 31, 0, 0)),
            STATUS_OK
        );
        let after = build_bulk_snapshot(&mut state);
        assert_ne!(
            after.eit_instances[0].acquisition_sequence,
            before.eit_instances[0].acquisition_sequence
        );
        assert_eq!(
            after.eit_instances[1].acquisition_sequence,
            before.eit_instances[1].acquisition_sequence
        );
        assert_eq!(after.service_semantic_facts, before.service_semantic_facts);
        assert_eq!(after.broadcast_clock, before.broadcast_clock);
    }

    #[test]
    fn rejected_input_does_not_consume_retention_capacity() {
        let mut state = populated_live_parser();
        let before = build_bulk_snapshot(&mut state);
        for _ in 0..8193 {
            assert_eq!(
                state.ingest_section(0x12, &[0; 4096]),
                STATUS_INVALID_SECTION
            );
        }
        assert_eq!(
            build_bulk_snapshot(&mut state).service_semantic_facts,
            before.service_semantic_facts
        );
        assert_eq!(
            state.ingest_section(0x12, &eit_section(1, 0, 0, 0)),
            STATUS_OK
        );
    }

    #[test]
    fn ingest_pat_updates_service_count_without_pointer_handles() {
        let mut state = ParserState::default();
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        assert_eq!(state.ingest_section(0x0000, &pat), STATUS_OK);
        assert_eq!(state.sections_seen, 1);
        assert_eq!(state.snapshot().services.len(), 0);
    }

    #[test]
    fn malformed_pat_does_not_count_as_normal_retransmission() {
        let body = vec![0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xe1, 0];
        let good = section_with_crc(body.clone());
        let mut state = ParserState::default();
        let mut malformed = Vec::new();
        for (number, last) in [(0, 1), (1, 1), (1, 0)] {
            let mut bytes = body.clone();
            bytes[6] = number;
            bytes[7] = last;
            malformed.push(section_with_crc(bytes));
        }
        let mut short_syntax = body.clone();
        short_syntax[1] &= 0x7f;
        malformed.push(section_with_crc(short_syntax));
        for length in 1..=3 {
            let mut bytes = body.clone();
            bytes[2] += length;
            bytes.extend(std::iter::repeat(0).take(usize::from(length)));
            malformed.push(section_with_crc(bytes));
        }
        for section in &malformed {
            assert_eq!(state.ingest_section(0, section), STATUS_INVALID_SECTION);
            assert!(state.collector.pmt_pids_for_section_filters().is_empty());
        }
        assert_eq!(state.ingest_section(0, &good), STATUS_OK);
        for section in &malformed {
            assert_eq!(state.ingest_section(0, section), STATUS_INVALID_SECTION);
            assert!(build_bulk_snapshot(&mut state)
                .parser_diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "PAT_STRUCTURE_INVALID"));
            assert_eq!(state.collector.pmt_pids_for_section_filters(), [0x100]);
        }
        assert_eq!(state.ingest_section(0, &good), STATUS_OK);
        assert!(!build_bulk_snapshot(&mut state)
            .parser_diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "PAT_STRUCTURE_INVALID"));
    }

    #[test]
    fn bulk_snapshot_exposes_arib_si_text_replacement_diagnostic() {
        let mut state = ParserState::default();
        let sdt = section_with_crc(vec![
            0x42, 0xf0, 0x19, 0x00, 0x11, 0xc1, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x01, 0xfc,
            0xe0, 0x08, 0x48, 0x06, 0x01, 0x00, 0x03, 0x1b, b'$', b'X',
        ]);
        assert_eq!(state.ingest_section(0x0011, &sdt), STATUS_OK);
        let snapshot = build_bulk_snapshot(&mut state);
        let text_diagnostic = snapshot
            .parser_diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "ARIB_SI_TEXT_REPLACED")
            .expect("ARIB SI text diagnostic");
        let message = text_diagnostic.message.as_str();
        assert!(message.contains("field=serviceName"), "{}", message);
        assert!(message.contains("input_prefix_hex:1b2458"), "{}", message);
    }

    #[test]
    fn unsupported_private_section_is_ignored_without_parallel_storage() {
        let mut state = ParserState::default();
        let section = vec![0x80, 0x00, 0x03, 0xaa, 0xbb, 0xcc];
        assert_eq!(
            state.ingest_section(0x0123, &section),
            STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE
        );
    }

    #[test]
    fn next_section_is_ignored_not_published() {
        let mut state = ParserState::default();
        let pat_next = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc0, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        assert_eq!(
            state.ingest_section(0x0000, &pat_next),
            STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE
        );
        assert_eq!(state.services().len(), 0);
    }

    #[test]
    fn bad_crc_si_section_is_rejected() {
        let mut state = ParserState::default();
        let mut pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        let last = pat.len() - 1;
        pat[last] ^= 0xff;
        assert_eq!(state.ingest_section(0x0000, &pat), STATUS_INVALID_SECTION);
        assert_eq!(state.services().len(), 0);
    }

    #[test]
    fn parser_registry_wraps_only_to_a_free_live_handle() {
        let mut registry = ParserRegistry {
            next_handle: jlong::MAX,
            ..ParserRegistry::default()
        };
        registry
            .parsers
            .insert(1, Arc::new(Mutex::new(ParserState::default())));
        let handle = registry.create().expect("空きhandleが残っている");
        assert_eq!(handle, 2);
        assert!(registry.parsers.contains_key(&1));
        assert!(registry.parsers.contains_key(&2));
    }

    #[test]
    fn ingest_sequence_exhaustion_fences_parser_state() {
        let mut state = ParserState {
            sections_seen: i64::MAX,
            ..ParserState::default()
        };
        let section = [0x7f, 0x30, 0x00];
        assert_eq!(
            state.ingest_section(0x0010, &section),
            STATUS_INTERNAL_ERROR
        );
        assert!(state.identity_exhausted);
    }

    #[test]
    fn typed_snapshot_rejects_identity_exhausted_parser() {
        let handle = registry().lock().unwrap().create().unwrap();
        let parser = registry().lock().unwrap().get(handle).unwrap();
        parser.lock().unwrap().identity_exhausted = true;
        assert!(matches!(
            snapshot_si_collection_typed(handle),
            Err(SiJniFailure {
                reason: SiJniFailureReason::IdentityExhausted,
                ..
            })
        ));
        assert!(registry().lock().unwrap().remove(handle));
    }

    #[test]
    fn registry_rejects_destroyed_handles_without_raw_pointer_exposure() {
        let handle = registry().lock().unwrap().create().unwrap();
        assert!(handle > 0);
        assert!(registry().lock().unwrap().get(handle).is_some());
        assert!(registry().lock().unwrap().remove(handle));
        assert!(registry().lock().unwrap().get(handle).is_none());
        assert!(!registry().lock().unwrap().remove(handle));
    }

    #[test]
    fn malformed_pmt_descriptor_loop_returns_status_only_on_known_pmt_pid() {
        let mut state = ParserState::default();
        let pat = section_with_crc(vec![
            0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00,
        ]);
        assert_eq!(state.ingest_section(0x0000, &pat), STATUS_OK);
        let pmt = section_with_crc(vec![
            0x02, 0xb0, 0x10, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x03, 0x09, 0x06,
            0x00,
        ]);
        assert_eq!(
            state.ingest_section(0x0100, &pmt),
            STATUS_MALFORMED_DESCRIPTOR
        );
    }

    #[test]
    fn table_id_0x02_on_unknown_pid_is_ignored_not_pmt() {
        let mut state = ParserState::default();
        let pmt_like = section_with_crc(vec![
            0x02, 0xb0, 0x10, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x03, 0x09, 0x06,
            0x00,
        ]);
        assert_eq!(
            state.ingest_section(0x0100, &pmt_like),
            STATUS_IGNORED_UNSUPPORTED_PID_OR_TABLE
        );
        assert_eq!(state.services().len(), 0);
    }
}
