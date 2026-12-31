use std::collections::{BTreeMap, BTreeSet};

use maleicacid_tuner_hal2_common::{
    FrontendRuntimeId, HalError, HalInternalKind, HalInvalidStateKind, LnbPhysicalRailKey,
    LnbRuntimeId,
};

use crate::lifecycle_txn::{finish_lnb_close, prepare_lnb_close_for_rail};
use crate::runtime::LnbOwnerIdentity;
use crate::{
    finish_lnb_state_apply, prepare_fixed_power_off_recovery, prepare_lnb_state_apply,
    prepare_public_lnb_voltage_apply, LnbBackendApplyOutcome, LnbElectricalState, LnbFailureKind,
    LnbFailureRecord, LnbFailureStep, LnbLifecycleReason, LnbRuntime, PreparedLnbClose,
    PreparedLnbStateApply,
};

#[derive(Debug)]
struct FixedPowerLease {
    owner_identity: LnbOwnerIdentity,
    lnb_id: LnbRuntimeId,
    pending_begins: usize,
    rollback_available: bool,
    reopened_closed: bool,
}

/// 新規固定給電leaseだけを適用前または明示拒否後に取り消せる一回限りの票。
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::FixedPowerLeaseAcquisition;
/// fn forge(ticket: FixedPowerLeaseAcquisition) {
///     let _ = FixedPowerLeaseAcquisition { frontend_id: maleicacid_tuner_hal2_common::FrontendRuntimeId(2), ..ticket };
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_lnb::FixedPowerLeaseAcquisition;
/// use maleicacid_tuner_hal2_common::FrontendRuntimeId;
/// fn alter(mut ticket: FixedPowerLeaseAcquisition) {
///     ticket.frontend_id = FrontendRuntimeId(2);
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::FixedPowerLeaseAcquisition;
/// fn require_clone<T: Clone>() {}
/// require_clone::<FixedPowerLeaseAcquisition>();
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::FixedPowerLeaseAcquisition;
/// fn require_copy<T: Copy>() {}
/// require_copy::<FixedPowerLeaseAcquisition>();
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::{LnbRailRegistry, FixedPowerLeaseAcquisition};
/// fn borrowed(registry: &mut LnbRailRegistry, ticket: &FixedPowerLeaseAcquisition) {
///     let _ = registry.rollback_fixed_power_acquisition(ticket);
/// }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_lnb::{LnbRailRegistry, FixedPowerLeaseAcquisition};
/// fn discard_returned(registry: &mut LnbRailRegistry, ticket: FixedPowerLeaseAcquisition) {
///     registry.rollback_fixed_power_acquisition(ticket).unwrap_err().1;
/// }
/// ```
#[must_use = "固定給電取得票は対応する取得または取消に使用する必要があります"]
#[derive(Debug)]
pub struct FixedPowerLeaseAcquisition {
    owner_identity: LnbOwnerIdentity,
    frontend_id: FrontendRuntimeId,
}

/// 既存leaseには取消票を発行しない。新規取得の取消票は呼出し側で保持する。
#[must_use = "新規固定給電取得票は対応する取得または取消に使用する必要があります"]
#[derive(Debug)]
pub enum FixedPowerLeaseRetention {
    Existing,
    New(FixedPowerLeaseAcquisition),
}

impl FixedPowerLeaseRetention {
    pub fn is_new(&self) -> bool {
        matches!(self, Self::New(_))
    }
    #[cfg(test)]
    #[track_caller]
    fn expect_new(self) -> FixedPowerLeaseAcquisition {
        match self {
            Self::New(acquisition) => acquisition,
            Self::Existing => panic!("fixed-power lease was already retained"),
        }
    }
}

/// 固定給電leaseの寿命を比較する読み取り専用識別子。解放権限ではない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_common::FrontendRuntimeId;
/// use maleicacid_tuner_hal2_lnb::FixedPowerLeaseIdentity;
/// fn forge(identity: FixedPowerLeaseIdentity) {
///     let _ = FixedPowerLeaseIdentity { frontend_id: FrontendRuntimeId(2), ..identity };
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_common::FrontendRuntimeId;
/// use maleicacid_tuner_hal2_lnb::FixedPowerLeaseIdentity;
/// fn alter(mut identity: FixedPowerLeaseIdentity) {
///     identity.frontend_id = FrontendRuntimeId(2);
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_common::FrontendRuntimeId;
/// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
/// LnbRailRegistry::default().request_fixed_power_release(FrontendRuntimeId(1), 1);
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_common::FrontendRuntimeId;
/// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
/// LnbRailRegistry::default().transfer_fixed_power_release(FrontendRuntimeId(1), 2, 1);
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_common::FrontendRuntimeId;
/// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
/// LnbRailRegistry::default().defer_fixed_power_release_if_preparing(FrontendRuntimeId(1), 1);
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FixedPowerLeaseIdentity {
    frontend_id: FrontendRuntimeId,
    owner_identity: LnbOwnerIdentity,
}

/// 固定給電解放の判定。物理OFFが必要な間は既存leaseを保持する。
#[must_use]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FixedPowerLeaseRelease {
    Absent,
    Released,
    RequiresOff(LnbRuntimeId),
}

/// 固定給電の開始予約を一回の完了で消費する票。発行元のlease以外には使用できない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::FixedPowerBeginReservation;
/// fn forge(ticket: FixedPowerBeginReservation) {
///     let _ = FixedPowerBeginReservation { frontend_id: maleicacid_tuner_hal2_common::FrontendRuntimeId(2), ..ticket };
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_lnb::FixedPowerBeginReservation;
/// use maleicacid_tuner_hal2_common::FrontendRuntimeId;
/// fn alter(mut ticket: FixedPowerBeginReservation) {
///     ticket.frontend_id = FrontendRuntimeId(2);
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::FixedPowerBeginReservation;
/// fn duplicate(reservation: FixedPowerBeginReservation) {
///     let _ = reservation.clone();
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
/// let _ = LnbRailRegistry::default().finish_fixed_power_begin(1);
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::{FixedPowerBeginReservation, LnbRailRegistry};
/// fn borrowed(registry: &mut LnbRailRegistry, ticket: &FixedPowerBeginReservation) {
///     let _ = registry.finish_fixed_power_begin(ticket);
/// }
/// ```
#[must_use = "固定給電開始予約は対応する完了で消費する必要があります"]
#[derive(Debug)]
pub struct FixedPowerBeginReservation {
    owner_identity: LnbOwnerIdentity,
    frontend_id: FrontendRuntimeId,
}

impl FixedPowerBeginReservation {
    pub const fn frontend_id(&self) -> FrontendRuntimeId {
        self.frontend_id
    }
}

/// DiSEqC完了の照合票。発行元・世代を保持し、別のruntimeへ適用しない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::PreparedLnbDiseqcCompletion;
/// fn forge(ticket: PreparedLnbDiseqcCompletion) {
///     let _ = PreparedLnbDiseqcCompletion { lnb_id: maleicacid_tuner_hal2_common::LnbRuntimeId(2), ..ticket };
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_lnb::PreparedLnbDiseqcCompletion;
/// use maleicacid_tuner_hal2_common::LnbRuntimeId;
/// fn alter(mut ticket: PreparedLnbDiseqcCompletion) {
///     ticket.lnb_id = LnbRuntimeId(2);
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::PreparedLnbDiseqcCompletion;
/// fn require_clone<T: Clone>() {}
/// require_clone::<PreparedLnbDiseqcCompletion>();
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::PreparedLnbDiseqcCompletion;
/// fn require_copy<T: Copy>() {}
/// require_copy::<PreparedLnbDiseqcCompletion>();
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::{LnbRailRegistry, PreparedLnbDiseqcCompletion};
/// fn borrowed(registry: &mut LnbRailRegistry, ticket: &PreparedLnbDiseqcCompletion) {
///     let _ = registry.finish_diseqc(maleicacid_tuner_hal2_common::LnbRuntimeId(1), ticket, maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome::Applied);
/// }
/// ```
#[must_use]
#[derive(Debug)]
pub struct PreparedLnbDiseqcCompletion {
    owner_identity: LnbOwnerIdentity,
    lnb_id: LnbRuntimeId,
    generation: u64,
}

/// 結果を受理できない完了では、一回限りの票と既知のbackend結果を返す。
/// 受理済みのbackend失敗とは区別し、発行元での完了に再I/Oを要求しない。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbRailRegistry, PreparedLnbStateApply};
/// fn discard(registry: &mut LnbRailRegistry, ticket: PreparedLnbStateApply) {
///     registry.finish_state_apply(maleicacid_tuner_hal2_common::LnbRuntimeId(1), ticket, LnbBackendApplyOutcome::Applied).unwrap_err();
/// }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_lnb::{finish_lnb_state_apply, LnbBackendApplyOutcome, LnbRuntime, PreparedLnbStateApply};
/// fn discard(runtime: &mut LnbRuntime, ticket: PreparedLnbStateApply) {
///     finish_lnb_state_apply(runtime, ticket, LnbBackendApplyOutcome::Applied).unwrap_err();
/// }
/// ```
/// 拒否結果の診断は借用で読み取る。発行元以外で票を消費して診断だけに変換する入口は公開しない。
/// ```compile_fail,E0624
/// use maleicacid_tuner_hal2_lnb::{finish_lnb_state_apply, LnbBackendApplyOutcome, LnbRuntime, PreparedLnbStateApply};
/// fn discard_at_wrong_issuer(other: &mut LnbRuntime, ticket: PreparedLnbStateApply) {
///     let _failure = finish_lnb_state_apply(other, ticket, LnbBackendApplyOutcome::Applied)
///         .unwrap_err().into_failure();
/// }
/// ```
/// ```compile_fail,E0624
/// use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbCompletionFailure, LnbRailRegistry, PreparedLnbClose};
/// use maleicacid_tuner_hal2_common::LnbRuntimeId;
/// fn discard_close(other: &mut LnbRailRegistry, ticket: PreparedLnbClose) {
///     let _result = other.finish_close(LnbRuntimeId(1), ticket, LnbBackendApplyOutcome::Applied)
///         .map_err(LnbCompletionFailure::into_failure);
/// }
/// ```
/// ```compile_fail,E0624
/// use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbCompletionFailure, LnbRailRegistry, PreparedLnbDiseqcCompletion};
/// use maleicacid_tuner_hal2_common::LnbRuntimeId;
/// fn discard_diseqc(other: &mut LnbRailRegistry, ticket: PreparedLnbDiseqcCompletion) {
///     let _result = other.finish_diseqc(LnbRuntimeId(1), ticket, LnbBackendApplyOutcome::Applied)
///         .map_err(LnbCompletionFailure::into_failure);
/// }
/// ```
#[must_use = "rejected completion returns its receipt and backend outcome"]
#[derive(Debug)]
pub enum LnbCompletionFailure<P> {
    Rejected {
        failure: LnbFailureRecord,
        prepared: P,
        outcome: LnbBackendApplyOutcome,
    },
    Failed(LnbFailureRecord),
}

impl<P> LnbCompletionFailure<P> {
    /// 診断の参照を取得しても、拒否された票とbackend結果は保持される。
    pub fn failure(&self) -> &LnbFailureRecord {
        match self {
            Self::Rejected { failure, .. } | Self::Failed(failure) => failure,
        }
    }

    // 同一runtimeで準備・物理適用・完了まで行う内部処理にだけ許可する。
    pub(crate) fn into_failure(self) -> LnbFailureRecord {
        match self {
            Self::Rejected { failure, .. } | Self::Failed(failure) => failure,
        }
    }
}

// 初回OFF拒否の回収元は、端子または解放対象の既存leaseに限定する。
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum InitialOffRecoveryOwner {
    Close(LnbRuntimeId),
    // 回収元の取消・論理解放は拒否されるため、物理結果確定までは同じleaseのIDである。
    FixedPower(FrontendRuntimeId),
}

// 登録時の既定値と、実機適用で得た物理値を同じレール所有部分で区別する。
#[derive(Debug, Eq, PartialEq)]
enum CommittedRailVoltage {
    // 初期値は表示用に維持するが、拒否された物理OFFの回収元を失わない。
    InitialOff(BTreeSet<InitialOffRecoveryOwner>),
    Applied(crate::LnbVoltage),
    Unknown,
}

impl CommittedRailVoltage {
    fn record_initial_off_rejection(&mut self, owner: InitialOffRecoveryOwner) {
        if let Self::InitialOff(owners) = self {
            owners.insert(owner);
        }
    }
}

#[derive(Debug)]
struct RailEndpoint {
    runtime: LnbRuntime,
    physical_key: LnbPhysicalRailKey,
}

/// LnbRegistryの永続電気状態・レール需要を保持する所有部分。
///
/// 単独runtimeの外部呼出元は、レールの給電を残すclose票を作成できない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::{LnbRuntime, LnbLifecycleReason, prepare_lnb_close_for_rail};
/// let mut runtime = LnbRuntime::new(1);
/// let _ = prepare_lnb_close_for_rail(&mut runtime, LnbLifecycleReason::PublicClose, true);
/// ```
/// 電気状態を残して参照だけを初期化する入口は設けない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
/// LnbRailRegistry::default().clear_references();
/// ```
/// 割当参照はservice側の正本にだけ保持し、電気状態ownerから変更しない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
/// LnbRailRegistry::default().retain_assignment_reference(maleicacid_tuner_hal2_common::LnbRuntimeId(1));
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
/// LnbRailRegistry::default().release_assignment_reference(maleicacid_tuner_hal2_common::LnbRuntimeId(1));
/// ```
#[derive(Debug, Default)]
pub struct LnbRailRegistry {
    endpoints: BTreeMap<LnbRuntimeId, RailEndpoint>,
    // endpointの適用履歴とは別に、物理レール自身の最後の確定電圧を一つだけ保持する。
    committed_voltages: BTreeMap<LnbPhysicalRailKey, CommittedRailVoltage>,
    fixed_power_leases: BTreeMap<FrontendRuntimeId, FixedPowerLease>,
}

impl LnbRailRegistry {
    pub fn clear(&mut self) {
        self.endpoints.clear();
        self.committed_voltages.clear();
        self.fixed_power_leases.clear();
    }

    pub fn runtime(&self, id: LnbRuntimeId) -> Option<&LnbRuntime> {
        self.endpoints.get(&id).map(|endpoint| &endpoint.runtime)
    }

    fn runtime_mut(&mut self, id: LnbRuntimeId) -> Option<&mut LnbRuntime> {
        self.endpoints
            .get_mut(&id)
            .map(|endpoint| &mut endpoint.runtime)
    }

    pub fn first_endpoint_on_key(&self, key: &LnbPhysicalRailKey) -> Option<LnbRuntimeId> {
        self.endpoints
            .iter()
            .find_map(|(id, endpoint)| (&endpoint.physical_key == key).then_some(*id))
    }

    pub fn rail_endpoint_ids(&self, id: LnbRuntimeId) -> impl Iterator<Item = LnbRuntimeId> + '_ {
        self.rail_endpoints(id).map(|(candidate, _)| *candidate)
    }

    fn rail_endpoints(
        &self,
        id: LnbRuntimeId,
    ) -> impl Iterator<Item = (&LnbRuntimeId, &RailEndpoint)> + '_ {
        let key = self.physical_key(id);
        self.endpoints
            .iter()
            .filter(move |(_, endpoint)| Some(&endpoint.physical_key) == key)
    }

    pub fn register_endpoint(
        &mut self,
        id: LnbRuntimeId,
        physical_key: LnbPhysicalRailKey,
    ) -> bool {
        if self.endpoints.contains_key(&id) {
            return false;
        }
        self.committed_voltages
            .entry(physical_key.clone())
            .or_insert_with(|| CommittedRailVoltage::InitialOff(BTreeSet::new()));
        self.endpoints.insert(
            id,
            RailEndpoint {
                runtime: LnbRuntime::new(id.0),
                physical_key,
            },
        );
        true
    }

    pub fn fixed_power_lnb(&self, frontend_id: FrontendRuntimeId) -> Option<LnbRuntimeId> {
        self.fixed_power_leases
            .get(&frontend_id)
            .map(|lease| lease.lnb_id)
    }

    pub fn physical_key(&self, id: LnbRuntimeId) -> Option<&LnbPhysicalRailKey> {
        self.endpoints.get(&id).map(|endpoint| &endpoint.physical_key)
    }

    pub fn fixed_power_lease_count(&self, id: LnbRuntimeId) -> Option<usize> {
        self.physical_key(id)?;
        Some(
            self.fixed_power_leases
                .values()
                .filter(|lease| self.same_rail(id, lease.lnb_id))
                .count(),
        )
    }

    pub fn rail_has_public_voltage_demand(
        &self,
        id: LnbRuntimeId,
        exclude: Option<LnbRuntimeId>,
    ) -> bool {
        self.rail_endpoints(id).any(|(candidate, endpoint)| {
            Some(*candidate) != exclude && endpoint.runtime.has_public_voltage_demand()
        })
    }

    fn same_rail(&self, a: LnbRuntimeId, b: LnbRuntimeId) -> bool {
        self.physical_key(a)
            .is_some_and(|key| self.physical_key(b) == Some(key))
    }

    fn rail_has_incompatible_public_voltage(
        &self,
        id: LnbRuntimeId,
        exclude: Option<LnbRuntimeId>,
        voltage: crate::LnbVoltage,
    ) -> bool {
        self.rail_endpoints(id).any(|(candidate, endpoint)| {
            Some(*candidate) != exclude
                && endpoint.runtime
                    .public_voltage_demand()
                    .is_some_and(|requested| requested != voltage)
        })
    }

    pub fn rail_has_fixed_power_demand(&self, id: LnbRuntimeId) -> bool {
        self.fixed_power_leases
            .values()
            .any(|lease| self.same_rail(id, lease.lnb_id))
    }

    /// 物理状態が未確定または適用途中なら、要求値も過去の履歴も返さない。
    pub fn rail_committed_voltage(&self, id: LnbRuntimeId) -> Option<crate::LnbVoltage> {
        if self
            .rail_endpoints(id)
            .any(|(_, endpoint)| match endpoint.runtime.state() {
                crate::LnbRuntimeState::Applying
                | crate::LnbRuntimeState::RecoveringFixedPowerOff => true,
                crate::LnbRuntimeState::Closing { logical } => !logical,
                _ => false,
            })
        {
            return None;
        }
        match self.committed_voltages.get(self.physical_key(id)?)? {
            CommittedRailVoltage::InitialOff(_) => Some(crate::LnbVoltage::None),
            CommittedRailVoltage::Applied(voltage) => Some(*voltage),
            CommittedRailVoltage::Unknown => None,
        }
    }

    fn has_initial_off_recovery(&self, id: LnbRuntimeId, owner: InitialOffRecoveryOwner) -> bool {
        matches!(
            self.physical_key(id)
                .and_then(|key| self.committed_voltages.get(key)),
            Some(CommittedRailVoltage::InitialOff(owners)) if owners.contains(&owner)
        )
    }

    pub fn rail_requested_voltage(&self, id: LnbRuntimeId) -> crate::LnbVoltage {
        if self.rail_has_fixed_power_demand(id) {
            return crate::LnbVoltage::Voltage15V;
        }
        self.rail_endpoints(id)
            .find_map(|(_, endpoint)| endpoint.runtime.public_voltage_demand())
            .unwrap_or(crate::LnbVoltage::None)
    }

    fn other_endpoint_has_unreleased_quarantine(&self, id: LnbRuntimeId) -> bool {
        self.rail_endpoints(id).any(|(candidate, endpoint)| {
            *candidate != id
                && endpoint.runtime.state() == crate::LnbRuntimeState::Quarantined
                && (!endpoint.runtime.has_released_drop_leak()
                    || self
                        .fixed_power_leases
                        .values()
                        .any(|lease| lease.lnb_id == *candidate))
        })
    }

    pub fn rail_is_shared(&self, id: LnbRuntimeId) -> bool {
        self.rail_endpoint_ids(id).any(|candidate| candidate != id)
    }

    // 物理I/O gateで直列化される操作の途中状態を既存runtimeから照合する。
    // 同じレールの別の準備・需要変更で、既存のbackend確定条件を上書きしない。
    fn rail_has_pending_electrical_change(&self, id: LnbRuntimeId) -> bool {
        self.rail_endpoints(id).any(|(_, endpoint)| {
            matches!(
                endpoint.runtime.state(),
                crate::LnbRuntimeState::Applying
                    | crate::LnbRuntimeState::RecoveringFixedPowerOff
                    | crate::LnbRuntimeState::Closing { .. }
            )
        })
    }

    fn ensure_rail_demand_change_allowed(&self, id: LnbRuntimeId) -> Result<(), HalError> {
        if self.rail_has_pending_electrical_change(id) {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "LNB rail has a pending electrical change",
            ));
        }
        Ok(())
    }

    fn missing_runtime_failure(id: LnbRuntimeId) -> LnbFailureRecord {
        LnbFailureRecord {
            lnb_id: id.0,
            kind: LnbFailureKind::InvalidState,
            step: LnbFailureStep::ValidateState,
        }
    }

    pub fn prepare_state_apply(
        &mut self,
        id: LnbRuntimeId,
        target: LnbElectricalState,
        public_voltage: bool,
    ) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
        // 現行profileは電圧だけを扱う。未対応のtone/positionを確定済みレール状態に混入させない。
        if target.tone != crate::LnbTone::Off
            || target.satellite_position.is_some()
            || self.rail_has_pending_electrical_change(id)
            || (!public_voltage && target.voltage != self.rail_requested_voltage(id))
            || (target.voltage != crate::LnbVoltage::Voltage15V
                && self.rail_has_fixed_power_demand(id))
            || (target.voltage != crate::LnbVoltage::None
                && self.other_endpoint_has_unreleased_quarantine(id))
            || self.rail_has_incompatible_public_voltage(
                id,
                public_voltage.then_some(id),
                target.voltage,
            )
        {
            return Err(Self::missing_runtime_failure(id));
        }
        let runtime = self
            .runtime_mut(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        if public_voltage {
            prepare_public_lnb_voltage_apply(runtime, target)
        } else {
            prepare_lnb_state_apply(runtime, target)
        }
    }

    pub fn prepare_fixed_power_off(
        &mut self,
        id: LnbRuntimeId,
        frontend_id: FrontendRuntimeId,
    ) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
        if !matches!(self.fixed_power_release_plan(frontend_id), Ok(FixedPowerLeaseRelease::RequiresOff(current)) if current == id)
        {
            return Err(Self::missing_runtime_failure(id));
        }
        let owner_identity = self
            .fixed_power_leases
            .get(&frontend_id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?
            .owner_identity
            .clone();
        let runtime = self
            .runtime_mut(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        let mut prepared = match runtime.state() {
            crate::LnbRuntimeState::Quarantined => prepare_fixed_power_off_recovery(runtime),
            crate::LnbRuntimeState::Open => {
                prepare_lnb_state_apply(runtime, LnbElectricalState::safe())
            }
            _ => return Err(Self::missing_runtime_failure(id)),
        }?;
        prepared.bind_fixed_release(frontend_id, owner_identity);
        Ok(prepared)
    }

    pub fn finish_state_apply(
        &mut self,
        id: LnbRuntimeId,
        prepared: PreparedLnbStateApply,
        outcome: LnbBackendApplyOutcome,
    ) -> Result<LnbElectricalState, LnbCompletionFailure<PreparedLnbStateApply>> {
        let rejected = |prepared| LnbCompletionFailure::Rejected {
            failure: Self::missing_runtime_failure(id),
            prepared,
            outcome,
        };
        if !self.runtime(id)
            .is_some_and(|runtime| prepared.matches_runtime(runtime))
        {
            return Err(rejected(prepared));
        }
        let release_frontend = if let Some((frontend_id, owner_identity)) = prepared.fixed_release()
        {
            if !self
                .fixed_power_leases
                .get(frontend_id)
                .is_some_and(|lease| {
                    lease.lnb_id == id
                        && &lease.owner_identity == owner_identity
                        && lease.pending_begins == 0
                })
            {
                return Err(rejected(prepared));
            }
            Some(*frontend_id)
        } else {
            None
        };
        let Some(endpoint) = self.endpoints.get_mut(&id) else {
            return Err(rejected(prepared));
        };
        let runtime = &mut endpoint.runtime;
        let Some(voltage) = self.committed_voltages.get_mut(&endpoint.physical_key)
        else {
            return Err(rejected(prepared));
        };
        let result = finish_lnb_state_apply(runtime, prepared, outcome);
        match &result {
            Ok(state) => {
                *voltage = CommittedRailVoltage::Applied(state.voltage);
                if let Some(frontend_id) = release_frontend {
                    self.fixed_power_leases.remove(&frontend_id);
                }
            }
            Err(LnbCompletionFailure::Failed(failure))
                if failure.step != LnbFailureStep::ValidateState
                    && matches!(outcome, LnbBackendApplyOutcome::Indeterminate) =>
            {
                *voltage = CommittedRailVoltage::Unknown
            }
            Err(LnbCompletionFailure::Failed(failure))
                if failure.step == LnbFailureStep::ApplyBackend
                    && matches!(outcome, LnbBackendApplyOutcome::Rejected(_)) =>
            {
                if let Some(frontend_id) = release_frontend {
                    voltage.record_initial_off_rejection(InitialOffRecoveryOwner::FixedPower(
                        frontend_id,
                    ));
                }
                return result;
            }
            Err(_) => return result,
        }
        self.invalidate_rail_acquisitions(id);
        result
    }

    fn invalidate_rail_acquisitions(&mut self, id: LnbRuntimeId) {
        let Some(endpoint) = self.endpoints.get(&id) else {
            return;
        };
        let key = &endpoint.physical_key;
        for lease in self
            .fixed_power_leases
            .values_mut()
            .filter(|lease| {
                self.endpoints
                    .get(&lease.lnb_id)
                    .is_some_and(|endpoint| &endpoint.physical_key == key)
            })
        {
            lease.rollback_available = false;
        }
    }

    // 電圧を保つ他の確定需要がなくなった場合、暫定leaseにも残存給電の回収義務が移る。
    // 物理的にOFFが確定済みなら、その義務は生じない。
    fn preserve_power_after_logical_release(&mut self, id: LnbRuntimeId) {
        if self.rail_committed_voltage(id) == Some(crate::LnbVoltage::None)
            || self.rail_has_public_voltage_demand(id, None)
            || self
                .fixed_power_leases
                .values()
                .any(|lease| self.same_rail(id, lease.lnb_id) && !lease.rollback_available)
        {
            return;
        }
        self.invalidate_rail_acquisitions(id);
    }

    fn close_retains_shared_rail(&self, id: LnbRuntimeId) -> Result<bool, LnbFailureRecord> {
        if !self.endpoints.contains_key(&id)
            || self
                .fixed_power_leases
                .values()
                .any(|lease| lease.lnb_id == id)
        {
            return Err(Self::missing_runtime_failure(id));
        }
        Ok(self.rail_has_fixed_power_demand(id)
            || self.rail_has_public_voltage_demand(id, Some(id)))
    }

    fn close_can_be_logical(
        &self,
        id: LnbRuntimeId,
        reason: LnbLifecycleReason,
    ) -> Result<bool, LnbFailureRecord> {
        let runtime = self
            .runtime(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        if self.close_retains_shared_rail(id)? {
            // 初回OFFが拒否された回収元では、まだ給電を確定していない別のleaseを
            // 回収の代わりにしない。適用または取消・解放後に同じcloseを再判定する。
            if self.has_initial_off_recovery(id, InitialOffRecoveryOwner::Close(id)) {
                return Err(Self::missing_runtime_failure(id));
            }
            return Ok(true);
        }
        // 初期OFFは実適用の証跡ではない。確定済みの最後のOFFだけをOwnerLossで再利用する。
        Ok(reason == LnbLifecycleReason::OwnerLoss
            && (matches!(
                runtime.state(),
                crate::LnbRuntimeState::Open
                    | crate::LnbRuntimeState::Failed
                    | crate::LnbRuntimeState::Closing { logical: true }
            ) || runtime.has_only_drop_leak())
            && !runtime.has_public_voltage_demand()
            && self.physical_key(id)
                .and_then(|key| self.committed_voltages.get(key))
                == Some(&CommittedRailVoltage::Applied(crate::LnbVoltage::None)))
    }

    /// 物理OFFを実行するcloseかを、準備と同じレール需要判定で照会する。
    pub fn close_requires_backend_io(
        &self,
        id: LnbRuntimeId,
        reason: LnbLifecycleReason,
    ) -> Result<bool, LnbFailureRecord> {
        let runtime = self
            .runtime(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        Ok(runtime.state() != crate::LnbRuntimeState::Closed
            && !self.close_can_be_logical(id, reason)?)
    }

    /// 隔離済みendpointの後片付けが物理回収を必要とするかを既存需要から判定する。
    pub fn close_requires_quarantine_recovery(
        &self,
        id: LnbRuntimeId,
        reason: LnbLifecycleReason,
    ) -> Result<bool, LnbFailureRecord> {
        let runtime = self
            .runtime(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        if runtime.state() != crate::LnbRuntimeState::Quarantined {
            return Ok(false);
        }
        Ok(!(reason == LnbLifecycleReason::OwnerLoss
            && runtime.has_only_drop_leak()
            && self.close_can_be_logical(id, reason)?))
    }

    pub fn prepare_close(
        &mut self,
        id: LnbRuntimeId,
        reason: LnbLifecycleReason,
    ) -> Result<PreparedLnbClose, LnbFailureRecord> {
        if self.rail_has_pending_electrical_change(id) {
            return Err(Self::missing_runtime_failure(id));
        }
        let logical_close = self.close_can_be_logical(id, reason)?;
        let runtime = self
            .runtime_mut(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        prepare_lnb_close_for_rail(runtime, reason, logical_close)
    }

    pub fn finish_close(
        &mut self,
        id: LnbRuntimeId,
        prepared: PreparedLnbClose,
        outcome: LnbBackendApplyOutcome,
    ) -> Result<(), LnbCompletionFailure<PreparedLnbClose>> {
        let rejected = |prepared| LnbCompletionFailure::Rejected {
            failure: Self::missing_runtime_failure(id),
            prepared,
            outcome,
        };
        if !self.runtime(id)
            .is_some_and(|runtime| prepared.matches_runtime(runtime))
            || (prepared.is_logical_close()
                && self.close_can_be_logical(id, prepared.reason()) != Ok(true))
            // 物理I/Oを伴わないcloseでは結果不明になり得ない。票を返して再完了を可能にする。
            || (!prepared.requires_backend_io() && outcome == LnbBackendApplyOutcome::Indeterminate)
        {
            return Err(rejected(prepared));
        }
        let Some(endpoint) = self.endpoints.get_mut(&id) else {
            return Err(rejected(prepared));
        };
        let runtime = &mut endpoint.runtime;
        let Some(voltage) = self.committed_voltages.get_mut(&endpoint.physical_key)
        else {
            return Err(rejected(prepared));
        };
        let physical_close = prepared.requires_backend_io();
        let logical_close = prepared.is_logical_close();
        let result = finish_lnb_close(runtime, prepared, outcome);
        if physical_close {
            match &result {
                Ok(()) => *voltage = CommittedRailVoltage::Applied(crate::LnbVoltage::None),
                Err(failure)
                    if failure.step != LnbFailureStep::ValidateState
                        && matches!(outcome, LnbBackendApplyOutcome::Indeterminate) =>
                {
                    *voltage = CommittedRailVoltage::Unknown
                }
                Err(failure)
                    if failure.step == LnbFailureStep::ApplyBackend
                        && matches!(outcome, LnbBackendApplyOutcome::Rejected(_)) =>
                {
                    voltage.record_initial_off_rejection(InitialOffRecoveryOwner::Close(id));
                }
                Err(_) => {}
            }
        }
        if logical_close && result.is_ok() {
            self.preserve_power_after_logical_release(id);
        }
        result.map_err(LnbCompletionFailure::Failed)
    }

    pub fn reopen(&mut self, id: LnbRuntimeId) -> Result<(), LnbFailureRecord> {
        let runtime = self
            .runtime_mut(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        runtime.reopen_after_public_open()?;
        // 公開openが成功したendpointは固定給電の一時再openではなくなる。
        for lease in self
            .fixed_power_leases
            .values_mut()
            .filter(|lease| lease.lnb_id == id)
        {
            lease.reopened_closed = false;
        }
        Ok(())
    }

    pub fn set_callback_registered(
        &mut self,
        id: LnbRuntimeId,
        registered: bool,
    ) -> Result<(), LnbFailureRecord> {
        let runtime = self
            .runtime_mut(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        if runtime.state() != crate::LnbRuntimeState::Open {
            return Err(LnbFailureRecord {
                lnb_id: id.0,
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::ValidateState,
            });
        }
        runtime.set_callback_registered(registered);
        Ok(())
    }

    pub fn record_drop_leak(&mut self, id: LnbRuntimeId) -> Result<(), LnbFailureRecord> {
        let runtime = self
            .runtime_mut(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        runtime.record_unclosed_drop().map(|_| ())
    }

    /// 公開制御の非対応判定では物理I/Oを開始しないため、通常の電圧適用中も公開寿命内とする。
    pub fn validate_control_lifetime(&self, id: LnbRuntimeId) -> Result<(), LnbFailureRecord> {
        if !self.runtime(id).is_some_and(|runtime| {
            matches!(
                runtime.state(),
                crate::LnbRuntimeState::Open | crate::LnbRuntimeState::Applying
            )
        }) {
            return Err(Self::missing_runtime_failure(id));
        }
        Ok(())
    }

    pub fn validate_diseqc(&self, id: LnbRuntimeId) -> Result<(), LnbFailureRecord> {
        let runtime = self
            .runtime(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        // 実送信の準備は通常の適用中・隔離回収中も受け付けない。
        if runtime.state() != crate::LnbRuntimeState::Open {
            return Err(Self::missing_runtime_failure(id));
        }
        Ok(())
    }

    pub fn prepare_diseqc(
        &mut self,
        id: LnbRuntimeId,
    ) -> Result<PreparedLnbDiseqcCompletion, LnbFailureRecord> {
        self.validate_diseqc(id)?;
        // 実際に送信する準備時は、他endpointの隔離・電気操作との排他を保つ。
        if self.rail_has_pending_electrical_change(id)
            || self.other_endpoint_has_unreleased_quarantine(id)
        {
            return Err(Self::missing_runtime_failure(id));
        }
        let runtime = self
            .runtime_mut(id)
            .ok_or_else(|| Self::missing_runtime_failure(id))?;
        runtime.begin_apply()?;
        Ok(PreparedLnbDiseqcCompletion {
            owner_identity: runtime.owner_identity().clone(),
            lnb_id: id,
            generation: runtime.generation(),
        })
    }

    pub fn finish_diseqc(
        &mut self,
        id: LnbRuntimeId,
        prepared: PreparedLnbDiseqcCompletion,
        outcome: LnbBackendApplyOutcome,
    ) -> Result<(), LnbCompletionFailure<PreparedLnbDiseqcCompletion>> {
        let rejected = |prepared| LnbCompletionFailure::Rejected {
            failure: Self::missing_runtime_failure(id),
            prepared,
            outcome,
        };
        let Some(endpoint) = self.endpoints.get_mut(&id) else {
            return Err(rejected(prepared));
        };
        let runtime = &mut endpoint.runtime;
        if id != prepared.lnb_id
            || runtime.owner_identity() != &prepared.owner_identity
            || runtime.generation() != prepared.generation
            || runtime.state() != crate::LnbRuntimeState::Applying
        {
            return Err(rejected(prepared));
        }
        match outcome {
            LnbBackendApplyOutcome::Applied => {
                runtime.finish_diseqc_without_electrical_change();
                Ok(())
            }
            LnbBackendApplyOutcome::Rejected(kind) => {
                runtime.finish_diseqc_without_electrical_change();
                Err(LnbCompletionFailure::Failed(LnbFailureRecord {
                    lnb_id: id.0,
                    kind,
                    step: LnbFailureStep::SendDiseqc,
                }))
            }
            LnbBackendApplyOutcome::Indeterminate => {
                let Some(voltage) = self.committed_voltages.get_mut(&endpoint.physical_key)
                else {
                    return Err(rejected(prepared));
                };
                *voltage = CommittedRailVoltage::Unknown;
                let failure = runtime.quarantine_indeterminate_backend(LnbFailureStep::SendDiseqc);
                self.invalidate_rail_acquisitions(id);
                Err(LnbCompletionFailure::Failed(failure))
            }
        }
    }

    /// ```compile_fail
    /// use maleicacid_tuner_hal2_common::{FrontendRuntimeId, LnbRuntimeId};
    /// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
    /// let _ = LnbRailRegistry::default().retain_fixed_power_lease(LnbRuntimeId(1), FrontendRuntimeId(2));
    /// ```
    /// ```compile_fail
    /// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
    /// let _ = LnbRailRegistry::default().retain_fixed_power_lease(1, 2);
    /// ```
    /// ```compile_fail
    /// #![deny(unused_must_use)]
    /// use maleicacid_tuner_hal2_common::{FrontendRuntimeId, LnbRuntimeId};
    /// use maleicacid_tuner_hal2_lnb::LnbRailRegistry;
    /// fn discard(registry: &mut LnbRailRegistry) {
    ///     registry.retain_fixed_power_lease(FrontendRuntimeId(1), LnbRuntimeId(2)).unwrap();
    /// }
    /// ```
    pub fn retain_fixed_power_lease(
        &mut self,
        frontend_id: FrontendRuntimeId,
        lnb_id: LnbRuntimeId,
    ) -> Result<FixedPowerLeaseRetention, HalError> {
        if self.rail_has_incompatible_public_voltage(lnb_id, None, crate::LnbVoltage::Voltage15V) {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "fixed 15V conflicts with an existing public LNB voltage demand",
            ));
        }
        if let Some(current) = self.fixed_power_leases.get(&frontend_id) {
            if current.lnb_id == lnb_id {
                return Ok(FixedPowerLeaseRetention::Existing);
            }
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend fixed-power lease points at another LNB rail",
            ));
        }
        self.ensure_rail_demand_change_allowed(lnb_id)?;
        let runtime = self.runtime(lnb_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "LNB physical rail key is missing while retaining a lease",
            )
        })?;
        if !runtime.can_take_fixed_power_lease() {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "LNB cannot accept a new fixed-power cleanup obligation",
            ));
        }
        // Closedからの一時再openは一つの取得票にだけ帰属する。
        // 取消可能な一時再openが確定していない間、同じendpointの別取得は受理しない。
        if self.fixed_power_leases.values().any(|lease| {
            lease.lnb_id == lnb_id
                && (runtime.state() == crate::LnbRuntimeState::Closed
                    || (lease.reopened_closed && lease.rollback_available))
        }) {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "LNB has a pending temporary fixed-power reopen",
            ));
        }
        let owner_identity = LnbOwnerIdentity::new();
        self.fixed_power_leases.insert(
            frontend_id,
            FixedPowerLease {
                owner_identity: owner_identity.clone(),
                lnb_id,
                pending_begins: 0,
                rollback_available: true,
                reopened_closed: false,
            },
        );
        Ok(FixedPowerLeaseRetention::New(FixedPowerLeaseAcquisition {
            owner_identity,
            frontend_id,
        }))
    }

    fn fixed_power_acquisition_lease(
        &self,
        acquisition: &FixedPowerLeaseAcquisition,
    ) -> Result<&FixedPowerLease, HalError> {
        self.fixed_power_leases
            .get(&acquisition.frontend_id)
            .filter(|lease| {
                lease.owner_identity == acquisition.owner_identity
                    && lease.rollback_available
                    && lease.pending_begins == 0
                    && !self.has_initial_off_recovery(
                        lease.lnb_id,
                        InitialOffRecoveryOwner::FixedPower(acquisition.frontend_id),
                    )
            })
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "fixed-power acquisition cannot be rolled back",
                )
            })
    }

    /// この取得票に属する一時再openだけを、適用前失敗時の取消対象とする。
    pub fn reopen_for_fixed_power_acquisition(
        &mut self,
        acquisition: &FixedPowerLeaseAcquisition,
    ) -> Result<(), HalError> {
        let id = self.fixed_power_acquisition_lease(acquisition)?.lnb_id;
        self.ensure_rail_demand_change_allowed(id)?;
        let lease = self
            .fixed_power_leases
            .get_mut(&acquisition.frontend_id)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "fixed-power lease missing",
                )
            })?;
        let runtime = self
            .endpoints
            .get_mut(&id)
            .map(|endpoint| &mut endpoint.runtime)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "fixed-power LNB runtime missing",
                )
            })?;
        let was_closed = runtime.state() == crate::LnbRuntimeState::Closed;
        runtime.reopen_after_public_open().map_err(|_| {
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "fixed-power LNB cannot reopen",
            )
        })?;
        lease.reopened_closed |= was_closed;
        Ok(())
    }

    /// 一時競合で取消を拒否した場合も、発行元の取得票を呼出元へ返す。
    pub fn rollback_fixed_power_acquisition(
        &mut self,
        acquisition: FixedPowerLeaseAcquisition,
    ) -> Result<(), (HalError, FixedPowerLeaseAcquisition)> {
        let lease = match self.fixed_power_acquisition_lease(&acquisition) {
            Ok(lease) => lease,
            Err(error) => return Err((error, acquisition)),
        };
        let id = lease.lnb_id;
        let reopened_closed = lease.reopened_closed;
        if let Err(error) = self.ensure_rail_demand_change_allowed(id) {
            return Err((error, acquisition));
        }
        if reopened_closed {
            if let Some(runtime) = self.runtime_mut(id) {
                // 適用前の再openだけを取消す。物理結果不明などの隔離は残す。
                if runtime.state() == crate::LnbRuntimeState::Open {
                    runtime.commit_logical_close();
                }
            }
        }
        self.fixed_power_leases.remove(&acquisition.frontend_id);
        Ok(())
    }

    pub fn reserve_fixed_power_begin(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<FixedPowerBeginReservation, HalError> {
        let lnb_id = self.fixed_power_lnb(frontend_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "missing fixed-power lease for begin",
            )
        })?;
        self.ensure_rail_demand_change_allowed(lnb_id)?;
        let lease = self
            .fixed_power_leases
            .get_mut(&frontend_id)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "missing fixed-power lease for begin",
                )
            })?;
        lease.pending_begins = lease.pending_begins.checked_add(1).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "fixed-power begin count overflow",
            )
        })?;
        lease.rollback_available = false;
        Ok(FixedPowerBeginReservation {
            owner_identity: lease.owner_identity.clone(),
            frontend_id,
        })
    }

    pub fn finish_fixed_power_begin(
        &mut self,
        reservation: FixedPowerBeginReservation,
    ) -> Result<bool, (HalError, FixedPowerBeginReservation)> {
        let Some(lease) = self.fixed_power_leases.get_mut(&reservation.frontend_id) else {
            return Err((
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "missing fixed-power lease for completion",
                ),
                reservation,
            ));
        };
        if lease.owner_identity != reservation.owner_identity {
            return Err((
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "fixed-power begin reservation does not belong to the current lease",
                ),
                reservation,
            ));
        }
        let Some(remaining) = lease.pending_begins.checked_sub(1) else {
            return Err((
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "fixed-power begin count underflow",
                ),
                reservation,
            ));
        };
        lease.pending_begins = remaining;
        Ok(remaining == 0)
    }

    pub fn fixed_power_lease_identity(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Option<FixedPowerLeaseIdentity> {
        self.fixed_power_leases
            .get(&frontend_id)
            .map(|lease| FixedPowerLeaseIdentity {
                frontend_id,
                owner_identity: lease.owner_identity.clone(),
            })
    }

    pub fn fixed_power_begin_pending(&self, frontend_id: FrontendRuntimeId) -> bool {
        self.fixed_power_leases
            .get(&frontend_id)
            .is_some_and(|lease| lease.pending_begins != 0)
    }

    fn fixed_power_release_plan(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<FixedPowerLeaseRelease, HalError> {
        let Some(lease) = self.fixed_power_leases.get(&frontend_id) else {
            return Ok(FixedPowerLeaseRelease::Absent);
        };
        if lease.pending_begins != 0 {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "fixed-power lease has pending begins",
            ));
        }
        if lease.reopened_closed && lease.rollback_available {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "temporary fixed-power reopen requires acquisition rollback",
            ));
        }
        let lnb_id = lease.lnb_id;
        self.ensure_rail_demand_change_allowed(lnb_id)?;
        let remaining = self
            .fixed_power_lease_count(lnb_id)
            .and_then(|count| count.checked_sub(1))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "fixed-power lease lost its rail",
                )
            })?;
        if self.has_initial_off_recovery(lnb_id, InitialOffRecoveryOwner::FixedPower(frontend_id)) {
            // 拒否済み初回OFFの回収を暫定需要に移さない。別leaseが精算されるまで所有元を保持する。
            if remaining != 0 || self.rail_has_public_voltage_demand(lnb_id, None) {
                return Err(HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "initial fixed-power OFF recovery has remaining rail demand",
                ));
            }
            return Ok(FixedPowerLeaseRelease::RequiresOff(lnb_id));
        }
        let state_is_safe = self.rail_committed_voltage(lnb_id) == Some(crate::LnbVoltage::None)
            && self.runtime(lnb_id).is_some_and(|runtime| {
                matches!(
                    runtime.state(),
                    crate::LnbRuntimeState::Open | crate::LnbRuntimeState::Closed
                ) && runtime.registry_state() == LnbElectricalState::safe()
            });
        Ok(
            if remaining != 0 || self.rail_has_public_voltage_demand(lnb_id, None) || state_is_safe
            {
                FixedPowerLeaseRelease::Released
            } else {
                FixedPowerLeaseRelease::RequiresOff(lnb_id)
            },
        )
    }

    pub fn release_fixed_power_lease(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<FixedPowerLeaseRelease, HalError> {
        let plan = self.fixed_power_release_plan(frontend_id)?;
        if plan == FixedPowerLeaseRelease::Released {
            let lease = self
                .fixed_power_leases
                .remove(&frontend_id)
                .ok_or_else(|| {
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "fixed-power lease disappeared during release",
                    )
                })?;
            let lnb_id = lease.lnb_id;
            self.preserve_power_after_logical_release(lnb_id);
            // 他のレール需要を保つ論理解放では、自endpointの固定給電候補を失効させる。
            if !self
                .fixed_power_leases
                .values()
                .any(|lease| lease.lnb_id == lnb_id)
            {
                if let Some(runtime) = self.runtime_mut(lnb_id) {
                    runtime.release_logical_fixed_power();
                }
            }
        }
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LnbRuntimeState, LnbVoltage};

    fn key(path: impl Into<std::path::PathBuf>) -> LnbPhysicalRailKey {
        LnbPhysicalRailKey::new(
            maleicacid_tuner_hal2_common::FrontendBackendKind::LinuxDvb,
            path.into(),
        )
        .unwrap()
    }

    const LNB_1: LnbRuntimeId = LnbRuntimeId(1);
    const LNB_2: LnbRuntimeId = LnbRuntimeId(2);
    const LNB_3: LnbRuntimeId = LnbRuntimeId(3);
    const LNB_4: LnbRuntimeId = LnbRuntimeId(4);

    const POWER_15V: LnbElectricalState = LnbElectricalState {
        voltage: LnbVoltage::Voltage15V,
        ..LnbElectricalState::safe()
    };

    fn shared_rail_registry_for_test() -> LnbRailRegistry {
        let mut rails = LnbRailRegistry::default();
        assert!(rails.register_endpoint(LNB_1, key("rail")));
        assert!(rails.register_endpoint(LNB_2, key("rail")));
        rails
    }

    fn apply_internal_15v(rails: &mut LnbRailRegistry, id: i32) {
        let apply = rails
            .prepare_state_apply(LnbRuntimeId(id), POWER_15V, false)
            .unwrap();
        rails
            .finish_state_apply(LnbRuntimeId(id), apply, LnbBackendApplyOutcome::Applied)
            .unwrap();
    }

    fn request_15v(registry: &mut LnbRailRegistry, id: i32) {
        request_voltage(registry, LnbRuntimeId(id), LnbVoltage::Voltage15V);
    }

    fn request_voltage(registry: &mut LnbRailRegistry, id: LnbRuntimeId, voltage: LnbVoltage) {
        let power = LnbElectricalState {
            voltage,
            ..LnbElectricalState::safe()
        };
        let prepared = registry.prepare_state_apply(id, power, true).unwrap();
        registry
            .finish_state_apply(id, prepared, LnbBackendApplyOutcome::Applied)
            .unwrap();
    }

    #[test]
    fn endpoint_registration_preserves_order_rail_identity_and_old_completion_fence() {
        let mut rails = LnbRailRegistry::default();
        let shared = key("shared");
        let separate = key("separate");
        assert!(rails.register_endpoint(LNB_2, shared.clone()));
        assert!(rails.register_endpoint(LNB_1, shared.clone()));
        assert!(rails.register_endpoint(LNB_3, separate.clone()));
        assert!(!rails.register_endpoint(LNB_1, separate.clone()));
        assert_eq!(rails.physical_key(LNB_1), Some(&shared));
        assert_eq!(rails.first_endpoint_on_key(&shared), Some(LNB_1));
        assert_eq!(
            rails.rail_endpoint_ids(LNB_2).collect::<Vec<_>>(),
            vec![LNB_1, LNB_2]
        );
        assert_eq!(rails.rail_endpoint_ids(LNB_4).count(), 0);
        assert_eq!(rails.rail_committed_voltage(LNB_4), None);
        request_15v(&mut rails, LNB_2.0);
        assert_eq!(
            rails.rail_committed_voltage(LNB_1),
            Some(LnbVoltage::Voltage15V)
        );
        assert_eq!(rails.rail_committed_voltage(LNB_3), Some(LnbVoltage::None));

        let old = rails.prepare_state_apply(LNB_3, POWER_15V, true).unwrap();
        rails.clear();
        assert!(rails.register_endpoint(LNB_3, shared.clone()));
        assert_eq!(rails.first_endpoint_on_key(&separate), None);
        let current = rails.prepare_state_apply(LNB_3, POWER_15V, true).unwrap();
        assert!(matches!(
            rails.finish_state_apply(LNB_3, old, LnbBackendApplyOutcome::Indeterminate),
            Err(LnbCompletionFailure::Rejected { .. })
        ));
        assert_eq!(rails.rail_committed_voltage(LNB_3), None);
        rails
            .finish_state_apply(LNB_3, current, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_eq!(
            rails.rail_committed_voltage(LNB_3),
            Some(LnbVoltage::Voltage15V)
        );
    }

    #[test]
    fn rail_state_apply_rejects_unsupported_tone_and_satellite_position_before_commit() {
        for public in [false, true] {
            for confirmed_off in [false, true] {
                for (tone, satellite_position) in [
                    (crate::LnbTone::On, None),
                    (crate::LnbTone::Off, Some(3)),
                    (crate::LnbTone::On, Some(3)),
                ] {
                    let mut rails = LnbRailRegistry::default();
                    assert!(rails.register_endpoint(LNB_1, key("rail")));
                    if confirmed_off {
                        let off = rails
                            .prepare_state_apply(LNB_1, LnbElectricalState::safe(), public)
                            .unwrap();
                        rails
                            .finish_state_apply(LNB_1, off, LnbBackendApplyOutcome::Applied)
                            .unwrap();
                    }
                    let generation = rails.runtime(LNB_1).unwrap().generation();
                    let target = LnbElectricalState {
                        voltage: LnbVoltage::None,
                        tone,
                        satellite_position,
                    };
                    let failure = rails
                        .prepare_state_apply(LNB_1, target, public)
                        .unwrap_err();
                    assert_eq!(failure.kind, LnbFailureKind::InvalidState);
                    assert_eq!(failure.step, LnbFailureStep::ValidateState);
                    let runtime = rails.runtime(LNB_1).unwrap();
                    assert_eq!(runtime.state(), LnbRuntimeState::Open);
                    assert_eq!(runtime.generation(), generation);
                    assert_eq!(runtime.registry_state(), LnbElectricalState::safe());
                    assert_eq!(
                        runtime.backend_committed_state(),
                        LnbElectricalState::safe()
                    );
                    assert_eq!(
                        rails
                            .close_requires_backend_io(LNB_1, LnbLifecycleReason::OwnerLoss)
                            .unwrap(),
                        !confirmed_off
                    );
                    let close = rails
                        .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                        .unwrap();
                    rails
                        .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    assert_eq!(
                        rails.runtime(LNB_1).unwrap().state(),
                        LnbRuntimeState::Closed
                    );
                }
            }
        }
    }

    #[test]
    fn internal_apply_requires_existing_rail_voltage_demand() {
        for fixed in [false, true] {
            let mut rails = shared_rail_registry_for_test();

            assert!(rails.prepare_state_apply(LNB_1, POWER_15V, false).is_err());
            assert_eq!(rails.rail_committed_voltage(LNB_1), Some(LnbVoltage::None));
            if fixed {
                assert!(rails
                    .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
                    .unwrap()
                    .is_new());
            } else {
                request_15v(&mut rails, 2);
            }
            apply_internal_15v(&mut rails, 1);
            assert_eq!(
                rails.rail_committed_voltage(LNB_1),
                Some(LnbVoltage::Voltage15V)
            );
            assert_eq!(rails.runtime(LNB_1).unwrap().public_voltage_demand(), None);
            assert!(rails
                .prepare_state_apply(LNB_1, LnbElectricalState::safe(), false)
                .is_err());
        }
    }

    #[test]
    fn fixed_power_cleanup_preserves_failed_and_closed_endpoint_lifetimes() {
        for (a, b) in [(1, 2), (2, 1)] {
            for (fixed, owner_loss) in [(false, false), (true, false), (false, true)] {
                for rejected in [false, true] {
                    let mut rails = LnbRailRegistry::default();
                    assert!(rails.register_endpoint(LnbRuntimeId(a), key("rail")));
                    assert!(rails.register_endpoint(LnbRuntimeId(b), key("rail")));
                    let b_close = rails
                        .prepare_close(LnbRuntimeId(b), LnbLifecycleReason::PublicClose)
                        .unwrap();
                    let outcome = if rejected {
                        LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
                    } else {
                        LnbBackendApplyOutcome::Applied
                    };
                    assert_eq!(
                        rails
                            .finish_close(LnbRuntimeId(b), b_close, outcome)
                            .is_err(),
                        rejected
                    );
                    let b_state = if rejected {
                        LnbRuntimeState::Failed
                    } else {
                        LnbRuntimeState::Closed
                    };
                    let b_failure = rails
                        .runtime(LnbRuntimeId(b))
                        .unwrap()
                        .last_failure()
                        .cloned();
                    let a_frontend = FrontendRuntimeId(a);
                    let a_lnb = LnbRuntimeId(a);
                    let b_frontend = FrontendRuntimeId(b);
                    let b_lnb = LnbRuntimeId(b);

                    if fixed {
                        assert!(rails
                            .retain_fixed_power_lease(a_frontend, a_lnb)
                            .unwrap()
                            .is_new());
                        apply_internal_15v(&mut rails, a);
                    } else {
                        request_15v(&mut rails, a);
                        if owner_loss {
                            rails.record_drop_leak(LnbRuntimeId(a)).unwrap();
                        }
                    }
                    let acquisition = rails.retain_fixed_power_lease(b_frontend, b_lnb);
                    let acquisition = if rejected {
                        assert!(acquisition.is_err());
                        assert_eq!(rails.fixed_power_lnb(b_frontend), None);
                        None
                    } else {
                        Some(acquisition.unwrap().expect_new())
                    };
                    assert_eq!(rails.runtime(LnbRuntimeId(b)).unwrap().state(), b_state);
                    assert_eq!(
                        rails.runtime(LnbRuntimeId(b)).unwrap().last_failure(),
                        b_failure.as_ref()
                    );
                    if fixed {
                        let plan = rails.release_fixed_power_lease(a_frontend).unwrap();
                        assert_eq!(
                            plan,
                            if rejected {
                                FixedPowerLeaseRelease::RequiresOff(a_lnb)
                            } else {
                                FixedPowerLeaseRelease::Released
                            }
                        );
                        if rejected {
                            let off = rails.prepare_fixed_power_off(a_lnb, a_frontend).unwrap();
                            rails
                                .finish_state_apply(
                                    LnbRuntimeId(a),
                                    off,
                                    LnbBackendApplyOutcome::Applied,
                                )
                                .unwrap();
                        }
                    } else {
                        let reason = if owner_loss {
                            LnbLifecycleReason::OwnerLoss
                        } else {
                            LnbLifecycleReason::PublicClose
                        };
                        let close = rails.prepare_close(LnbRuntimeId(a), reason).unwrap();
                        assert_eq!(close.requires_backend_io(), rejected);
                        rails
                            .finish_close(LnbRuntimeId(a), close, LnbBackendApplyOutcome::Applied)
                            .unwrap();
                    }
                    if let Some(acquisition) = acquisition {
                        assert!(rails.rollback_fixed_power_acquisition(acquisition).is_err());
                        let before = rails.runtime(LnbRuntimeId(b)).unwrap();
                        let generation = before.generation();
                        let electrical = before.registry_state();
                        for _ in 0..2 {
                            assert_eq!(
                                rails.release_fixed_power_lease(b_frontend).unwrap(),
                                FixedPowerLeaseRelease::RequiresOff(b_lnb)
                            );
                            assert!(rails.prepare_fixed_power_off(b_lnb, b_frontend).is_err());
                            for public in [false, true] {
                                assert!(rails
                                    .prepare_state_apply(LnbRuntimeId(b), POWER_15V, public)
                                    .is_err());
                            }
                            let state = rails.runtime(LnbRuntimeId(b)).unwrap();
                            assert_eq!(state.state(), LnbRuntimeState::Closed);
                            assert_eq!(state.generation(), generation);
                            assert_eq!(state.last_failure(), b_failure.as_ref());
                            assert_eq!(state.registry_state(), electrical);
                            assert_eq!(
                                rails.rail_committed_voltage(LnbRuntimeId(b)),
                                Some(LnbVoltage::Voltage15V)
                            );
                        }
                        rails.reopen(LnbRuntimeId(b)).unwrap();
                        let off = rails.prepare_fixed_power_off(b_lnb, b_frontend).unwrap();
                        rails
                            .finish_state_apply(
                                LnbRuntimeId(b),
                                off,
                                LnbBackendApplyOutcome::Applied,
                            )
                            .unwrap();
                        assert_eq!(rails.fixed_power_lnb(b_frontend), None);
                        assert_eq!(
                            rails.runtime(LnbRuntimeId(b)).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                    } else {
                        let retry = rails
                            .prepare_close(LnbRuntimeId(b), LnbLifecycleReason::PublicClose)
                            .unwrap();
                        assert!(retry.requires_backend_io());
                        rails
                            .finish_close(LnbRuntimeId(b), retry, LnbBackendApplyOutcome::Applied)
                            .unwrap();
                        assert_eq!(
                            rails.runtime(LnbRuntimeId(b)).unwrap().state(),
                            LnbRuntimeState::Closed
                        );
                    }
                    assert_eq!(
                        rails.rail_committed_voltage(LnbRuntimeId(b)),
                        Some(LnbVoltage::None)
                    );
                }
            }
        }
    }

    #[test]
    fn new_fixed_lease_only_accepts_recoverable_quarantine() {
        let mut rails = LnbRailRegistry::default();
        for id in 1..=3 {
            assert!(rails.register_endpoint(LnbRuntimeId(id), key(format!("rail-{id}"))));
        }
        rails.record_drop_leak(LNB_1).unwrap();
        let acquisition = rails
            .retain_fixed_power_lease(FrontendRuntimeId(1), LNB_1)
            .unwrap()
            .expect_new();
        rails.rollback_fixed_power_acquisition(acquisition).unwrap();
        let apply = rails
            .prepare_state_apply(LNB_2, LnbElectricalState::safe(), true)
            .unwrap();
        assert!(rails
            .finish_state_apply(LNB_2, apply, LnbBackendApplyOutcome::Indeterminate)
            .is_err());
        let acquisition = rails
            .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
            .unwrap()
            .expect_new();
        rails.rollback_fixed_power_acquisition(acquisition).unwrap();
        let diseqc = rails.prepare_diseqc(LNB_3).unwrap();
        assert!(rails
            .finish_diseqc(LNB_3, diseqc, LnbBackendApplyOutcome::Indeterminate)
            .is_err());
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(3), LNB_3)
            .is_err());
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(3)), None);
        assert_eq!(
            rails.runtime(LNB_3).unwrap().last_failure().unwrap().step,
            LnbFailureStep::SendDiseqc
        );
    }

    #[test]
    fn logical_release_transfers_power_cleanup_to_remaining_provisional_lease() {
        for (a, b) in [(1, 2), (2, 1)] {
            for public in [false, true] {
                for rejected in [false, true] {
                    for same_rail in [false, true] {
                        for cancel_first in [false, true] {
                            let mut rails = LnbRailRegistry::default();
                            assert!(rails.register_endpoint(LnbRuntimeId(a), key("rail")));
                            assert!(rails.register_endpoint(
                                LnbRuntimeId(b),
                                key(if same_rail { "rail" } else { "other" })
                            ));

                            let a_frontend = FrontendRuntimeId(a);
                            let b_frontend = FrontendRuntimeId(b);
                            let a_lnb = LnbRuntimeId(a);
                            let b_lnb = LnbRuntimeId(b);
                            if public {
                                request_15v(&mut rails, a);
                            } else {
                                assert!(rails
                                    .retain_fixed_power_lease(a_frontend, a_lnb)
                                    .unwrap()
                                    .is_new());
                                apply_internal_15v(&mut rails, a);
                            }
                            let acquisition = rails
                                .retain_fixed_power_lease(b_frontend, b_lnb)
                                .unwrap()
                                .expect_new();
                            if rejected {
                                let apply = rails
                                    .prepare_state_apply(LnbRuntimeId(b), POWER_15V, false)
                                    .unwrap();
                                assert!(rails
                                    .finish_state_apply(
                                        LnbRuntimeId(b),
                                        apply,
                                        LnbBackendApplyOutcome::Rejected(
                                            LnbFailureKind::BackendApplyFailed
                                        )
                                    )
                                    .is_err());
                            }
                            let acquisition = if cancel_first {
                                rails.rollback_fixed_power_acquisition(acquisition).unwrap();
                                None
                            } else {
                                Some(acquisition)
                            };
                            let logical = same_rail && !cancel_first;
                            if public {
                                let close = rails
                                    .prepare_close(LnbRuntimeId(a), LnbLifecycleReason::PublicClose)
                                    .unwrap();
                                assert_eq!(close.requires_backend_io(), !logical);
                                rails
                                    .finish_close(
                                        LnbRuntimeId(a),
                                        close,
                                        LnbBackendApplyOutcome::Applied,
                                    )
                                    .unwrap();
                            } else {
                                let plan = rails.release_fixed_power_lease(a_frontend).unwrap();
                                assert_eq!(
                                    plan,
                                    if logical {
                                        FixedPowerLeaseRelease::Released
                                    } else {
                                        FixedPowerLeaseRelease::RequiresOff(a_lnb)
                                    }
                                );
                                if !logical {
                                    let off =
                                        rails.prepare_fixed_power_off(a_lnb, a_frontend).unwrap();
                                    rails
                                        .finish_state_apply(
                                            LnbRuntimeId(a),
                                            off,
                                            LnbBackendApplyOutcome::Applied,
                                        )
                                        .unwrap();
                                }
                            }
                            if let Some(acquisition) = acquisition {
                                assert_eq!(
                                    rails.rollback_fixed_power_acquisition(acquisition).is_err(),
                                    logical
                                );
                            }
                            if logical {
                                assert_eq!(
                                    rails.rail_requested_voltage(LnbRuntimeId(b)),
                                    LnbVoltage::Voltage15V
                                );
                                assert_eq!(
                                    rails.rail_committed_voltage(LnbRuntimeId(b)),
                                    Some(LnbVoltage::Voltage15V)
                                );
                                assert_eq!(
                                    rails.release_fixed_power_lease(b_frontend).unwrap(),
                                    FixedPowerLeaseRelease::RequiresOff(b_lnb)
                                );
                                let off = rails.prepare_fixed_power_off(b_lnb, b_frontend).unwrap();
                                rails
                                    .finish_state_apply(
                                        LnbRuntimeId(b),
                                        off,
                                        LnbBackendApplyOutcome::Applied,
                                    )
                                    .unwrap();
                            }
                            assert_eq!(rails.fixed_power_lnb(b_frontend), None);
                            assert_eq!(
                                rails.rail_committed_voltage(LnbRuntimeId(a)),
                                Some(LnbVoltage::None)
                            );
                            assert_eq!(
                                rails.rail_committed_voltage(LnbRuntimeId(b)),
                                Some(LnbVoltage::None)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn logical_release_keeps_rollback_when_independent_power_demand_remains() {
        for public in [false, true] {
            let mut rails = LnbRailRegistry::default();
            for id in [1, 2, 3] {
                assert!(rails.register_endpoint(LnbRuntimeId(id), key("rail")));
            }
            request_15v(&mut rails, 1);
            if public {
                request_15v(&mut rails, 3);
            } else {
                assert!(rails
                    .retain_fixed_power_lease(FrontendRuntimeId(3), LNB_3)
                    .unwrap()
                    .is_new());

                apply_internal_15v(&mut rails, 3);
            }
            let acquisition = rails
                .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
                .unwrap()
                .expect_new();
            let close = rails
                .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                .unwrap();
            assert!(!close.requires_backend_io());
            rails
                .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                .unwrap();
            rails.rollback_fixed_power_acquisition(acquisition).unwrap();
            assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(2)), None);
            assert_eq!(rails.rail_requested_voltage(LNB_3), LnbVoltage::Voltage15V);
            assert_eq!(
                rails.rail_committed_voltage(LNB_3),
                Some(LnbVoltage::Voltage15V)
            );
        }
    }

    #[test]
    fn safe_rail_logical_release_does_not_invent_power_cleanup_debt() {
        for public_off_rejected in [false, true] {
            let mut rails = shared_rail_registry_for_test();
            if public_off_rejected {
                let off = rails
                    .prepare_state_apply(LNB_1, LnbElectricalState::safe(), true)
                    .unwrap();
                assert!(rails
                    .finish_state_apply(
                        LNB_1,
                        off,
                        LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
                    )
                    .is_err());
                assert_eq!(rails.runtime(LNB_1).unwrap().state(), LnbRuntimeState::Open);
            }
            let acquisition = rails
                .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
                .unwrap()
                .expect_new();
            let close = rails
                .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                .unwrap();
            assert!(!close.requires_backend_io());
            rails
                .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                .unwrap();
            rails.rollback_fixed_power_acquisition(acquisition).unwrap();
            assert_eq!(rails.rail_requested_voltage(LNB_2), LnbVoltage::None);
            assert_eq!(rails.rail_committed_voltage(LNB_2), Some(LnbVoltage::None));
        }
    }

    fn reject_public_close(rails: &mut LnbRailRegistry, id: LnbRuntimeId) {
        let close = rails
            .prepare_close(id, LnbLifecycleReason::PublicClose)
            .unwrap();
        assert!(close.requires_backend_io());
        assert!(rails
            .finish_close(
                id,
                close,
                LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
            )
            .is_err());
    }

    #[test]
    fn initial_off_rejection_waits_for_provisional_lease_to_settle() {
        for same_rail in [false, true] {
            for confirmed_off in [false, true] {
                for settle_first in [false, true] {
                    for (rollback, dropped) in
                        [(false, false), (false, true), (true, false), (true, true)]
                    {
                        let mut rails = LnbRailRegistry::default();
                        assert!(rails.register_endpoint(LNB_1, key("rail")));
                        assert!(rails.register_endpoint(
                            LNB_2,
                            key(if same_rail { "rail" } else { "other" })
                        ));
                        if confirmed_off {
                            let off = rails
                                .prepare_state_apply(LNB_1, LnbElectricalState::safe(), true)
                                .unwrap();
                            rails
                                .finish_state_apply(LNB_1, off, LnbBackendApplyOutcome::Applied)
                                .unwrap();
                        }
                        reject_public_close(&mut rails, LNB_1);
                        if dropped {
                            rails.record_drop_leak(LNB_1).unwrap();
                        }
                        let frontend = FrontendRuntimeId(2);
                        let acquisition = rails
                            .retain_fixed_power_lease(frontend, LNB_2)
                            .unwrap()
                            .expect_new();
                        let settle = |rails: &mut LnbRailRegistry| {
                            if rollback {
                                rails.rollback_fixed_power_acquisition(acquisition).unwrap();
                            } else {
                                assert_eq!(
                                    rails.release_fixed_power_lease(frontend).unwrap(),
                                    FixedPowerLeaseRelease::Released
                                );
                            }
                        };
                        if settle_first {
                            settle(&mut rails);
                        } else {
                            let reason = LnbLifecycleReason::OwnerLoss;
                            if same_rail && !confirmed_off {
                                assert!(rails.close_requires_backend_io(LNB_1, reason).is_err());
                                assert!(rails.prepare_close(LNB_1, reason).is_err());
                                assert_eq!(
                                    rails.runtime(LNB_1).unwrap().state(),
                                    if dropped {
                                        LnbRuntimeState::Quarantined
                                    } else {
                                        LnbRuntimeState::Failed
                                    }
                                );
                                assert_eq!(rails.fixed_power_lnb(frontend), Some(LNB_2));
                                assert_eq!(
                                    rails.rail_committed_voltage(LNB_1),
                                    Some(LnbVoltage::None)
                                );
                            } else {
                                let close = rails.prepare_close(LNB_1, reason).unwrap();
                                assert_eq!(close.requires_backend_io(), !confirmed_off);
                                rails
                                    .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                                    .unwrap();
                            }
                            settle(&mut rails);
                        }
                        assert_eq!(rails.fixed_power_lnb(frontend), None);
                        let close = rails
                            .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                            .unwrap();
                        assert_eq!(
                            close.requires_backend_io(),
                            !confirmed_off && (settle_first || same_rail)
                        );
                        rails
                            .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                            .unwrap();
                        assert_eq!(
                            rails.committed_voltages.get(&key("rail")),
                            Some(&CommittedRailVoltage::Applied(LnbVoltage::None))
                        );
                        assert_eq!(
                            rails.runtime(LNB_1).unwrap().state(),
                            if dropped {
                                LnbRuntimeState::Quarantined
                            } else {
                                LnbRuntimeState::Closed
                            }
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn initial_off_rejection_does_not_block_unrelated_drop_recovery() {
        #[derive(PartialEq)]
        enum DropPosition {
            BeforeClose,
            BeforeOwnerDrop,
            AfterOwnerDrop,
            AfterPeerRetention,
            Never,
        }
        let rejected = LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed);
        for (same_rail, outcome) in [
            (true, Some(rejected)),
            (false, Some(rejected)),
            (true, Some(LnbBackendApplyOutcome::Applied)),
            (false, Some(LnbBackendApplyOutcome::Applied)),
            (true, None),
        ] {
            for reason in [
                LnbLifecycleReason::PublicClose,
                LnbLifecycleReason::OwnerLoss,
            ] {
                for drop_owner in [false, true] {
                    for drop_peer in [
                        DropPosition::BeforeClose,
                        DropPosition::BeforeOwnerDrop,
                        DropPosition::AfterOwnerDrop,
                        DropPosition::AfterPeerRetention,
                        DropPosition::Never,
                    ] {
                        let mut rails = LnbRailRegistry::default();
                        assert!(rails.register_endpoint(
                            LNB_1,
                            key(if same_rail { "rail" } else { "other" })
                        ));
                        assert!(rails.register_endpoint(LNB_2, key("rail")));
                        assert!(rails.register_endpoint(LNB_3, key("rail")));
                        if drop_peer == DropPosition::BeforeClose {
                            rails.record_drop_leak(LNB_3).unwrap();
                        }
                        if let Some(outcome) = outcome {
                            let close = rails.prepare_close(LNB_1, reason).unwrap();
                            assert!(close.requires_backend_io());
                            assert_eq!(
                                rails.finish_close(LNB_1, close, outcome).is_ok(),
                                outcome == LnbBackendApplyOutcome::Applied
                            );
                        }
                        if drop_peer == DropPosition::BeforeOwnerDrop {
                            rails.record_drop_leak(LNB_3).unwrap();
                        }
                        if drop_owner {
                            // 失敗した回収元自身のDropでも所有関係を失わない。
                            rails.record_drop_leak(LNB_1).unwrap();
                        }
                        if drop_peer == DropPosition::AfterOwnerDrop {
                            rails.record_drop_leak(LNB_3).unwrap();
                        }
                        let acquisition = rails
                            .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
                            .unwrap()
                            .expect_new();
                        if drop_peer == DropPosition::AfterPeerRetention {
                            rails.record_drop_leak(LNB_3).unwrap();
                        }
                        // 他の通常close・Drop・再closeには失敗した回収元の義務を課さない。
                        for _ in 0..2 {
                            let reason = LnbLifecycleReason::OwnerLoss;
                            assert_eq!(rails.close_requires_backend_io(LNB_3, reason), Ok(false));
                            let close = rails.prepare_close(LNB_3, reason).unwrap();
                            assert!(!close.requires_backend_io());
                            rails
                                .finish_close(LNB_3, close, LnbBackendApplyOutcome::Applied)
                                .unwrap();
                        }
                        if outcome == Some(rejected) && same_rail {
                            assert!(rails
                                .close_requires_backend_io(LNB_1, LnbLifecycleReason::OwnerLoss)
                                .is_err());
                            assert!(rails
                                .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                                .is_err());
                        }
                        rails.rollback_fixed_power_acquisition(acquisition).unwrap();
                        if outcome == Some(rejected) {
                            let close = rails
                                .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                                .unwrap();
                            assert!(close.requires_backend_io());
                            rails
                                .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                                .unwrap();
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn multiple_initial_off_rejections_wait_until_peer_applies_power() {
        for power_on in [false, true] {
            let mut rails = LnbRailRegistry::default();
            for id in [LNB_1, LNB_2, LNB_3, LNB_4] {
                assert!(rails.register_endpoint(id, key("rail")));
            }
            for id in [LNB_1, LNB_4] {
                reject_public_close(&mut rails, id);
            }
            rails.record_drop_leak(LNB_1).unwrap();
            let frontend = FrontendRuntimeId(2);
            let acquisition = rails
                .retain_fixed_power_lease(frontend, LNB_2)
                .unwrap()
                .expect_new();
            for id in [LNB_1, LNB_4] {
                assert!(rails
                    .prepare_close(id, LnbLifecycleReason::OwnerLoss)
                    .is_err());
            }
            if power_on {
                apply_internal_15v(&mut rails, LNB_2.0);
                assert!(rails.rollback_fixed_power_acquisition(acquisition).is_err());
            } else {
                rails.rollback_fixed_power_acquisition(acquisition).unwrap();
                let off = rails
                    .prepare_state_apply(LNB_2, LnbElectricalState::safe(), true)
                    .unwrap();
                rails
                    .finish_state_apply(LNB_2, off, LnbBackendApplyOutcome::Applied)
                    .unwrap();
            }
            for id in [LNB_1, LNB_4] {
                let close = rails
                    .prepare_close(id, LnbLifecycleReason::OwnerLoss)
                    .unwrap();
                assert!(!close.requires_backend_io());
                rails
                    .finish_close(id, close, LnbBackendApplyOutcome::Applied)
                    .unwrap();
            }
            if power_on {
                assert_eq!(
                    rails.release_fixed_power_lease(frontend).unwrap(),
                    FixedPowerLeaseRelease::RequiresOff(LNB_2)
                );
                let off = rails.prepare_fixed_power_off(LNB_2, frontend).unwrap();
                rails
                    .finish_state_apply(LNB_2, off, LnbBackendApplyOutcome::Applied)
                    .unwrap();
            }
            assert_eq!(
                rails.committed_voltages.get(&key("rail")),
                Some(&CommittedRailVoltage::Applied(LnbVoltage::None))
            );
        }
    }

    fn finish_initial_fixed_off(
        rails: &mut LnbRailRegistry,
        drop_before_acquisition: bool,
        settle_begin: bool,
        outcome: LnbBackendApplyOutcome,
    ) -> FixedPowerLeaseAcquisition {
        let owner = FrontendRuntimeId(1);
        if drop_before_acquisition {
            rails.record_drop_leak(LNB_1).unwrap();
        }
        let acquisition = rails
            .retain_fixed_power_lease(owner, LNB_1)
            .unwrap()
            .expect_new();
        if settle_begin {
            let reservation = rails.reserve_fixed_power_begin(owner).unwrap();
            assert!(rails.finish_fixed_power_begin(reservation).unwrap());
        }
        if !drop_before_acquisition {
            rails.record_drop_leak(LNB_1).unwrap();
        }
        let off = rails.prepare_fixed_power_off(LNB_1, owner).unwrap();
        assert_eq!(
            rails.finish_state_apply(LNB_1, off, outcome).is_ok(),
            outcome == LnbBackendApplyOutcome::Applied
        );
        acquisition
    }

    #[test]
    fn rejected_initial_fixed_off_keeps_only_its_lease_until_peer_settles() {
        for (same_endpoint, peer_close_rejected) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            for settle_first in [false, true] {
                for (rollback_peer, drop_before, settle_begin) in [
                    (false, false, false),
                    (false, false, true),
                    (false, true, false),
                    (false, true, true),
                    (true, false, false),
                    (true, false, true),
                    (true, true, false),
                    (true, true, true),
                ] {
                    let mut rails = shared_rail_registry_for_test();
                    if peer_close_rejected {
                        assert!(rails.register_endpoint(LNB_3, key("rail")));
                        reject_public_close(&mut rails, LNB_3);
                    }
                    let owner = FrontendRuntimeId(1);
                    let acquisition = finish_initial_fixed_off(
                        &mut rails,
                        drop_before,
                        settle_begin,
                        LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
                    );
                    if rollback_peer {
                        assert!(rails.rollback_fixed_power_acquisition(acquisition).is_err());
                    }
                    assert!(rails.runtime(LNB_1).unwrap().has_only_drop_leak());
                    let peer = FrontendRuntimeId(2);
                    let peer_lnb = if same_endpoint { LNB_1 } else { LNB_2 };
                    let peer_acquisition = rails
                        .retain_fixed_power_lease(peer, peer_lnb)
                        .unwrap()
                        .expect_new();
                    if !settle_first {
                        assert!(rails.release_fixed_power_lease(owner).is_err());
                        assert_eq!(rails.fixed_power_lnb(owner), Some(LNB_1));
                        assert_eq!(rails.fixed_power_lnb(peer), Some(peer_lnb));
                        assert!(rails.prepare_fixed_power_off(LNB_1, owner).is_err());
                        assert!(rails
                            .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                            .is_err());
                    }
                    if peer_close_rejected {
                        assert!(rails
                            .prepare_close(LNB_3, LnbLifecycleReason::OwnerLoss)
                            .is_err());
                    }
                    if rollback_peer {
                        rails
                            .rollback_fixed_power_acquisition(peer_acquisition)
                            .unwrap();
                    } else {
                        assert_eq!(
                            rails.release_fixed_power_lease(peer).unwrap(),
                            FixedPowerLeaseRelease::Released
                        );
                    }
                    assert_eq!(rails.fixed_power_lnb(peer), None);
                    assert_eq!(
                        rails.release_fixed_power_lease(owner).unwrap(),
                        FixedPowerLeaseRelease::RequiresOff(LNB_1)
                    );
                    let off = rails.prepare_fixed_power_off(LNB_1, owner).unwrap();
                    rails
                        .finish_state_apply(LNB_1, off, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    assert_eq!(rails.fixed_power_lnb(owner), None);
                    if peer_close_rejected {
                        let close = rails
                            .prepare_close(LNB_3, LnbLifecycleReason::OwnerLoss)
                            .unwrap();
                        assert!(!close.requires_backend_io());
                        rails
                            .finish_close(LNB_3, close, LnbBackendApplyOutcome::Applied)
                            .unwrap();
                    }
                    assert!(rails.runtime(LNB_1).unwrap().has_released_drop_leak());
                    let close = rails
                        .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                        .unwrap();
                    assert!(!close.requires_backend_io());
                    rails
                        .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    assert_eq!(
                        rails.committed_voltages.get(&key("rail")),
                        Some(&CommittedRailVoltage::Applied(LnbVoltage::None))
                    );
                }
            }
        }
        // 別レール、および実適用成功・結果不明では、従来の回収契約を維持する。
        for (same_rail, outcome) in [
            (
                false,
                LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
            ),
            (false, LnbBackendApplyOutcome::Applied),
            (true, LnbBackendApplyOutcome::Applied),
            (false, LnbBackendApplyOutcome::Indeterminate),
            (true, LnbBackendApplyOutcome::Indeterminate),
        ] {
            for (drop_before, settle_begin) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                for rollback_peer in [false, true] {
                    let mut rails = LnbRailRegistry::default();
                    assert!(rails.register_endpoint(LNB_1, key("rail")));
                    assert!(rails
                        .register_endpoint(LNB_2, key(if same_rail { "rail" } else { "other" })));
                    let _acquisition =
                        finish_initial_fixed_off(&mut rails, drop_before, settle_begin, outcome);
                    let owner = FrontendRuntimeId(1);
                    let peer = FrontendRuntimeId(2);
                    let peer_acquisition = rails
                        .retain_fixed_power_lease(peer, LNB_2)
                        .unwrap()
                        .expect_new();
                    let peer_must_off =
                        same_rail && matches!(outcome, LnbBackendApplyOutcome::Indeterminate);
                    match outcome {
                        LnbBackendApplyOutcome::Applied => {
                            assert_eq!(
                                rails.release_fixed_power_lease(owner).unwrap(),
                                FixedPowerLeaseRelease::Absent
                            );
                        }
                        _ if peer_must_off => {
                            assert_eq!(
                                rails.release_fixed_power_lease(owner).unwrap(),
                                FixedPowerLeaseRelease::Released
                            );
                            assert!(rails
                                .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                                .is_err());
                        }
                        _ => {
                            assert_eq!(
                                rails.release_fixed_power_lease(owner).unwrap(),
                                FixedPowerLeaseRelease::RequiresOff(LNB_1)
                            );
                            let off = rails.prepare_fixed_power_off(LNB_1, owner).unwrap();
                            rails
                                .finish_state_apply(LNB_1, off, LnbBackendApplyOutcome::Applied)
                                .unwrap();
                        }
                    }
                    settle_peer_fixed_power_for_test(
                        &mut rails,
                        peer,
                        peer_acquisition,
                        rollback_peer,
                        peer_must_off,
                    );
                    let close = rails
                        .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                        .unwrap();
                    assert_eq!(close.requires_backend_io(), peer_must_off);
                    rails
                        .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    assert_eq!(rails.fixed_power_lnb(owner), None);
                    assert_eq!(rails.fixed_power_lnb(peer), None);
                    assert_eq!(rails.rail_committed_voltage(LNB_1), Some(LnbVoltage::None));
                }
            }
        }
    }

    fn settle_peer_fixed_power_for_test(
        rails: &mut LnbRailRegistry,
        peer: FrontendRuntimeId,
        acquisition: FixedPowerLeaseAcquisition,
        rollback_peer: bool,
        requires_off: bool,
    ) {
        if rollback_peer {
            assert_eq!(
                rails.rollback_fixed_power_acquisition(acquisition).is_err(),
                requires_off
            );
        }
        if requires_off {
            assert_eq!(
                rails.release_fixed_power_lease(peer).unwrap(),
                FixedPowerLeaseRelease::RequiresOff(LNB_2)
            );
            let off = rails.prepare_fixed_power_off(LNB_2, peer).unwrap();
            rails
                .finish_state_apply(LNB_2, off, LnbBackendApplyOutcome::Applied)
                .unwrap();
        } else if !rollback_peer {
            assert_eq!(
                rails.release_fixed_power_lease(peer).unwrap(),
                FixedPowerLeaseRelease::Released
            );
        }
    }

    #[test]
    fn rejected_fixed_off_with_applied_voltage_keeps_existing_release_contract() {
        for powered in [false, true] {
            for rollback_peer in [false, true] {
                let mut rails = shared_rail_registry_for_test();
                let owner = FrontendRuntimeId(1);
                if !powered {
                    let off = rails
                        .prepare_state_apply(LNB_1, LnbElectricalState::safe(), true)
                        .unwrap();
                    rails
                        .finish_state_apply(LNB_1, off, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                }
                assert!(rails
                    .retain_fixed_power_lease(owner, LNB_1)
                    .unwrap()
                    .is_new());
                if powered {
                    apply_internal_15v(&mut rails, LNB_1.0);
                }
                rails.record_drop_leak(LNB_1).unwrap();
                let off = rails.prepare_fixed_power_off(LNB_1, owner).unwrap();
                assert!(rails
                    .finish_state_apply(
                        LNB_1,
                        off,
                        LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
                    )
                    .is_err());
                let peer = FrontendRuntimeId(2);
                let acquisition = rails
                    .retain_fixed_power_lease(peer, LNB_2)
                    .unwrap()
                    .expect_new();
                assert_eq!(
                    rails.release_fixed_power_lease(owner).unwrap(),
                    FixedPowerLeaseRelease::Released
                );
                settle_peer_fixed_power_for_test(
                    &mut rails,
                    peer,
                    acquisition,
                    rollback_peer,
                    powered,
                );
                let close = rails
                    .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                    .unwrap();
                assert!(!close.requires_backend_io());
                rails
                    .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert_eq!(rails.fixed_power_lnb(peer), None);
                assert_eq!(
                    rails.committed_voltages.get(&key("rail")),
                    Some(&CommittedRailVoltage::Applied(LnbVoltage::None))
                );
            }
        }
    }

    #[test]
    fn temporary_fixed_power_reopen_rejects_overlapping_same_endpoint_only() {
        for (first, next) in [
            (FrontendRuntimeId(1), FrontendRuntimeId(2)),
            (FrontendRuntimeId(2), FrontendRuntimeId(1)),
        ] {
            for rejected in [false, true] {
                for public_open in [false, true] {
                    let mut rails = shared_rail_registry_for_test();
                    let close = rails
                        .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                        .unwrap();
                    rails
                        .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    let acquisition = rails
                        .retain_fixed_power_lease(first, LNB_1)
                        .unwrap()
                        .expect_new();
                    // 一時再openをまだ実行していない取得でも重複を作らない。
                    assert!(rails.retain_fixed_power_lease(next, LNB_1).is_err());
                    assert!(!rails
                        .retain_fixed_power_lease(first, LNB_1)
                        .unwrap()
                        .is_new());
                    rails
                        .reopen_for_fixed_power_acquisition(&acquisition)
                        .unwrap();
                    if rejected {
                        let apply = rails.prepare_state_apply(LNB_1, POWER_15V, false).unwrap();
                        assert!(rails
                            .finish_state_apply(
                                LNB_1,
                                apply,
                                LnbBackendApplyOutcome::Rejected(
                                    LnbFailureKind::BackendApplyFailed
                                )
                            )
                            .is_err());
                    }
                    assert!(rails.retain_fixed_power_lease(next, LNB_1).is_err());
                    let peer = rails
                        .retain_fixed_power_lease(next, LNB_2)
                        .unwrap()
                        .expect_new();
                    rails.rollback_fixed_power_acquisition(peer).unwrap();
                    if public_open {
                        rails.reopen(LNB_1).unwrap();
                        let next_acquisition = rails
                            .retain_fixed_power_lease(next, LNB_1)
                            .unwrap()
                            .expect_new();
                        rails.rollback_fixed_power_acquisition(acquisition).unwrap();
                        assert_eq!(rails.runtime(LNB_1).unwrap().state(), LnbRuntimeState::Open);
                        rails
                            .reopen_for_fixed_power_acquisition(&next_acquisition)
                            .unwrap();
                        apply_internal_15v(&mut rails, LNB_1.0);
                    } else {
                        rails.rollback_fixed_power_acquisition(acquisition).unwrap();
                        assert_eq!(
                            rails.runtime(LNB_1).unwrap().state(),
                            LnbRuntimeState::Closed
                        );
                        let next_acquisition = rails
                            .retain_fixed_power_lease(next, LNB_1)
                            .unwrap()
                            .expect_new();
                        rails
                            .reopen_for_fixed_power_acquisition(&next_acquisition)
                            .unwrap();
                        apply_internal_15v(&mut rails, LNB_1.0);
                    }
                    assert_eq!(rails.fixed_power_lnb(first), None);
                    assert_eq!(rails.fixed_power_lnb(next), Some(LNB_1));
                    assert_eq!(
                        rails.rail_committed_voltage(LNB_1),
                        Some(LnbVoltage::Voltage15V)
                    );
                }
            }
        }
    }

    #[test]
    fn acquisition_rollback_does_not_discard_committed_or_uncertain_power() {
        for endpoint in [1, 2, 3] {
            for outcome in [
                None,
                Some(LnbBackendApplyOutcome::Rejected(
                    LnbFailureKind::BackendApplyFailed,
                )),
                Some(LnbBackendApplyOutcome::Applied),
                Some(LnbBackendApplyOutcome::Indeterminate),
            ] {
                let mut rails = shared_rail_registry_for_test();
                assert!(rails.register_endpoint(LNB_3, key("other")));
                let frontend = FrontendRuntimeId(1);
                let lnb = LNB_1;
                let acquisition = rails
                    .retain_fixed_power_lease(frontend, lnb)
                    .unwrap()
                    .expect_new();
                assert!(!rails
                    .retain_fixed_power_lease(frontend, lnb)
                    .unwrap()
                    .is_new());
                if let Some(outcome) = outcome {
                    let p = rails
                        .prepare_state_apply(LnbRuntimeId(endpoint), POWER_15V, endpoint == 3)
                        .unwrap();
                    assert_eq!(
                        rails
                            .finish_state_apply(LnbRuntimeId(endpoint), p, outcome)
                            .is_ok(),
                        outcome == LnbBackendApplyOutcome::Applied
                    );
                }
                let expected = endpoint == 3
                    || matches!(outcome, None | Some(LnbBackendApplyOutcome::Rejected(_)));
                assert_eq!(
                    rails.rollback_fixed_power_acquisition(acquisition).is_ok(),
                    expected
                );
                assert_eq!(rails.fixed_power_lnb(frontend).is_none(), expected);
            }
        }
    }

    #[test]
    fn provisional_acquisition_rollback_returns_ticket_during_peer_apply() {
        for same_rail in [false, true] {
            let mut rails = LnbRailRegistry::default();
            assert!(rails.register_endpoint(LNB_1, key("rail")));
            assert!(rails.register_endpoint(LNB_2, key(if same_rail { "rail" } else { "other" })));
            let close = rails
                .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                .unwrap();
            rails
                .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                .unwrap();
            let frontend = FrontendRuntimeId(1);
            let acquisition = rails
                .retain_fixed_power_lease(frontend, LNB_1)
                .unwrap()
                .expect_new();
            rails
                .reopen_for_fixed_power_acquisition(&acquisition)
                .unwrap();
            let apply = rails.prepare_state_apply(LNB_2, POWER_15V, true).unwrap();
            let result = rails.rollback_fixed_power_acquisition(acquisition);
            let retry = if same_rail {
                let (_, acquisition) = result.unwrap_err();
                assert!(rails.release_fixed_power_lease(frontend).is_err());
                assert_eq!(rails.runtime(LNB_1).unwrap().state(), LnbRuntimeState::Open);
                Some(acquisition)
            } else {
                result.unwrap();
                None
            };
            assert!(rails
                .finish_state_apply(
                    LNB_2,
                    apply,
                    LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
                )
                .is_err());
            if let Some(acquisition) = retry {
                rails.rollback_fixed_power_acquisition(acquisition).unwrap();
            }
            assert_eq!(rails.fixed_power_lnb(frontend), None);
            assert_eq!(
                rails.runtime(LNB_1).unwrap().state(),
                LnbRuntimeState::Closed
            );
            let apply = rails
                .prepare_state_apply(
                    LNB_2,
                    LnbElectricalState {
                        voltage: LnbVoltage::Voltage11V,
                        ..LnbElectricalState::safe()
                    },
                    true,
                )
                .unwrap();
            rails
                .finish_state_apply(LNB_2, apply, LnbBackendApplyOutcome::Applied)
                .unwrap();
        }
    }

    #[test]
    fn fixed_power_rollback_preserves_prior_endpoint_lifecycle() {
        use crate::LnbRuntimeState;
        for initially_closed in [false, true] {
            for outcome in [
                None,
                Some(LnbBackendApplyOutcome::Rejected(
                    LnbFailureKind::BackendApplyFailed,
                )),
                Some(LnbBackendApplyOutcome::Applied),
                Some(LnbBackendApplyOutcome::Indeterminate),
            ] {
                let mut rails = shared_rail_registry_for_test();
                if initially_closed {
                    let close = rails
                        .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                        .unwrap();
                    rails
                        .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                }
                let old_state = rails.runtime(LNB_1).unwrap().state();
                let old_voltage = rails.rail_committed_voltage(LNB_1);
                let old_backend = rails.runtime(LNB_1).unwrap().backend_committed_state();
                let acquisition = rails
                    .retain_fixed_power_lease(FrontendRuntimeId(1), LNB_1)
                    .unwrap()
                    .expect_new();
                rails
                    .reopen_for_fixed_power_acquisition(&acquisition)
                    .unwrap();
                if let Some(outcome) = outcome {
                    let apply = rails.prepare_state_apply(LNB_1, POWER_15V, false).unwrap();
                    // 適用中の公開open拒否では一時再openの取消権は失効しない。
                    assert!(rails.reopen(LNB_1).is_err());
                    assert_eq!(
                        rails.finish_state_apply(LNB_1, apply, outcome).is_ok(),
                        outcome == LnbBackendApplyOutcome::Applied
                    );
                }
                if initially_closed
                    && matches!(outcome, None | Some(LnbBackendApplyOutcome::Rejected(_)))
                {
                    assert!(rails
                        .release_fixed_power_lease(FrontendRuntimeId(1))
                        .is_err());
                    assert_eq!(
                        rails.fixed_power_lnb(FrontendRuntimeId(1)),
                        Some(LnbRuntimeId(1))
                    );
                }
                let rollback = rails.rollback_fixed_power_acquisition(acquisition);
                match outcome {
                    None | Some(LnbBackendApplyOutcome::Rejected(_)) => {
                        rollback.unwrap();
                        assert_eq!(rails.runtime(LNB_1).unwrap().state(), old_state);
                        assert_eq!(
                            rails.runtime(LNB_1).unwrap().backend_committed_state(),
                            old_backend
                        );
                        assert_eq!(rails.rail_committed_voltage(LNB_1), old_voltage);
                        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(1)), None);
                    }
                    Some(LnbBackendApplyOutcome::Applied) => {
                        assert!(rollback.is_err());
                        assert_eq!(rails.runtime(LNB_1).unwrap().state(), LnbRuntimeState::Open);
                        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(1)), Some(LNB_1));
                    }
                    Some(LnbBackendApplyOutcome::Indeterminate) => {
                        assert!(rollback.is_err());
                        assert_eq!(
                            rails.runtime(LNB_1).unwrap().state(),
                            LnbRuntimeState::Quarantined
                        );
                        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(1)), Some(LNB_1));
                    }
                }
            }
        }
    }

    #[test]
    fn acquisition_rollback_rejects_other_lifetimes_and_accepted_begin() {
        let frontend = FrontendRuntimeId(1);
        let lnb = LNB_1;
        let mut rails = LnbRailRegistry::default();
        let mut other = LnbRailRegistry::default();
        for registry in [&mut rails, &mut other] {
            assert!(registry.register_endpoint(LNB_1, key("rail")));
        }
        let foreign = other
            .retain_fixed_power_lease(frontend, lnb)
            .unwrap()
            .expect_new();
        let stale = rails
            .retain_fixed_power_lease(frontend, lnb)
            .unwrap()
            .expect_new();
        assert_eq!(
            rails.release_fixed_power_lease(frontend).unwrap(),
            FixedPowerLeaseRelease::Released
        );
        let current = rails
            .retain_fixed_power_lease(frontend, lnb)
            .unwrap()
            .expect_new();
        for invalid in [foreign, stale] {
            assert!(rails.rollback_fixed_power_acquisition(invalid).is_err());
            assert_eq!(rails.fixed_power_lnb(frontend), Some(lnb));
        }
        let begin = rails.reserve_fixed_power_begin(frontend).unwrap();
        rails.finish_fixed_power_begin(begin).unwrap();
        assert!(rails.rollback_fixed_power_acquisition(current).is_err());
        assert_eq!(rails.fixed_power_lnb(frontend), Some(lnb));
    }

    #[test]
    fn last_fixed_power_lease_stays_owned_until_verified_off_even_after_drop() {
        for rejected in [true, false] {
            let mut rails = shared_rail_registry_for_test();
            let frontend = FrontendRuntimeId(1);
            let lnb = LNB_1;
            assert!(rails
                .retain_fixed_power_lease(frontend, lnb)
                .unwrap()
                .is_new());

            apply_internal_15v(&mut rails, 1);
            assert_eq!(
                rails.release_fixed_power_lease(frontend).unwrap(),
                FixedPowerLeaseRelease::RequiresOff(lnb)
            );
            let off = rails.prepare_fixed_power_off(lnb, frontend).unwrap();
            assert!(rails.validate_control_lifetime(lnb).is_ok());
            assert!(rails.prepare_diseqc(lnb).is_err());
            assert!(rails.prepare_diseqc(LNB_2).is_err());
            let failure = LnbFailureKind::BackendApplyFailed;
            let outcome = if rejected {
                LnbBackendApplyOutcome::Rejected(failure)
            } else {
                LnbBackendApplyOutcome::Indeterminate
            };
            assert!(rails.finish_state_apply(LNB_1, off, outcome).is_err());
            assert_eq!(rails.fixed_power_lnb(frontend), Some(lnb));
            assert_eq!(rails.rail_requested_voltage(LNB_1), LnbVoltage::Voltage15V);
            assert_eq!(
                rails.rail_committed_voltage(LNB_1),
                rejected.then_some(LnbVoltage::Voltage15V)
            );
            rails.record_drop_leak(LNB_1).unwrap();
            assert!(rails
                .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                .is_err());
            assert!(rails
                .prepare_fixed_power_off(lnb, FrontendRuntimeId(2))
                .is_err());
            assert_eq!(
                rails.release_fixed_power_lease(frontend).unwrap(),
                FixedPowerLeaseRelease::RequiresOff(lnb)
            );
            let retry = rails.prepare_fixed_power_off(lnb, frontend).unwrap();
            assert_eq!(
                rails.runtime(lnb).unwrap().state(),
                LnbRuntimeState::RecoveringFixedPowerOff
            );
            assert!(rails.validate_control_lifetime(lnb).is_err());
            assert!(rails.validate_control_lifetime(LNB_2).is_ok());
            assert!(rails.prepare_diseqc(lnb).is_err());
            assert!(rails.prepare_diseqc(LNB_2).is_err());
            assert!(rails.release_fixed_power_lease(frontend).is_err());
            assert_eq!(rails.rail_committed_voltage(LNB_2), None);
            rails
                .finish_state_apply(LNB_1, retry, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert_eq!(rails.fixed_power_lnb(frontend), None);
            assert_eq!(rails.rail_requested_voltage(LNB_1), LnbVoltage::None);
            assert_eq!(rails.rail_committed_voltage(LNB_1), Some(LnbVoltage::None));
            assert!(rails.runtime(LNB_1).unwrap().has_released_drop_leak());
            let close = rails
                .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                .unwrap();
            assert!(!close.requires_backend_io());
            rails
                .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                .unwrap();
        }
    }

    #[test]
    fn fixed_power_off_completion_belongs_to_its_lease_and_runtime() {
        let frontend = FrontendRuntimeId(1);
        let lnb = LNB_1;
        for expected in [
            LnbBackendApplyOutcome::Applied,
            LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
            LnbBackendApplyOutcome::Indeterminate,
        ] {
            let mut first = LnbRailRegistry::default();
            let mut second = LnbRailRegistry::default();
            for rails in [&mut first, &mut second] {
                assert!(rails.register_endpoint(LNB_1, key("rail")));
                assert!(rails
                    .retain_fixed_power_lease(frontend, lnb)
                    .unwrap()
                    .is_new());
                apply_internal_15v(rails, 1);
            }
            let foreign = first.prepare_fixed_power_off(lnb, frontend).unwrap();
            let own = second.prepare_fixed_power_off(lnb, frontend).unwrap();
            let Err(LnbCompletionFailure::Rejected {
                failure,
                prepared: foreign,
                outcome,
            }) = second.finish_state_apply(LNB_1, foreign, expected)
            else {
                panic!("foreign fixed OFF must return completion");
            };
            assert_eq!(failure.step, LnbFailureStep::ValidateState);
            assert_eq!(outcome, expected);
            for rails in [&first, &second] {
                assert_eq!(rails.fixed_power_lnb(frontend), Some(lnb));
                assert_eq!(rails.rail_committed_voltage(LNB_1), None);
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    LnbRuntimeState::Applying
                );
            }
            second
                .finish_state_apply(LNB_1, own, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert_eq!(second.fixed_power_lnb(frontend), None);
            assert_eq!(second.rail_committed_voltage(LNB_1), Some(LnbVoltage::None));

            let result = first.finish_state_apply(LNB_1, foreign, outcome);
            let (state, lease, voltage) = match expected {
                LnbBackendApplyOutcome::Applied => {
                    assert_eq!(result.unwrap(), LnbElectricalState::safe());
                    (LnbRuntimeState::Open, None, Some(LnbVoltage::None))
                }
                LnbBackendApplyOutcome::Rejected(kind) => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == kind && failure.step == LnbFailureStep::ApplyBackend));
                    (
                        LnbRuntimeState::Open,
                        Some(lnb),
                        Some(LnbVoltage::Voltage15V),
                    )
                }
                LnbBackendApplyOutcome::Indeterminate => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == LnbFailureKind::BackendApplyFailed && failure.step == LnbFailureStep::ApplyBackend));
                    (LnbRuntimeState::Quarantined, Some(lnb), None)
                }
            };
            assert_eq!(first.runtime(LNB_1).unwrap().state(), state);
            assert_eq!(first.fixed_power_lnb(frontend), lease);
            assert_eq!(first.rail_committed_voltage(LNB_1), voltage);
        }
    }

    #[test]
    fn committed_voltage_tracks_physical_completion_not_requests_or_endpoint_lifetime() {
        let mut rails = shared_rail_registry_for_test();
        assert!(rails.register_endpoint(LNB_3, key("other")));
        let assert_voltage = |rails: &LnbRailRegistry, voltage| {
            assert_eq!(rails.rail_committed_voltage(LNB_1), voltage);
            assert_eq!(rails.rail_committed_voltage(LNB_2), voltage);
            assert_eq!(rails.rail_committed_voltage(LNB_3), Some(LnbVoltage::None));
        };
        assert_voltage(&rails, Some(LnbVoltage::None));
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
            .unwrap()
            .is_new());
        assert_voltage(&rails, Some(LnbVoltage::None));

        let prepared = rails.prepare_state_apply(LNB_2, POWER_15V, false).unwrap();
        assert_voltage(&rails, None);
        rails
            .finish_state_apply(LNB_2, prepared, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_voltage(&rails, Some(LnbVoltage::Voltage15V));
        assert!(rails.register_endpoint(LNB_4, key("rail")));
        assert_eq!(
            rails.rail_committed_voltage(LNB_4),
            Some(LnbVoltage::Voltage15V)
        );
        let close = rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .unwrap();
        assert!(!close.requires_backend_io());
        rails
            .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_voltage(&rails, Some(LnbVoltage::Voltage15V));
        rails.reopen(LNB_1).unwrap();
        assert_eq!(
            rails
                .release_fixed_power_lease(FrontendRuntimeId(2))
                .unwrap(),
            FixedPowerLeaseRelease::RequiresOff(LNB_2)
        );
        let prepared = rails
            .prepare_fixed_power_off(LNB_2, FrontendRuntimeId(2))
            .unwrap();
        assert_voltage(&rails, None);
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(2)), Some(LNB_2));
        assert!(rails
            .reserve_fixed_power_begin(FrontendRuntimeId(2))
            .is_err());
        assert!(rails
            .prepare_close(LNB_2, LnbLifecycleReason::OwnerLoss)
            .is_err());
        assert!(rails
            .finish_state_apply(
                LNB_2,
                prepared,
                LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
            )
            .is_err());
        assert_voltage(&rails, Some(LnbVoltage::Voltage15V));
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(2)), Some(LNB_2));
        assert_eq!(rails.rail_requested_voltage(LNB_2), LnbVoltage::Voltage15V);
        let prepared = rails
            .prepare_fixed_power_off(LNB_2, FrontendRuntimeId(2))
            .unwrap();
        assert!(rails
            .finish_state_apply(LNB_2, prepared, LnbBackendApplyOutcome::Indeterminate)
            .is_err());
        assert_voltage(&rails, None);
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(2)), Some(LNB_2));
        assert_eq!(rails.rail_requested_voltage(LNB_2), LnbVoltage::Voltage15V);
        let recovered = rails
            .prepare_fixed_power_off(LNB_2, FrontendRuntimeId(2))
            .unwrap();
        rails
            .finish_state_apply(LNB_2, recovered, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_voltage(&rails, Some(LnbVoltage::None));
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(2)), None);
        assert_eq!(rails.rail_requested_voltage(LNB_2), LnbVoltage::None);
        request_15v(&mut rails, 2);
        let close = rails
            .prepare_close(LNB_2, LnbLifecycleReason::PublicClose)
            .unwrap();
        assert!(close.requires_backend_io());
        assert!(rails
            .finish_close(LNB_2, close, LnbBackendApplyOutcome::Indeterminate)
            .is_err());
        assert_voltage(&rails, None);
        let close = rails
            .prepare_close(LNB_2, LnbLifecycleReason::OwnerLoss)
            .unwrap();
        rails
            .finish_close(LNB_2, close, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_voltage(&rails, Some(LnbVoltage::None));
        rails.clear();
        assert_eq!(rails.rail_committed_voltage(LNB_1), None);
    }

    #[test]
    fn logical_fixed_release_clears_only_known_local_voltage_without_demand() {
        for peer_public in [false, true] {
            for peer_same_rail in [false, true] {
                for own_public in [false, true] {
                    for own_fixed_remains in [false, true] {
                        for unknown in [false, true] {
                            let mut rails = LnbRailRegistry::default();
                            assert!(rails.register_endpoint(LNB_1, key("rail")));
                            assert!(rails.register_endpoint(
                                LNB_2,
                                key(if peer_same_rail { "rail" } else { "other" })
                            ));
                            if peer_public {
                                request_15v(&mut rails, 2);
                            } else {
                                assert!(rails
                                    .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
                                    .unwrap()
                                    .is_new());
                                apply_internal_15v(&mut rails, 2);
                            }
                            assert!(rails
                                .retain_fixed_power_lease(FrontendRuntimeId(1), LNB_1)
                                .unwrap()
                                .is_new());
                            if own_fixed_remains {
                                assert!(rails
                                    .retain_fixed_power_lease(FrontendRuntimeId(3), LNB_1)
                                    .unwrap()
                                    .is_new());
                            }
                            if own_public {
                                request_15v(&mut rails, 1);
                            }
                            apply_internal_15v(&mut rails, 1);
                            if unknown {
                                let p = rails.prepare_state_apply(LNB_1, POWER_15V, false).unwrap();
                                assert!(rails
                                    .finish_state_apply(
                                        LNB_1,
                                        p,
                                        LnbBackendApplyOutcome::Indeterminate
                                    )
                                    .is_err());
                            }
                            let before = rails.runtime(LNB_1).unwrap().backend_committed_state();
                            let failure = rails.runtime(LNB_1).unwrap().last_failure().cloned();
                            let logical = peer_same_rail || own_public || own_fixed_remains;
                            assert_eq!(
                                rails
                                    .release_fixed_power_lease(FrontendRuntimeId(1))
                                    .unwrap(),
                                if logical {
                                    FixedPowerLeaseRelease::Released
                                } else {
                                    FixedPowerLeaseRelease::RequiresOff(LNB_1)
                                }
                            );
                            assert_eq!(
                                rails.fixed_power_lnb(FrontendRuntimeId(1)).is_none(),
                                logical
                            );
                            let state = rails.runtime(LNB_1).unwrap();
                            let logical_release =
                                peer_same_rail && !own_public && !own_fixed_remains && !unknown;
                            assert_eq!(
                                state.registry_state().voltage,
                                if logical_release {
                                    LnbVoltage::None
                                } else {
                                    LnbVoltage::Voltage15V
                                }
                            );
                            assert_eq!(state.backend_committed_state(), before);
                            assert_eq!(state.last_failure(), failure.as_ref());
                            assert_eq!(state.has_public_voltage_demand(), own_public);
                            assert_eq!(
                                rails.fixed_power_lnb(FrontendRuntimeId(3)).is_some(),
                                own_fixed_remains
                            );
                            assert_eq!(
                                rails.runtime(LNB_2).unwrap().registry_state().voltage,
                                LnbVoltage::Voltage15V
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fixed_power_begin_reservation_belongs_to_its_lease_lifetime() {
        let mut rails = LnbRailRegistry::default();
        let mut other = LnbRailRegistry::default();
        for owner in [&mut rails, &mut other] {
            assert!(owner.register_endpoint(LNB_1, key("rail")));
            assert!(owner.register_endpoint(LNB_2, key("other")));
        }
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(9), LNB_1)
            .unwrap()
            .is_new());
        assert!(other
            .retain_fixed_power_lease(FrontendRuntimeId(9), LNB_2)
            .unwrap()
            .is_new());
        let first = rails
            .reserve_fixed_power_begin(FrontendRuntimeId(9))
            .unwrap();
        assert!(rails.fixed_power_begin_pending(FrontendRuntimeId(9)));
        assert!(rails.finish_fixed_power_begin(first).unwrap());
        assert_eq!(
            rails
                .release_fixed_power_lease(FrontendRuntimeId(9))
                .unwrap(),
            FixedPowerLeaseRelease::Released
        );

        let foreign = other
            .reserve_fixed_power_begin(FrontendRuntimeId(9))
            .unwrap();
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(9), LNB_2)
            .unwrap()
            .is_new());
        let stale = rails
            .reserve_fixed_power_begin(FrontendRuntimeId(9))
            .unwrap();
        // 全初期化で旧leaseの寿命を終了させても既存の票は再利用できない。
        rails.clear();
        assert!(rails.register_endpoint(LNB_2, key("other")));
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(9), LNB_2)
            .unwrap()
            .is_new());
        let current = rails
            .reserve_fixed_power_begin(FrontendRuntimeId(9))
            .unwrap();
        assert!(rails.fixed_power_begin_pending(FrontendRuntimeId(9)));
        for (invalid, foreign_owner) in [(foreign, true), (stale, false)] {
            let Err((HalError::InvalidState { .. }, returned)) =
                rails.finish_fixed_power_begin(invalid)
            else {
                panic!("foreign begin must return reservation");
            };
            if foreign_owner {
                assert!(other.finish_fixed_power_begin(returned).unwrap());
                assert_eq!(
                    other
                        .release_fixed_power_lease(FrontendRuntimeId(9))
                        .unwrap(),
                    FixedPowerLeaseRelease::Released
                );
            }
            assert!(rails
                .release_fixed_power_lease(FrontendRuntimeId(9))
                .is_err());
            assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(9)), Some(LNB_2));
        }
        assert!(rails.finish_fixed_power_begin(current).unwrap());
        assert_eq!(
            rails
                .release_fixed_power_lease(FrontendRuntimeId(9))
                .unwrap(),
            FixedPowerLeaseRelease::Released
        );
    }

    #[test]
    fn drop_leak_does_not_interrupt_prepared_off_or_close() {
        for closing in [false, true] {
            let mut rails = LnbRailRegistry::default();
            assert!(rails.register_endpoint(LNB_1, key("rail")));
            if !closing {
                assert!(rails
                    .retain_fixed_power_lease(FrontendRuntimeId(1), LNB_1)
                    .unwrap()
                    .is_new());
            }
            let prepared = rails
                .prepare_state_apply(LNB_1, POWER_15V, closing)
                .unwrap();
            rails
                .finish_state_apply(LNB_1, prepared, LnbBackendApplyOutcome::Applied)
                .unwrap();
            if !closing {
                assert_eq!(
                    rails
                        .release_fixed_power_lease(FrontendRuntimeId(1))
                        .unwrap(),
                    FixedPowerLeaseRelease::RequiresOff(LNB_1)
                );
            }
            rails.set_callback_registered(LNB_1, true).unwrap();
            if closing {
                let prepared = rails
                    .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                    .unwrap();
                let error = rails.record_drop_leak(LNB_1).unwrap_err();
                assert_eq!(error.kind, LnbFailureKind::InvalidState);
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    LnbRuntimeState::Closing {
                        logical: !prepared.requires_backend_io()
                    }
                );
                assert!(rails.runtime(LNB_1).unwrap().callback_registered());
                assert!(!rails.runtime(LNB_1).unwrap().drop_leak_recorded());
                assert!(rails.runtime(LNB_1).unwrap().last_failure().is_none());
                rails
                    .finish_close(LNB_1, prepared, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    LnbRuntimeState::Closed
                );
            } else {
                let prepared = rails
                    .prepare_fixed_power_off(LNB_1, FrontendRuntimeId(1))
                    .unwrap();
                let error = rails.record_drop_leak(LNB_1).unwrap_err();
                assert_eq!(error.kind, LnbFailureKind::InvalidState);
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    LnbRuntimeState::Applying
                );
                assert!(rails.runtime(LNB_1).unwrap().callback_registered());
                assert!(!rails.runtime(LNB_1).unwrap().drop_leak_recorded());
                assert!(rails.runtime(LNB_1).unwrap().last_failure().is_none());
                rails
                    .finish_state_apply(LNB_1, prepared, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert_eq!(rails.runtime(LNB_1).unwrap().state(), LnbRuntimeState::Open);
                rails.record_drop_leak(LNB_1).unwrap();
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    LnbRuntimeState::Quarantined
                );
                assert!(rails.runtime(LNB_1).unwrap().drop_leak_recorded());
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().last_failure().unwrap().kind,
                    LnbFailureKind::DropWithoutClose
                );
            }
            assert_eq!(
                rails.runtime(LNB_1).unwrap().backend_committed_state(),
                LnbElectricalState::safe()
            );
        }
    }

    #[test]
    fn owner_loss_releases_known_drop_demand_without_releasing_peer_demand() {
        let mut rails = shared_rail_registry_for_test();
        request_15v(&mut rails, 1);
        request_15v(&mut rails, 2);
        rails.record_drop_leak(LNB_1).unwrap();
        assert!(rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .is_err());
        let release = rails
            .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
            .unwrap();
        assert!(!release.requires_backend_io());
        rails
            .finish_close(LNB_1, release, LnbBackendApplyOutcome::Applied)
            .unwrap();
        let released = rails.runtime(LNB_1).unwrap();
        assert!(released.has_released_drop_leak());
        assert_eq!(
            released.backend_committed_state().voltage,
            LnbVoltage::Voltage15V
        );
        assert_eq!(
            rails.runtime(LNB_2).unwrap().public_voltage_demand(),
            Some(LnbVoltage::Voltage15V)
        );
        assert_eq!(rails.rail_requested_voltage(LNB_2), LnbVoltage::Voltage15V);
        let peer = rails
            .prepare_close(LNB_2, LnbLifecycleReason::PublicClose)
            .unwrap();
        assert!(peer.requires_backend_io());
        rails
            .finish_close(LNB_2, peer, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert!(rails.runtime(LNB_1).unwrap().has_released_drop_leak());
        assert!(rails.reopen(LNB_1).is_err());
        assert!(!rails.other_endpoint_has_unreleased_quarantine(LNB_2));
    }

    #[test]
    fn owner_loss_drop_initial_off_requires_physical_confirmation() {
        for confirmed in [false, true] {
            let mut rails = LnbRailRegistry::default();
            assert!(rails.register_endpoint(LNB_1, key("rail")));
            if confirmed {
                let ticket = rails
                    .prepare_state_apply(LNB_1, LnbElectricalState::safe(), true)
                    .unwrap();
                rails
                    .finish_state_apply(LNB_1, ticket, LnbBackendApplyOutcome::Applied)
                    .unwrap();
            }
            rails.record_drop_leak(LNB_1).unwrap();
            let reason = LnbLifecycleReason::OwnerLoss;
            assert_eq!(
                rails
                    .close_requires_quarantine_recovery(LNB_1, reason)
                    .unwrap(),
                !confirmed
            );
            let ticket = rails.prepare_close(LNB_1, reason).unwrap();
            assert_eq!(ticket.requires_backend_io(), !confirmed);
            rails
                .finish_close(LNB_1, ticket, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert!(rails.runtime(LNB_1).unwrap().has_released_drop_leak());
            assert_eq!(
                rails.committed_voltages.get(&key("rail")),
                Some(&CommittedRailVoltage::Applied(LnbVoltage::None))
            );
        }
    }

    #[test]
    fn known_shared_demand_cleanup_matrix_preserves_peer_and_releases_last() {
        for dropped in 0..4 {
            for demand in 0..4 {
                for order in [[1, 2], [2, 1]] {
                    let mut rails = LnbRailRegistry::default();
                    for id in [1, 2, 3] {
                        assert!(rails.register_endpoint(LnbRuntimeId(id), key("rail")));
                    }
                    let bit = |id| 1 << (id - 1);
                    for id in [1, 2] {
                        if demand & bit(id) != 0 {
                            request_15v(&mut rails, id);
                        }
                    }
                    for id in [1, 2] {
                        if dropped & bit(id) != 0 {
                            rails.record_drop_leak(LnbRuntimeId(id)).unwrap();
                        }
                    }
                    for (index, id) in order.into_iter().enumerate() {
                        let peer = 3 - id;
                        let peer_before = rails
                            .runtime(LnbRuntimeId(peer))
                            .unwrap()
                            .public_voltage_demand();
                        let local_before = rails
                            .runtime(LnbRuntimeId(id))
                            .unwrap()
                            .backend_committed_state();
                        let reason = if dropped & bit(id) != 0 {
                            LnbLifecycleReason::OwnerLoss
                        } else {
                            LnbLifecycleReason::PublicClose
                        };
                        let prepared = rails.prepare_close(LnbRuntimeId(id), reason).unwrap();
                        let io_required = peer_before.is_none()
                            && !(reason == LnbLifecycleReason::OwnerLoss
                                && demand & bit(id) == 0
                                && rails.committed_voltages.get(&key("rail"))
                                    == Some(&CommittedRailVoltage::Applied(LnbVoltage::None)));
                        assert_eq!(prepared.requires_backend_io(), io_required);
                        if io_required && index == 1 {
                            assert!(rails
                                .finish_close(
                                    LnbRuntimeId(id),
                                    prepared,
                                    LnbBackendApplyOutcome::Indeterminate
                                )
                                .is_err());
                            assert_eq!(
                                rails
                                    .runtime(LnbRuntimeId(id))
                                    .unwrap()
                                    .backend_committed_state(),
                                local_before
                            );
                            assert_eq!(
                                rails
                                    .runtime(LnbRuntimeId(id))
                                    .unwrap()
                                    .public_voltage_demand(),
                                (demand & bit(id) != 0).then_some(LnbVoltage::Voltage15V)
                            );
                            let retry = rails.prepare_close(LnbRuntimeId(id), reason).unwrap();
                            assert!(retry.requires_backend_io());
                            rails
                                .finish_close(
                                    LnbRuntimeId(id),
                                    retry,
                                    LnbBackendApplyOutcome::Applied,
                                )
                                .unwrap();
                        } else {
                            rails
                                .finish_close(
                                    LnbRuntimeId(id),
                                    prepared,
                                    LnbBackendApplyOutcome::Applied,
                                )
                                .unwrap();
                        }
                        let state = rails.runtime(LnbRuntimeId(id)).unwrap();
                        assert_eq!(
                            state.state(),
                            if dropped & bit(id) != 0 {
                                LnbRuntimeState::Quarantined
                            } else {
                                LnbRuntimeState::Closed
                            }
                        );
                        assert!(!state.has_public_voltage_demand());
                        assert_eq!(
                            state.backend_committed_state(),
                            if io_required {
                                LnbElectricalState::safe()
                            } else {
                                local_before
                            }
                        );
                        assert_eq!(
                            rails
                                .runtime(LnbRuntimeId(peer))
                                .unwrap()
                                .public_voltage_demand(),
                            peer_before
                        );
                    }
                    assert!(!rails.other_endpoint_has_unreleased_quarantine(LNB_3));
                    request_15v(&mut rails, 3);
                }
            }
        }
    }

    #[test]
    fn unknown_shared_endpoint_waits_for_known_peer_release_in_either_order() {
        for dropped in 0..4 {
            for unknown_first in [false, true] {
                let mut rails = LnbRailRegistry::default();
                for id in [1, 2, 3] {
                    assert!(rails.register_endpoint(LnbRuntimeId(id), key("rail")));
                }
                request_15v(&mut rails, 1);
                request_15v(&mut rails, 2);
                let target = rails.runtime(LNB_1).unwrap().backend_committed_state();
                let unknown = rails.prepare_state_apply(LNB_1, target, true).unwrap();
                assert!(rails
                    .finish_state_apply(LNB_1, unknown, LnbBackendApplyOutcome::Indeterminate)
                    .is_err());
                for id in [1, 2] {
                    if dropped & (1 << (id - 1)) != 0 {
                        rails.record_drop_leak(LnbRuntimeId(id)).unwrap();
                    }
                }
                let reason = |id| {
                    if dropped & (1 << (id - 1)) != 0 {
                        LnbLifecycleReason::OwnerLoss
                    } else {
                        LnbLifecycleReason::PublicClose
                    }
                };
                if unknown_first {
                    assert!(rails.prepare_close(LNB_1, reason(1)).is_err());
                }
                let known = rails.prepare_close(LNB_2, reason(2)).unwrap();
                assert!(!known.requires_backend_io());
                rails
                    .finish_close(LNB_2, known, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
                assert!(rails.prepare_state_apply(LNB_3, target, true).is_err());
                let recovery = rails.prepare_close(LNB_1, reason(1)).unwrap();
                assert!(recovery.requires_backend_io());
                assert!(rails
                    .finish_close(LNB_1, recovery, LnbBackendApplyOutcome::Indeterminate)
                    .is_err());
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().last_failure().unwrap().kind,
                    LnbFailureKind::BackendApplyFailed
                );
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
                assert!(rails.prepare_state_apply(LNB_3, target, true).is_err());
                let retry = rails.prepare_close(LNB_1, reason(1)).unwrap();
                rails
                    .finish_close(LNB_1, retry, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert!(!rails.other_endpoint_has_unreleased_quarantine(LNB_3));
                request_15v(&mut rails, 3);
            }
        }
    }

    #[test]
    fn known_drop_with_live_fixed_lease_still_blocks_peer_nonzero() {
        let mut rails = shared_rail_registry_for_test();
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(1), LNB_1)
            .unwrap()
            .is_new());

        apply_internal_15v(&mut rails, 1);
        rails.record_drop_leak(LNB_1).unwrap();
        assert!(rails
            .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
            .is_err());
        assert!(rails.prepare_state_apply(LNB_2, POWER_15V, true).is_err());
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(1)), Some(LNB_1));
        assert_eq!(rails.rail_requested_voltage(LNB_2), LnbVoltage::Voltage15V);
        assert_eq!(
            rails
                .release_fixed_power_lease(FrontendRuntimeId(1))
                .unwrap(),
            FixedPowerLeaseRelease::RequiresOff(LNB_1)
        );
        let off = rails
            .prepare_fixed_power_off(LNB_1, FrontendRuntimeId(1))
            .unwrap();
        rails
            .finish_state_apply(LNB_1, off, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert!(rails.runtime(LNB_1).unwrap().has_released_drop_leak());
        request_15v(&mut rails, 2);
    }

    #[test]
    fn late_drop_record_does_not_invalidate_closed_no_io_completion() {
        let mut rails = LnbRailRegistry::default();
        assert!(rails.register_endpoint(LNB_1, key("rail")));
        let first = rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .unwrap();
        rails
            .finish_close(LNB_1, first, LnbBackendApplyOutcome::Applied)
            .unwrap();
        let repeated = rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .unwrap();
        assert!(!repeated.requires_backend_io());
        rails.record_drop_leak(LNB_1).unwrap();
        let runtime = rails.runtime(LNB_1).unwrap();
        assert_eq!(runtime.state(), LnbRuntimeState::Closed);
        assert!(!runtime.drop_leak_recorded());
        assert!(runtime.last_failure().is_none());
        rails
            .finish_close(LNB_1, repeated, LnbBackendApplyOutcome::Applied)
            .unwrap();
        rails.reopen(LNB_1).unwrap();
        assert_eq!(rails.runtime(LNB_1).unwrap().state(), LnbRuntimeState::Open);
    }

    #[test]
    fn close_ticket_is_bound_to_issuing_runtime_in_both_directions() {
        for (foreign_physical, expected_outcome) in [
            (false, LnbBackendApplyOutcome::Applied),
            (true, LnbBackendApplyOutcome::Applied),
            (
                true,
                LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
            ),
            (true, LnbBackendApplyOutcome::Indeterminate),
        ] {
            let mut sole = LnbRailRegistry::default();
            assert!(sole.register_endpoint(LNB_1, key("rail")));
            request_15v(&mut sole, 1);
            let physical = sole
                .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                .unwrap();
            assert!(physical.requires_backend_io());

            let mut shared = shared_rail_registry_for_test();
            request_15v(&mut shared, 1);
            request_15v(&mut shared, 2);
            let logical = shared
                .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                .unwrap();
            assert!(!logical.requires_backend_io());

            let (target, foreign, own) = if foreign_physical {
                (&mut shared, physical, logical)
            } else {
                (&mut sole, logical, physical)
            };
            // 同じID・世代で準備済みでも、他ownerの票は状態を変えずに拒否する。
            let generation = target.runtime(LNB_1).unwrap().generation();
            let failure = target
                .finish_close(LNB_1, foreign, expected_outcome)
                .unwrap_err();
            assert_eq!(failure.failure().step, LnbFailureStep::ValidateState);
            let LnbCompletionFailure::Rejected {
                prepared: foreign,
                outcome,
                ..
            } = failure
            else {
                panic!("foreign close must return completion");
            };
            assert_eq!(outcome, expected_outcome);
            let runtime = target.runtime(LNB_1).unwrap();
            assert_eq!(runtime.generation(), generation);
            assert_eq!(
                runtime.state(),
                LnbRuntimeState::Closing {
                    logical: !own.requires_backend_io()
                }
            );
            assert_eq!(
                runtime.public_voltage_demand(),
                Some(LnbVoltage::Voltage15V)
            );
            assert_eq!(
                runtime.backend_committed_state().voltage,
                LnbVoltage::Voltage15V
            );
            assert!(runtime.last_failure().is_none());
            target
                .finish_close(LNB_1, own, LnbBackendApplyOutcome::Applied)
                .unwrap();
            let closed = target.runtime(LNB_1).unwrap();
            assert_eq!(closed.state(), LnbRuntimeState::Closed);
            assert_eq!(
                closed.backend_committed_state().voltage,
                if foreign_physical {
                    LnbVoltage::Voltage15V
                } else {
                    LnbVoltage::None
                }
            );
            assert!(!closed.has_public_voltage_demand());
            if foreign_physical {
                assert_eq!(
                    target.runtime(LNB_2).unwrap().public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
            }
            let issuer = if foreign_physical {
                &mut sole
            } else {
                &mut shared
            };
            let result = issuer.finish_close(LNB_1, foreign, outcome);
            let (expected_state, expected_voltage, expected_demand) = match expected_outcome {
                LnbBackendApplyOutcome::Applied => {
                    result.unwrap();
                    (
                        LnbRuntimeState::Closed,
                        Some(if foreign_physical {
                            LnbVoltage::None
                        } else {
                            LnbVoltage::Voltage15V
                        }),
                        None,
                    )
                }
                LnbBackendApplyOutcome::Rejected(kind) => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == kind && failure.step == LnbFailureStep::ApplyBackend));
                    (
                        LnbRuntimeState::Failed,
                        Some(LnbVoltage::Voltage15V),
                        Some(LnbVoltage::Voltage15V),
                    )
                }
                LnbBackendApplyOutcome::Indeterminate => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == LnbFailureKind::BackendApplyFailed && failure.step == LnbFailureStep::ApplyBackend));
                    (
                        LnbRuntimeState::Quarantined,
                        None,
                        Some(LnbVoltage::Voltage15V),
                    )
                }
            };
            assert_eq!(issuer.runtime(LNB_1).unwrap().state(), expected_state);
            assert_eq!(issuer.rail_committed_voltage(LNB_1), expected_voltage);
            assert_eq!(
                issuer.runtime(LNB_1).unwrap().public_voltage_demand(),
                expected_demand
            );
        }
    }

    #[test]
    fn previous_open_lifetime_receipts_do_not_change_reopened_runtime() {
        let mut rails = LnbRailRegistry::default();
        assert!(rails.register_endpoint(LNB_1, key("rail")));
        request_15v(&mut rails, 1);
        let diseqc = rails.prepare_diseqc(LNB_1).unwrap();
        assert!(rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .is_err());
        rails
            .finish_diseqc(LNB_1, diseqc, LnbBackendApplyOutcome::Applied)
            .unwrap();
        let close = rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .unwrap();
        rails
            .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
            .unwrap();
        let stale_close_open = rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .unwrap();
        let stale_close = rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .unwrap();
        assert!(!stale_close.requires_backend_io());
        rails.reopen(LNB_1).unwrap();
        rails.set_callback_registered(LNB_1, true).unwrap();
        let generation = rails.runtime(LNB_1).unwrap().generation();
        assert!(rails
            .finish_close(LNB_1, stale_close_open, LnbBackendApplyOutcome::Applied)
            .is_err());
        assert_eq!(rails.runtime(LNB_1).unwrap().state(), LnbRuntimeState::Open);
        assert!(rails.runtime(LNB_1).unwrap().callback_registered());
        assert!(rails.runtime(LNB_1).unwrap().last_failure().is_none());
        let pending = rails
            .prepare_state_apply(
                LNB_1,
                LnbElectricalState {
                    voltage: LnbVoltage::Voltage11V,
                    ..LnbElectricalState::safe()
                },
                true,
            )
            .unwrap();
        assert!(rails
            .finish_close(LNB_1, stale_close, LnbBackendApplyOutcome::Applied)
            .is_err());
        let runtime = rails.runtime(LNB_1).unwrap();
        assert_eq!(runtime.state(), LnbRuntimeState::Applying);
        assert_eq!(runtime.generation(), generation);
        assert!(runtime.callback_registered());
        assert!(runtime.last_failure().is_none());
        rails
            .finish_state_apply(LNB_1, pending, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_eq!(
            rails.runtime(LNB_1).unwrap().public_voltage_demand(),
            Some(LnbVoltage::Voltage11V)
        );
    }

    #[test]
    fn apply_ticket_is_bound_to_issuing_runtime_in_both_directions() {
        for (foreign_11v, expected_outcome) in [false, true].into_iter().flat_map(|foreign_11v| {
            [
                LnbBackendApplyOutcome::Applied,
                LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
                LnbBackendApplyOutcome::Indeterminate,
            ]
            .into_iter()
            .map(move |outcome| (foreign_11v, outcome))
        }) {
            let mut sole = LnbRailRegistry::default();
            assert!(sole.register_endpoint(LNB_1, key("rail")));
            request_15v(&mut sole, 1);
            let low = sole
                .prepare_state_apply(
                    LNB_1,
                    LnbElectricalState {
                        voltage: LnbVoltage::Voltage11V,
                        ..LnbElectricalState::safe()
                    },
                    true,
                )
                .unwrap();
            let mut shared = shared_rail_registry_for_test();
            request_15v(&mut shared, 1);
            request_15v(&mut shared, 2);
            let high = shared.prepare_state_apply(LNB_1, POWER_15V, true).unwrap();
            let (target, foreign, own, expected) = if foreign_11v {
                (&mut shared, low, high, LnbVoltage::Voltage15V)
            } else {
                (&mut sole, high, low, LnbVoltage::Voltage11V)
            };
            let generation = target.runtime(LNB_1).unwrap().generation();
            let failure = target
                .finish_state_apply(LNB_1, foreign, expected_outcome)
                .unwrap_err();
            assert_eq!(failure.failure().step, LnbFailureStep::ValidateState);
            let LnbCompletionFailure::Rejected {
                prepared: foreign,
                outcome,
                ..
            } = failure
            else {
                panic!("foreign apply must return completion");
            };
            assert_eq!(outcome, expected_outcome);
            let runtime = target.runtime(LNB_1).unwrap();
            assert_eq!(runtime.generation(), generation);
            assert_eq!(runtime.state(), LnbRuntimeState::Applying);
            assert_eq!(
                runtime.public_voltage_demand(),
                Some(LnbVoltage::Voltage15V)
            );
            assert_eq!(runtime.registry_state().voltage, LnbVoltage::Voltage15V);
            assert_eq!(
                runtime.backend_committed_state().voltage,
                LnbVoltage::Voltage15V
            );
            assert!(runtime.last_failure().is_none());
            assert_eq!(
                target
                    .finish_state_apply(LNB_1, own, LnbBackendApplyOutcome::Applied)
                    .unwrap()
                    .voltage,
                expected
            );
            assert_eq!(
                target.runtime(LNB_1).unwrap().public_voltage_demand(),
                Some(expected)
            );
            assert_eq!(
                target
                    .runtime(LNB_1)
                    .unwrap()
                    .backend_committed_state()
                    .voltage,
                expected
            );
            if foreign_11v {
                assert_eq!(
                    target.runtime(LNB_2).unwrap().public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
            }
            let issuer = if foreign_11v { &mut sole } else { &mut shared };
            let result = issuer.finish_state_apply(LNB_1, foreign, outcome);
            let foreign_voltage = if foreign_11v {
                LnbVoltage::Voltage11V
            } else {
                LnbVoltage::Voltage15V
            };
            let (expected_state, expected_voltage, expected_demand) = match expected_outcome {
                LnbBackendApplyOutcome::Applied => {
                    assert_eq!(result.unwrap().voltage, foreign_voltage);
                    (
                        LnbRuntimeState::Open,
                        Some(foreign_voltage),
                        foreign_voltage,
                    )
                }
                LnbBackendApplyOutcome::Rejected(kind) => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                    if failure.kind == kind && failure.step == LnbFailureStep::ApplyBackend));
                    (
                        LnbRuntimeState::Open,
                        Some(LnbVoltage::Voltage15V),
                        LnbVoltage::Voltage15V,
                    )
                }
                LnbBackendApplyOutcome::Indeterminate => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                    if failure.kind == LnbFailureKind::BackendApplyFailed && failure.step == LnbFailureStep::ApplyBackend));
                    (LnbRuntimeState::Quarantined, None, LnbVoltage::Voltage15V)
                }
            };
            assert_eq!(issuer.runtime(LNB_1).unwrap().state(), expected_state);
            assert_eq!(issuer.rail_committed_voltage(LNB_1), expected_voltage);
            assert_eq!(
                issuer.runtime(LNB_1).unwrap().public_voltage_demand(),
                Some(expected_demand)
            );
        }
    }

    #[test]
    fn fixed_15v_admission_checks_other_public_demand_before_retaining_lease() {
        for voltage in [LnbVoltage::Voltage11V, LnbVoltage::Voltage15V] {
            let mut registry = shared_rail_registry_for_test();
            let prepared = registry
                .prepare_state_apply(
                    LNB_2,
                    LnbElectricalState {
                        voltage,
                        ..LnbElectricalState::safe()
                    },
                    true,
                )
                .unwrap();
            registry
                .finish_state_apply(LNB_2, prepared, LnbBackendApplyOutcome::Applied)
                .unwrap();
            let result = registry.retain_fixed_power_lease(FrontendRuntimeId(1), LNB_1);
            if voltage == LnbVoltage::Voltage11V {
                assert!(matches!(result, Err(HalError::InvalidState { .. })));
                assert_eq!(registry.fixed_power_lease_count(LNB_1), Some(0));
                assert_eq!(registry.fixed_power_lnb(FrontendRuntimeId(1)), None);
            } else {
                assert!(matches!(result, Ok(FixedPowerLeaseRetention::New(_))));
                assert_eq!(registry.fixed_power_lease_count(LNB_1), Some(1));
                assert_eq!(registry.fixed_power_lnb(FrontendRuntimeId(1)), Some(LNB_1));
            }
            assert_eq!(
                registry.runtime(LNB_2).unwrap().public_voltage_demand(),
                Some(voltage)
            );
            assert_eq!(registry.rail_requested_voltage(LNB_1), voltage);
        }
    }

    #[test]
    fn diseqc_pending_blocks_same_rail_io_and_preserves_separate_rail() {
        for same_rail in [false, true] {
            for outcome in [
                LnbBackendApplyOutcome::Applied,
                LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
                LnbBackendApplyOutcome::Indeterminate,
            ] {
                let mut rails = LnbRailRegistry::default();
                assert!(rails.register_endpoint(LNB_1, key("rail")));
                assert!(
                    rails.register_endpoint(LNB_2, key(if same_rail { "rail" } else { "other" }))
                );
                request_15v(&mut rails, 1);

                let pending = rails.prepare_diseqc(LNB_1).unwrap();
                assert!(rails.prepare_diseqc(LNB_1).is_err());
                assert!(rails.prepare_state_apply(LNB_1, POWER_15V, true).is_err());
                assert!(rails
                    .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                    .is_err());
                assert!(rails
                    .retain_fixed_power_lease(FrontendRuntimeId(1), LNB_1)
                    .is_err());
                let peer_apply = rails.prepare_state_apply(LNB_2, POWER_15V, true);
                assert_eq!(peer_apply.is_err(), same_rail);
                if let Ok(peer_apply) = peer_apply {
                    rails
                        .finish_state_apply(LNB_2, peer_apply, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                }
                assert_eq!(rails.rail_committed_voltage(LNB_1), None);
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    LnbRuntimeState::Applying
                );
                assert_eq!(
                    rails.finish_diseqc(LNB_1, pending, outcome).is_ok(),
                    outcome == LnbBackendApplyOutcome::Applied
                );
                let unknown = matches!(outcome, LnbBackendApplyOutcome::Indeterminate);
                assert_eq!(
                    rails.rail_committed_voltage(LNB_1),
                    (!unknown).then_some(LnbVoltage::Voltage15V)
                );
                assert_eq!(
                    rails.rail_committed_voltage(LNB_2),
                    if same_rail && unknown {
                        None
                    } else {
                        Some(LnbVoltage::Voltage15V)
                    }
                );
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    if unknown {
                        LnbRuntimeState::Quarantined
                    } else {
                        LnbRuntimeState::Open
                    }
                );
                if !same_rail || !unknown {
                    let peer_command = rails.prepare_diseqc(LNB_2).unwrap();
                    rails
                        .finish_diseqc(LNB_2, peer_command, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                } else {
                    assert!(rails.prepare_diseqc(LNB_2).is_err());
                }
                if !unknown {
                    request_15v(&mut rails, 2);
                    let next = rails.prepare_diseqc(LNB_1).unwrap();
                    rails
                        .finish_diseqc(LNB_1, next, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    assert_eq!(
                        rails.rail_committed_voltage(LNB_2),
                        Some(LnbVoltage::Voltage15V)
                    );
                }
            }
        }
    }

    #[test]
    fn indeterminate_diseqc_recovers_only_final_demand_and_preserves_failure_until_off() {
        for (id, peer) in [(LNB_1, LNB_2), (LNB_2, LNB_1)] {
            for (fixed, reason, voltage) in [
                (
                    false,
                    LnbLifecycleReason::PublicClose,
                    LnbVoltage::Voltage11V,
                ),
                (
                    false,
                    LnbLifecycleReason::PublicClose,
                    LnbVoltage::Voltage15V,
                ),
                (false, LnbLifecycleReason::OwnerLoss, LnbVoltage::Voltage11V),
                (false, LnbLifecycleReason::OwnerLoss, LnbVoltage::Voltage15V),
                (true, LnbLifecycleReason::OwnerLoss, LnbVoltage::Voltage15V),
            ] {
                let power = LnbElectricalState {
                    voltage,
                    ..LnbElectricalState::safe()
                };
                for dropped in [false, true] {
                    for peer_demand in [false, true] {
                        for diseqc in [true, false] {
                            let mut rails = LnbRailRegistry::default();
                            assert!(rails.register_endpoint(id, key("rail")));
                            assert!(rails.register_endpoint(peer, key("rail")));
                            assert!(rails.register_endpoint(LNB_3, key("other")));
                            let frontend = FrontendRuntimeId(id.0);
                            if fixed {
                                assert!(rails
                                    .retain_fixed_power_lease(frontend, id)
                                    .unwrap()
                                    .is_new());
                                apply_internal_15v(&mut rails, id.0);
                            } else {
                                request_voltage(&mut rails, id, voltage);
                            }
                            if peer_demand {
                                request_voltage(&mut rails, peer, voltage);
                            }
                            request_15v(&mut rails, LNB_3.0);
                            let original = if diseqc {
                                let command = rails.prepare_diseqc(id).unwrap();
                                rails
                                    .finish_diseqc(
                                        id,
                                        command,
                                        LnbBackendApplyOutcome::Indeterminate,
                                    )
                                    .unwrap_err()
                                    .into_failure()
                            } else {
                                let apply = rails.prepare_state_apply(id, power, !fixed).unwrap();
                                rails
                                    .finish_state_apply(
                                        id,
                                        apply,
                                        LnbBackendApplyOutcome::Indeterminate,
                                    )
                                    .unwrap_err()
                                    .into_failure()
                            };
                            assert_eq!(
                                original.step,
                                if diseqc {
                                    LnbFailureStep::SendDiseqc
                                } else {
                                    LnbFailureStep::ApplyBackend
                                }
                            );
                            if dropped {
                                rails.record_drop_leak(id).unwrap();
                            }
                            assert_eq!(rails.runtime(id).unwrap().last_failure(), Some(&original));
                            assert_eq!(rails.rail_committed_voltage(id), None);
                            assert_eq!(rails.rail_committed_voltage(peer), None);
                            assert!(rails.prepare_state_apply(id, power, !fixed).is_err());
                            assert!(rails.prepare_diseqc(id).is_err());
                            assert!(rails.prepare_state_apply(peer, power, true).is_err());
                            assert!(rails.validate_diseqc(peer).is_ok());
                            assert!(rails.prepare_diseqc(peer).is_err());
                            assert_eq!(rails.runtime(peer).unwrap().state(), LnbRuntimeState::Open);
                            assert_eq!(
                                rails.runtime(peer).unwrap().public_voltage_demand(),
                                peer_demand.then_some(voltage)
                            );
                            let command = rails.prepare_diseqc(LNB_3).unwrap();
                            rails
                                .finish_diseqc(LNB_3, command, LnbBackendApplyOutcome::Applied)
                                .unwrap();
                            if diseqc {
                                assert!(rails
                                    .retain_fixed_power_lease(FrontendRuntimeId(3), id)
                                    .is_err());
                            }
                            let other = rails.prepare_state_apply(LNB_3, POWER_15V, true).unwrap();
                            rails
                                .finish_state_apply(LNB_3, other, LnbBackendApplyOutcome::Applied)
                                .unwrap();
                            if peer_demand {
                                if fixed {
                                    assert!(rails.prepare_fixed_power_off(id, frontend).is_err());
                                    assert!(rails.prepare_close(id, reason).is_err());
                                } else {
                                    assert!(rails
                                        .prepare_close(id, LnbLifecycleReason::PublicClose)
                                        .is_err());
                                    assert!(rails
                                        .prepare_close(id, LnbLifecycleReason::OwnerLoss)
                                        .is_err());
                                }
                                let close = rails
                                    .prepare_close(peer, LnbLifecycleReason::PublicClose)
                                    .unwrap();
                                assert!(!close.requires_backend_io());
                                rails
                                    .finish_close(peer, close, LnbBackendApplyOutcome::Applied)
                                    .unwrap();
                                assert_eq!(rails.rail_committed_voltage(id), None);
                            }

                            if dropped && !fixed && reason == LnbLifecycleReason::PublicClose {
                                // Drop隔離は公開closeから解除できない。OwnerLossだけが回収できる。
                                assert!(rails.prepare_close(id, reason).is_err());
                            }
                            let reason = if dropped {
                                LnbLifecycleReason::OwnerLoss
                            } else {
                                reason
                            };
                            for (outcome, expected_failure) in [
                                (
                                    LnbBackendApplyOutcome::Rejected(LnbFailureKind::InvalidState),
                                    Some(LnbFailureKind::InvalidState),
                                ),
                                (
                                    LnbBackendApplyOutcome::Rejected(
                                        LnbFailureKind::BackendApplyFailed,
                                    ),
                                    Some(LnbFailureKind::BackendApplyFailed),
                                ),
                                (
                                    LnbBackendApplyOutcome::Indeterminate,
                                    Some(LnbFailureKind::BackendApplyFailed),
                                ),
                                (LnbBackendApplyOutcome::Applied, None),
                            ] {
                                let result = if fixed {
                                    assert_eq!(
                                        rails.release_fixed_power_lease(frontend).unwrap(),
                                        FixedPowerLeaseRelease::RequiresOff(id)
                                    );
                                    let off = rails.prepare_fixed_power_off(id, frontend).unwrap();
                                    assert_eq!(off.target_state(), LnbElectricalState::safe());
                                    rails
                                        .finish_state_apply(id, off, outcome)
                                        .map(|_| ())
                                        .map_err(LnbCompletionFailure::into_failure)
                                } else {
                                    let close = rails.prepare_close(id, reason).unwrap();
                                    assert!(close.requires_backend_io());
                                    rails
                                        .finish_close(id, close, outcome)
                                        .map_err(LnbCompletionFailure::into_failure)
                                };
                                assert_eq!(
                                    rails.rail_committed_voltage(LNB_3),
                                    Some(LnbVoltage::Voltage15V)
                                );
                                if let Some(kind) = expected_failure {
                                    assert_eq!(
                                        result,
                                        Err(LnbFailureRecord {
                                            lnb_id: id.0,
                                            kind,
                                            step: LnbFailureStep::ApplyBackend,
                                        })
                                    );
                                    assert_eq!(
                                        rails.runtime(id).unwrap().state(),
                                        LnbRuntimeState::Quarantined
                                    );
                                    assert_eq!(
                                        rails.runtime(id).unwrap().last_failure(),
                                        Some(&original)
                                    );
                                    assert_eq!(rails.rail_committed_voltage(id), None);
                                    assert_eq!(
                                        rails.fixed_power_lnb(frontend),
                                        fixed.then_some(id)
                                    );
                                    assert_eq!(
                                        rails.runtime(id).unwrap().public_voltage_demand(),
                                        (!fixed).then_some(voltage)
                                    );
                                    assert!(rails.prepare_state_apply(peer, power, true).is_err());
                                } else {
                                    assert_eq!(result, Ok(()));
                                    assert_eq!(
                                        rails.rail_committed_voltage(id),
                                        Some(LnbVoltage::None)
                                    );
                                    assert_eq!(rails.fixed_power_lnb(frontend), None);
                                    assert_eq!(
                                        rails.runtime(id).unwrap().public_voltage_demand(),
                                        None
                                    );
                                    assert_eq!(
                                        rails.runtime(id).unwrap().state(),
                                        if dropped {
                                            LnbRuntimeState::Quarantined
                                        } else if fixed {
                                            LnbRuntimeState::Open
                                        } else {
                                            LnbRuntimeState::Closed
                                        }
                                    );
                                    if dropped {
                                        assert!(rails
                                            .runtime(id)
                                            .unwrap()
                                            .has_released_drop_leak());
                                        assert!(rails.reopen(id).is_err());
                                    }
                                }
                            }
                            if peer_demand {
                                rails.reopen(peer).unwrap();
                            }
                            assert!(rails.validate_diseqc(peer).is_ok());
                            let command = rails.prepare_diseqc(peer).unwrap();
                            rails
                                .finish_diseqc(peer, command, LnbBackendApplyOutcome::Applied)
                                .unwrap();
                            assert_eq!(rails.rail_committed_voltage(id), Some(LnbVoltage::None));
                            request_voltage(&mut rails, peer, voltage);
                            assert_eq!(rails.rail_committed_voltage(id), Some(voltage));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn indeterminate_outcome_has_canonical_failure_for_every_final_recovery() {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Operation {
            Reapply,
            Diseqc,
            Off,
        }
        for operation in [Operation::Reapply, Operation::Diseqc, Operation::Off] {
            for fixed in [false, true] {
                for dropped in [false, true] {
                    for outcome in [
                        LnbBackendApplyOutcome::Rejected(LnbFailureKind::InvalidState),
                        LnbBackendApplyOutcome::Indeterminate,
                    ] {
                        let mut rails = shared_rail_registry_for_test();
                        assert!(rails.register_endpoint(LNB_3, key("other")));
                        let frontend = FrontendRuntimeId(1);
                        if fixed {
                            assert!(rails
                                .retain_fixed_power_lease(frontend, LNB_1)
                                .unwrap()
                                .is_new());
                            apply_internal_15v(&mut rails, 1);
                        } else {
                            request_15v(&mut rails, 1);
                        }
                        request_15v(&mut rails, 3);
                        let reason = if dropped {
                            LnbLifecycleReason::OwnerLoss
                        } else {
                            LnbLifecycleReason::PublicClose
                        };
                        if dropped && operation == Operation::Off {
                            rails.record_drop_leak(LNB_1).unwrap();
                        }
                        let finish_off = |rails: &mut LnbRailRegistry, outcome| {
                            if fixed {
                                assert_eq!(
                                    rails.release_fixed_power_lease(frontend).unwrap(),
                                    FixedPowerLeaseRelease::RequiresOff(LNB_1)
                                );
                                let off = rails.prepare_fixed_power_off(LNB_1, frontend).unwrap();
                                assert_eq!(off.target_state(), LnbElectricalState::safe());
                                rails
                                    .finish_state_apply(LNB_1, off, outcome)
                                    .map(|_| ())
                                    .map_err(LnbCompletionFailure::into_failure)
                            } else {
                                let close = rails.prepare_close(LNB_1, reason).unwrap();
                                assert!(close.requires_backend_io());
                                rails
                                    .finish_close(LNB_1, close, outcome)
                                    .map_err(LnbCompletionFailure::into_failure)
                            }
                        };
                        let failure = match operation {
                            Operation::Reapply => {
                                let apply =
                                    rails.prepare_state_apply(LNB_1, POWER_15V, !fixed).unwrap();
                                rails
                                    .finish_state_apply(LNB_1, apply, outcome)
                                    .unwrap_err()
                                    .into_failure()
                            }
                            Operation::Diseqc => {
                                let command = rails.prepare_diseqc(LNB_1).unwrap();
                                rails
                                    .finish_diseqc(LNB_1, command, outcome)
                                    .unwrap_err()
                                    .into_failure()
                            }
                            Operation::Off => finish_off(&mut rails, outcome).unwrap_err(),
                        };
                        let unknown = outcome == LnbBackendApplyOutcome::Indeterminate;
                        assert_eq!(
                            failure.kind,
                            if unknown {
                                LnbFailureKind::BackendApplyFailed
                            } else {
                                LnbFailureKind::InvalidState
                            }
                        );
                        assert_eq!(
                            failure.step,
                            if operation == Operation::Diseqc {
                                LnbFailureStep::SendDiseqc
                            } else {
                                LnbFailureStep::ApplyBackend
                            }
                        );
                        assert_eq!(
                            rails.rail_committed_voltage(LNB_1),
                            (!unknown).then_some(LnbVoltage::Voltage15V)
                        );
                        assert_eq!(
                            rails.rail_committed_voltage(LNB_2),
                            (!unknown).then_some(LnbVoltage::Voltage15V)
                        );
                        assert_eq!(
                            rails.rail_committed_voltage(LNB_3),
                            Some(LnbVoltage::Voltage15V)
                        );
                        assert_eq!(
                            rails.runtime(LNB_1).unwrap().public_voltage_demand(),
                            (!fixed).then_some(LnbVoltage::Voltage15V)
                        );
                        assert_eq!(rails.fixed_power_lnb(frontend), fixed.then_some(LNB_1));
                        if unknown {
                            assert_eq!(
                                rails.runtime(LNB_1).unwrap().state(),
                                LnbRuntimeState::Quarantined
                            );
                            assert!(rails.prepare_diseqc(LNB_2).is_err());
                        } else if !dropped {
                            assert_ne!(
                                rails.runtime(LNB_1).unwrap().state(),
                                LnbRuntimeState::Quarantined
                            );
                            assert!(rails.validate_diseqc(LNB_2).is_ok());
                        }
                        let other = rails.prepare_diseqc(LNB_3).unwrap();
                        rails
                            .finish_diseqc(LNB_3, other, LnbBackendApplyOutcome::Applied)
                            .unwrap();
                        if dropped && operation != Operation::Off {
                            rails.record_drop_leak(LNB_1).unwrap();
                        }
                        let retry = finish_off(&mut rails, LnbBackendApplyOutcome::Indeterminate)
                            .unwrap_err();
                        assert_eq!(retry.kind, LnbFailureKind::BackendApplyFailed);
                        assert_eq!(retry.step, LnbFailureStep::ApplyBackend);
                        if unknown {
                            assert_eq!(
                                rails.runtime(LNB_1).unwrap().last_failure(),
                                Some(&failure)
                            );
                        }
                        assert_eq!(rails.rail_committed_voltage(LNB_1), None);
                        finish_off(&mut rails, LnbBackendApplyOutcome::Applied).unwrap();
                        assert_eq!(rails.rail_committed_voltage(LNB_1), Some(LnbVoltage::None));
                        assert_eq!(
                            rails.rail_committed_voltage(LNB_3),
                            Some(LnbVoltage::Voltage15V)
                        );
                        assert_eq!(rails.fixed_power_lnb(frontend), None);
                        assert_eq!(rails.runtime(LNB_1).unwrap().public_voltage_demand(), None);
                        assert!(rails.validate_diseqc(LNB_2).is_ok());
                    }
                }
            }
        }
    }

    #[test]
    fn stale_diseqc_receipt_after_registry_reset_cannot_change_new_rail_voltage() {
        let mut rails = LnbRailRegistry::default();
        assert!(rails.register_endpoint(LNB_1, key("rail")));
        let old = rails.prepare_diseqc(LNB_1).unwrap();
        rails.clear();
        assert!(rails.register_endpoint(LNB_1, key("rail")));
        assert!(rails.register_endpoint(LNB_2, key("rail")));
        request_15v(&mut rails, 2);
        let current = rails.prepare_diseqc(LNB_1).unwrap();
        let error = rails
            .finish_diseqc(LNB_1, old, LnbBackendApplyOutcome::Indeterminate)
            .unwrap_err();
        assert_eq!(error.failure().step, LnbFailureStep::ValidateState);
        assert_eq!(
            rails.runtime(LNB_1).unwrap().state(),
            LnbRuntimeState::Applying
        );
        assert!(rails.runtime(LNB_1).unwrap().last_failure().is_none());
        rails
            .finish_diseqc(LNB_1, current, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_eq!(
            rails.rail_committed_voltage(LNB_2),
            Some(LnbVoltage::Voltage15V)
        );
    }

    #[test]
    fn diseqc_completion_rejects_other_runtime_without_quarantine() {
        for expected in [
            LnbBackendApplyOutcome::Applied,
            LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
            LnbBackendApplyOutcome::Indeterminate,
        ] {
            let mut first = LnbRailRegistry::default();
            let mut second = LnbRailRegistry::default();
            for rails in [&mut first, &mut second] {
                assert!(rails.register_endpoint(LNB_1, key("rail")));
                request_15v(rails, 1);
            }
            let foreign = first.prepare_diseqc(LNB_1).unwrap();
            let own = second.prepare_diseqc(LNB_1).unwrap();
            let failure = second.finish_diseqc(LNB_1, foreign, expected).unwrap_err();
            assert_eq!(failure.failure().kind, LnbFailureKind::InvalidState);
            let LnbCompletionFailure::Rejected {
                failure,
                prepared: foreign,
                outcome,
            } = failure
            else {
                panic!("foreign DiSEqC must return completion");
            };
            assert_eq!(failure.step, LnbFailureStep::ValidateState);
            assert_eq!(outcome, expected);
            for rails in [&first, &second] {
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    LnbRuntimeState::Applying
                );
                assert!(rails.runtime(LNB_1).unwrap().last_failure().is_none());
            }
            let result = first.finish_diseqc(LNB_1, foreign, outcome);
            let (state, voltage) = match expected {
                LnbBackendApplyOutcome::Applied => {
                    result.unwrap();
                    (LnbRuntimeState::Open, Some(LnbVoltage::Voltage15V))
                }
                LnbBackendApplyOutcome::Rejected(kind) => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == kind && failure.step == LnbFailureStep::SendDiseqc));
                    (LnbRuntimeState::Open, Some(LnbVoltage::Voltage15V))
                }
                LnbBackendApplyOutcome::Indeterminate => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == LnbFailureKind::BackendApplyFailed && failure.step == LnbFailureStep::SendDiseqc));
                    (LnbRuntimeState::Quarantined, None)
                }
            };
            assert_eq!(first.runtime(LNB_1).unwrap().state(), state);
            assert_eq!(first.rail_committed_voltage(LNB_1), voltage);
            second
                .finish_diseqc(LNB_1, own, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert_eq!(
                second.runtime(LNB_1).unwrap().state(),
                LnbRuntimeState::Open
            );
            assert_eq!(
                second.rail_committed_voltage(LNB_1),
                Some(LnbVoltage::Voltage15V)
            );
        }
    }

    #[test]
    fn pending_electrical_change_blocks_competing_rail_prepare_and_new_demand() {
        let mut rails = shared_rail_registry_for_test();
        assert!(rails.register_endpoint(LNB_3, key("other")));
        let low = LnbElectricalState {
            voltage: LnbVoltage::Voltage11V,
            ..LnbElectricalState::safe()
        };
        let high = POWER_15V;
        let pending = rails.prepare_state_apply(LNB_1, low, true).unwrap();
        assert!(rails.prepare_state_apply(LNB_1, high, true).is_err());
        assert!(rails.prepare_state_apply(LNB_2, high, true).is_err());
        assert!(rails
            .prepare_close(LNB_2, LnbLifecycleReason::PublicClose)
            .is_err());
        assert!(rails
            .prepare_fixed_power_off(LNB_2, FrontendRuntimeId(2))
            .is_err());
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
            .is_err());
        assert_eq!(rails.fixed_power_lease_count(LNB_2), Some(0));
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(2)), None);
        assert_eq!(
            rails.runtime(LNB_1).unwrap().state(),
            LnbRuntimeState::Applying
        );
        assert!(rails.runtime(LNB_1).unwrap().last_failure().is_none());
        assert_eq!(rails.runtime(LNB_2).unwrap().state(), LnbRuntimeState::Open);
        assert!(rails.runtime(LNB_2).unwrap().last_failure().is_none());

        let other = rails.prepare_state_apply(LNB_3, high, true).unwrap();
        rails
            .finish_state_apply(LNB_3, other, LnbBackendApplyOutcome::Applied)
            .unwrap();
        rails
            .finish_state_apply(LNB_1, pending, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert!(rails.prepare_state_apply(LNB_2, high, true).is_err());
        let same = rails.prepare_state_apply(LNB_2, low, true).unwrap();
        rails
            .finish_state_apply(LNB_2, same, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_eq!(rails.rail_requested_voltage(LNB_2), LnbVoltage::Voltage11V);
    }

    #[test]
    fn fixed_power_release_counts_only_leases_on_same_rail() {
        let mut rails = shared_rail_registry_for_test();
        assert!(rails.register_endpoint(LNB_3, key("other")));
        assert!(!rails.rail_has_fixed_power_demand(LNB_1));
        assert!(!rails.rail_has_fixed_power_demand(LNB_3));
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(1), LNB_1)
            .unwrap()
            .is_new());
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
            .unwrap()
            .is_new());
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(3), LNB_3)
            .unwrap()
            .is_new());

        apply_internal_15v(&mut rails, 2);
        assert_eq!(rails.fixed_power_lease_count(LNB_1), Some(2));
        assert!(rails.rail_has_fixed_power_demand(LNB_1));
        assert!(rails.rail_has_fixed_power_demand(LNB_2));
        assert!(rails.rail_has_fixed_power_demand(LNB_3));
        assert!(!rails.rail_has_fixed_power_demand(LNB_4));
        assert!(rails
            .prepare_fixed_power_off(LNB_2, FrontendRuntimeId(2))
            .is_err());
        assert_eq!(
            rails
                .release_fixed_power_lease(FrontendRuntimeId(1))
                .unwrap(),
            FixedPowerLeaseRelease::Released
        );
        assert_eq!(rails.fixed_power_lease_count(LNB_2), Some(1));
        assert!(rails.rail_has_fixed_power_demand(LNB_1));
        assert_eq!(
            rails
                .release_fixed_power_lease(FrontendRuntimeId(2))
                .unwrap(),
            FixedPowerLeaseRelease::RequiresOff(LNB_2)
        );
        let off = rails
            .prepare_fixed_power_off(LNB_2, FrontendRuntimeId(2))
            .unwrap();
        rails
            .finish_state_apply(LNB_2, off, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_eq!(
            rails.runtime(LNB_2).unwrap().backend_committed_state(),
            LnbElectricalState::safe()
        );
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(3)), Some(LNB_3));
        assert!(!rails.rail_has_fixed_power_demand(LNB_1));
        assert!(!rails.rail_has_fixed_power_demand(LNB_2));
        assert!(rails.rail_has_fixed_power_demand(LNB_3));
    }

    #[test]
    fn logical_close_retains_peer_fixed_demand_until_completion() {
        let mut rails = shared_rail_registry_for_test();
        request_15v(&mut rails, 1);
        assert!(rails
            .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
            .unwrap()
            .is_new());
        let close = rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .unwrap();
        assert!(!close.requires_backend_io());
        assert!(rails
            .release_fixed_power_lease(FrontendRuntimeId(2))
            .is_err());
        assert_eq!(rails.fixed_power_lease_count(LNB_2), Some(1));
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(2)), Some(LNB_2));
        assert!(rails
            .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
            .is_err());
        assert!(rails
            .prepare_state_apply(LNB_2, LnbElectricalState::safe(), true)
            .is_err());
        rails
            .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_eq!(rails.rail_requested_voltage(LNB_2), LnbVoltage::Voltage15V);
        assert_eq!(
            rails
                .release_fixed_power_lease(FrontendRuntimeId(2))
                .unwrap(),
            FixedPowerLeaseRelease::RequiresOff(LNB_2)
        );
        let off = rails
            .prepare_fixed_power_off(LNB_2, FrontendRuntimeId(2))
            .unwrap();
        rails
            .finish_state_apply(LNB_2, off, LnbBackendApplyOutcome::Applied)
            .unwrap();
        assert_eq!(rails.fixed_power_lnb(FrontendRuntimeId(2)), None);
    }

    #[test]
    fn failed_owner_loss_requires_current_confirmed_off_on_its_own_rail() {
        let rejected = LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed);
        for (same_rail, verify_off, uncertain_again) in [
            (true, false, false),
            (false, true, false),
            (true, true, true),
            (true, true, false),
        ] {
            for first_reason in [
                LnbLifecycleReason::PublicClose,
                LnbLifecycleReason::OwnerLoss,
            ] {
                let mut rails = LnbRailRegistry::default();
                assert!(rails.register_endpoint(LNB_1, key("rail")));
                assert!(rails
                    .register_endpoint(LNB_2, if same_rail { key("rail") } else { key("other") }));
                let first = rails.prepare_close(LNB_1, first_reason).unwrap();
                assert!(first.requires_backend_io());
                assert!(matches!(
                    rails.finish_close(LNB_1, first, rejected),
                    Err(LnbCompletionFailure::Failed(_))
                ));
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    LnbRuntimeState::Failed
                );
                if verify_off {
                    let frontend = FrontendRuntimeId(2);
                    assert!(rails
                        .retain_fixed_power_lease(frontend, LNB_2)
                        .unwrap()
                        .is_new());
                    apply_internal_15v(&mut rails, LNB_2.0);
                    let off = rails.prepare_fixed_power_off(LNB_2, frontend).unwrap();
                    rails
                        .finish_state_apply(LNB_2, off, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    if uncertain_again {
                        let off = rails
                            .prepare_state_apply(LNB_2, LnbElectricalState::safe(), true)
                            .unwrap();
                        assert!(rails
                            .finish_state_apply(LNB_2, off, LnbBackendApplyOutcome::Indeterminate)
                            .is_err());
                    }
                }
                let reason = LnbLifecycleReason::OwnerLoss;
                let requires_io = !(same_rail && verify_off && !uncertain_again);
                assert_eq!(
                    rails.close_requires_backend_io(LNB_1, reason),
                    Ok(requires_io)
                );
                let close = rails.prepare_close(LNB_1, reason).unwrap();
                assert_eq!(close.requires_backend_io(), requires_io);
                rails
                    .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert_eq!(
                    rails.runtime(LNB_1).unwrap().state(),
                    LnbRuntimeState::Closed
                );
            }
        }
    }

    #[test]
    fn dropped_owner_loss_reuses_only_current_off_after_rejected_not_unknown_recovery() {
        let failure = LnbFailureKind::BackendApplyFailed;
        for outcome in [
            LnbBackendApplyOutcome::Rejected(failure),
            LnbBackendApplyOutcome::Indeterminate,
        ] {
            for (same_rail, verify_off, uncertain_again) in [
                (true, false, false),
                (false, true, false),
                (true, true, true),
                (true, true, false),
            ] {
                let mut rails = LnbRailRegistry::default();
                assert!(rails.register_endpoint(LNB_1, key("rail")));
                assert!(
                    rails.register_endpoint(LNB_2, key(if same_rail { "rail" } else { "other" }))
                );
                rails.record_drop_leak(LNB_1).unwrap();
                let reason = LnbLifecycleReason::OwnerLoss;
                let first = rails.prepare_close(LNB_1, reason).unwrap();
                assert!(first.requires_backend_io());
                let result = rails
                    .finish_close(LNB_1, first, outcome)
                    .unwrap_err()
                    .into_failure();
                assert_eq!(result.kind, failure);
                assert_eq!(result.step, LnbFailureStep::ApplyBackend);
                // 明示拒否で物理結果不明の隔離に変化しない。結果不明後の再拒否は元の隔離を保つ。
                let unknown = matches!(outcome, LnbBackendApplyOutcome::Indeterminate);
                let retry = rails.prepare_close(LNB_1, reason).unwrap();
                assert!(retry.requires_backend_io());
                assert!(rails
                    .finish_close(LNB_1, retry, LnbBackendApplyOutcome::Rejected(failure))
                    .is_err());
                assert_eq!(rails.runtime(LNB_1).unwrap().has_only_drop_leak(), !unknown);
                if verify_off {
                    let off = rails
                        .prepare_close(LNB_2, LnbLifecycleReason::PublicClose)
                        .unwrap();
                    rails
                        .finish_close(LNB_2, off, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    if uncertain_again {
                        rails.reopen(LNB_2).unwrap();
                        let off = rails
                            .prepare_close(LNB_2, LnbLifecycleReason::PublicClose)
                            .unwrap();
                        assert!(rails
                            .finish_close(LNB_2, off, LnbBackendApplyOutcome::Indeterminate)
                            .is_err());
                    }
                }
                let requires_io = unknown || !(same_rail && verify_off && !uncertain_again);
                assert_eq!(
                    rails.close_requires_backend_io(LNB_1, reason),
                    Ok(requires_io)
                );
                let close = rails.prepare_close(LNB_1, reason).unwrap();
                assert_eq!(close.requires_backend_io(), requires_io);
                rails
                    .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert!(rails.runtime(LNB_1).unwrap().has_released_drop_leak());
                assert!(rails.reopen(LNB_1).is_err());
            }
        }
    }

    #[test]
    fn dropped_fixed_off_rejection_preserves_drop_only_but_not_the_release() {
        let failure = LnbFailureKind::BackendApplyFailed;
        for first_outcome in [
            LnbBackendApplyOutcome::Rejected(failure),
            LnbBackendApplyOutcome::Indeterminate,
        ] {
            let mut rails = shared_rail_registry_for_test();
            let frontend = FrontendRuntimeId(1);
            assert!(rails
                .retain_fixed_power_lease(frontend, LNB_1)
                .unwrap()
                .is_new());
            apply_internal_15v(&mut rails, LNB_1.0);
            rails.record_drop_leak(LNB_1).unwrap();
            let off = rails.prepare_fixed_power_off(LNB_1, frontend).unwrap();
            let result = rails
                .finish_state_apply(LNB_1, off, first_outcome)
                .unwrap_err()
                .into_failure();
            assert_eq!(result.kind, failure);
            assert_eq!(result.step, LnbFailureStep::ApplyBackend);
            let unknown = matches!(first_outcome, LnbBackendApplyOutcome::Indeterminate);
            assert_eq!(rails.runtime(LNB_1).unwrap().has_only_drop_leak(), !unknown);
            assert_eq!(rails.fixed_power_lnb(frontend), Some(LNB_1));
            assert_eq!(
                rails.rail_committed_voltage(LNB_1),
                (!unknown).then_some(LnbVoltage::Voltage15V)
            );
            assert!(rails.other_endpoint_has_unreleased_quarantine(LNB_2));
            assert!(rails.prepare_diseqc(LNB_2).is_err());
            let retry = rails.prepare_fixed_power_off(LNB_1, frontend).unwrap();
            assert!(rails
                .finish_state_apply(LNB_1, retry, LnbBackendApplyOutcome::Rejected(failure))
                .is_err());
            assert_eq!(rails.runtime(LNB_1).unwrap().has_only_drop_leak(), !unknown);
            assert_eq!(rails.fixed_power_lnb(frontend), Some(LNB_1));
            let retry = rails.prepare_fixed_power_off(LNB_1, frontend).unwrap();
            rails
                .finish_state_apply(LNB_1, retry, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert!(rails.runtime(LNB_1).unwrap().has_released_drop_leak());
            assert_eq!(rails.fixed_power_lnb(frontend), None);
            assert_eq!(rails.rail_committed_voltage(LNB_1), Some(LnbVoltage::None));
            assert!(!rails.other_endpoint_has_unreleased_quarantine(LNB_2));
            let command = rails.prepare_diseqc(LNB_2).unwrap();
            rails
                .finish_diseqc(LNB_2, command, LnbBackendApplyOutcome::Applied)
                .unwrap();
        }
    }

    #[test]
    fn owner_loss_reuses_confirmed_last_fixed_off_only() {
        for (confirmed_off, public_15v) in [(false, false), (true, false), (true, true)] {
            let mut rails = LnbRailRegistry::default();
            assert!(rails.register_endpoint(LNB_1, key("rail")));
            if confirmed_off {
                let frontend = FrontendRuntimeId(1);
                assert!(rails
                    .retain_fixed_power_lease(frontend, LNB_1)
                    .unwrap()
                    .is_new());
                apply_internal_15v(&mut rails, 1);
                let off = rails.prepare_fixed_power_off(LNB_1, frontend).unwrap();
                rails
                    .finish_state_apply(LNB_1, off, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert_eq!(rails.fixed_power_lnb(frontend), None);
            }
            if public_15v {
                request_15v(&mut rails, 1);
            }
            let close = rails
                .prepare_close(LNB_1, LnbLifecycleReason::OwnerLoss)
                .unwrap();
            assert_eq!(close.requires_backend_io(), !confirmed_off || public_15v);
            assert_eq!(
                rails.rail_committed_voltage(LNB_1),
                (!close.requires_backend_io()).then_some(LnbVoltage::None)
            );
            rails
                .finish_close(LNB_1, close, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert_eq!(
                rails.runtime(LNB_1).unwrap().state(),
                LnbRuntimeState::Closed
            );
            assert_eq!(rails.rail_committed_voltage(LNB_1), Some(LnbVoltage::None));
        }
    }

    #[test]
    fn owner_loss_uses_shared_rail_off_after_either_endpoint_releases_last() {
        for (first, last, first_powered) in [
            (LNB_1, LNB_2, true),
            (LNB_2, LNB_1, true),
            (LNB_1, LNB_2, false),
            (LNB_2, LNB_1, false),
        ] {
            let mut rails = shared_rail_registry_for_test();
            for id in [first, last]
                .into_iter()
                .filter(|id| *id == last || first_powered)
            {
                assert!(rails
                    .retain_fixed_power_lease(FrontendRuntimeId(id.0), id)
                    .unwrap()
                    .is_new());
                apply_internal_15v(&mut rails, id.0);
            }
            assert_eq!(
                rails
                    .release_fixed_power_lease(FrontendRuntimeId(first.0))
                    .unwrap(),
                if first_powered {
                    FixedPowerLeaseRelease::Released
                } else {
                    FixedPowerLeaseRelease::Absent
                }
            );
            let off = rails
                .prepare_fixed_power_off(last, FrontendRuntimeId(last.0))
                .unwrap();
            rails
                .finish_state_apply(last, off, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert_eq!(rails.rail_committed_voltage(first), Some(LnbVoltage::None));
            assert_eq!(
                rails
                    .runtime(first)
                    .unwrap()
                    .backend_committed_state()
                    .voltage,
                if first_powered {
                    LnbVoltage::Voltage15V
                } else {
                    LnbVoltage::None
                }
            );
            let close = rails
                .prepare_close(first, LnbLifecycleReason::OwnerLoss)
                .unwrap();
            assert!(!close.requires_backend_io());
            rails
                .finish_close(first, close, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert_eq!(
                rails.runtime(first).unwrap().state(),
                LnbRuntimeState::Closed
            );
            assert_eq!(rails.rail_committed_voltage(last), Some(LnbVoltage::None));
        }
    }

    #[test]
    fn logical_close_rejects_indeterminate_without_consuming_ticket_or_peer_demand() {
        for voltage in [LnbVoltage::Voltage11V, LnbVoltage::Voltage15V] {
            for order in [[LNB_1, LNB_2], [LNB_2, LNB_1]] {
                for dropped in [false, true] {
                    let mut rails = LnbRailRegistry::default();
                    for id in order {
                        assert!(rails.register_endpoint(id, key("rail")));
                        request_voltage(&mut rails, id, voltage);
                    }
                    if dropped {
                        for id in order {
                            rails.record_drop_leak(id).unwrap();
                        }
                    }
                    let reason = if dropped {
                        LnbLifecycleReason::OwnerLoss
                    } else {
                        LnbLifecycleReason::PublicClose
                    };
                    let [first, last] = order;
                    let prepared = rails.prepare_close(first, reason).unwrap();
                    assert!(!prepared.requires_backend_io());
                    let generation = rails.runtime(first).unwrap().generation();
                    let failure_before = rails.runtime(first).unwrap().last_failure().cloned();
                    let Err(LnbCompletionFailure::Rejected {
                        failure,
                        prepared,
                        outcome,
                    }) = rails.finish_close(first, prepared, LnbBackendApplyOutcome::Indeterminate)
                    else {
                        panic!("論理closeは物理結果不明を受理してはならない");
                    };
                    assert_eq!(failure.kind, LnbFailureKind::InvalidState);
                    assert_eq!(failure.step, LnbFailureStep::ValidateState);
                    assert_eq!(outcome, LnbBackendApplyOutcome::Indeterminate);
                    let runtime = rails.runtime(first).unwrap();
                    assert_eq!(runtime.state(), LnbRuntimeState::Closing { logical: true });
                    assert_eq!(runtime.generation(), generation);
                    assert_eq!(runtime.last_failure(), failure_before.as_ref());
                    assert_eq!(runtime.public_voltage_demand(), Some(voltage));
                    assert_eq!(runtime.backend_committed_state().voltage, voltage);
                    assert_eq!(
                        rails.runtime(last).unwrap().public_voltage_demand(),
                        Some(voltage)
                    );
                    assert_eq!(rails.rail_committed_voltage(last), Some(voltage));

                    rails
                        .finish_close(first, prepared, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    assert!(!rails.runtime(first).unwrap().has_public_voltage_demand());
                    assert_eq!(rails.rail_committed_voltage(last), Some(voltage));

                    let physical = rails.prepare_close(last, reason).unwrap();
                    assert!(physical.requires_backend_io());
                    let Err(LnbCompletionFailure::Failed(failure)) =
                        rails.finish_close(last, physical, LnbBackendApplyOutcome::Indeterminate)
                    else {
                        panic!("物理OFFの結果不明は隔離を要する");
                    };
                    assert_eq!(failure.kind, LnbFailureKind::BackendApplyFailed);
                    assert_eq!(rails.rail_committed_voltage(last), None);
                    assert_eq!(
                        rails.runtime(last).unwrap().public_voltage_demand(),
                        Some(voltage)
                    );
                    let retry = rails.prepare_close(last, reason).unwrap();
                    assert!(retry.requires_backend_io());
                    rails
                        .finish_close(last, retry, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    assert_eq!(rails.rail_committed_voltage(last), Some(LnbVoltage::None));
                    for id in order {
                        let runtime = rails.runtime(id).unwrap();
                        assert!(!runtime.has_public_voltage_demand());
                        assert_eq!(
                            runtime.state(),
                            if dropped {
                                LnbRuntimeState::Quarantined
                            } else {
                                LnbRuntimeState::Closed
                            }
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn already_released_close_preserves_state_and_reports_every_outcome() {
        for (reason, dropped) in [
            (LnbLifecycleReason::PublicClose, false),
            (LnbLifecycleReason::OwnerLoss, false),
            (LnbLifecycleReason::OwnerLoss, true),
        ] {
            for peer_powered in [false, true] {
                let mut rails = shared_rail_registry_for_test();
                // Dropを記録する前には自分の給電需要も存在する。
                request_15v(&mut rails, LNB_1.0);
                if peer_powered {
                    request_15v(&mut rails, LNB_2.0);
                }
                if dropped {
                    rails.record_drop_leak(LNB_1).unwrap();
                }
                let first = rails.prepare_close(LNB_1, reason).unwrap();
                assert_eq!(first.requires_backend_io(), !peer_powered);
                rails
                    .finish_close(LNB_1, first, LnbBackendApplyOutcome::Applied)
                    .unwrap();

                let state_before = rails.runtime(LNB_1).unwrap().state();
                let failure_before = rails.runtime(LNB_1).unwrap().last_failure().cloned();
                let generation_before = rails.runtime(LNB_1).unwrap().generation();
                let power_before = rails.rail_committed_voltage(LNB_1);
                let peer_before = rails.runtime(LNB_2).unwrap().public_voltage_demand();

                assert_eq!(
                    state_before,
                    if dropped {
                        LnbRuntimeState::Quarantined
                    } else {
                        LnbRuntimeState::Closed
                    }
                );
                assert_eq!(
                    power_before,
                    Some(if peer_powered {
                        LnbVoltage::Voltage15V
                    } else {
                        LnbVoltage::None
                    })
                );
                let assert_unchanged = |rails: &LnbRailRegistry| {
                    let runtime = rails.runtime(LNB_1).unwrap();
                    assert_eq!(runtime.state(), state_before);
                    assert_eq!(runtime.last_failure(), failure_before.as_ref());
                    assert_eq!(runtime.generation(), generation_before);
                    assert_eq!(rails.rail_committed_voltage(LNB_1), power_before);
                    assert_eq!(
                        rails.runtime(LNB_2).unwrap().public_voltage_demand(),
                        peer_before
                    );
                    assert!(!runtime.has_public_voltage_demand());
                };

                for kind in [
                    LnbFailureKind::InvalidState,
                    LnbFailureKind::BackendApplyFailed,
                ] {
                    let repeated = rails.prepare_close(LNB_1, reason).unwrap();
                    assert!(!repeated.requires_backend_io());
                    let Err(LnbCompletionFailure::Failed(failure)) =
                        rails.finish_close(LNB_1, repeated, LnbBackendApplyOutcome::Rejected(kind))
                    else {
                        panic!("既解放の明示拒否を成功にしてはならない");
                    };
                    assert_eq!(failure.kind, kind);
                    assert_eq!(failure.step, LnbFailureStep::ValidateState);
                    assert_unchanged(&rails);
                }
                let repeated = rails.prepare_close(LNB_1, reason).unwrap();
                assert!(!repeated.requires_backend_io());
                let Err(LnbCompletionFailure::Rejected {
                    prepared, outcome, ..
                }) = rails.finish_close(LNB_1, repeated, LnbBackendApplyOutcome::Indeterminate)
                else {
                    panic!("I/Oなしの再closeは物理結果不明を受理してはならない");
                };
                assert_eq!(outcome, LnbBackendApplyOutcome::Indeterminate);
                assert_unchanged(&rails);
                rails
                    .finish_close(LNB_1, prepared, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert_unchanged(&rails);
            }
        }
    }

    #[test]
    fn shared_close_keeps_peer_demand_and_last_close_requires_safe_apply() {
        for fixed_power in [false, true] {
            let mut registry = shared_rail_registry_for_test();
            request_15v(&mut registry, 1);
            if fixed_power {
                assert!(registry
                    .retain_fixed_power_lease(FrontendRuntimeId(2), LNB_2)
                    .unwrap()
                    .is_new());
            } else {
                request_15v(&mut registry, 2);
            }
            let logical = registry
                .prepare_close(LNB_1, LnbLifecycleReason::PublicClose)
                .unwrap();
            assert!(!logical.requires_backend_io());
            registry
                .finish_close(LNB_1, logical, LnbBackendApplyOutcome::Applied)
                .unwrap();
            let closed = registry.runtime(LNB_1).unwrap();
            assert_eq!(closed.state(), LnbRuntimeState::Closed);
            assert_eq!(closed.registry_state(), LnbElectricalState::safe());
            assert_eq!(
                closed.backend_committed_state().voltage,
                LnbVoltage::Voltage15V
            );
            assert!(!closed.has_public_voltage_demand());
            assert_eq!(
                registry.rail_requested_voltage(LNB_2),
                LnbVoltage::Voltage15V
            );
            if fixed_power {
                assert_eq!(
                    registry
                        .release_fixed_power_lease(FrontendRuntimeId(2))
                        .unwrap(),
                    FixedPowerLeaseRelease::RequiresOff(LNB_2)
                );
                let off = registry
                    .prepare_fixed_power_off(LNB_2, FrontendRuntimeId(2))
                    .unwrap();
                registry
                    .finish_state_apply(LNB_2, off, LnbBackendApplyOutcome::Applied)
                    .unwrap();
            }
            let physical = registry
                .prepare_close(LNB_2, LnbLifecycleReason::PublicClose)
                .unwrap();
            assert!(physical.requires_backend_io());
            registry
                .finish_close(LNB_2, physical, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert_eq!(
                registry.runtime(LNB_2).unwrap().backend_committed_state(),
                LnbElectricalState::safe()
            );
        }
    }
}
