use crate::runtime::{LnbBackendApplyOutcome, LnbElectricalState, LnbRuntime, LnbRuntimeState};
use crate::{LnbFailureKind, LnbFailureRecord, LnbFailureStep};

#[must_use = "準備済みLNB状態変更はbackend結果を正確に1件消費する必要があります"]
#[derive(Debug, Eq, PartialEq)]
pub struct PreparedLnbStateApply {
    lnb_id: i32,
    expected_generation: u64,
    next_generation: u64,
    target_state: LnbElectricalState,
}

impl PreparedLnbStateApply {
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
    let next_generation = match runtime.checked_next_generation() {
        Ok(next) => next,
        Err(_) => return Err(runtime.quarantine_generation_overflow()),
    };
    runtime.begin_apply()?;
    Ok(PreparedLnbStateApply {
        lnb_id: runtime.lnb_id(),
        expected_generation: runtime.generation(),
        next_generation,
        target_state,
    })
}

pub fn finish_lnb_state_apply(
    runtime: &mut LnbRuntime,
    prepared: PreparedLnbStateApply,
    backend_result: LnbBackendApplyOutcome,
) -> Result<LnbElectricalState, LnbFailureRecord> {
    if runtime.lnb_id() != prepared.lnb_id
        || runtime.generation() != prepared.expected_generation
        || runtime.state() != LnbRuntimeState::Applying
    {
        return Err(
            runtime.record_failure(LnbFailureKind::InvalidState, LnbFailureStep::ValidateState)
        );
    }
    match backend_result {
        LnbBackendApplyOutcome::Applied => {}
        LnbBackendApplyOutcome::Rejected(kind) => {
            return Err(runtime.abort_rejected_apply(kind, LnbFailureStep::ApplyBackend));
        }
        LnbBackendApplyOutcome::Indeterminate(kind) => {
            return Err(
                runtime.quarantine_indeterminate_backend(kind, LnbFailureStep::ApplyBackend)
            );
        }
    }
    runtime.commit_successful_apply(prepared.target_state, prepared.next_generation);
    Ok(prepared.target_state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{LnbTone, LnbVoltage};

    #[test]
    fn apply_changes_committed_state_only_after_backend_success() {
        let mut runtime = LnbRuntime::new(1);
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            tone: LnbTone::On,
            satellite_position: Some(3),
        };
        let prepared = prepare_lnb_state_apply(&mut runtime, target).unwrap();
        assert_eq!(prepared.lnb_id(), 1);
        assert_eq!(prepared.target_state(), target);
        assert_eq!(runtime.committed_state(), LnbElectricalState::safe());
        assert_eq!(runtime.state(), LnbRuntimeState::Applying);
        assert_eq!(
            finish_lnb_state_apply(&mut runtime, prepared, LnbBackendApplyOutcome::Applied),
            Ok(target)
        );
        assert_eq!(runtime.committed_state(), target);
        assert_eq!(runtime.state(), LnbRuntimeState::Open);
        assert_eq!(runtime.generation(), 1);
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
        assert_eq!(runtime.committed_state(), LnbElectricalState::safe());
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
            LnbBackendApplyOutcome::Indeterminate(LnbFailureKind::BackendApplyFailed),
        );

        assert!(result.is_err());
        assert_eq!(runtime.state(), LnbRuntimeState::Quarantined);
        assert_eq!(runtime.committed_state(), LnbElectricalState::safe());
        assert_eq!(runtime.generation(), 0);
    }
}
