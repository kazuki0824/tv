use maleicacid_tuner_hal2_common::HalError;
use maleicacid_tuner_hal2_domain_request::{
    LnbSetSatellitePositionRequest, LnbToneRequest, LnbVoltageRequest,
};
use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbBackendOps, PreparedLnbStateApply};

use crate::boot::lnb_txn::{
    map_lnb_failure, missing_lnb_error, validate_position_for_profile, validate_tone_for_profile,
    validate_voltage_for_profile,
};
use crate::boot::TunerServiceRuntime;
use crate::lnb_backend_adapter::{
    ServiceRuntimeLnbBackendSnapshot, ServiceRuntimeLnbProfileAdapter,
};
use crate::registry::{FrontendRuntimeId, LnbPhysicalIoPermit, LnbRuntimeId};
use crate::LnbBackendFailureDiagnosticRecord;

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) struct PreparedLnbControlTxn {
    lnb_key: LnbRuntimeId,
    runtime_apply: PreparedLnbStateApply,
    backend: ServiceRuntimeLnbBackendSnapshot,
}

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) struct CompletedLnbControlTxn {
    lnb_key: LnbRuntimeId,
    runtime_apply: PreparedLnbStateApply,
    backend_result: LnbBackendApplyOutcome,
    failure_diagnostic: Option<LnbBackendFailureDiagnosticRecord>,
}

impl PreparedLnbControlTxn {
    #[cfg(test)]
    pub(crate) fn complete_for_test(
        self,
        backend_result: LnbBackendApplyOutcome,
    ) -> CompletedLnbControlTxn {
        CompletedLnbControlTxn {
            lnb_key: self.lnb_key,
            runtime_apply: self.runtime_apply,
            backend_result,
            failure_diagnostic: None,
        }
    }

    pub(crate) fn execute(self, permit: &LnbPhysicalIoPermit<'_>) -> CompletedLnbControlTxn {
        let mut backend = ServiceRuntimeLnbProfileAdapter::new(self.backend, permit);
        let backend_result = backend.apply_lnb_state(
            self.runtime_apply.lnb_id(),
            self.runtime_apply.target_state(),
        );
        let failure_diagnostic = backend.take_failure_diagnostic();
        CompletedLnbControlTxn {
            lnb_key: self.lnb_key,
            runtime_apply: self.runtime_apply,
            backend_result,
            failure_diagnostic,
        }
    }
}

impl CompletedLnbControlTxn {
    pub(crate) const fn backend_result(&self) -> LnbBackendApplyOutcome {
        self.backend_result
    }
}

pub(crate) struct LnbControlTxn<'a> {
    runtime: &'a mut TunerServiceRuntime,
}

impl TunerServiceRuntime {
    pub(crate) fn lnb_control_txn(&mut self) -> LnbControlTxn<'_> {
        LnbControlTxn { runtime: self }
    }
}

enum ApplyOrigin {
    PublicVoltage,
    Internal,
    FixedPowerOff(FrontendRuntimeId),
}

impl LnbControlTxn<'_> {
    pub(crate) fn prepare_voltage(
        &mut self,
        lnb_id: i32,
        request: LnbVoltageRequest,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        self.prepare_voltage_with_origin(lnb_id, request, true)
    }

    fn prepare_voltage_with_origin(
        &mut self,
        lnb_id: i32,
        request: LnbVoltageRequest,
        public_voltage: bool,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        let entry = self
            .runtime
            .registry()
            .lnb(lnb_key)
            .cloned()
            .ok_or_else(missing_lnb_error)?;
        let mut candidate = self.current_state(lnb_key)?;
        candidate.voltage = validate_voltage_for_profile(entry.profile, request)?;
        self.prepare_candidate(
            lnb_key,
            candidate,
            if public_voltage {
                ApplyOrigin::PublicVoltage
            } else {
                ApplyOrigin::Internal
            },
        )
    }

    pub(crate) fn prepare_internal_fixed_15v(
        &mut self,
        lnb_id: i32,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        self.prepare_voltage_with_origin(lnb_id, LnbVoltageRequest::Voltage15V, false)
    }

    pub(crate) fn prepare_internal_fixed_off(
        &mut self,
        lnb_key: LnbRuntimeId,
        frontend_id: FrontendRuntimeId,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        self.prepare_candidate(
            lnb_key,
            maleicacid_tuner_hal2_lnb::LnbElectricalState::safe(),
            ApplyOrigin::FixedPowerOff(frontend_id),
        )
    }

    pub(crate) fn prepare_tone(
        &mut self,
        lnb_id: i32,
        request: LnbToneRequest,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        let tone = validate_tone_for_profile(request)?;
        let mut candidate = self.current_state(lnb_key)?;
        candidate.tone = tone;
        self.prepare_candidate(lnb_key, candidate, ApplyOrigin::Internal)
    }

    pub(crate) fn prepare_satellite_position(
        &mut self,
        lnb_id: i32,
        request: LnbSetSatellitePositionRequest,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        let position = validate_position_for_profile(request)?;
        let mut candidate = self.current_state(lnb_key)?;
        candidate.satellite_position = position;
        self.prepare_candidate(lnb_key, candidate, ApplyOrigin::Internal)
    }

    pub(crate) fn finish(&mut self, completed: CompletedLnbControlTxn) -> Result<(), HalError> {
        if let Some(record) = completed.failure_diagnostic.clone() {
            self.runtime.record_lnb_backend_failure_diagnostic(record);
        }
        self.runtime
            .registry_mut()
            .finish_lnb_state_apply(
                completed.lnb_key,
                completed.runtime_apply,
                completed.backend_result,
            )
            .map(|_| ())
            .map_err(map_lnb_failure)
    }

    fn current_state(
        &self,
        lnb_key: LnbRuntimeId,
    ) -> Result<maleicacid_tuner_hal2_lnb::LnbElectricalState, HalError> {
        let registry = self.runtime.registry();
        let mut state = registry
            .lnb_runtime(lnb_key)
            .map(|runtime| runtime.registry_state())
            .ok_or_else(missing_lnb_error)?;
        // 論理endpointの過去の電圧を無関係な制御操作で再適用しない。
        state.voltage = registry.lnb_requested_rail_voltage(lnb_key);
        Ok(state)
    }

    fn prepare_candidate(
        &mut self,
        lnb_key: LnbRuntimeId,
        candidate: maleicacid_tuner_hal2_lnb::LnbElectricalState,
        origin: ApplyOrigin,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        let backend = ServiceRuntimeLnbBackendSnapshot::new(self.runtime.registry(), lnb_key)
            .map_err(|kind| {
                map_lnb_failure(maleicacid_tuner_hal2_lnb::LnbFailureRecord {
                    lnb_id: lnb_key.0,
                    kind,
                    step: maleicacid_tuner_hal2_lnb::LnbFailureStep::ApplyBackend,
                })
            })?;
        let registry = self.runtime.registry_mut();
        let runtime_apply = match origin {
            ApplyOrigin::PublicVoltage => {
                registry.prepare_public_lnb_voltage_apply(lnb_key, candidate)
            }
            ApplyOrigin::Internal => registry.prepare_lnb_state_apply(lnb_key, candidate),
            ApplyOrigin::FixedPowerOff(frontend_id) => {
                registry.prepare_lnb_fixed_power_off(lnb_key, frontend_id)
            }
        }
        .map_err(map_lnb_failure)?;
        Ok(PreparedLnbControlTxn {
            lnb_key,
            runtime_apply,
            backend,
        })
    }
}
