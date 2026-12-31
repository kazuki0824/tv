mod frontend_lnb_relation;
pub(crate) use frontend_lnb_relation::FrontendLnbRelationTxn;

use crate::descrambler_key_table::DescramblerPacketKeys;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::descrambler_key_table::{
    DescramblerKeyLookupError, DescramblerKeyPublishError, DescramblerKeyRefreshRequest,
    DescramblerKeySlotId, DescramblerKeyTable,
};
use crate::descrambler_session::{
    DescramblerCleanupReport, DescramblerCleanupTxnError, DescramblerClearKeyOutcome,
    DescramblerClearKeyTxnError, DescramblerReplaceKeyOutcome, DescramblerReplaceKeyTxnError,
    DescramblerRuntime, DescramblerSessionFailure, DescramblerSessionFailureKind,
    DescramblerSessionTxnStep, DescramblerSourceCallFailure,
};
use crate::diagnostics::{DescramblerDiagnosticKind, DescramblerDiagnosticRecord};
use maleicacid_tuner_hal2_common::TS_PACKET_SIZE;
use maleicacid_tuner_hal2_common::{
    device_node_path_has_valid_bytes, FirstErrorCollector, FrontendBackendKind, FrontendDevicePath,
    FrontendSystem, HalError, HalInternalKind, HalInvalidArgumentKind, HalInvalidStateKind,
    ANDROID15_TRM_RESOURCE_ID_MAX,
};
pub use maleicacid_tuner_hal2_common::{FrontendRuntimeId, LnbPhysicalRailKey, LnbRuntimeId};
use maleicacid_tuner_hal2_demux::{
    AvDataIdAllocator, DemuxRuntime, DemuxRuntimeError, DvrKind, FilterOpenType, FilterRuntimeState,
};
use maleicacid_tuner_hal2_demux::{
    PacketDescramblePolicyFailure, PacketPid, PipelineDiagnostic, PipelineReport,
};
use maleicacid_tuner_hal2_descrambler::{
    descramble_validated_ts_packet_in_place, packet_policy_for_descramble_failure,
    DescrambleFailure, DescrambleOutcome, DescramblerKeySlot, DescramblerKeyToken, DescramblerPid,
    DescramblerPidClaim, PacketPolicyAction,
};
use maleicacid_tuner_hal2_device::{FrontendControlFd, FrontendRuntime};
use maleicacid_tuner_hal2_lnb::{
    FixedPowerBeginReservation, FixedPowerLeaseAcquisition, FixedPowerLeaseIdentity,
    FixedPowerLeaseRelease, FixedPowerLeaseRetention, LnbBackendApplyOutcome, LnbElectricalState,
    LnbFailureRecord, LnbRailRegistry, LnbRuntime, PreparedLnbClose, PreparedLnbStateApply,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct DemuxRuntimeId(pub i32);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct FilterRuntimeId(pub i32);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct DvrRuntimeId(pub i32);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct DescramblerRuntimeId(pub i32);

#[must_use = "フロントエンド取り込み開始guardはreleaseまたはDropで解放してください"]
#[derive(Debug)]
pub(crate) struct FrontendDemuxStartGuard {
    active: Arc<AtomicBool>,
}

impl FrontendDemuxStartGuard {
    pub(crate) fn release(self) {
        drop(self);
    }
}

impl Drop for FrontendDemuxStartGuard {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

#[must_use = "Demux-Frontend関係変更はcommitで消費してください"]
#[derive(Debug)]
pub(crate) struct PreparedDemuxFrontendBindingChange {
    demux_id: DemuxRuntimeId,
    previous_frontend_id: Option<FrontendRuntimeId>,
    next_frontend_id: Option<FrontendRuntimeId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrontendRegistryEntry {
    pub id: FrontendRuntimeId,
    pub backend: FrontendBackendKind,
    pub system: FrontendSystem,
    pub device_path: PathBuf,
    /// 起動時probeで検証し、公開後は変更しないfrontend capability。
    pub capability: FrontendCapabilitySnapshot,
    /// frontend exportと同じprobe sourceから導出した固定LNB profile。
    /// Noneの場合、frontendはLNB voltage statusやLNB bindingをadvertiseしてはならない。
    pub lnb_profile: Option<LnbRegistryProfile>,
    /// 衛星給電の製品配線上の根拠。呼出し元が制御できるILnb endpointの公開有無とは独立する。
    pub satellite_power_topology: SatellitePowerTopology,
}

impl FrontendRegistryEntry {
    fn probe_capability_is_consistent(&self) -> bool {
        let capability = self.capability;
        let scalar = capability.scalar;
        let expected_tag = match self.backend {
            FrontendBackendKind::Px4CharDevice => 0x1000_0000,
            FrontendBackendKind::LinuxDvb => 0x2000_0000,
        };
        if capability.exclusive_group_id < 0
            || (capability.exclusive_group_id & 0x7000_0000) != expected_tag
            || scalar.min_frequency_hz <= 0
            || scalar.max_frequency_hz < scalar.min_frequency_hz
            || scalar.min_symbol_rate < 0
            || scalar.max_symbol_rate < scalar.min_symbol_rate
            || scalar.acquire_range_hz < 0
        {
            return false;
        }
        match self.system {
            FrontendSystem::IsdbT => capability
                .isdbt_segment
                .is_some_and(|segment| segment.is_segment_auto),
            FrontendSystem::IsdbS => {
                capability.isdbt_segment.is_none() && scalar.max_symbol_rate > 0
            }
            FrontendSystem::IsdbS3 | FrontendSystem::DvbS => false,
        }
    }

    fn validated_probe_lnb(
        &self,
        rail_key: Option<LnbPhysicalRailKey>,
    ) -> Result<Option<(LnbRegistryProfile, LnbPhysicalRailKey)>, RegistryCommitError> {
        match (
            self.system,
            self.satellite_power_topology,
            self.lnb_profile,
            self.backend,
            rail_key,
        ) {
            (
                FrontendSystem::IsdbS,
                SatellitePowerTopology::InternalFixed15V,
                Some(profile @ LnbRegistryProfile::EarthPt1FixedLnb),
                FrontendBackendKind::LinuxDvb,
                Some(key),
            )
            | (
                FrontendSystem::IsdbS,
                SatellitePowerTopology::InternalFixed15V,
                Some(profile @ LnbRegistryProfile::Px4Device15VOnly),
                FrontendBackendKind::Px4CharDevice,
                Some(key),
            ) if key.backend() == self.backend => Ok(Some((profile, key))),
            (
                FrontendSystem::IsdbS,
                SatellitePowerTopology::ExternalOrShared,
                None | Some(LnbRegistryProfile::NoPower),
                _,
                None,
            )
            | (
                FrontendSystem::IsdbT,
                SatellitePowerTopology::UnknownOrDisabled,
                None | Some(LnbRegistryProfile::NoPower),
                _,
                None,
            ) => Ok(None),
            _ => Err(RegistryCommitError::InvalidFrontendLnbProfile { id: self.id }),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrontendScalarCapability {
    pub min_frequency_hz: i64,
    pub max_frequency_hz: i64,
    pub min_symbol_rate: i32,
    pub max_symbol_rate: i32,
    pub acquire_range_hz: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IsdbtSegmentCapability {
    pub is_segment_auto: bool,
    pub is_full_segment: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrontendCapabilitySnapshot {
    pub scalar: FrontendScalarCapability,
    pub exclusive_group_id: i32,
    pub isdbt_segment: Option<IsdbtSegmentCapability>,
}

impl FrontendRegistryEntry {
    pub fn hardware_info(&self) -> String {
        let backend = match self.backend {
            FrontendBackendKind::Px4CharDevice => "px4",
            FrontendBackendKind::LinuxDvb => "linux-dvb",
        };
        format!(
            "maleicacid/{backend}/{}/{}",
            self.system.as_hint(),
            self.device_path.display()
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DemuxRegistryEntry {
    pub id: DemuxRuntimeId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbRegistryProfile {
    Px4Device15VOnly,
    EarthPt1FixedLnb,
    NoPower,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SatellitePowerTopology {
    InternalFixed15V,
    ExternalOrShared,
    UnknownOrDisabled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LnbRegistryEntry {
    pub id: LnbRuntimeId,
    pub owner_frontend_id: FrontendRuntimeId,
    pub profile: LnbRegistryProfile,
}

#[derive(Clone, Debug)]
pub(crate) struct LnbPhysicalIoAuthority {
    gate: Arc<Mutex<()>>,
}

pub(crate) struct LnbPhysicalIoPermit<'a> {
    gate: &'a Mutex<()>,
    _guard: MutexGuard<'a, ()>,
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static AFTER_LNB_PHYSICAL_IO: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

impl LnbPhysicalIoAuthority {
    fn new() -> Self {
        Self {
            gate: Arc::new(Mutex::new(())),
        }
    }

    /// 数値IDやキー名ではなく、実際にロックされたレールのgateを照合する。
    pub(crate) fn matches_permit(&self, permit: &LnbPhysicalIoPermit<'_>) -> bool {
        std::ptr::eq(self.gate.as_ref(), permit.gate)
    }

    pub(crate) fn execute<T>(
        &self,
        execute: impl FnOnce(LnbPhysicalIoPermit<'_>) -> Result<T, HalError>,
    ) -> Result<T, HalError> {
        let guard = self.gate.lock().map_err(|_| Self::poison_error())?;
        self.execute_with_guard(guard, execute)
    }

    pub(crate) fn try_execute<T>(
        &self,
        execute: impl FnOnce(LnbPhysicalIoPermit<'_>) -> Result<T, HalError>,
    ) -> Result<Option<T>, HalError> {
        match self.gate.try_lock() {
            Ok(guard) => self.execute_with_guard(guard, execute).map(Some),
            Err(std::sync::TryLockError::WouldBlock) => Ok(None),
            Err(std::sync::TryLockError::Poisoned(_)) => Err(Self::poison_error()),
        }
    }

    fn poison_error() -> HalError {
        HalError::internal(
            HalInternalKind::InvariantViolation,
            "physical LNB I/O authority lock poisoned",
        )
    }

    fn execute_with_guard<T>(
        &self,
        guard: MutexGuard<'_, ()>,
        execute: impl FnOnce(LnbPhysicalIoPermit<'_>) -> Result<T, HalError>,
    ) -> Result<T, HalError> {
        let result = execute(LnbPhysicalIoPermit {
            gate: self.gate.as_ref(),
            _guard: guard,
        });
        #[cfg(test)]
        {
            let hook = AFTER_LNB_PHYSICAL_IO.with(|slot| slot.borrow_mut().take());
            if let Some(hook) = hook {
                hook();
            }
        }
        result
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FixedPowerReleaseEvidence {
    pub(crate) lease: FixedPowerLeaseIdentity,
    pub(crate) generation: u64,
    pub(crate) continuation: bool,
    pub(crate) attempted: bool,
}

#[derive(Debug)]
struct FixedPowerReleaseState {
    // 新規lease取得時に状態全体を同じregistry借用内で置換する。
    // leaseの識別子はLnbRailRegistryが正本で、発行済み証跡だけがその寿命を保持する。
    // 同一Frontendの再取得時、旧操作の遅着終端を新leaseへ適用しない。
    acquired_after: Option<u64>,
    evidence: Option<FixedPowerReleaseEvidence>,
}

/// LNBの公開情報・割当と電気状態の正規owner。
#[derive(Debug, Default)]
pub struct LnbRegistry {
    entries: BTreeMap<LnbRuntimeId, LnbRegistryEntry>,
    rails: LnbRailRegistry,
    physical_io: BTreeMap<LnbPhysicalRailKey, LnbPhysicalIoAuthority>,
    frontend_lnb_relation: FrontendLnbRelationTxn,
    fixed_power_release: BTreeMap<FrontendRuntimeId, FixedPowerReleaseState>,
}

impl LnbRegistry {
    #[cfg(test)]
    pub fn rail_reference_count(&self, id: LnbRuntimeId) -> Option<usize> {
        let fixed = self.rails.fixed_power_lease_count(id)?;
        let key = self.rails.physical_key(id)?;
        let assignment_count = self
            .frontend_lnb_relation
            .selected_lnbs()
            .filter(|lnb_id| self.rails.physical_key(*lnb_id) == Some(key))
            .count();
        Some(fixed + assignment_count)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilterRegistryEntry {
    pub id: FilterRuntimeId,
    pub owner_demux_id: i32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DvrRegistryEntry {
    pub id: DvrRuntimeId,
    pub owner_demux_id: i32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DescramblerRegistryEntry {
    pub id: DescramblerRuntimeId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedDescramblerClaimSet {
    claims: Vec<DescramblerPidClaim>,
    key_slot: Option<DescramblerKeySlot>,
}

impl ResolvedDescramblerClaimSet {
    pub(crate) fn into_parts(self) -> (Vec<DescramblerPidClaim>, Option<DescramblerKeySlot>) {
        (self.claims, self.key_slot)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedDescramblerPacketSnapshot {
    descrambler_pids: BTreeSet<DescramblerPid>,
    packet_pids: BTreeSet<PacketPid>,
    key_slot: Option<DescramblerKeySlot>,
    source_filter_ids_by_pid: BTreeMap<PacketPid, BTreeSet<i32>>,
}

fn packet_descramble_policy_failure_for_registry_boundary(
    failure: DescrambleFailure,
) -> PacketDescramblePolicyFailure {
    match failure {
        DescrambleFailure::NoKey => PacketDescramblePolicyFailure::NoKey,
        DescrambleFailure::ScrambledPidNotRegistered => {
            PacketDescramblePolicyFailure::ScrambledPidNotRegistered
        }
        DescrambleFailure::TransportErrorRecord => {
            PacketDescramblePolicyFailure::TransportErrorRecord
        }
        DescrambleFailure::InvalidTsc => PacketDescramblePolicyFailure::InvalidTsc,
        DescrambleFailure::ScrambledNullPid => PacketDescramblePolicyFailure::ScrambledNullPid,
        DescrambleFailure::ScrambledWithoutPayload => {
            PacketDescramblePolicyFailure::ScrambledWithoutPayload
        }
        DescrambleFailure::BadToken => PacketDescramblePolicyFailure::BadToken,
        DescrambleFailure::Multi2Fail => PacketDescramblePolicyFailure::Multi2Fail,
        DescrambleFailure::InvalidPacketSize
        | DescrambleFailure::BadSyncByte
        | DescrambleFailure::InvalidAfc
        | DescrambleFailure::InvalidAdaptationField => PacketDescramblePolicyFailure::InvalidPacket,
    }
}

fn descrambler_diagnostic_kind_for_registry_boundary(
    failure: DescrambleFailure,
) -> DescramblerDiagnosticKind {
    match failure {
        DescrambleFailure::InvalidPacketSize => DescramblerDiagnosticKind::InvalidPacketSize,
        DescrambleFailure::BadSyncByte => DescramblerDiagnosticKind::BadSyncByte,
        DescrambleFailure::InvalidAfc => DescramblerDiagnosticKind::InvalidAfc,
        DescrambleFailure::InvalidAdaptationField => {
            DescramblerDiagnosticKind::InvalidAdaptationField
        }
        DescrambleFailure::InvalidTsc => DescramblerDiagnosticKind::InvalidTsc,
        DescrambleFailure::TransportErrorRecord => DescramblerDiagnosticKind::TransportErrorRecord,
        DescrambleFailure::ScrambledNullPid => DescramblerDiagnosticKind::ScrambledNullPid,
        DescrambleFailure::ScrambledWithoutPayload => {
            DescramblerDiagnosticKind::ScrambledWithoutPayload
        }
        DescrambleFailure::NoKey => DescramblerDiagnosticKind::PacketScrambledWithoutKey,
        DescrambleFailure::BadToken => DescramblerDiagnosticKind::BadToken,
        DescrambleFailure::Multi2Fail => DescramblerDiagnosticKind::Multi2Fail,
        DescrambleFailure::ScrambledPidNotRegistered => {
            DescramblerDiagnosticKind::ScrambledWithoutDescrambler
        }
    }
}

impl ResolvedDescramblerPacketSnapshot {
    pub(crate) fn targets_packet_pid(&self, pid: PacketPid) -> bool {
        self.packet_pids.contains(&pid)
    }

    pub(crate) fn descramble_packet(
        &self,
        packet: &[u8; TS_PACKET_SIZE],
    ) -> Option<Result<([u8; TS_PACKET_SIZE], DescrambleOutcome), DescrambleFailure>> {
        let key_slot = self.key_slot.as_ref()?;
        let mut candidate = *packet;
        Some(
            descramble_validated_ts_packet_in_place(
                &mut candidate,
                &self.descrambler_pids,
                key_slot,
            )
            .map(|outcome| (candidate, outcome)),
        )
    }

    pub(crate) fn source_filter_descramble_policy_diagnostics(
        &self,
        pid: PacketPid,
        failure: DescrambleFailure,
    ) -> Vec<PipelineDiagnostic> {
        self.source_filter_ids_by_pid
            .get(&pid)
            .into_iter()
            .flat_map(|ids| ids.iter().copied())
            .map(|filter_id| {
                PipelineDiagnostic::source_filter_descramble_policy_failure(
                    pid,
                    filter_id,
                    packet_descramble_policy_failure_for_registry_boundary(failure),
                )
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResolvedDescramblerPacketFlow {
    Clear,
    Descrambled,
    RecordPassThroughAndDropAssembly,
    Drop,
    DiagnoseOnly,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedDescramblerPacketDecision {
    pub(crate) packet: [u8; TS_PACKET_SIZE],
    pub(crate) flow: ResolvedDescramblerPacketFlow,
    pub(crate) diagnostics: Vec<PipelineDiagnostic>,
    pub(crate) diagnostic_records: Vec<DescramblerDiagnosticRecord>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedDescramblerPacketFailureDecision {
    pub(crate) flow: ResolvedDescramblerPacketFlow,
    pub(crate) diagnostic_records: Vec<DescramblerDiagnosticRecord>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedDescramblerPacketMaterial {
    snapshots: Vec<ResolvedDescramblerPacketSnapshot>,
    diagnostics: Vec<PipelineDiagnostic>,
    diagnostic_records: Vec<DescramblerDiagnosticRecord>,
}

impl ResolvedDescramblerPacketMaterial {
    fn flow_for_descramble_failure(failure: DescrambleFailure) -> ResolvedDescramblerPacketFlow {
        match packet_policy_for_descramble_failure(failure) {
            PacketPolicyAction::RecordPassThroughAndDropAssembly => {
                ResolvedDescramblerPacketFlow::RecordPassThroughAndDropAssembly
            }
            PacketPolicyAction::DropAndDiagnose => ResolvedDescramblerPacketFlow::Drop,
            PacketPolicyAction::DiagnoseOnly => ResolvedDescramblerPacketFlow::DiagnoseOnly,
        }
    }

    fn failure_records(
        demux_id: i32,
        packet_pid: PacketPid,
        failure: DescrambleFailure,
    ) -> Vec<DescramblerDiagnosticRecord> {
        let mut records = Vec::new();
        if matches!(
            packet_policy_for_descramble_failure(failure),
            PacketPolicyAction::RecordPassThroughAndDropAssembly
        ) {
            records.push(DescramblerDiagnosticRecord::packet_policy(
                demux_id,
                packet_pid,
                DescramblerDiagnosticKind::PacketAssemblySuppressed,
            ));
        }
        records.push(DescramblerDiagnosticRecord::packet_policy(
            demux_id,
            packet_pid,
            descrambler_diagnostic_kind_for_registry_boundary(failure),
        ));
        records
    }

    fn failure_diagnostics(
        &self,
        packet_pid: PacketPid,
        failure: DescrambleFailure,
    ) -> Vec<PipelineDiagnostic> {
        self.snapshots
            .iter()
            .flat_map(|snapshot| {
                snapshot.source_filter_descramble_policy_diagnostics(packet_pid, failure)
            })
            .collect()
    }

    pub(crate) fn decide_descrambled_packet(
        self,
        demux_id: i32,
        packet_pid: PacketPid,
        packet: &[u8; TS_PACKET_SIZE],
    ) -> ResolvedDescramblerPacketDecision {
        let mut diagnostic_records = self.diagnostic_records.clone();
        let mut saw_target_descrambler = false;
        for snapshot in self
            .snapshots
            .iter()
            .filter(|snapshot| snapshot.targets_packet_pid(packet_pid))
        {
            saw_target_descrambler = true;
            let Some(descramble_result) = snapshot.descramble_packet(packet) else {
                continue;
            };
            match descramble_result {
                Ok((candidate, DescrambleOutcome::Descrambled { .. })) => {
                    diagnostic_records.push(DescramblerDiagnosticRecord::packet_policy(
                        demux_id,
                        packet_pid,
                        DescramblerDiagnosticKind::PacketDescrambled,
                    ));
                    return ResolvedDescramblerPacketDecision {
                        packet: candidate,
                        flow: ResolvedDescramblerPacketFlow::Descrambled,
                        diagnostics: self.diagnostics,
                        diagnostic_records,
                    };
                }
                Ok((_, DescrambleOutcome::PassedThrough { .. })) => {
                    return ResolvedDescramblerPacketDecision {
                        packet: *packet,
                        flow: ResolvedDescramblerPacketFlow::Clear,
                        diagnostics: self.diagnostics,
                        diagnostic_records,
                    };
                }
                Err(failure) => {
                    diagnostic_records.extend(Self::failure_records(demux_id, packet_pid, failure));
                    let failure_diagnostics = self.failure_diagnostics(packet_pid, failure);
                    let mut diagnostics = self.diagnostics;
                    diagnostics.extend(failure_diagnostics);
                    return ResolvedDescramblerPacketDecision {
                        packet: *packet,
                        flow: Self::flow_for_descramble_failure(failure),
                        diagnostics,
                        diagnostic_records,
                    };
                }
            }
        }

        let failure = if saw_target_descrambler {
            DescrambleFailure::NoKey
        } else {
            DescrambleFailure::ScrambledPidNotRegistered
        };
        diagnostic_records.extend(Self::failure_records(demux_id, packet_pid, failure));
        let failure_diagnostics = self.failure_diagnostics(packet_pid, failure);
        let mut diagnostics = self.diagnostics;
        diagnostics.extend(failure_diagnostics);
        ResolvedDescramblerPacketDecision {
            packet: *packet,
            flow: Self::flow_for_descramble_failure(failure),
            diagnostics,
            diagnostic_records,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegistryCommitError {
    DuplicateFrontendId { id: FrontendRuntimeId },
    InvalidFrontendCapability { id: FrontendRuntimeId },
    InvalidFrontendLnbProfile { id: FrontendRuntimeId },
    DuplicateDemuxId { id: DemuxRuntimeId },
    DuplicateLnbId { id: LnbRuntimeId },
    DuplicateFilterId { id: FilterRuntimeId },
    DuplicateDvrId { id: DvrRuntimeId },
    DuplicateDescramblerId { id: DescramblerRuntimeId },
    RuntimeIdExhausted { kind: RuntimeRegistryKind },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeRegistryKind {
    #[cfg(test)]
    Demux,
    Lnb,
    Filter,
    Dvr,
    Descrambler,
}

/// 所属する登録簿のID名前空間を照合するための読取り専用参照。
/// 既存のAV ID発行元の同一性を使い、別の通番・台帳は設けない。
#[derive(Debug)]
pub(crate) struct CallbackSnapshotOrigin(Arc<AvDataIdAllocator>);

impl PartialEq for CallbackSnapshotOrigin {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for CallbackSnapshotOrigin {}

#[derive(Debug)]
pub struct RuntimeRegistry {
    frontends: BTreeMap<FrontendRuntimeId, FrontendRegistryEntry>,
    frontend_runtimes: BTreeMap<FrontendRuntimeId, FrontendRuntime>,
    frontend_demux_start_in_flight: BTreeMap<FrontendRuntimeId, Arc<AtomicBool>>,
    demuxes: BTreeMap<DemuxRuntimeId, DemuxRegistryEntry>,
    demux_runtimes: BTreeMap<DemuxRuntimeId, DemuxRuntime>,
    demux_frontend_bindings: BTreeMap<DemuxRuntimeId, FrontendRuntimeId>,
    lnb_registry: LnbRegistry,
    filters: BTreeMap<FilterRuntimeId, FilterRegistryEntry>,
    dvrs: BTreeMap<DvrRuntimeId, DvrRegistryEntry>,
    descramblers: BTreeMap<DescramblerRuntimeId, DescramblerRegistryEntry>,
    descrambler_runtimes: BTreeMap<DescramblerRuntimeId, DescramblerRuntime>,
    descrambler_key_table: DescramblerKeyTable,
    av_data_id_allocator: Arc<AvDataIdAllocator>,
    #[cfg(test)]
    next_demux_id: i32,
    next_filter_id: i32,
    next_dvr_id: i32,
    next_descrambler_id: i32,
}

impl Default for RuntimeRegistry {
    fn default() -> Self {
        Self {
            frontends: BTreeMap::new(),
            frontend_runtimes: BTreeMap::new(),
            frontend_demux_start_in_flight: BTreeMap::new(),
            demuxes: BTreeMap::new(),
            demux_runtimes: BTreeMap::new(),
            demux_frontend_bindings: BTreeMap::new(),
            lnb_registry: LnbRegistry::default(),
            filters: BTreeMap::new(),
            dvrs: BTreeMap::new(),
            descramblers: BTreeMap::new(),
            descrambler_runtimes: BTreeMap::new(),
            descrambler_key_table: DescramblerKeyTable::default(),
            av_data_id_allocator: Arc::new(AvDataIdAllocator::default()),
            #[cfg(test)]
            next_demux_id: 1,
            next_filter_id: 1,
            next_dvr_id: 1,
            next_descrambler_id: 1,
        }
    }
}

impl RuntimeRegistry {
    pub(crate) fn callback_snapshot_origin(&self) -> CallbackSnapshotOrigin {
        CallbackSnapshotOrigin(Arc::clone(&self.av_data_id_allocator))
    }

    pub(crate) fn owns_callback_snapshot_origin(&self, origin: &CallbackSnapshotOrigin) -> bool {
        Arc::ptr_eq(&self.av_data_id_allocator, &origin.0)
    }

    #[cfg(test)]
    pub(crate) fn register_frontend(
        &mut self,
        entry: FrontendRegistryEntry,
    ) -> Result<(), RegistryCommitError> {
        if self.frontends.contains_key(&entry.id) {
            return Err(RegistryCommitError::DuplicateFrontendId { id: entry.id });
        }
        let shared_control_fd = self.matching_control_fd(&entry);
        self.register_verified_frontend(entry, shared_control_fd);
        Ok(())
    }

    fn matching_control_fd(&self, entry: &FrontendRegistryEntry) -> Option<FrontendControlFd> {
        self.frontends
            .values()
            .find(|existing| {
                existing.backend == entry.backend && existing.device_path == entry.device_path
            })
            .and_then(|existing| self.frontend_runtime(existing.id))
            .map(FrontendRuntime::frontend_control_fd)
    }

    /// 物理nodeの排他groupと、PX4のgroup単位のnode一意性を同じ登録簿で確認する。
    /// 同一nodeの制御FDもこの走査で取得し、確定時の再検索を不要にする。
    fn validated_probe_control_fd(
        &self,
        entry: &FrontendRegistryEntry,
    ) -> Result<Option<FrontendControlFd>, RegistryCommitError> {
        // 制御nodeが開けない表現なら、共有レールの先頭端点になる前に候補を拒否する。
        let valid_node = match entry.backend {
            FrontendBackendKind::Px4CharDevice => {
                device_node_path_has_valid_bytes(&entry.device_path)
            }
            FrontendBackendKind::LinuxDvb => {
                maleicacid_tuner_hal2_device::dvb::dvr_path_for_frontend_path(&entry.device_path)
                    .is_some()
            }
        };
        if !valid_node || !entry.probe_capability_is_consistent() {
            return Err(RegistryCommitError::InvalidFrontendCapability { id: entry.id });
        }
        let mut shared_control_fd = None;
        for existing in self.frontends.values() {
            let same_group =
                existing.capability.exclusive_group_id == entry.capability.exclusive_group_id;
            if existing.device_path == entry.device_path {
                if existing.backend != entry.backend || !same_group {
                    return Err(RegistryCommitError::InvalidFrontendCapability { id: entry.id });
                }
                if shared_control_fd.is_none() {
                    shared_control_fd = self
                        .frontend_runtime(existing.id)
                        .map(FrontendRuntime::frontend_control_fd);
                }
            } else if entry.backend == FrontendBackendKind::Px4CharDevice
                && existing.backend == entry.backend
                && same_group
            {
                return Err(RegistryCommitError::InvalidFrontendCapability { id: entry.id });
            }
        }
        Ok(shared_control_fd)
    }

    /// 起動時候補はFrontendの物理排他groupと付随LNBの登録を検証してから採番・確定する。
    pub(crate) fn register_probe_candidate(
        &mut self,
        entry: FrontendRegistryEntry,
        lnb_physical_key: Option<LnbPhysicalRailKey>,
    ) -> Result<(), RegistryCommitError> {
        let shared_control_fd = self.validated_probe_control_fd(&entry)?;
        let lnb = entry.validated_probe_lnb(lnb_physical_key)?;
        if let Some((profile, key)) = &lnb {
            if !self.lnb_probe_is_compatible(entry.backend, &entry.device_path, key, *profile) {
                return Err(RegistryCommitError::InvalidFrontendLnbProfile { id: entry.id });
            }
        }
        // 重複または不適合の候補はLNB IDを消費しない。
        if self.frontends.contains_key(&entry.id) {
            return Err(RegistryCommitError::DuplicateFrontendId { id: entry.id });
        }
        if let Some((profile, key)) = lnb {
            let id = self
                .lnb_registry
                .entries
                .last_key_value()
                .map_or(Some(0), |(id, _)| id.0.checked_add(1))
                .filter(|id| *id <= ANDROID15_TRM_RESOURCE_ID_MAX)
                .map(LnbRuntimeId)
                .ok_or(RegistryCommitError::RuntimeIdExhausted {
                    kind: RuntimeRegistryKind::Lnb,
                })?;
            let lnb_entry = LnbRegistryEntry {
                id,
                owner_frontend_id: entry.id,
                profile,
            };
            self.register_verified_lnb(lnb_entry, key)?;
        }
        self.register_verified_frontend(entry, shared_control_fd);
        Ok(())
    }

    // 検証済み候補・選抜済みsource・test専用入口からだけ、新規IDを確定する。
    fn register_verified_frontend(
        &mut self,
        entry: FrontendRegistryEntry,
        shared_control_fd: Option<FrontendControlFd>,
    ) {
        let control_fd = shared_control_fd.unwrap_or_else(|| {
            FrontendControlFd::new(
                entry.backend,
                FrontendDevicePath::new(entry.device_path.clone()),
            )
        });
        let runtime = FrontendRuntime::new_with_frontend_control_fd(entry.id.0, control_fd);
        // ここからのFrontend登録は失敗し得る操作を含まない。
        self.frontend_runtimes.insert(entry.id, runtime);
        self.frontend_demux_start_in_flight
            .insert(entry.id, Arc::new(AtomicBool::new(false)));
        self.frontends.insert(entry.id, entry);
    }

    /// 検証済みprobe登録簿の選抜分から公開用registryを構成する。
    /// ID・物理レールを呼出し元から受け取らず、同一の登録簿から移す。
    pub(crate) fn selected_probe_registry(
        &self,
        retained_ids: &[FrontendRuntimeId],
    ) -> Result<Self, HalError> {
        let mut selected = Self::default();
        for entry in self.frontends.values() {
            if retained_ids.contains(&entry.id) {
                let shared_control_fd = selected.matching_control_fd(entry);
                selected.register_verified_frontend(entry.clone(), shared_control_fd);
            }
        }
        for entry in self.lnb_registry.entries.values() {
            if !retained_ids.contains(&entry.owner_frontend_id) {
                continue;
            }
            let physical_key = self.lnb_physical_key(entry.id).ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "選択済みLNBの物理レールがありません",
                )
            })?;
            selected
                .register_verified_lnb(entry.clone(), physical_key.to_owned())
                .map_err(|_| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "選択済みLNBを確定できません",
                    )
                })?;
        }
        Ok(selected)
    }

    pub(crate) fn clear_frontends_and_lnbs(&mut self) {
        self.frontends.clear();
        self.frontend_runtimes.clear();
        self.frontend_demux_start_in_flight.clear();
        self.lnb_registry = LnbRegistry::default();
    }

    pub fn clear_transient_objects(&mut self) {
        self.demuxes.clear();
        self.demux_runtimes.clear();
        self.demux_frontend_bindings.clear();
        self.filters.clear();
        self.dvrs.clear();
        self.descramblers.clear();
        self.descrambler_runtimes.clear();
        self.descrambler_key_table = DescramblerKeyTable::default();
        #[cfg(test)]
        {
            self.next_demux_id = 1;
        }
        self.next_filter_id = 1;
        self.next_dvr_id = 1;
        self.next_descrambler_id = 1;
    }

    pub fn frontend_count(&self) -> usize {
        self.frontends.len()
    }

    #[cfg(test)]
    pub(crate) fn allocate_demux(&mut self) -> Result<DemuxRegistryEntry, RegistryCommitError> {
        let id = DemuxRuntimeId(self.next_demux_id);
        let next = self
            .next_demux_id
            .checked_add(1)
            .filter(|value| *value > 0)
            .ok_or(RegistryCommitError::RuntimeIdExhausted {
                kind: RuntimeRegistryKind::Demux,
            })?;
        self.next_demux_id = next;
        let entry = DemuxRegistryEntry { id };
        self.register_demux(entry.clone())?;
        Ok(entry)
    }

    pub fn register_demux(&mut self, entry: DemuxRegistryEntry) -> Result<(), RegistryCommitError> {
        if self.demuxes.contains_key(&entry.id) {
            return Err(RegistryCommitError::DuplicateDemuxId { id: entry.id });
        }
        self.demux_runtimes.insert(
            entry.id,
            DemuxRuntime::new_with_av_data_id_allocator(
                entry.id.0,
                1,
                Arc::clone(&self.av_data_id_allocator),
            ),
        );
        self.demuxes.insert(entry.id, entry);
        Ok(())
    }

    pub fn unregister_demux(
        &mut self,
        id: DemuxRuntimeId,
    ) -> Result<Option<DemuxRegistryEntry>, HalError> {
        let prepared = self.prepare_demux_frontend_binding_change(id, None)?;
        self.commit_prepared_demux_frontend_binding_change(prepared)?;
        self.demux_runtimes.remove(&id);
        Ok(self.demuxes.remove(&id))
    }

    pub fn demux_runtime(&self, id: DemuxRuntimeId) -> Option<&DemuxRuntime> {
        self.demux_runtimes.get(&id)
    }

    pub fn demux_runtime_mut(&mut self, id: DemuxRuntimeId) -> Option<&mut DemuxRuntime> {
        self.demux_runtimes.get_mut(&id)
    }

    pub(crate) fn try_begin_frontend_demux_start(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<Option<FrontendDemuxStartGuard>, HalError> {
        let active = self
            .frontend_demux_start_in_flight
            .get(&frontend_id)
            .cloned()
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "フロントエンドdemux関係の取り込み開始状態がありません",
                )
            })?;
        if active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(None);
        }
        Ok(Some(FrontendDemuxStartGuard { active }))
    }

    pub(crate) fn prepare_demux_frontend_binding_change(
        &mut self,
        demux_id: DemuxRuntimeId,
        next_frontend_id: Option<FrontendRuntimeId>,
    ) -> Result<PreparedDemuxFrontendBindingChange, HalError> {
        let previous_frontend_id = self.demux_frontend_bindings.get(&demux_id).copied();
        Ok(PreparedDemuxFrontendBindingChange {
            demux_id,
            previous_frontend_id,
            next_frontend_id,
        })
    }

    pub(crate) fn commit_prepared_demux_frontend_binding_change(
        &mut self,
        prepared: PreparedDemuxFrontendBindingChange,
    ) -> Result<(), HalError> {
        if self
            .demux_frontend_bindings
            .get(&prepared.demux_id)
            .copied()
            != prepared.previous_frontend_id
        {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "Demux-Frontend関係が準備後に変更されました",
            ));
        }
        match prepared.next_frontend_id {
            Some(frontend_id) => {
                self.demux_frontend_bindings
                    .insert(prepared.demux_id, frontend_id);
            }
            None => {
                self.demux_frontend_bindings.remove(&prepared.demux_id);
            }
        }
        Ok(())
    }

    pub fn frontend_bound_to_demux(&self, demux_id: DemuxRuntimeId) -> Option<FrontendRuntimeId> {
        self.demux_frontend_bindings.get(&demux_id).copied()
    }

    pub(crate) fn iter_frontend_bound_demux_ids(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> impl Iterator<Item = DemuxRuntimeId> + '_ {
        self.demux_frontend_bindings
            .iter()
            .filter_map(move |(demux_id, bound_frontend)| {
                (*bound_frontend == frontend_id).then_some(*demux_id)
            })
    }

    pub fn frontend_bound_demux_ids(&self, frontend_id: FrontendRuntimeId) -> Vec<DemuxRuntimeId> {
        self.iter_frontend_bound_demux_ids(frontend_id).collect()
    }

    pub fn quarantine_bound_demuxes_for_frontend(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<(), (DemuxRuntimeId, DemuxRuntimeError)> {
        let mut failures = FirstErrorCollector::new();
        for demux_id in self.frontend_bound_demux_ids(frontend_id) {
            if let Some(runtime) = self.demux_runtimes.get_mut(&demux_id) {
                failures.push_result(
                    runtime
                        .quarantine_runtime_from_typed_request(
                            maleicacid_tuner_hal2_demux::DemuxRuntimeQuarantineRequest::new(),
                        )
                        .map_err(|error| (demux_id, error)),
                );
            }
        }
        failures.into_result()
    }

    pub fn demux_ids(&self) -> Vec<DemuxRuntimeId> {
        self.demuxes.keys().copied().collect()
    }

    pub fn demux(&self, id: DemuxRuntimeId) -> Option<&DemuxRegistryEntry> {
        self.demuxes.get(&id)
    }

    pub fn frontend_ids(&self) -> Vec<FrontendRuntimeId> {
        self.frontends.keys().copied().collect()
    }

    pub fn frontend(&self, id: FrontendRuntimeId) -> Option<&FrontendRegistryEntry> {
        self.frontends.get(&id)
    }

    pub fn frontend_runtime(&self, id: FrontendRuntimeId) -> Option<&FrontendRuntime> {
        self.frontend_runtimes.get(&id)
    }

    pub fn frontend_runtime_mut(&mut self, id: FrontendRuntimeId) -> Option<&mut FrontendRuntime> {
        self.frontend_runtimes.get_mut(&id)
    }

    pub fn lnb_ids(&self) -> Vec<LnbRuntimeId> {
        self.lnb_registry.entries.keys().copied().collect()
    }

    pub(crate) fn owned_lnb_ids_for_frontend(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Vec<LnbRuntimeId> {
        self.lnb_registry
            .entries
            .values()
            .filter(|entry| entry.owner_frontend_id == frontend_id)
            .map(|entry| entry.id)
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn lnb_registry(&self) -> &LnbRegistry {
        &self.lnb_registry
    }

    pub fn lnb(&self, id: LnbRuntimeId) -> Option<&LnbRegistryEntry> {
        self.lnb_registry.entries.get(&id)
    }

    pub fn lnb_for_frontend(&self, frontend_id: FrontendRuntimeId) -> Option<&LnbRegistryEntry> {
        self.lnb_registry
            .entries
            .values()
            .find(|entry| entry.owner_frontend_id == frontend_id)
    }

    pub fn lnb_runtime(&self, id: LnbRuntimeId) -> Option<&LnbRuntime> {
        self.lnb_registry.rails.runtime(id)
    }

    pub(crate) fn lnb_rail_frontend_ids(
        &self,
        id: LnbRuntimeId,
    ) -> impl Iterator<Item = FrontendRuntimeId> + '_ {
        self.lnb_registry
            .rails
            .rail_endpoint_ids(id)
            .filter_map(|candidate| self.lnb(candidate).map(|entry| entry.owner_frontend_id))
    }

    pub(crate) fn lnb_committed_rail_voltage(
        &self,
        id: LnbRuntimeId,
    ) -> Option<maleicacid_tuner_hal2_lnb::LnbVoltage> {
        self.lnb_registry.rails.rail_committed_voltage(id)
    }

    #[cfg(test)]
    pub(crate) fn lnb_requested_rail_voltage(
        &self,
        id: LnbRuntimeId,
    ) -> maleicacid_tuner_hal2_lnb::LnbVoltage {
        self.lnb_registry.rails.rail_requested_voltage(id)
    }

    pub(crate) fn lnb_rail_is_shared(&self, id: LnbRuntimeId) -> bool {
        self.lnb_registry.rails.rail_is_shared(id)
    }

    #[cfg(test)]
    pub(crate) fn rail_has_public_voltage_demand(&self, id: LnbRuntimeId) -> bool {
        self.lnb_registry
            .rails
            .rail_has_public_voltage_demand(id, None)
    }

    pub(crate) fn prepare_lnb_state_apply(
        &mut self,
        id: LnbRuntimeId,
        target: LnbElectricalState,
    ) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
        self.lnb_registry
            .rails
            .prepare_state_apply(id, target, false)
    }

    pub(crate) fn prepare_public_lnb_voltage_apply(
        &mut self,
        id: LnbRuntimeId,
        target: LnbElectricalState,
    ) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
        self.lnb_registry
            .rails
            .prepare_state_apply(id, target, true)
    }

    pub(crate) fn prepare_lnb_fixed_power_off(
        &mut self,
        id: LnbRuntimeId,
        frontend_id: FrontendRuntimeId,
    ) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
        self.lnb_registry
            .rails
            .prepare_fixed_power_off(id, frontend_id)
    }

    pub(crate) fn finish_lnb_state_apply(
        &mut self,
        id: LnbRuntimeId,
        prepared: PreparedLnbStateApply,
        outcome: LnbBackendApplyOutcome,
    ) -> Result<
        LnbElectricalState,
        maleicacid_tuner_hal2_lnb::LnbCompletionFailure<PreparedLnbStateApply>,
    > {
        self.lnb_registry
            .rails
            .finish_state_apply(id, prepared, outcome)
    }

    pub(crate) fn lnb_close_requires_backend_io(
        &self,
        id: LnbRuntimeId,
        reason: maleicacid_tuner_hal2_lnb::LnbLifecycleReason,
    ) -> Result<bool, LnbFailureRecord> {
        self.lnb_registry
            .rails
            .close_requires_backend_io(id, reason)
    }

    pub(crate) fn lnb_has_fixed_power_demand(&self, id: LnbRuntimeId) -> bool {
        self.lnb_registry.rails.rail_has_fixed_power_demand(id)
    }

    /// 物理OFFで給電が失われる全nodeのbackend FDの寿命を照会する。
    pub(crate) fn lnb_has_active_control_worker(&self, id: LnbRuntimeId) -> Result<bool, HalError> {
        for frontend_id in self.lnb_rail_frontend_ids(id) {
            let control_fd = self
                .frontend_runtime(frontend_id)
                .map(FrontendRuntime::frontend_control_fd);
            if let Some(control_fd) = control_fd {
                if control_fd.has_active_worker()? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub(crate) fn lnb_close_requires_quarantine_recovery(
        &self,
        id: LnbRuntimeId,
        reason: maleicacid_tuner_hal2_lnb::LnbLifecycleReason,
    ) -> Result<bool, LnbFailureRecord> {
        self.lnb_registry
            .rails
            .close_requires_quarantine_recovery(id, reason)
    }

    pub(crate) fn prepare_lnb_close(
        &mut self,
        id: LnbRuntimeId,
        reason: maleicacid_tuner_hal2_lnb::LnbLifecycleReason,
    ) -> Result<PreparedLnbClose, LnbFailureRecord> {
        self.lnb_registry.rails.prepare_close(id, reason)
    }

    pub(crate) fn finish_lnb_close(
        &mut self,
        id: LnbRuntimeId,
        prepared: PreparedLnbClose,
        outcome: LnbBackendApplyOutcome,
    ) -> Result<(), maleicacid_tuner_hal2_lnb::LnbCompletionFailure<PreparedLnbClose>> {
        self.lnb_registry.rails.finish_close(id, prepared, outcome)
    }

    pub(crate) fn reopen_lnb(&mut self, id: LnbRuntimeId) -> Result<(), LnbFailureRecord> {
        self.lnb_registry.rails.reopen(id)
    }

    pub(crate) fn set_lnb_callback_registered(
        &mut self,
        id: LnbRuntimeId,
        registered: bool,
    ) -> Result<(), LnbFailureRecord> {
        self.lnb_registry
            .rails
            .set_callback_registered(id, registered)
    }

    pub(crate) fn record_lnb_drop_leak(
        &mut self,
        id: LnbRuntimeId,
    ) -> Result<(), LnbFailureRecord> {
        self.lnb_registry.rails.record_drop_leak(id)
    }

    pub(crate) fn validate_lnb_control_lifetime(
        &self,
        id: LnbRuntimeId,
    ) -> Result<(), LnbFailureRecord> {
        self.lnb_registry.rails.validate_control_lifetime(id)
    }

    pub(crate) fn lnb_physical_key(&self, id: LnbRuntimeId) -> Option<&LnbPhysicalRailKey> {
        self.lnb_registry.rails.physical_key(id)
    }

    pub(crate) fn lnb_physical_io_authority(
        &self,
        id: LnbRuntimeId,
    ) -> Option<LnbPhysicalIoAuthority> {
        let key = self.lnb_registry.rails.physical_key(id)?;
        self.lnb_registry.physical_io.get(key).cloned()
    }

    /// 物理レールの同一制御nodeを選び、最後のOFFまで同じdriver給電要求を解除する。
    pub(crate) fn lnb_control_frontend(&self, id: LnbRuntimeId) -> Option<&FrontendRegistryEntry> {
        let key = self.lnb_registry.rails.physical_key(id)?;
        let control_id = self.lnb_registry.rails.first_endpoint_on_key(key)?;
        let owner = self
            .lnb_registry
            .entries
            .get(&control_id)?
            .owner_frontend_id;
        self.frontends.get(&owner)
    }

    pub(crate) fn retain_frontend_fixed_power_lease(
        &mut self,
        frontend_id: FrontendRuntimeId,
        lnb_id: LnbRuntimeId,
    ) -> Result<FixedPowerLeaseRetention, HalError> {
        let frontend = self.frontends.get(&frontend_id).ok_or_else(|| {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "frontend is missing while retaining fixed LNB power",
            )
        })?;
        if frontend.satellite_power_topology != SatellitePowerTopology::InternalFixed15V {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "frontend does not own an internal fixed-15V rail",
            ));
        }
        let lnb = self.lnb_registry.entries.get(&lnb_id).ok_or_else(|| {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "LNB is missing while retaining fixed frontend power",
            )
        })?;
        if lnb.owner_frontend_id != frontend_id {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "LNB does not belong to the fixed-power frontend",
            ));
        }
        let acquisition = self
            .lnb_registry
            .rails
            .retain_fixed_power_lease(frontend_id, lnb_id)?;
        if acquisition.is_new() {
            let acquired_after = self
                .lnb_registry
                .fixed_power_release
                .contains_key(&frontend_id)
                .then(|| {
                    self.frontend_runtime(frontend_id)
                        .map(FrontendRuntime::generation)
                })
                .flatten();
            self.lnb_registry.fixed_power_release.insert(
                frontend_id,
                FixedPowerReleaseState {
                    acquired_after,
                    evidence: None,
                },
            );
        }
        Ok(acquisition)
    }

    pub(crate) fn reopen_for_fixed_power_acquisition(
        &mut self,
        acquisition: &FixedPowerLeaseAcquisition,
    ) -> Result<(), HalError> {
        self.lnb_registry
            .rails
            .reopen_for_fixed_power_acquisition(acquisition)
    }

    pub(crate) fn rollback_frontend_fixed_power_acquisition(
        &mut self,
        acquisition: FixedPowerLeaseAcquisition,
    ) -> Result<(), (HalError, FixedPowerLeaseAcquisition)> {
        self.lnb_registry
            .rails
            .rollback_fixed_power_acquisition(acquisition)
    }

    pub(crate) fn reserve_fixed_power_begin(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<FixedPowerBeginReservation, HalError> {
        self.lnb_registry
            .rails
            .reserve_fixed_power_begin(frontend_id)
    }

    pub(crate) fn settle_fixed_power_begin(
        &mut self,
        reservation: FixedPowerBeginReservation,
    ) -> Result<bool, (HalError, FixedPowerBeginReservation)> {
        self.lnb_registry
            .rails
            .finish_fixed_power_begin(reservation)
    }

    #[cfg(test)]
    pub(crate) fn finish_fixed_power_begin(
        &mut self,
        reservation: FixedPowerBeginReservation,
    ) -> Result<Option<u64>, (HalError, FixedPowerBeginReservation)> {
        let id = reservation.frontend_id();
        Ok(if self.settle_fixed_power_begin(reservation)? {
            self.fixed_power_release_evidence(id)
                .filter(|proof| !proof.attempted)
                .map(|proof| proof.generation)
        } else {
            None
        })
    }

    pub(crate) fn fixed_power_lease_identity(
        &self,
        id: FrontendRuntimeId,
    ) -> Option<FixedPowerLeaseIdentity> {
        self.lnb_registry.rails.fixed_power_lease_identity(id)
    }

    pub(crate) fn fixed_power_begin_pending(&self, id: FrontendRuntimeId) -> bool {
        self.lnb_registry.rails.fixed_power_begin_pending(id)
    }

    pub(crate) fn fixed_power_release_evidence(
        &self,
        id: FrontendRuntimeId,
    ) -> Option<FixedPowerReleaseEvidence> {
        // 新規取得成功で状態を置換するため、現leaseがあれば証跡もその取得寿命に属する。
        self.frontend_fixed_power_lnb(id)?;
        self.lnb_registry
            .fixed_power_release
            .get(&id)
            .and_then(|state| state.evidence.clone())
    }

    /// Frontendの正規操作経路だけが発行する変更票を消費する。
    // packet-pathの独立試験crateも同じ変更票の型を使用するが、発行元の操作ownerは含まない。
    pub(crate) fn apply_fixed_power_release_update(
        &mut self,
        update: crate::frontend_ops::FixedPowerReleaseUpdate,
    ) -> Option<FixedPowerReleaseEvidence> {
        use crate::frontend_ops::FixedPowerReleaseAction;
        let (id, lease, generation, action) = update.into_parts();
        if self.fixed_power_lease_identity(id).as_ref() != Some(&lease)
            || !self
                .frontend_runtime(id)
                .is_some_and(|runtime| runtime.generation() == generation)
        {
            return None;
        }
        let begin_pending = self.fixed_power_begin_pending(id);
        let state = self.lnb_registry.fixed_power_release.get_mut(&id)?;
        if state
            .evidence
            .as_ref()
            .is_some_and(|current| current.generation > generation)
        {
            return None;
        }
        let (continuation, attempted) = match action {
            FixedPowerReleaseAction::AdvanceContinuation {
                previous_generation,
            } => {
                if generation <= previous_generation {
                    return None;
                }
                if let Some(proof) = state.evidence.as_mut() {
                    if proof.generation > previous_generation {
                        return None;
                    }
                    if proof.generation == previous_generation {
                        // 新規の給電を取得しない継続は未試行・試行済みの両方を承継する。
                        proof.generation = generation;
                        proof.continuation = true;
                        return Some(proof.clone());
                    }
                }
                // 継続確定は旧scanの正常回収後に限る。旧終端が世代fenceで棄却された
                // 場合も、そのscanが保持したleaseについて現世代の証跡を発行する。
                // 旧scanの解放後の再取得も含むが、fence後の新しい取得寿命は対象外。
                if state
                    .acquired_after
                    .is_some_and(|floor| floor > previous_generation)
                {
                    return None;
                }
                (true, false)
            }
            FixedPowerReleaseAction::Claim(proof) => {
                if begin_pending
                    || proof.attempted
                    || proof.generation != generation
                    || state.evidence.as_ref() != Some(&proof)
                {
                    return None;
                }
                let current = state.evidence.as_mut()?;
                current.attempted = true;
                return Some(current.clone());
            }
            FixedPowerReleaseAction::AttemptRecovery => {
                if begin_pending {
                    return None;
                }
                (false, true)
            }
            note @ (FixedPowerReleaseAction::Terminal | FixedPowerReleaseAction::DeferRecovery) => {
                if matches!(note, FixedPowerReleaseAction::Terminal)
                    && state
                        .acquired_after
                        .is_some_and(|floor| generation <= floor)
                {
                    return None;
                }
                if let Some(current) = &state.evidence {
                    if current.generation == generation {
                        return (!current.attempted).then(|| current.clone());
                    }
                }
                (false, false)
            }
        };
        let proof = FixedPowerReleaseEvidence {
            lease,
            generation,
            continuation,
            attempted,
        };
        state.evidence = Some(proof.clone());
        Some(proof)
    }

    pub(crate) fn release_frontend_fixed_power_lease(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<FixedPowerLeaseRelease, HalError> {
        self.lnb_registry
            .rails
            .release_fixed_power_lease(frontend_id)
    }

    pub(crate) fn frontend_fixed_power_lnb(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Option<LnbRuntimeId> {
        self.lnb_registry.rails.fixed_power_lnb(frontend_id)
    }

    pub fn selected_lnb_for_frontend(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Option<LnbRuntimeId> {
        self.lnb_registry
            .frontend_lnb_relation
            .selected_lnb(frontend_id)
    }

    pub fn selected_frontend_for_lnb(&self, lnb_id: LnbRuntimeId) -> Option<FrontendRuntimeId> {
        let owner = self.lnb_registry.entries.get(&lnb_id)?.owner_frontend_id;
        (self.selected_lnb_for_frontend(owner) == Some(lnb_id)).then_some(owner)
    }

    /// 割当と実際のI/O準備が共用する接続条件。
    pub(crate) fn validated_lnb_frontend(
        &self,
        lnb: &LnbRegistryEntry,
    ) -> Result<&FrontendRegistryEntry, maleicacid_tuner_hal2_lnb::LnbFailureKind> {
        let owner = lnb.owner_frontend_id;
        let error = maleicacid_tuner_hal2_lnb::LnbFailureKind::BackendApplyFailed;
        if self
            .selected_lnb_for_frontend(owner)
            .is_some_and(|id| id != lnb.id)
        {
            return Err(error);
        }
        let frontend = self.frontend(owner).ok_or(error)?;
        if frontend.lnb_profile != Some(lnb.profile) {
            return Err(error);
        }
        Ok(frontend)
    }

    fn lnb_profile_matches_rail(
        &self,
        physical_key: &LnbPhysicalRailKey,
        profile: LnbRegistryProfile,
    ) -> bool {
        self.lnb_registry
            .rails
            .first_endpoint_on_key(physical_key)
            .map_or(true, |existing_id| {
                self.lnb_registry
                    .entries
                    .get(&existing_id)
                    .is_some_and(|existing| existing.profile == profile)
            })
    }

    /// 起動時の候補を検証する。同一control FDを別レールへ分割せず、
    /// 同一レールのprofileを既登録endpointと一致させる。
    fn lnb_probe_is_compatible(
        &self,
        backend: FrontendBackendKind,
        path: &std::path::Path,
        physical_key: &LnbPhysicalRailKey,
        profile: LnbRegistryProfile,
    ) -> bool {
        self.lnb_profile_matches_rail(physical_key, profile)
            && self.lnb_registry.entries.values().all(|lnb| {
                self.frontend(lnb.owner_frontend_id)
                    .is_some_and(|frontend| {
                        frontend.backend != backend
                            || frontend.device_path != path
                            || self.lnb_physical_key(lnb.id) == Some(physical_key)
                    })
            })
    }

    #[cfg(test)]
    pub(crate) fn register_lnb(
        &mut self,
        entry: LnbRegistryEntry,
        physical_path: PathBuf,
    ) -> Result<(), RegistryCommitError> {
        let owner = self.frontend(entry.owner_frontend_id).ok_or(
            RegistryCommitError::InvalidFrontendLnbProfile {
                id: entry.owner_frontend_id,
            },
        )?;
        let physical_key = LnbPhysicalRailKey::new(owner.backend, physical_path).ok_or(
            RegistryCommitError::InvalidFrontendLnbProfile {
                id: entry.owner_frontend_id,
            },
        )?;
        if !self.lnb_probe_is_compatible(
            owner.backend,
            &owner.device_path,
            &physical_key,
            entry.profile,
        ) {
            return Err(RegistryCommitError::InvalidFrontendLnbProfile {
                id: entry.owner_frontend_id,
            });
        }
        self.register_verified_lnb(entry, physical_key)
    }

    /// probeで検証したレール識別子はLnbRailRegistryだけに保持する。
    fn register_verified_lnb(
        &mut self,
        entry: LnbRegistryEntry,
        physical_key: LnbPhysicalRailKey,
    ) -> Result<(), RegistryCommitError> {
        if self.lnb_registry.entries.contains_key(&entry.id) {
            return Err(RegistryCommitError::DuplicateLnbId { id: entry.id });
        }
        if !self
            .lnb_registry
            .rails
            .register_endpoint(entry.id, physical_key.clone())
        {
            return Err(RegistryCommitError::DuplicateLnbId { id: entry.id });
        }
        self.lnb_registry
            .physical_io
            .entry(physical_key)
            .or_insert_with(LnbPhysicalIoAuthority::new);
        self.lnb_registry.entries.insert(entry.id, entry);
        Ok(())
    }

    pub fn allocate_filter(
        &mut self,
        owner_demux_id: i32,
    ) -> Result<FilterRegistryEntry, RegistryCommitError> {
        let id = FilterRuntimeId(self.next_filter_id);
        let next = self
            .next_filter_id
            .checked_add(1)
            .filter(|value| *value > 0)
            .ok_or(RegistryCommitError::RuntimeIdExhausted {
                kind: RuntimeRegistryKind::Filter,
            })?;
        self.next_filter_id = next;
        let entry = FilterRegistryEntry { id, owner_demux_id };
        self.register_filter(entry.clone())?;
        Ok(entry)
    }

    pub fn register_filter(
        &mut self,
        entry: FilterRegistryEntry,
    ) -> Result<(), RegistryCommitError> {
        if self.filters.contains_key(&entry.id) {
            return Err(RegistryCommitError::DuplicateFilterId { id: entry.id });
        }
        self.filters.insert(entry.id, entry);
        Ok(())
    }

    pub fn filter(&self, id: FilterRuntimeId) -> Option<&FilterRegistryEntry> {
        self.filters.get(&id)
    }

    fn filter_open_type(&self, entry: &FilterRegistryEntry) -> Result<FilterOpenType, HalError> {
        let demux = self
            .demux_runtimes
            .get(&DemuxRuntimeId(entry.owner_demux_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "filter registry owner demux runtime is missing",
                )
            })?;
        demux
            .filter_snapshot(entry.id.0)
            .map(|snapshot| snapshot.open_type)
            .map_err(|_| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "filter registry entry is missing from its owner demux runtime",
                )
            })
    }

    pub fn filter_open_type_count(&self, open_type: FilterOpenType) -> Result<usize, HalError> {
        let mut count = 0;
        for entry in self.filters.values() {
            if self.filter_open_type(entry)? == open_type {
                count += 1;
            }
        }
        Ok(count)
    }

    pub fn unregister_filter(&mut self, id: FilterRuntimeId) -> Option<FilterRegistryEntry> {
        self.filters.remove(&id)
    }

    pub fn allocate_dvr(
        &mut self,
        owner_demux_id: i32,
    ) -> Result<DvrRegistryEntry, RegistryCommitError> {
        let id = DvrRuntimeId(self.next_dvr_id);
        let next = self
            .next_dvr_id
            .checked_add(1)
            .filter(|value| *value > 0)
            .ok_or(RegistryCommitError::RuntimeIdExhausted {
                kind: RuntimeRegistryKind::Dvr,
            })?;
        self.next_dvr_id = next;
        let entry = DvrRegistryEntry { id, owner_demux_id };
        self.register_dvr(entry.clone())?;
        Ok(entry)
    }

    pub fn register_dvr(&mut self, entry: DvrRegistryEntry) -> Result<(), RegistryCommitError> {
        if self.dvrs.contains_key(&entry.id) {
            return Err(RegistryCommitError::DuplicateDvrId { id: entry.id });
        }
        self.dvrs.insert(entry.id, entry);
        Ok(())
    }

    pub fn dvr(&self, id: DvrRuntimeId) -> Option<&DvrRegistryEntry> {
        self.dvrs.get(&id)
    }

    fn dvr_kind(&self, entry: &DvrRegistryEntry) -> Result<DvrKind, HalError> {
        let demux = self
            .demux_runtimes
            .get(&DemuxRuntimeId(entry.owner_demux_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "DVR registry owner demux runtime is missing",
                )
            })?;
        demux
            .dvr_snapshot(entry.id.0)
            .map(|snapshot| snapshot.kind)
            .map_err(|_| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "DVR registry entry is missing from its owner demux runtime",
                )
            })
    }

    pub fn dvr_kind_count(&self, kind: DvrKind) -> Result<usize, HalError> {
        let mut count = 0;
        for entry in self.dvrs.values() {
            if self.dvr_kind(entry)? == kind {
                count += 1;
            }
        }
        Ok(count)
    }

    pub fn demux_has_dvr_kind(&self, owner_demux_id: i32, kind: DvrKind) -> Result<bool, HalError> {
        for entry in self
            .dvrs
            .values()
            .filter(|entry| entry.owner_demux_id == owner_demux_id)
        {
            if self.dvr_kind(entry)? == kind {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn unregister_dvr(&mut self, id: DvrRuntimeId) -> Option<DvrRegistryEntry> {
        self.dvrs.remove(&id)
    }

    pub(crate) fn allocate_descrambler(
        &mut self,
    ) -> Result<DescramblerRegistryEntry, RegistryCommitError> {
        let id = DescramblerRuntimeId(self.next_descrambler_id);
        let next = self
            .next_descrambler_id
            .checked_add(1)
            .filter(|value| *value > 0)
            .ok_or(RegistryCommitError::RuntimeIdExhausted {
                kind: RuntimeRegistryKind::Descrambler,
            })?;
        self.next_descrambler_id = next;
        let entry = DescramblerRegistryEntry { id };
        self.register_descrambler(entry.clone())?;
        Ok(entry)
    }

    pub(crate) fn register_descrambler(
        &mut self,
        entry: DescramblerRegistryEntry,
    ) -> Result<(), RegistryCommitError> {
        if self.descramblers.contains_key(&entry.id) {
            return Err(RegistryCommitError::DuplicateDescramblerId { id: entry.id });
        }
        self.descrambler_runtimes
            .insert(entry.id, DescramblerRuntime::new());
        self.descramblers.insert(entry.id, entry);
        Ok(())
    }

    pub(crate) fn unregister_descrambler(
        &mut self,
        id: DescramblerRuntimeId,
    ) -> Option<DescramblerRegistryEntry> {
        self.descrambler_runtimes.remove(&id);
        self.descramblers.remove(&id)
    }

    pub(crate) fn descrambler(
        &self,
        id: DescramblerRuntimeId,
    ) -> Option<&DescramblerRegistryEntry> {
        self.descramblers.get(&id)
    }

    #[cfg(test)]
    pub(crate) fn descrambler_runtime(
        &self,
        id: DescramblerRuntimeId,
    ) -> Option<&DescramblerRuntime> {
        self.descrambler_runtimes.get(&id)
    }

    pub(crate) fn descrambler_runtime_exists(&self, id: DescramblerRuntimeId) -> bool {
        self.descrambler_runtimes.contains_key(&id)
    }

    pub(crate) fn descrambler_bound_demux(&self, id: DescramblerRuntimeId) -> Option<(i32, u64)> {
        self.descrambler_runtimes.get(&id)?.demux_binding()
    }

    pub(crate) fn bind_descrambler_demux_use_case(
        &mut self,
        id: DescramblerRuntimeId,
        demux_id: i32,
        generation: u64,
    ) -> Result<(), DescramblerSessionFailure> {
        self.descrambler_runtimes
            .get_mut(&id)
            .ok_or(DescramblerSessionFailure {
                step: DescramblerSessionTxnStep::ValidateOpen,
                kind: DescramblerSessionFailureKind::SessionClosed,
            })?
            .commit_demux_binding_use_case(demux_id, generation)
    }

    pub(crate) fn begin_descrambler_demux_source_call_use_case(
        &mut self,
        id: DescramblerRuntimeId,
    ) -> Result<(), DescramblerSessionFailure> {
        self.descrambler_runtimes
            .get_mut(&id)
            .ok_or(DescramblerSessionFailure {
                step: DescramblerSessionTxnStep::ValidateOpen,
                kind: DescramblerSessionFailureKind::SessionClosed,
            })?
            .begin_demux_source_call_use_case()
    }

    pub(crate) fn record_descrambler_demux_source_call_failure_use_case(
        &mut self,
        id: DescramblerRuntimeId,
        failure: DescramblerSourceCallFailure,
    ) -> Result<(), DescramblerSessionFailure> {
        let runtime = self
            .descrambler_runtimes
            .get_mut(&id)
            .ok_or(DescramblerSessionFailure {
                step: DescramblerSessionTxnStep::ValidateOpen,
                kind: DescramblerSessionFailureKind::SessionClosed,
            })?;
        if runtime.record_demux_source_call_failure_use_case(failure) {
            Ok(())
        } else {
            Err(DescramblerSessionFailure {
                step: DescramblerSessionTxnStep::ValidateDemux,
                kind: DescramblerSessionFailureKind::DemuxAlreadyBound,
            })
        }
    }

    pub(crate) fn add_descrambler_pid_claim_use_case(
        &mut self,
        id: DescramblerRuntimeId,
        claim: DescramblerPidClaim,
    ) -> Result<(), DescramblerSessionFailure> {
        self.descrambler_runtimes
            .get_mut(&id)
            .ok_or(DescramblerSessionFailure {
                step: DescramblerSessionTxnStep::ValidateOpen,
                kind: DescramblerSessionFailureKind::SessionClosed,
            })?
            .add_pid_claim_use_case(claim)
    }

    pub(crate) fn remove_descrambler_pid_claim_use_case(
        &mut self,
        id: DescramblerRuntimeId,
        claim: DescramblerPidClaim,
    ) -> Result<(), DescramblerSessionFailure> {
        self.descrambler_runtimes
            .get_mut(&id)
            .ok_or(DescramblerSessionFailure {
                step: DescramblerSessionTxnStep::ValidateOpen,
                kind: DescramblerSessionFailureKind::SessionClosed,
            })?
            .remove_pid_claim_use_case(claim)
    }

    pub(crate) fn descrambler_pid_claimed_by_other(
        &self,
        current_id: DescramblerRuntimeId,
        demux_id: i32,
        demux_generation: u64,
        pid: DescramblerPid,
    ) -> bool {
        self.descrambler_runtimes
            .iter()
            .filter(|(id, _)| **id != current_id)
            .any(|(_, runtime)| {
                runtime.holds_binding_to_demux(demux_id, demux_generation)
                    && runtime.has_pid_claim(pid)
            })
    }

    pub(crate) fn descrambler_ids_bound_to_demux(
        &self,
        demux_id: i32,
    ) -> Vec<DescramblerRuntimeId> {
        self.descrambler_runtimes
            .iter()
            .filter_map(|(id, runtime)| runtime.holds_binding_to_demux_id(demux_id).then_some(*id))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn descrambler_token_resolution_available(&self) -> bool {
        self.descrambler_key_table.has_token_resolution_state()
    }

    pub(crate) fn descrambler_has_stale_source_generation(
        &self,
        descrambler_id: DescramblerRuntimeId,
        pid: DescramblerPid,
        source_filter_id: FilterRuntimeId,
        source_generation: u64,
    ) -> bool {
        self.descrambler_runtimes
            .get(&descrambler_id)
            .is_some_and(|runtime| {
                runtime.has_stale_source_generation(pid, source_filter_id.0, source_generation)
            })
    }

    pub(crate) fn validate_descrambler_source_filter(
        &self,
        expected_demux_id: i32,
        expected_demux_generation: u64,
        source_filter_id: FilterRuntimeId,
        pid: DescramblerPid,
    ) -> Result<u64, HalError> {
        let filter_entry = self.filter(source_filter_id).ok_or_else(|| {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "source filter registry entry is missing",
            )
        })?;
        if filter_entry.owner_demux_id != expected_demux_id {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "source filter belongs to another demux",
            ));
        }
        let Some(demux_runtime) = self.demux_runtime(DemuxRuntimeId(filter_entry.owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtime is missing",
            ));
        };
        if demux_runtime.generation() != expected_demux_generation {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "descrambler demux generation is stale",
            ));
        }
        let source_snapshot = demux_runtime
            .filter_snapshot(source_filter_id.0)
            .map_err(|_| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "source filter runtime is not available",
                )
            })?;
        if source_snapshot.state == FilterRuntimeState::Open
            || source_snapshot.state.is_closed_or_failed()
            || source_snapshot.tpid.is_none()
        {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "source filter is not configured",
            ));
        }
        if !PacketPid::from_descrambler_pid_for_service_runtime_boundary(pid)
            .matches_config_tpid_for_service_runtime_boundary(source_snapshot.tpid)
        {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "source filter PID does not match descrambler PID",
            ));
        }
        if !matches!(
            source_snapshot.open_type,
            FilterOpenType::TsAudio
                | FilterOpenType::TsVideo
                | FilterOpenType::TsPes
                | FilterOpenType::TsRecord
        ) {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "source filter subtype is not valid for descrambler PID source",
            ));
        }
        Ok(source_snapshot.generation)
    }

    pub(crate) fn resolved_descrambler_claims_for_demux(
        &self,
        demux_id: i32,
        demux_generation: u64,
        packet_keys: &DescramblerPacketKeys,
    ) -> Vec<ResolvedDescramblerClaimSet> {
        self.descrambler_runtimes
            .values()
            .filter_map(|runtime| {
                let claim_set =
                    runtime.resolved_claim_set_for_demux(demux_id, demux_generation, |slot| {
                        packet_keys.key_slot(slot)
                    })?;
                let (claims, key_slot) = claim_set.into_parts();
                Some(ResolvedDescramblerClaimSet { claims, key_slot })
            })
            .collect()
    }

    pub(crate) fn descrambler_key_refresh_requests_for_frontend(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Vec<DescramblerKeyRefreshRequest> {
        let bound_demuxes: BTreeSet<_> = self
            .frontend_bound_demux_ids(frontend_id)
            .into_iter()
            .filter_map(|demux_id| {
                let generation = self.demux_runtime(demux_id)?.generation();
                Some((demux_id, generation))
            })
            .collect();
        self.descrambler_key_refresh_requests_for_demuxes(&bound_demuxes)
    }

    pub(crate) fn descrambler_key_refresh_requests_for_demuxes(
        &mut self,
        bound_demuxes: &BTreeSet<(DemuxRuntimeId, u64)>,
    ) -> Vec<DescramblerKeyRefreshRequest> {
        let mut bindings = BTreeMap::new();
        for runtime in self.descrambler_runtimes.values() {
            let Some((demux_id, generation)) = runtime.demux_binding() else {
                continue;
            };
            if !bound_demuxes.contains(&(DemuxRuntimeId(demux_id), generation)) {
                continue;
            }
            if !runtime.is_bound_to_demux(demux_id, generation) {
                continue;
            }
            let Some((token, slot)) = runtime.key_binding() else {
                continue;
            };
            bindings.entry(slot).or_insert_with(|| token.clone());
        }
        bindings
            .into_iter()
            .filter_map(|(slot, token)| self.descrambler_key_table.begin_refresh(&token, slot))
            .collect()
    }

    pub(crate) fn snapshot_descrambler_packet_keys(
        &self,
        requests: Vec<DescramblerKeyRefreshRequest>,
    ) -> DescramblerPacketKeys {
        self.descrambler_key_table.snapshot_packet_keys(requests)
    }

    pub(crate) fn publish_descrambler_key_resolution(
        &mut self,
        token: DescramblerKeyToken,
        reference: std::sync::Arc<dyn maleicacid_tuner_hal2_descrambler::CasKeyReference>,
    ) -> Result<DescramblerKeySlotId, DescramblerKeyPublishError> {
        self.descrambler_key_table.publish(token, reference)
    }

    pub(crate) fn discard_unreferenced_descrambler_key_resolution(
        &mut self,
        token: &DescramblerKeyToken,
        slot: DescramblerKeySlotId,
    ) {
        self.descrambler_key_table
            .discard_if_unreferenced(token, slot);
    }

    pub(crate) fn resolved_descrambler_packet_material_for_demux(
        &self,
        demux_id: i32,
        demux_generation: u64,
        packet_pid: PacketPid,
        packet_keys: &DescramblerPacketKeys,
    ) -> ResolvedDescramblerPacketMaterial {
        let claim_sets =
            self.resolved_descrambler_claims_for_demux(demux_id, demux_generation, packet_keys);
        let mut snapshots = Vec::with_capacity(claim_sets.len());
        let mut diagnostics = Vec::new();
        let mut diagnostic_records = Vec::new();
        for claim_set in claim_sets {
            let (claims, key_slot) = claim_set.into_parts();
            let mut descrambler_pids = BTreeSet::new();
            let mut packet_pids = BTreeSet::new();
            let mut source_filter_ids_by_pid: BTreeMap<PacketPid, BTreeSet<i32>> = BTreeMap::new();
            for claim in claims {
                let descrambler_pid = claim.pid();
                let pid =
                    PacketPid::from_descrambler_pid_for_service_runtime_boundary(descrambler_pid);
                if pid != packet_pid {
                    continue;
                }
                let Some(source) = claim.source_filter_ref() else {
                    descrambler_pids.insert(descrambler_pid);
                    packet_pids.insert(pid);
                    continue;
                };
                match self.validate_descrambler_source_filter(
                    demux_id,
                    demux_generation,
                    FilterRuntimeId(source.filter_id()),
                    descrambler_pid,
                ) {
                    Ok(generation) if generation == source.generation() => {
                        descrambler_pids.insert(descrambler_pid);
                        packet_pids.insert(pid);
                        source_filter_ids_by_pid
                            .entry(pid)
                            .or_default()
                            .insert(source.filter_id());
                    }
                    Ok(_) => {
                        let error = HalError::invalid_state(
                            HalInvalidStateKind::InvalidLifecycle,
                            "source filter generation changed before packet descramble",
                        );
                        diagnostics.push(PipelineDiagnostic::source_filter_validation_failure(
                            packet_pid,
                            source.filter_id(),
                            error.clone(),
                        ));
                        diagnostic_records.push(
                            DescramblerDiagnosticRecord::packet_source_filter_validation(
                                demux_id,
                                pid,
                                source.filter_id(),
                                DescramblerDiagnosticKind::PacketSourceFilterGenerationMismatch,
                                error,
                            ),
                        );
                    }
                    Err(error) => {
                        diagnostics.push(PipelineDiagnostic::source_filter_validation_failure(
                            packet_pid,
                            source.filter_id(),
                            error.clone(),
                        ));
                        diagnostic_records.push(
                            DescramblerDiagnosticRecord::packet_source_filter_validation(
                                demux_id,
                                pid,
                                source.filter_id(),
                                DescramblerDiagnosticKind::PacketSourceFilterInvalid,
                                error,
                            ),
                        );
                    }
                }
            }
            if packet_pids.is_empty() {
                continue;
            }
            snapshots.push(ResolvedDescramblerPacketSnapshot {
                descrambler_pids,
                packet_pids,
                key_slot,
                source_filter_ids_by_pid,
            });
        }
        ResolvedDescramblerPacketMaterial {
            snapshots,
            diagnostics,
            diagnostic_records,
        }
    }

    pub(crate) fn keyless_assembly_suppression_records_for_demux_packet_pid(
        &self,
        demux_id: i32,
        demux_generation: u64,
        packet_pid: PacketPid,
    ) -> Vec<DescramblerDiagnosticRecord> {
        let mut records = Vec::new();
        let keyless_claim = self.descrambler_runtimes.values().any(|runtime| {
            runtime.has_keyless_claim_for_demux_packet_pid(demux_id, demux_generation, packet_pid)
        });
        if keyless_claim {
            records.push(DescramblerDiagnosticRecord::packet_policy(
                demux_id,
                packet_pid,
                DescramblerDiagnosticKind::PacketScrambledWithoutKey,
            ));
        }
        records.push(DescramblerDiagnosticRecord::packet_policy(
            demux_id,
            packet_pid,
            DescramblerDiagnosticKind::PacketAssemblySuppressed,
        ));
        records
    }

    pub(crate) fn packet_pipeline_diagnostic_records_for_demux_report(
        &self,
        demux_id: i32,
        demux_generation: u64,
        report: &PipelineReport,
    ) -> Vec<DescramblerDiagnosticRecord> {
        if !report.observations()
            .assembly_suppression_reasons
            .contains(&maleicacid_tuner_hal2_demux::PipelineAssemblySuppressionReason::KeylessScrambledWithoutDescrambler)
        {
            return Vec::new();
        }
        report
            .observations()
            .diagnostics
            .iter()
            .filter_map(|diagnostic| match diagnostic {
                PipelineDiagnostic::KeylessScrambledAssemblySuppressed { pid } => Some(*pid),
                _ => None,
            })
            .flat_map(|pid| {
                self.keyless_assembly_suppression_records_for_demux_packet_pid(
                    demux_id,
                    demux_generation,
                    pid,
                )
            })
            .collect()
    }

    pub(crate) fn descrambler_validation_failure_without_pid_decision(
        &self,
        demux_id: i32,
        failure: DescrambleFailure,
    ) -> ResolvedDescramblerPacketFailureDecision {
        let mut diagnostic_records = Vec::new();
        if matches!(
            packet_policy_for_descramble_failure(failure),
            PacketPolicyAction::RecordPassThroughAndDropAssembly
        ) {
            diagnostic_records.push(DescramblerDiagnosticRecord::packet_policy_without_pid(
                demux_id,
                DescramblerDiagnosticKind::PacketAssemblySuppressed,
            ));
        }
        diagnostic_records.push(DescramblerDiagnosticRecord::packet_policy_without_pid(
            demux_id,
            descrambler_diagnostic_kind_for_registry_boundary(failure),
        ));
        ResolvedDescramblerPacketFailureDecision {
            flow: ResolvedDescramblerPacketMaterial::flow_for_descramble_failure(failure),
            diagnostic_records,
        }
    }

    pub(crate) fn clear_descrambler_key_use_case(
        &mut self,
        descrambler_id: DescramblerRuntimeId,
    ) -> Result<DescramblerClearKeyOutcome<DescramblerKeyLookupError>, DescramblerClearKeyTxnError>
    {
        let runtime = self.descrambler_runtimes.get_mut(&descrambler_id).ok_or(
            DescramblerClearKeyTxnError::Session(DescramblerSessionFailure {
                step: DescramblerSessionTxnStep::ValidateOpen,
                kind: DescramblerSessionFailureKind::SessionClosed,
            }),
        )?;
        runtime.clear_key_use_case(&mut self.descrambler_key_table)
    }

    pub(crate) fn replace_descrambler_key_use_case(
        &mut self,
        descrambler_id: DescramblerRuntimeId,
        token: DescramblerKeyToken,
    ) -> Result<
        DescramblerReplaceKeyOutcome<DescramblerKeyLookupError>,
        DescramblerReplaceKeyTxnError<DescramblerKeyLookupError, DescramblerKeyLookupError>,
    > {
        let runtime = self.descrambler_runtimes.get_mut(&descrambler_id).ok_or(
            DescramblerReplaceKeyTxnError::Session(DescramblerSessionFailure {
                step: DescramblerSessionTxnStep::ValidateOpen,
                kind: DescramblerSessionFailureKind::SessionClosed,
            }),
        )?;
        runtime.replace_key_use_case(&mut self.descrambler_key_table, token)
    }

    pub(crate) fn cleanup_descrambler_use_case(
        &mut self,
        descrambler_id: DescramblerRuntimeId,
    ) -> Result<DescramblerCleanupReport, DescramblerCleanupTxnError<DescramblerKeyLookupError>>
    {
        let runtime = self.descrambler_runtimes.get_mut(&descrambler_id).ok_or(
            DescramblerCleanupTxnError::Session(DescramblerSessionFailure {
                step: DescramblerSessionTxnStep::ValidateOpen,
                kind: DescramblerSessionFailureKind::SessionClosed,
            }),
        )?;
        runtime.cleanup_all_use_case(&mut self.descrambler_key_table)
    }

    #[cfg(test)]
    pub(crate) fn descrambler_key_table_mut(&mut self) -> &mut DescramblerKeyTable {
        &mut self.descrambler_key_table
    }
}

#[cfg(test)]
mod single_use_contract_tests {
    use super::*;

    #[test]
    #[cfg(not(packet_path_test_only))]
    fn missing_lnb_control_runtime_rejects_preparation_without_reserving() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
        use crate::{LnbBackendFailureClass, StartupDiagnosticRecord};
        use maleicacid_tuner_hal2_common::HalInternalKind;
        use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason};
        let id = LnbRuntimeId(10001);
        let frontend = FrontendRuntimeId(1);
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::NoPower,
        ] {
            for closing in [false, true] {
                let mut service = runtime_with_lnb(profile);
                let runtime = service.registry().lnb_runtime(id).unwrap();
                let before = (
                    runtime.state(),
                    runtime.generation(),
                    runtime.last_failure().cloned(),
                );
                let voltage = service.registry().lnb_committed_rail_voltage(id);
                let existing = service.diagnostics().len();
                let removed = service
                    .registry_mut_for_test()
                    .frontend_runtimes
                    .remove(&frontend)
                    .unwrap();
                let error = if closing {
                    service
                        .lnb_mutation_context()
                        .prepare_lnb_lifecycle_close(id, LnbLifecycleReason::PublicClose)
                        .err()
                        .expect("missing control runtime must reject close preparation")
                } else {
                    service
                        .lnb_control_txn()
                        .prepare_voltage(id.0, LnbVoltageRequest::None)
                        .err()
                        .expect("missing control runtime must reject voltage preparation")
                };
                assert_eq!(
                    error,
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "LNB voltage application requires shared control FD",
                    )
                );
                let runtime = service.registry().lnb_runtime(id).unwrap();
                assert_eq!(
                    (
                        runtime.state(),
                        runtime.generation(),
                        runtime.last_failure().cloned()
                    ),
                    before
                );
                assert_eq!(service.registry().lnb_committed_rail_voltage(id), voltage);
                assert_eq!(service.diagnostics().len(), existing + 1);
                let StartupDiagnosticRecord::LnbBackendFailure { record } =
                    service.diagnostics().last().unwrap()
                else {
                    panic!("missing runtime must emit a typed backend diagnostic");
                };
                assert_eq!(record.lnb_id, id.0);
                assert_eq!(record.frontend_id, frontend.0);
                assert_eq!(
                    record.backend,
                    service.registry().frontend(frontend).unwrap().backend
                );
                assert_eq!(record.device_path, PathBuf::from("/dev/null"));
                assert_eq!(record.class, LnbBackendFailureClass::Rejected);
                assert_eq!(record.error, error);
                assert!(service
                    .registry_mut_for_test()
                    .frontend_runtimes
                    .insert(frontend, removed)
                    .is_none());
                // 元の保持先を戻した同じruntimeで再準備・確定でき、失敗時の予約が残っていない。
                let authority = service.registry().lnb_physical_io_authority(id).unwrap();
                authority
                    .execute(|_| {
                        if closing {
                            let prepared = service
                                .lnb_mutation_context()
                                .prepare_lnb_lifecycle_close(id, LnbLifecycleReason::PublicClose)?;
                            service
                                .lnb_mutation_context()
                                .finish_lnb_lifecycle_close(
                                    prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                                )
                                .unwrap();
                        } else {
                            let prepared = service
                                .lnb_control_txn()
                                .prepare_voltage(id.0, LnbVoltageRequest::None)?;
                            service
                                .lnb_control_txn()
                                .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                                .unwrap();
                        }
                        Ok(())
                    })
                    .unwrap();
            }
        }
    }

    #[test]
    fn frontend_demux_start_guard_is_single_use() {
        static_assertions::assert_not_impl_any!(FrontendDemuxStartGuard: Clone, Copy);

        fn release_by_value(guard: FrontendDemuxStartGuard) {
            guard.release();
        }

        let _: fn(FrontendDemuxStartGuard) = release_by_value;
    }

    fn register_frontend_for_relation_test(registry: &mut RuntimeRegistry, id: FrontendRuntimeId) {
        registry
            .register_frontend(FrontendRegistryEntry {
                id,
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbT,
                device_path: PathBuf::from(format!("/dev/px4video{}", id.0)),
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 110_642_857,
                        max_frequency_hz: 767_642_857,
                        min_symbol_rate: 0,
                        max_symbol_rate: 0,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: id.0,
                    isdbt_segment: Some(IsdbtSegmentCapability {
                        is_segment_auto: true,
                        is_full_segment: true,
                    }),
                },
                lnb_profile: None,
                satellite_power_topology: SatellitePowerTopology::UnknownOrDisabled,
            })
            .unwrap();
    }

    #[test]
    fn px4_frontend_aliases_share_control_fd_but_sibling_devices_do_not() {
        let mut registry = RuntimeRegistry::default();
        register_frontend_for_relation_test(&mut registry, FrontendRuntimeId(1));
        register_frontend_for_relation_test(&mut registry, FrontendRuntimeId(2));
        let mut alias = registry.frontend(FrontendRuntimeId(1)).unwrap().clone();
        alias.id = FrontendRuntimeId(3);
        registry.register_frontend(alias).unwrap();
        let fd = |id| {
            registry
                .frontend_runtime(FrontendRuntimeId(id))
                .unwrap()
                .frontend_control_fd()
        };
        assert_eq!(fd(1), fd(3));
        assert_ne!(fd(1), fd(2));
    }

    #[test]
    fn relation_switch_is_committable_while_previous_frontend_start_is_active() {
        let old = FrontendRuntimeId(10);
        let new = FrontendRuntimeId(11);
        let demux = DemuxRuntimeId(20);
        let mut registry = RuntimeRegistry::default();
        register_frontend_for_relation_test(&mut registry, old);
        register_frontend_for_relation_test(&mut registry, new);
        registry
            .register_demux(DemuxRegistryEntry { id: demux })
            .unwrap();

        let initial = registry
            .prepare_demux_frontend_binding_change(demux, Some(old))
            .unwrap();
        registry
            .commit_prepared_demux_frontend_binding_change(initial)
            .unwrap();

        let guard = registry
            .try_begin_frontend_demux_start(old)
            .unwrap()
            .unwrap();
        let prepared = registry
            .prepare_demux_frontend_binding_change(demux, Some(new))
            .unwrap();
        registry
            .commit_prepared_demux_frontend_binding_change(prepared)
            .unwrap();
        assert_eq!(registry.frontend_bound_to_demux(demux), Some(new));
        guard.release();
    }

    #[test]
    fn relation_switch_is_committable_while_next_frontend_start_is_active() {
        let old = FrontendRuntimeId(12);
        let new = FrontendRuntimeId(13);
        let demux = DemuxRuntimeId(21);
        let mut registry = RuntimeRegistry::default();
        register_frontend_for_relation_test(&mut registry, old);
        register_frontend_for_relation_test(&mut registry, new);
        registry
            .register_demux(DemuxRegistryEntry { id: demux })
            .unwrap();

        let initial = registry
            .prepare_demux_frontend_binding_change(demux, Some(old))
            .unwrap();
        registry
            .commit_prepared_demux_frontend_binding_change(initial)
            .unwrap();

        let guard = registry
            .try_begin_frontend_demux_start(new)
            .unwrap()
            .unwrap();
        let prepared = registry
            .prepare_demux_frontend_binding_change(demux, Some(new))
            .unwrap();
        registry
            .commit_prepared_demux_frontend_binding_change(prepared)
            .unwrap();
        assert_eq!(registry.frontend_bound_to_demux(demux), Some(new));
        guard.release();
    }

    #[test]
    fn no_op_binding_change_remains_ready_while_start_guard_is_active() {
        let frontend = FrontendRuntimeId(14);
        let demux = DemuxRuntimeId(22);
        let mut registry = RuntimeRegistry::default();
        register_frontend_for_relation_test(&mut registry, frontend);
        registry
            .register_demux(DemuxRegistryEntry { id: demux })
            .unwrap();

        let initial = registry
            .prepare_demux_frontend_binding_change(demux, Some(frontend))
            .unwrap();
        registry
            .commit_prepared_demux_frontend_binding_change(initial)
            .unwrap();

        let guard = registry
            .try_begin_frontend_demux_start(frontend)
            .unwrap()
            .unwrap();
        let prepared = registry
            .prepare_demux_frontend_binding_change(demux, Some(frontend))
            .unwrap();
        registry
            .commit_prepared_demux_frontend_binding_change(prepared)
            .unwrap();
        guard.release();
    }

    #[test]
    fn prepared_binding_commit_rejects_relation_changed_after_prepare() {
        let old = FrontendRuntimeId(15);
        let new = FrontendRuntimeId(16);
        let demux = DemuxRuntimeId(23);
        let mut registry = RuntimeRegistry::default();
        register_frontend_for_relation_test(&mut registry, old);
        register_frontend_for_relation_test(&mut registry, new);
        registry
            .register_demux(DemuxRegistryEntry { id: demux })
            .unwrap();

        let prepared = registry
            .prepare_demux_frontend_binding_change(demux, Some(old))
            .unwrap();

        let competing = registry
            .prepare_demux_frontend_binding_change(demux, Some(new))
            .unwrap();
        registry
            .commit_prepared_demux_frontend_binding_change(competing)
            .unwrap();

        assert!(matches!(
            registry.commit_prepared_demux_frontend_binding_change(prepared),
            Err(HalError::InvalidState { .. })
        ));
    }

    #[test]
    fn prepared_demux_frontend_binding_change_is_single_use() {
        static_assertions::assert_not_impl_any!(PreparedDemuxFrontendBindingChange: Clone, Copy);

        fn commit_by_value(
            registry: &mut RuntimeRegistry,
            prepared: PreparedDemuxFrontendBindingChange,
        ) -> Result<(), HalError> {
            registry.commit_prepared_demux_frontend_binding_change(prepared)
        }

        let _: fn(
            &mut RuntimeRegistry,
            PreparedDemuxFrontendBindingChange,
        ) -> Result<(), HalError> = commit_by_value;
    }
}
