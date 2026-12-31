use crate::runtime::{
    LnbBackendApplyOutcome, LnbBackendOps, LnbElectricalState, LnbOwnerIdentity, LnbRuntime,
    LnbRuntimeState,
};
use crate::{LnbFailureKind, LnbFailureRecord, LnbFailureStep};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbLifecycleStep {
    MarkClosing,
    BuildSafeState,
    ApplySafeState,
    CommitRegistry,
    ClearRuntimeCallbackState,
    CommitClosed,
    RecordDropLeak,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbLifecycleReason {
    PublicClose,
    OwnerLoss,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbLifecycleOutcomeReason {
    PublicClose,
    OwnerLoss,
    DropLeak,
}

impl From<LnbLifecycleReason> for LnbLifecycleOutcomeReason {
    fn from(reason: LnbLifecycleReason) -> Self {
        match reason {
            LnbLifecycleReason::PublicClose => Self::PublicClose,
            LnbLifecycleReason::OwnerLoss => Self::OwnerLoss,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LnbLifecycleOutcome {
    pub reason: LnbLifecycleOutcomeReason,
    pub steps: Vec<LnbLifecycleStep>,
    pub result: Result<(), LnbFailureRecord>,
}

/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::PreparedLnbClose;
/// fn forge(ticket: PreparedLnbClose) {
///     let _ = PreparedLnbClose { logical_close: true, ..ticket };
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_lnb::PreparedLnbClose;
/// fn alter(mut ticket: PreparedLnbClose) {
///     ticket.logical_close = true;
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::PreparedLnbClose;
/// fn duplicate(ticket: PreparedLnbClose) {
///     let _ = ticket.clone();
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbRailRegistry, PreparedLnbClose};
/// fn borrowed(registry: &mut LnbRailRegistry, ticket: &PreparedLnbClose) {
///     let _ = registry.finish_close(maleicacid_tuner_hal2_common::LnbRuntimeId(1), ticket, LnbBackendApplyOutcome::Applied);
/// }
/// ```
#[must_use = "準備済みLNB closeはbackend結果を正確に1件消費する必要があります"]
#[derive(Debug, Eq, PartialEq)]
pub struct PreparedLnbClose {
    owner_identity: LnbOwnerIdentity,
    lnb_id: i32,
    expected_generation: u64,
    already_released: bool,
    recovery: Option<LnbFailureRecord>,
    reason: LnbLifecycleReason,
    logical_close: bool,
}

impl PreparedLnbClose {
    pub(crate) fn matches_runtime(&self, runtime: &LnbRuntime) -> bool {
        runtime.owner_identity() == &self.owner_identity
            && runtime.lnb_id() == self.lnb_id
            && runtime.generation() == self.expected_generation
            && if self.already_released {
                runtime.state() == LnbRuntimeState::Closed || runtime.has_released_drop_leak()
            } else {
                runtime.state()
                    == (LnbRuntimeState::Closing {
                        logical: self.logical_close,
                    })
            }
    }

    pub const fn lnb_id(&self) -> i32 {
        self.lnb_id
    }

    pub(crate) const fn reason(&self) -> LnbLifecycleReason {
        self.reason
    }

    pub(crate) const fn is_logical_close(&self) -> bool {
        !self.already_released && self.logical_close
    }

    pub const fn requires_backend_io(&self) -> bool {
        !self.already_released && !self.logical_close
    }
}

pub(crate) fn prepare_lnb_close(
    runtime: &mut LnbRuntime,
    reason: LnbLifecycleReason,
) -> Result<PreparedLnbClose, LnbFailureRecord> {
    let released_drop_cleanup = reason == LnbLifecycleReason::OwnerLoss
        && runtime.has_released_drop_leak()
        && runtime.last_committed_backend_state_is_safe();
    prepare_lnb_close_with_shared_rail(runtime, reason, false, released_drop_cleanup)
}

/// レール所有者が他endpointの需要と自endpointの固定給電解放を確認したclose。
pub(crate) fn prepare_lnb_close_for_rail(
    runtime: &mut LnbRuntime,
    reason: LnbLifecycleReason,
    logical_close: bool,
) -> Result<PreparedLnbClose, LnbFailureRecord> {
    // レールの確定値・他需要を確認した論理closeの場合だけ既解放として扱う。
    let released_drop_cleanup = logical_close
        && reason == LnbLifecycleReason::OwnerLoss
        && runtime.has_released_drop_leak();
    prepare_lnb_close_with_shared_rail(runtime, reason, logical_close, released_drop_cleanup)
}

fn prepare_lnb_close_with_shared_rail(
    runtime: &mut LnbRuntime,
    reason: LnbLifecycleReason,
    logical_close: bool,
    released_drop_cleanup: bool,
) -> Result<PreparedLnbClose, LnbFailureRecord> {
    if logical_close
        && runtime.state() == LnbRuntimeState::Quarantined
        && !(reason == LnbLifecycleReason::OwnerLoss && runtime.has_only_drop_leak())
    {
        return Err(LnbFailureRecord {
            lnb_id: runtime.lnb_id(),
            kind: LnbFailureKind::InvalidState,
            step: LnbFailureStep::ValidateState,
        });
    }
    let recovery = runtime.begin_close(reason, released_drop_cleanup, logical_close)?;
    Ok(PreparedLnbClose {
        owner_identity: runtime.owner_identity().clone(),
        lnb_id: runtime.lnb_id(),
        expected_generation: runtime.generation(),
        already_released: runtime.state() == LnbRuntimeState::Closed || released_drop_cleanup,
        recovery,
        reason,
        logical_close,
    })
}

pub(crate) fn finish_lnb_close(
    runtime: &mut LnbRuntime,
    prepared: PreparedLnbClose,
    backend_result: LnbBackendApplyOutcome,
) -> Result<(), LnbFailureRecord> {
    if !prepared.matches_runtime(runtime) {
        return Err(LnbFailureRecord {
            lnb_id: runtime.lnb_id(),
            kind: LnbFailureKind::InvalidState,
            step: LnbFailureStep::ValidateState,
        });
    }
    if prepared.already_released {
        // 既解放のcloseは冪等だが、実行先の明示拒否を成功へ変換しない。
        return match backend_result {
            LnbBackendApplyOutcome::Applied => Ok(()),
            LnbBackendApplyOutcome::Rejected(kind) => Err(LnbFailureRecord {
                lnb_id: runtime.lnb_id(),
                kind,
                step: LnbFailureStep::ValidateState,
            }),
            LnbBackendApplyOutcome::Indeterminate => Err(LnbFailureRecord {
                lnb_id: runtime.lnb_id(),
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::ValidateState,
            }),
        };
    }
    if let Some(original) = prepared.recovery {
        if let Some(failure) = runtime.record_recovery_failure(original, backend_result) {
            return Err(failure);
        }
    }
    match backend_result {
        LnbBackendApplyOutcome::Applied => {}
        LnbBackendApplyOutcome::Rejected(kind) => {
            return Err(runtime.record_failure(kind, LnbFailureStep::ApplyBackend));
        }
        LnbBackendApplyOutcome::Indeterminate => {
            return Err(runtime.quarantine_indeterminate_backend(LnbFailureStep::ApplyBackend));
        }
    }
    if prepared.logical_close {
        runtime.commit_logical_close();
    } else {
        runtime.commit_successful_close();
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct LnbLifecycleTxn {
    steps: Vec<LnbLifecycleStep>,
}

impl LnbLifecycleTxn {
    fn new() -> Self {
        Self { steps: Vec::new() }
    }
    fn record_step(&mut self, step: LnbLifecycleStep) {
        self.steps.push(step);
    }

    fn close<B: LnbBackendOps>(
        mut self,
        runtime: &mut LnbRuntime,
        backend: &mut B,
        reason: LnbLifecycleReason,
    ) -> LnbLifecycleOutcome {
        let outcome_reason = LnbLifecycleOutcomeReason::from(reason);

        self.record_step(LnbLifecycleStep::MarkClosing);
        let prepared = match prepare_lnb_close(runtime, reason) {
            Ok(prepared) => prepared,
            Err(record) => {
                return LnbLifecycleOutcome {
                    reason: outcome_reason,
                    steps: self.steps,
                    result: Err(record),
                };
            }
        };
        if !prepared.requires_backend_io() {
            return LnbLifecycleOutcome {
                reason: outcome_reason,
                steps: self.steps,
                result: Ok(()),
            };
        }

        self.record_step(LnbLifecycleStep::BuildSafeState);
        let safe = LnbElectricalState::safe();

        self.record_step(LnbLifecycleStep::ApplySafeState);
        let backend_result = backend.apply_lnb_state(runtime.lnb_id(), safe);
        if backend_result != LnbBackendApplyOutcome::Applied {
            return LnbLifecycleOutcome {
                reason: outcome_reason,
                steps: self.steps,
                result: finish_lnb_close(runtime, prepared, backend_result),
            };
        }

        self.record_step(LnbLifecycleStep::CommitRegistry);
        if let Err(record) = finish_lnb_close(runtime, prepared, backend_result) {
            return LnbLifecycleOutcome {
                reason: outcome_reason,
                steps: self.steps,
                result: Err(record),
            };
        }

        self.record_step(LnbLifecycleStep::ClearRuntimeCallbackState);
        if runtime.state() == LnbRuntimeState::Closed {
            self.record_step(LnbLifecycleStep::CommitClosed);
        }
        LnbLifecycleOutcome {
            reason: outcome_reason,
            steps: self.steps,
            result: Ok(()),
        }
    }
}

pub fn close_lnb_lifecycle<B: LnbBackendOps>(
    runtime: &mut LnbRuntime,
    backend: &mut B,
    reason: LnbLifecycleReason,
) -> LnbLifecycleOutcome {
    LnbLifecycleTxn::new().close(runtime, backend, reason)
}

pub fn record_lnb_drop_leak_lifecycle(runtime: &mut LnbRuntime) -> LnbLifecycleOutcome {
    let mut txn = LnbLifecycleTxn::new();
    txn.record_step(LnbLifecycleStep::RecordDropLeak);
    let result = runtime
        .record_unclosed_drop()
        .and_then(|record| match record {
            Some(record) => Err(record),
            None => Ok(()),
        });
    LnbLifecycleOutcome {
        reason: LnbLifecycleOutcomeReason::DropLeak,
        steps: txn.steps,
        result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{LnbTone, LnbVoltage};

    struct TestBackend {
        applied: Vec<LnbElectricalState>,
        outcome: LnbBackendApplyOutcome,
    }
    impl TestBackend {
        fn new() -> Self {
            Self {
                applied: Vec::new(),
                outcome: LnbBackendApplyOutcome::Applied,
            }
        }
    }
    impl LnbBackendOps for TestBackend {
        fn apply_lnb_state(
            &mut self,
            _lnb_id: i32,
            state: LnbElectricalState,
        ) -> LnbBackendApplyOutcome {
            self.applied.push(state);
            self.outcome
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
    fn close_applies_safe_state_and_closes() {
        let mut runtime = LnbRuntime::new(2);
        let mut backend = TestBackend::new();
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            tone: LnbTone::On,
            satellite_position: Some(1),
        };
        assert!(crate::apply_txn::LnbApplyTxn::new()
            .apply(&mut runtime, &mut backend, target)
            .result
            .is_ok());
        runtime.set_callback_registered(true);
        assert!(runtime.callback_registered());
        let outcome = LnbLifecycleTxn::new().close(
            &mut runtime,
            &mut backend,
            LnbLifecycleReason::PublicClose,
        );
        assert!(outcome.result.is_ok());
        assert_eq!(runtime.state(), crate::runtime::LnbRuntimeState::Closed);
        assert_eq!(runtime.registry_state(), LnbElectricalState::safe());
        assert_eq!(
            runtime.backend_committed_state(),
            LnbElectricalState::safe()
        );
        assert!(!runtime.callback_registered());
    }

    #[test]
    fn lifecycle_reports_commit_closed_only_for_actual_closed_state() {
        for dropped in [false, true] {
            let mut runtime = LnbRuntime::new(2);
            let mut backend = TestBackend::new();
            let target = LnbElectricalState {
                voltage: LnbVoltage::Voltage15V,
                ..LnbElectricalState::safe()
            };
            let public = crate::prepare_public_lnb_voltage_apply(&mut runtime, target).unwrap();
            crate::finish_lnb_state_apply(&mut runtime, public, LnbBackendApplyOutcome::Applied)
                .unwrap();
            if dropped {
                assert!(record_lnb_drop_leak_lifecycle(&mut runtime).result.is_err());
            }
            let outcome =
                close_lnb_lifecycle(&mut runtime, &mut backend, LnbLifecycleReason::OwnerLoss);
            assert!(outcome.result.is_ok());
            assert_eq!(
                outcome.steps.contains(&LnbLifecycleStep::CommitClosed),
                !dropped
            );
            assert_eq!(
                runtime.state(),
                if dropped {
                    LnbRuntimeState::Quarantined
                } else {
                    LnbRuntimeState::Closed
                }
            );
            assert_eq!(runtime.drop_leak_recorded(), dropped);
            assert!(!runtime.has_public_voltage_demand());
            assert_eq!(backend.applied, vec![LnbElectricalState::safe()]);
        }
    }

    #[test]
    fn standalone_drop_cleanup_confirms_safe_backend_once() {
        for voltage in [
            LnbVoltage::None,
            LnbVoltage::Voltage11V,
            LnbVoltage::Voltage15V,
        ] {
            for split in [false, true] {
                let mut runtime = LnbRuntime::new(2);
                let mut backend = TestBackend::new();
                let target = LnbElectricalState {
                    voltage,
                    ..LnbElectricalState::safe()
                };
                if split {
                    let apply = crate::prepare_lnb_state_apply(&mut runtime, target).unwrap();
                    let result = backend.apply_lnb_state(2, target);
                    crate::finish_lnb_state_apply(&mut runtime, apply, result).unwrap();
                } else {
                    assert!(
                        crate::apply_lnb_state_with_txn(&mut runtime, &mut backend, target)
                            .result
                            .is_ok()
                    );
                }
                assert!(record_lnb_drop_leak_lifecycle(&mut runtime).result.is_err());
                for attempt in 0..2 {
                    let result = close_lnb_lifecycle(
                        &mut runtime,
                        &mut backend,
                        LnbLifecycleReason::OwnerLoss,
                    );
                    assert!(result.result.is_ok());
                    assert_eq!(
                        result.steps.contains(&LnbLifecycleStep::ApplySafeState),
                        attempt == 0 && voltage != LnbVoltage::None
                    );
                    assert!(!result.steps.contains(&LnbLifecycleStep::CommitClosed));
                    assert_eq!(runtime.state(), LnbRuntimeState::Quarantined);
                    assert_eq!(
                        runtime.backend_committed_state(),
                        LnbElectricalState::safe()
                    );
                    assert!(runtime.drop_leak_recorded());
                }
                assert_eq!(
                    backend.applied,
                    if voltage == LnbVoltage::None {
                        vec![target]
                    } else {
                        vec![target, LnbElectricalState::safe()]
                    }
                );
            }
        }
    }

    #[test]
    fn standalone_drop_requires_real_off_confirmation_after_initial_or_rejected_apply() {
        for (rejected_apply, rejected_close) in [(false, false), (true, false), (false, true)] {
            let mut runtime = LnbRuntime::new(2);
            let mut backend = TestBackend::new();
            let safe = LnbElectricalState::safe();
            if rejected_apply {
                let prepared = crate::prepare_lnb_state_apply(&mut runtime, safe).unwrap();
                let failure = crate::finish_lnb_state_apply(
                    &mut runtime,
                    prepared,
                    LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
                );
                assert!(matches!(
                    failure,
                    Err(crate::LnbCompletionFailure::Failed(_))
                ));
            }
            if rejected_close {
                backend.outcome =
                    LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed);
                let result = close_lnb_lifecycle(
                    &mut runtime,
                    &mut backend,
                    LnbLifecycleReason::PublicClose,
                );
                assert!(result.steps.contains(&LnbLifecycleStep::ApplySafeState));
                assert!(result.result.is_err());
            }
            assert_eq!(runtime.generation(), 0);
            assert_eq!(runtime.backend_committed_state(), safe);
            assert!(!runtime.last_committed_backend_state_is_safe());
            assert!(record_lnb_drop_leak_lifecycle(&mut runtime).result.is_err());

            // 初回の未確定OFFは実適用を要求し、その明示拒否も完了扱いしない。
            backend.outcome = LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed);
            let result =
                close_lnb_lifecycle(&mut runtime, &mut backend, LnbLifecycleReason::OwnerLoss);
            assert!(result.steps.contains(&LnbLifecycleStep::ApplySafeState));
            assert!(result.result.is_err());
            assert!(!runtime.last_committed_backend_state_is_safe());

            // 確定済みOFFになった後でのみ、次のOwnerLossでI/Oを省略できる。
            backend.outcome = LnbBackendApplyOutcome::Applied;
            for attempt in 0..2 {
                let result =
                    close_lnb_lifecycle(&mut runtime, &mut backend, LnbLifecycleReason::OwnerLoss);
                assert!(result.result.is_ok());
                assert_eq!(
                    result.steps.contains(&LnbLifecycleStep::ApplySafeState),
                    attempt == 0
                );
                assert_eq!(runtime.state(), LnbRuntimeState::Quarantined);
                assert!(runtime.last_committed_backend_state_is_safe());
                assert!(runtime.drop_leak_recorded());
            }
            assert_eq!(backend.applied, vec![safe; 2 + usize::from(rejected_close)]);
        }
    }

    #[test]
    fn standalone_indeterminate_close_requires_recovery_despite_historical_safe_state() {
        let mut runtime = LnbRuntime::new(2);
        let mut backend = TestBackend::new();
        let safe = LnbElectricalState::safe();
        assert!(
            crate::apply_lnb_state_with_txn(&mut runtime, &mut backend, safe)
                .result
                .is_ok()
        );
        assert!(runtime.last_committed_backend_state_is_safe());
        backend.outcome = LnbBackendApplyOutcome::Indeterminate;
        assert!(
            close_lnb_lifecycle(&mut runtime, &mut backend, LnbLifecycleReason::PublicClose)
                .result
                .is_err()
        );
        assert!(record_lnb_drop_leak_lifecycle(&mut runtime).result.is_err());
        assert!(runtime.last_committed_backend_state_is_safe());
        assert!(!runtime.has_released_drop_leak());
        backend.outcome = LnbBackendApplyOutcome::Applied;
        let recovery =
            close_lnb_lifecycle(&mut runtime, &mut backend, LnbLifecycleReason::OwnerLoss);
        assert!(recovery.result.is_ok());
        assert!(recovery.steps.contains(&LnbLifecycleStep::ApplySafeState));
        let repeated =
            close_lnb_lifecycle(&mut runtime, &mut backend, LnbLifecycleReason::OwnerLoss);
        assert!(repeated.result.is_ok());
        assert!(!repeated.steps.contains(&LnbLifecycleStep::ApplySafeState));
        assert_eq!(backend.applied, vec![safe; 3]);
    }

    #[test]
    fn standalone_confirmed_close_at_generation_zero_is_reused_after_reopen_and_drop() {
        let mut runtime = LnbRuntime::new(2);
        let mut backend = TestBackend::new();
        assert!(
            close_lnb_lifecycle(&mut runtime, &mut backend, LnbLifecycleReason::PublicClose)
                .result
                .is_ok()
        );
        assert_eq!(runtime.generation(), 0);
        assert!(runtime.last_committed_backend_state_is_safe());
        runtime.reopen_after_public_open().unwrap();
        assert!(record_lnb_drop_leak_lifecycle(&mut runtime).result.is_err());
        let result = close_lnb_lifecycle(&mut runtime, &mut backend, LnbLifecycleReason::OwnerLoss);
        assert!(result.result.is_ok());
        assert!(!result.steps.contains(&LnbLifecycleStep::ApplySafeState));
        assert_eq!(backend.applied, vec![LnbElectricalState::safe()]);
    }

    #[test]
    fn standalone_close_rejection_preserves_pending_recovery() {
        for voltage in [LnbVoltage::Voltage11V, LnbVoltage::Voltage15V] {
            for reason in [
                LnbLifecycleReason::PublicClose,
                LnbLifecycleReason::OwnerLoss,
            ] {
                let mut runtime = LnbRuntime::new(2);
                let mut backend = TestBackend::new();
                let target = LnbElectricalState {
                    voltage,
                    ..LnbElectricalState::safe()
                };
                assert!(
                    crate::apply_lnb_state_with_txn(&mut runtime, &mut backend, target)
                        .result
                        .is_ok()
                );
                assert!(record_lnb_drop_leak_lifecycle(&mut runtime).result.is_err());
                let failure = runtime.last_failure().cloned();
                let prepared = crate::prepare_fixed_power_off_recovery(&mut runtime).unwrap();
                let applied = backend.apply_lnb_state(2, LnbElectricalState::safe());
                let error = close_lnb_lifecycle(&mut runtime, &mut backend, reason)
                    .result
                    .unwrap_err();
                assert_eq!(error.kind, LnbFailureKind::InvalidState);
                assert_eq!(runtime.state(), LnbRuntimeState::RecoveringFixedPowerOff);
                assert_eq!(runtime.last_failure(), failure.as_ref());
                assert_eq!(runtime.generation(), 1);
                assert_eq!(runtime.backend_committed_state(), target);
                crate::finish_lnb_state_apply(&mut runtime, prepared, applied).unwrap();
                assert_eq!(runtime.state(), LnbRuntimeState::Quarantined);
                assert_eq!(runtime.generation(), 2);
                assert_eq!(
                    runtime.backend_committed_state(),
                    LnbElectricalState::safe()
                );
                assert_eq!(runtime.last_failure(), failure.as_ref());
                assert!(close_lnb_lifecycle(
                    &mut runtime,
                    &mut backend,
                    LnbLifecycleReason::PublicClose
                )
                .result
                .is_err());
                assert_eq!(backend.applied, vec![target, LnbElectricalState::safe()]);
            }
        }
    }

    #[test]
    fn fixed_power_recovery_preserves_callback_registration_until_owner_loss() {
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        };
        for initial in [
            LnbBackendApplyOutcome::Applied,
            LnbBackendApplyOutcome::Indeterminate,
        ] {
            for dropped in [false, true] {
                for registered in [false, true] {
                    for outcome in [
                        LnbBackendApplyOutcome::Applied,
                        LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
                        LnbBackendApplyOutcome::Indeterminate,
                    ] {
                        let mut runtime = LnbRuntime::new(2);
                        // 正常な公開寿命内では通常の電圧適用中も登録・解除できる。
                        for value in [true, false, registered] {
                            runtime.set_callback_registered(value);
                            assert_eq!(runtime.callback_registered(), value);
                        }
                        let prepared =
                            crate::prepare_lnb_state_apply(&mut runtime, target).unwrap();
                        assert_eq!(runtime.state(), LnbRuntimeState::Applying);
                        for value in [true, false, registered] {
                            runtime.set_callback_registered(value);
                            assert_eq!(runtime.callback_registered(), value);
                        }
                        assert_eq!(
                            crate::finish_lnb_state_apply(&mut runtime, prepared, initial).is_ok(),
                            initial == LnbBackendApplyOutcome::Applied
                        );
                        if dropped {
                            assert!(record_lnb_drop_leak_lifecycle(&mut runtime).result.is_err());
                        } else if initial == LnbBackendApplyOutcome::Applied {
                            // Dropなしで15 V適用が成功した場合は、通常OFFの結果不明から回収する。
                            let off = crate::prepare_lnb_state_apply(
                                &mut runtime,
                                LnbElectricalState::safe(),
                            )
                            .unwrap();
                            assert!(crate::finish_lnb_state_apply(
                                &mut runtime,
                                off,
                                LnbBackendApplyOutcome::Indeterminate,
                            )
                            .is_err());
                        }
                        assert_eq!(runtime.state(), LnbRuntimeState::Quarantined);
                        let expected = registered && !dropped;
                        assert_eq!(runtime.callback_registered(), expected);
                        let recovery =
                            crate::prepare_fixed_power_off_recovery(&mut runtime).unwrap();
                        assert_eq!(runtime.state(), LnbRuntimeState::RecoveringFixedPowerOff);
                        let before = (
                            runtime.generation(),
                            runtime.registry_state(),
                            runtime.backend_committed_state(),
                            runtime.last_failure().cloned(),
                        );
                        for value in [true, false] {
                            runtime.set_callback_registered(value);
                            assert_eq!(
                                runtime.callback_registered(),
                                expected,
                                "{initial:?}/{dropped}/{registered}/{outcome:?}/{value}"
                            );
                            assert_eq!(runtime.state(), LnbRuntimeState::RecoveringFixedPowerOff);
                            assert_eq!(
                                (
                                    runtime.generation(),
                                    runtime.registry_state(),
                                    runtime.backend_committed_state(),
                                    runtime.last_failure().cloned()
                                ),
                                before
                            );
                        }
                        assert_eq!(
                            crate::finish_lnb_state_apply(&mut runtime, recovery, outcome).is_ok(),
                            outcome == LnbBackendApplyOutcome::Applied
                        );
                        assert_eq!(
                            runtime.state(),
                            if !dropped && outcome == LnbBackendApplyOutcome::Applied {
                                LnbRuntimeState::Open
                            } else {
                                LnbRuntimeState::Quarantined
                            }
                        );
                        assert_eq!(runtime.callback_registered(), expected);
                        let mut backend = TestBackend::new();
                        close_lnb_lifecycle(
                            &mut runtime,
                            &mut backend,
                            LnbLifecycleReason::OwnerLoss,
                        )
                        .result
                        .unwrap();
                        assert!(!runtime.callback_registered());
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
    fn drop_path_does_not_apply_backend_cleanup() {
        let mut runtime = LnbRuntime::new(3);
        let backend = TestBackend::new();
        let outcome = record_lnb_drop_leak_lifecycle(&mut runtime);
        assert!(outcome.result.is_err());
        assert_eq!(backend.applied.len(), 0);
        assert_eq!(
            runtime.state(),
            crate::runtime::LnbRuntimeState::Quarantined
        );
    }
}
