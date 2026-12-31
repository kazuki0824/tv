use maleicacid_tuner_hal2_common::{FrontendRuntimeId, LnbRuntimeId};

use crate::runtime::{
    LnbBackendApplyOutcome, LnbElectricalState, LnbOwnerIdentity, LnbRuntime, LnbRuntimeState,
};
use crate::{LnbCompletionFailure, LnbFailureKind, LnbFailureRecord, LnbFailureStep};

/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::PreparedLnbStateApply;
/// fn forge(ticket: PreparedLnbStateApply) {
///     let _ = PreparedLnbStateApply { target_state: maleicacid_tuner_hal2_lnb::LnbElectricalState::safe(), ..ticket };
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_lnb::{PreparedLnbStateApply, LnbElectricalState};
/// fn alter(mut ticket: PreparedLnbStateApply) {
///     ticket.target_state = LnbElectricalState::safe();
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::PreparedLnbStateApply;
/// fn duplicate(ticket: PreparedLnbStateApply) {
///     let _ = ticket.clone();
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbRailRegistry, PreparedLnbStateApply};
/// fn borrowed(registry: &mut LnbRailRegistry, ticket: &PreparedLnbStateApply) {
///     let _ = registry.finish_state_apply(maleicacid_tuner_hal2_common::LnbRuntimeId(1), ticket, LnbBackendApplyOutcome::Applied);
/// }
/// ```
#[must_use = "準備済みLNB状態変更はbackend結果を正確に1件消費する必要があります"]
#[derive(Debug, Eq, PartialEq)]
pub struct PreparedLnbStateApply {
    owner_identity: LnbOwnerIdentity,
    lnb_id: LnbRuntimeId,
    expected_generation: u64,
    next_generation: u64,
    target_state: LnbElectricalState,
    public_voltage: bool,
    recovery: Option<LnbFailureRecord>,
    fixed_release: Option<(FrontendRuntimeId, LnbOwnerIdentity)>,
}

impl PreparedLnbStateApply {
    fn begin_with_generation(
        runtime: &mut LnbRuntime,
        target_state: LnbElectricalState,
        next_generation: u64,
        public_voltage: bool,
    ) -> Result<Self, LnbFailureRecord> {
        if !public_voltage
            && runtime
                .public_voltage_demand()
                .is_some_and(|voltage| voltage != target_state.voltage)
        {
            return Err(LnbFailureRecord {
                lnb_id: runtime.lnb_id().0,
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::ValidateState,
            });
        }
        runtime.begin_apply()?;
        if next_generation <= runtime.generation() {
            return Err(runtime.quarantine_generation_overflow());
        }
        Ok(Self {
            owner_identity: runtime.owner_identity().clone(),
            lnb_id: runtime.lnb_id(),
            expected_generation: runtime.generation(),
            next_generation,
            target_state,
            public_voltage,
            recovery: None,
            fixed_release: None,
        })
    }

    pub(crate) fn bind_fixed_release(
        &mut self,
        frontend_id: FrontendRuntimeId,
        owner_identity: LnbOwnerIdentity,
    ) {
        self.fixed_release = Some((frontend_id, owner_identity));
    }

    pub(crate) fn fixed_release(&self) -> Option<&(FrontendRuntimeId, LnbOwnerIdentity)> {
        self.fixed_release.as_ref()
    }

    pub(crate) fn matches_runtime(&self, runtime: &LnbRuntime) -> bool {
        runtime.owner_identity() == &self.owner_identity
            && runtime.lnb_id() == self.lnb_id
            && runtime.generation() == self.expected_generation
            && runtime.state()
                == if self.recovery.is_some() {
                    LnbRuntimeState::RecoveringFixedPowerOff
                } else {
                    LnbRuntimeState::Applying
                }
    }

    pub const fn lnb_id(&self) -> LnbRuntimeId {
        self.lnb_id
    }

    pub const fn target_state(&self) -> LnbElectricalState {
        self.target_state
    }
}

pub(crate) fn prepare_lnb_state_apply(
    runtime: &mut LnbRuntime,
    target_state: LnbElectricalState,
) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
    prepare_lnb_state_apply_with_origin(runtime, target_state, false)
}

/// 公開電圧要求の確定を既存の状態適用transactionへ接続する。
pub(crate) fn prepare_public_lnb_voltage_apply(
    runtime: &mut LnbRuntime,
    target_state: LnbElectricalState,
) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
    prepare_lnb_state_apply_with_origin(runtime, target_state, true)
}

fn prepare_lnb_state_apply_with_origin(
    runtime: &mut LnbRuntime,
    target_state: LnbElectricalState,
    public_voltage: bool,
) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
    let next_generation = match runtime.checked_next_generation() {
        Ok(next) => next,
        Err(_) => return Err(runtime.quarantine_generation_overflow()),
    };
    PreparedLnbStateApply::begin_with_generation(
        runtime,
        target_state,
        next_generation,
        public_voltage,
    )
}

/// 固定給電の後片付けに限り、結果不明の適用を安全状態へ復帰させる。
pub(crate) fn prepare_fixed_power_off_recovery(
    runtime: &mut LnbRuntime,
) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
    let next_generation = runtime.checked_next_generation()?;
    let recovery = runtime.begin_fixed_power_off_recovery()?;
    Ok(PreparedLnbStateApply {
        owner_identity: runtime.owner_identity().clone(),
        lnb_id: runtime.lnb_id(),
        expected_generation: runtime.generation(),
        next_generation,
        target_state: LnbElectricalState::safe(),
        public_voltage: false,
        recovery: Some(recovery),
        fixed_release: None,
    })
}

pub(crate) fn finish_lnb_state_apply(
    runtime: &mut LnbRuntime,
    prepared: PreparedLnbStateApply,
    backend_result: LnbBackendApplyOutcome,
) -> Result<LnbElectricalState, LnbCompletionFailure<PreparedLnbStateApply>> {
    if !prepared.matches_runtime(runtime) {
        return Err(LnbCompletionFailure::Rejected {
            failure: LnbFailureRecord {
                lnb_id: runtime.lnb_id().0,
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::ValidateState,
            },
            prepared,
            outcome: backend_result,
        });
    }
    if let Some(original) = prepared.recovery {
        if let Some(failure) = runtime.record_recovery_failure(original, backend_result) {
            return Err(LnbCompletionFailure::Failed(failure));
        }
    }
    match backend_result {
        LnbBackendApplyOutcome::Applied => {}
        LnbBackendApplyOutcome::Rejected(kind) => {
            return Err(LnbCompletionFailure::Failed(
                runtime.abort_rejected_apply(kind, LnbFailureStep::ApplyBackend),
            ));
        }
        LnbBackendApplyOutcome::Indeterminate => {
            return Err(LnbCompletionFailure::Failed(
                runtime.quarantine_indeterminate_backend(LnbFailureStep::ApplyBackend),
            ));
        }
    }
    runtime.commit_successful_apply(
        prepared.target_state,
        prepared.next_generation,
        prepared.public_voltage,
    );
    Ok(prepared.target_state)
}
