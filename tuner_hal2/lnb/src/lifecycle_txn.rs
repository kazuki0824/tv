use crate::runtime::{LnbBackendApplyOutcome, LnbElectricalState, LnbRuntime, LnbRuntimeState};
use crate::{LnbFailureKind, LnbFailureRecord, LnbFailureStep};

#[must_use = "準備済みLNB closeはbackend結果を正確に1件消費する必要があります"]
#[derive(Debug, Eq, PartialEq)]
pub struct PreparedLnbClose {
    lnb_id: i32,
    expected_generation: u64,
    already_closed: bool,
}

impl PreparedLnbClose {
    pub const fn lnb_id(&self) -> i32 {
        self.lnb_id
    }

    pub const fn requires_backend_io(&self) -> bool {
        !self.already_closed
    }
}

pub fn prepare_lnb_close(runtime: &mut LnbRuntime) -> Result<PreparedLnbClose, LnbFailureRecord> {
    runtime.begin_close()?;
    Ok(PreparedLnbClose {
        lnb_id: runtime.lnb_id(),
        expected_generation: runtime.generation(),
        already_closed: runtime.state() == LnbRuntimeState::Closed,
    })
}

pub fn finish_lnb_close(
    runtime: &mut LnbRuntime,
    prepared: PreparedLnbClose,
    backend_result: LnbBackendApplyOutcome,
) -> Result<(), LnbFailureRecord> {
    if runtime.lnb_id() != prepared.lnb_id
        || runtime.generation() != prepared.expected_generation
        || (prepared.already_closed && runtime.state() != LnbRuntimeState::Closed)
        || (!prepared.already_closed && runtime.state() != LnbRuntimeState::Closing)
    {
        return Err(
            runtime.record_failure(LnbFailureKind::InvalidState, LnbFailureStep::ValidateState)
        );
    }
    if prepared.already_closed {
        return Ok(());
    }
    match backend_result {
        LnbBackendApplyOutcome::Applied => {}
        LnbBackendApplyOutcome::Rejected(kind) => {
            return Err(runtime.record_failure(kind, LnbFailureStep::ApplyBackend));
        }
        LnbBackendApplyOutcome::Indeterminate(kind) => {
            return Err(
                runtime.quarantine_indeterminate_backend(kind, LnbFailureStep::ApplyBackend)
            );
        }
    }
    let safe = LnbElectricalState::safe();
    runtime.commit_successful_close(safe);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{finish_lnb_state_apply, prepare_lnb_state_apply, LnbTone, LnbVoltage};

    #[test]
    fn close_releases_electrical_state_and_callback_after_backend_success() {
        let mut runtime = LnbRuntime::new(2);
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            tone: LnbTone::On,
            satellite_position: Some(1),
        };
        let apply = prepare_lnb_state_apply(&mut runtime, target).unwrap();
        finish_lnb_state_apply(&mut runtime, apply, LnbBackendApplyOutcome::Applied).unwrap();
        runtime.set_callback_registered(true);

        let close = prepare_lnb_close(&mut runtime).unwrap();
        assert!(close.requires_backend_io());
        assert_eq!(runtime.committed_state(), target);
        assert!(runtime.callback_registered());
        finish_lnb_close(&mut runtime, close, LnbBackendApplyOutcome::Applied).unwrap();
        assert_eq!(runtime.state(), LnbRuntimeState::Closed);
        assert_eq!(runtime.committed_state(), LnbElectricalState::safe());
        assert!(!runtime.callback_registered());

        let repeated = prepare_lnb_close(&mut runtime).unwrap();
        assert!(!repeated.requires_backend_io());
        finish_lnb_close(&mut runtime, repeated, LnbBackendApplyOutcome::Applied).unwrap();
    }
}
