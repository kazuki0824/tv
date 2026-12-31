use maleicacid_tuner_hal2_common::FrontendRuntimeId;

use crate::runtime::{
    LnbBackendApplyOutcome, LnbBackendOps, LnbElectricalState, LnbOwnerIdentity, LnbRuntime,
    LnbRuntimeState,
};
use crate::{LnbCompletionFailure, LnbFailureKind, LnbFailureRecord, LnbFailureStep};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbApplyStep {
    ValidateState,
    AdvanceGeneration,
    ApplyBackend,
    CommitRegistry,
    CommitOpen,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LnbApplyOutcome {
    pub steps: Vec<LnbApplyStep>,
    pub result: Result<LnbElectricalState, LnbFailureRecord>,
}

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
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::{finish_lnb_state_apply, LnbBackendApplyOutcome, LnbRuntime, PreparedLnbStateApply};
/// fn borrowed(runtime: &mut LnbRuntime, ticket: &PreparedLnbStateApply) {
///     let _ = finish_lnb_state_apply(runtime, ticket, LnbBackendApplyOutcome::Applied);
/// }
/// ```
#[must_use = "準備済みLNB状態変更はbackend結果を正確に1件消費する必要があります"]
#[derive(Debug, Eq, PartialEq)]
pub struct PreparedLnbStateApply {
    owner_identity: LnbOwnerIdentity,
    lnb_id: i32,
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
                lnb_id: runtime.lnb_id(),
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

    pub const fn lnb_id(&self) -> i32 {
        self.lnb_id
    }

    pub const fn target_state(&self) -> LnbElectricalState {
        self.target_state
    }
}

pub fn prepare_lnb_state_apply(
    runtime: &mut LnbRuntime,
    target_state: LnbElectricalState,
) -> Result<PreparedLnbStateApply, LnbFailureRecord> {
    prepare_lnb_state_apply_with_origin(runtime, target_state, false)
}

/// 公開電圧要求の確定を既存の状態適用transactionへ接続する。
pub fn prepare_public_lnb_voltage_apply(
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
pub fn prepare_fixed_power_off_recovery(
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

pub fn finish_lnb_state_apply(
    runtime: &mut LnbRuntime,
    prepared: PreparedLnbStateApply,
    backend_result: LnbBackendApplyOutcome,
) -> Result<LnbElectricalState, LnbCompletionFailure<PreparedLnbStateApply>> {
    if !prepared.matches_runtime(runtime) {
        return Err(LnbCompletionFailure::Rejected {
            failure: LnbFailureRecord {
                lnb_id: runtime.lnb_id(),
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

#[derive(Debug, Default)]
pub(crate) struct LnbApplyTxn {
    steps: Vec<LnbApplyStep>,
}

impl LnbApplyTxn {
    pub(crate) fn new() -> Self {
        Self { steps: Vec::new() }
    }
    fn record_step(&mut self, step: LnbApplyStep) {
        self.steps.push(step);
    }

    pub(crate) fn apply<B: LnbBackendOps>(
        self,
        runtime: &mut LnbRuntime,
        backend: &mut B,
        target_state: LnbElectricalState,
    ) -> LnbApplyOutcome {
        let next_generation = match runtime.checked_next_generation() {
            Ok(next) => next,
            Err(_) => {
                let record = runtime.quarantine_generation_overflow();
                return LnbApplyOutcome {
                    steps: vec![LnbApplyStep::AdvanceGeneration],
                    result: Err(record),
                };
            }
        };
        self.apply_with_generation(runtime, backend, target_state, next_generation)
    }

    pub(crate) fn apply_with_generation<B: LnbBackendOps>(
        mut self,
        runtime: &mut LnbRuntime,
        backend: &mut B,
        target_state: LnbElectricalState,
        next_generation: u64,
    ) -> LnbApplyOutcome {
        self.record_step(LnbApplyStep::ValidateState);
        let prepared = match PreparedLnbStateApply::begin_with_generation(
            runtime,
            target_state,
            next_generation,
            false,
        ) {
            Ok(prepared) => prepared,
            Err(record) => {
                return LnbApplyOutcome {
                    steps: self.steps,
                    result: Err(record),
                };
            }
        };
        self.record_step(LnbApplyStep::AdvanceGeneration);

        self.record_step(LnbApplyStep::ApplyBackend);
        let backend_result = backend.apply_lnb_state(runtime.lnb_id(), target_state);
        if backend_result != LnbBackendApplyOutcome::Applied {
            return LnbApplyOutcome {
                steps: self.steps,
                result: finish_lnb_state_apply(runtime, prepared, backend_result)
                    .map_err(LnbCompletionFailure::into_failure),
            };
        }

        self.record_step(LnbApplyStep::CommitRegistry);
        if let Err(record) = finish_lnb_state_apply(runtime, prepared, backend_result) {
            return LnbApplyOutcome {
                steps: self.steps,
                result: Err(record.into_failure()),
            };
        }

        self.record_step(LnbApplyStep::CommitOpen);
        LnbApplyOutcome {
            steps: self.steps,
            result: Ok(target_state),
        }
    }
}

pub fn apply_lnb_state_with_txn<B: LnbBackendOps>(
    runtime: &mut LnbRuntime,
    backend: &mut B,
    target_state: LnbElectricalState,
) -> LnbApplyOutcome {
    LnbApplyTxn::new().apply(runtime, backend, target_state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{LnbTone, LnbVoltage};

    struct TestBackend {
        fail: bool,
        applied: Vec<LnbElectricalState>,
    }
    impl TestBackend {
        fn new() -> Self {
            Self {
                fail: false,
                applied: Vec::new(),
            }
        }
    }
    impl LnbBackendOps for TestBackend {
        fn apply_lnb_state(
            &mut self,
            _lnb_id: i32,
            state: LnbElectricalState,
        ) -> LnbBackendApplyOutcome {
            if self.fail {
                return LnbBackendApplyOutcome::Indeterminate;
            }
            self.applied.push(state);
            LnbBackendApplyOutcome::Applied
        }
        fn send_diseqc_message(
            &mut self,
            _lnb_id: i32,
            _message: &crate::runtime::LnbDiseqcMessage,
        ) -> LnbBackendApplyOutcome {
            LnbBackendApplyOutcome::Rejected(LnbFailureKind::DiseqcUnsupported)
        }
    }

    #[test]
    fn previously_applied_public_voltage_is_preserved_on_rejection_but_not_proven_by_indeterminate_result(
    ) {
        use crate::runtime::LnbVoltage;
        for outcome in [
            LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
            LnbBackendApplyOutcome::Indeterminate,
        ] {
            let mut runtime = LnbRuntime::new(1);
            let target = LnbElectricalState {
                voltage: LnbVoltage::Voltage15V,
                ..LnbElectricalState::safe()
            };
            let prepared = prepare_public_lnb_voltage_apply(&mut runtime, target).unwrap();
            finish_lnb_state_apply(&mut runtime, prepared, LnbBackendApplyOutcome::Applied)
                .unwrap();
            assert!(runtime.has_confirmed_public_voltage());
            let prepared =
                prepare_public_lnb_voltage_apply(&mut runtime, LnbElectricalState::safe()).unwrap();
            assert!(finish_lnb_state_apply(&mut runtime, prepared, outcome).is_err());
            assert_eq!(
                runtime.has_confirmed_public_voltage(),
                matches!(outcome, LnbBackendApplyOutcome::Rejected(_))
            );
        }
    }

    #[test]
    fn internal_apply_preserves_own_public_voltage_demand() {
        for (requested, target, allowed) in [
            (LnbVoltage::Voltage11V, LnbVoltage::Voltage15V, false),
            (LnbVoltage::Voltage15V, LnbVoltage::None, false),
            (LnbVoltage::Voltage15V, LnbVoltage::Voltage15V, true),
            (LnbVoltage::Voltage11V, LnbVoltage::Voltage11V, true),
            (LnbVoltage::None, LnbVoltage::Voltage15V, true),
        ] {
            for split in [false, true] {
                let mut runtime = LnbRuntime::new(1);
                let mut backend = TestBackend::new();
                let public = LnbElectricalState {
                    voltage: requested,
                    ..LnbElectricalState::safe()
                };
                let candidate = LnbElectricalState {
                    voltage: target,
                    ..LnbElectricalState::safe()
                };
                let prepared = prepare_public_lnb_voltage_apply(&mut runtime, public).unwrap();
                finish_lnb_state_apply(&mut runtime, prepared, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                let result = if split {
                    prepare_lnb_state_apply(&mut runtime, candidate).and_then(|prepared| {
                        let outcome = backend.apply_lnb_state(1, candidate);
                        finish_lnb_state_apply(&mut runtime, prepared, outcome)
                            .map_err(LnbCompletionFailure::into_failure)
                    })
                } else {
                    apply_lnb_state_with_txn(&mut runtime, &mut backend, candidate).result
                };
                if allowed {
                    assert_eq!(result, Ok(candidate));
                    assert_eq!(backend.applied, vec![candidate]);
                    assert_eq!(runtime.generation(), 2);
                } else {
                    assert_eq!(result.unwrap_err().kind, LnbFailureKind::InvalidState);
                    assert!(backend.applied.is_empty());
                    assert_eq!(runtime.generation(), 1);
                }
                let expected = if allowed { candidate } else { public };
                assert_eq!(runtime.registry_state(), expected);
                assert_eq!(runtime.backend_committed_state(), expected);
                assert_eq!(
                    runtime.public_voltage_demand(),
                    (requested != LnbVoltage::None).then_some(requested)
                );
                assert_eq!(runtime.state(), LnbRuntimeState::Open);
                assert!(runtime.last_failure().is_none());
            }
        }
    }

    #[test]
    fn apply_commits_backend_and_registry_together() {
        let mut runtime = LnbRuntime::new(1);
        let mut backend = TestBackend::new();
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage11V,
            tone: LnbTone::On,
            satellite_position: Some(3),
        };
        let outcome = LnbApplyTxn::new().apply(&mut runtime, &mut backend, target);
        assert_eq!(outcome.result, Ok(target));
        assert_eq!(backend.applied, vec![target]);
        assert_eq!(runtime.registry_state(), target);
        assert_eq!(runtime.backend_committed_state(), target);
    }

    #[test]
    fn backend_success_has_an_infallible_final_commit() {
        let mut runtime = LnbRuntime::new(1);
        let mut backend = TestBackend::new();
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            tone: LnbTone::Off,
            satellite_position: None,
        };
        let outcome = LnbApplyTxn::new().apply(&mut runtime, &mut backend, target);
        assert_eq!(outcome.result, Ok(target));
        assert_eq!(runtime.state(), crate::runtime::LnbRuntimeState::Open);
        assert_eq!(runtime.registry_state(), target);
        assert_eq!(runtime.backend_committed_state(), target);
        assert_eq!(runtime.generation(), 1);
    }

    #[test]
    fn rejected_second_prepare_preserves_first_apply() {
        let mut runtime = LnbRuntime::new(1);
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        };
        let pending = prepare_lnb_state_apply(&mut runtime, target).unwrap();
        let error = prepare_public_lnb_voltage_apply(&mut runtime, target).unwrap_err();
        assert_eq!(error.kind, LnbFailureKind::InvalidState);
        assert_eq!(runtime.state(), LnbRuntimeState::Applying);
        assert!(runtime.last_failure().is_none());
        assert_eq!(
            finish_lnb_state_apply(&mut runtime, pending, LnbBackendApplyOutcome::Applied).unwrap(),
            target
        );
    }

    #[test]
    fn standalone_completion_returns_foreign_standalone_or_rail_receipt_to_issuer() {
        use crate::LnbRailRegistry;
        use maleicacid_tuner_hal2_common::LnbRuntimeId;
        let id = LnbRuntimeId(1);
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        };
        for expected in [
            LnbBackendApplyOutcome::Applied,
            LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
            LnbBackendApplyOutcome::Indeterminate,
        ] {
            let mut a = LnbRuntime::new(id.0);
            let mut b = LnbRuntime::new(id.0);
            let a_ticket = prepare_lnb_state_apply(&mut a, target).unwrap();
            let b_ticket = prepare_lnb_state_apply(&mut b, target).unwrap();
            let failure = finish_lnb_state_apply(&mut b, a_ticket, expected).unwrap_err();
            assert_eq!(failure.failure().kind, LnbFailureKind::InvalidState);
            let LnbCompletionFailure::Rejected {
                failure,
                prepared,
                outcome,
            } = failure
            else {
                panic!("foreign standalone ticket must be returned")
            };
            assert_eq!(failure.step, LnbFailureStep::ValidateState);
            assert_eq!(outcome, expected);
            assert_eq!(a.state(), LnbRuntimeState::Applying);
            assert_eq!(b.state(), LnbRuntimeState::Applying);
            assert_eq!(b.generation(), 0);
            let result = finish_lnb_state_apply(&mut a, prepared, outcome);
            let (expected_state, expected_electrical) = match expected {
                LnbBackendApplyOutcome::Applied => {
                    assert_eq!(result.unwrap(), target);
                    (LnbRuntimeState::Open, target)
                }
                LnbBackendApplyOutcome::Rejected(kind) => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == kind && failure.step == LnbFailureStep::ApplyBackend));
                    (LnbRuntimeState::Open, LnbElectricalState::safe())
                }
                LnbBackendApplyOutcome::Indeterminate => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == LnbFailureKind::BackendApplyFailed && failure.step == LnbFailureStep::ApplyBackend));
                    (LnbRuntimeState::Quarantined, LnbElectricalState::safe())
                }
            };
            assert_eq!(a.state(), expected_state);
            assert_eq!(a.registry_state(), expected_electrical);
            assert_eq!(a.backend_committed_state(), expected_electrical);

            let mut rail = LnbRailRegistry::default();
            assert!(rail.register_endpoint(
                id,
                maleicacid_tuner_hal2_common::LnbPhysicalRailKey::new(
                    maleicacid_tuner_hal2_common::FrontendBackendKind::LinuxDvb,
                    "rail".into()
                )
                .unwrap()
            ));
            let rail_ticket = rail.prepare_state_apply(id, target, true).unwrap();
            let LnbCompletionFailure::Rejected {
                failure,
                prepared,
                outcome,
            } = finish_lnb_state_apply(&mut b, rail_ticket, expected).unwrap_err()
            else {
                panic!("foreign rail ticket must be returned")
            };
            assert_eq!(failure.step, LnbFailureStep::ValidateState);
            assert_eq!(outcome, expected);
            assert_eq!(b.state(), LnbRuntimeState::Applying);
            assert_eq!(b.generation(), 0);
            let result = rail.finish_state_apply(id, prepared, outcome);
            match expected {
                LnbBackendApplyOutcome::Applied => assert_eq!(result.unwrap(), target),
                LnbBackendApplyOutcome::Rejected(kind) => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == kind && failure.step == LnbFailureStep::ApplyBackend))
                }
                LnbBackendApplyOutcome::Indeterminate => {
                    assert!(matches!(result, Err(LnbCompletionFailure::Failed(failure))
                        if failure.kind == LnbFailureKind::BackendApplyFailed && failure.step == LnbFailureStep::ApplyBackend))
                }
            }
            assert_eq!(rail.runtime(id).unwrap().state(), expected_state);
            assert_eq!(
                rail.runtime(id).unwrap().backend_committed_state(),
                expected_electrical
            );
            assert_eq!(
                rail.rail_committed_voltage(id),
                match expected {
                    LnbBackendApplyOutcome::Indeterminate => None,
                    _ => Some(expected_electrical.voltage),
                }
            );
            assert_eq!(
                finish_lnb_state_apply(&mut b, b_ticket, LnbBackendApplyOutcome::Applied).unwrap(),
                target
            );
        }
    }

    #[test]
    fn explicit_backend_rejection_restores_open_with_registry_unchanged() {
        let mut runtime = LnbRuntime::new(1);
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            tone: LnbTone::Off,
            satellite_position: None,
        };
        let prepared = prepare_lnb_state_apply(&mut runtime, target).unwrap();

        let result = finish_lnb_state_apply(
            &mut runtime,
            prepared,
            LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
        );

        assert!(result.is_err());
        assert_eq!(runtime.state(), LnbRuntimeState::Open);
        assert_eq!(runtime.registry_state(), LnbElectricalState::safe());
        assert_eq!(
            runtime.backend_committed_state(),
            LnbElectricalState::safe()
        );
        assert_eq!(runtime.generation(), 0);
    }

    #[test]
    fn indeterminate_backend_result_quarantines_without_committing_candidate() {
        let mut runtime = LnbRuntime::new(1);
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            tone: LnbTone::Off,
            satellite_position: None,
        };
        let prepared = prepare_lnb_state_apply(&mut runtime, target).unwrap();

        let result = finish_lnb_state_apply(
            &mut runtime,
            prepared,
            LnbBackendApplyOutcome::Indeterminate,
        );

        assert!(result.is_err());
        assert_eq!(runtime.state(), LnbRuntimeState::Quarantined);
        assert_eq!(runtime.registry_state(), LnbElectricalState::safe());
        assert_eq!(runtime.generation(), 0);
    }
}
