use maleicacid_tuner_hal2_common::HalError;
use maleicacid_tuner_hal2_domain_request::{
    LnbSetSatellitePositionRequest, LnbToneRequest, LnbVoltageRequest,
};
use maleicacid_tuner_hal2_lnb::{
    LnbBackendApplyOutcome, LnbBackendOps, LnbCompletionFailure, LnbFailureKind,
    PreparedLnbStateApply,
};

use super::lnb_backend_adapter::{
    ServiceRuntimeLnbBackendSnapshot, ServiceRuntimeLnbProfileAdapter,
};
use super::{
    map_lnb_failure, missing_lnb_error, validate_voltage_for_profile, LnbTxnCompletionFailure,
};
use crate::boot::TunerServiceRuntime;
use crate::registry::{FrontendRuntimeId, LnbPhysicalIoPermit, LnbRuntimeId};
use crate::LnbBackendFailureDiagnosticRecord;

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) struct PreparedLnbControlTxn {
    lnb_key: LnbRuntimeId,
    runtime_apply: PreparedLnbStateApply,
    backend: ServiceRuntimeLnbBackendSnapshot,
    reuse_confirmed_voltage: bool,
}

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
#[derive(Debug)]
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
        let Some(mut backend) = ServiceRuntimeLnbProfileAdapter::new(self.backend, permit) else {
            // 不一致の物理gateではI/Oも同電圧省略も行わない。準備済み変更は明示拒否として戻す。
            return CompletedLnbControlTxn {
                lnb_key: self.lnb_key,
                runtime_apply: self.runtime_apply,
                backend_result: LnbBackendApplyOutcome::Rejected(LnbFailureKind::InvalidState),
                failure_diagnostic: None,
            };
        };
        let lnb_id = LnbRuntimeId(self.runtime_apply.lnb_id());
        let target_state = self.runtime_apply.target_state();
        // Linux DVBのFE_SET_VOLTAGEは同値でもDISEQCへ遷移してRETUNEを上書きし得る。
        // 省略はこの一回限りの準備済み変更でのみ、確定電圧と保持FDの両方が一致するときに行う。
        let retained = if self.reuse_confirmed_voltage {
            backend.has_retained_dvb_power(lnb_id, target_state)
        } else {
            Ok(false)
        };
        let backend_result = match retained {
            Ok(true) => LnbBackendApplyOutcome::Applied,
            Ok(false) => backend.apply_lnb_state(lnb_id.0, target_state),
            Err(error) => backend.record_rejected_control_error(lnb_id.0, error),
        };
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
        self.prepare_voltage_with_origin(LnbRuntimeId(lnb_id), request, true)
    }

    fn prepare_voltage_with_origin(
        &mut self,
        lnb_key: LnbRuntimeId,
        request: LnbVoltageRequest,
        public_voltage: bool,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        let profile = self
            .runtime
            .registry()
            .lnb(lnb_key)
            .map(|entry| entry.profile)
            .ok_or_else(missing_lnb_error)?;
        let mut candidate = self
            .runtime
            .registry()
            .lnb_runtime(lnb_key)
            .map(|runtime| runtime.registry_state())
            .ok_or_else(missing_lnb_error)?;
        candidate.voltage = validate_voltage_for_profile(profile, request)?;
        // 公開0Vが受理される場合は最後の物理OFFとなる。既に論理解放された
        // peerのreaderも給電を失うため、close/固定給電OFFと同様に回収を待つ。
        // 固定需要がある場合は既存のレール契約で拒否されるため、FD寿命の照会は不要。
        if public_voltage
            && candidate.voltage == maleicacid_tuner_hal2_lnb::LnbVoltage::None
            && profile != crate::registry::LnbRegistryProfile::NoPower
            && !self.runtime.registry().lnb_has_fixed_power_demand(lnb_key)
            && self
                .runtime
                .registry()
                .lnb_has_active_control_worker(lnb_key)?
        {
            return Err(HalError::invalid_state(
                maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                "LNB physical voltage off still has an active worker",
            ));
        }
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
        lnb_id: LnbRuntimeId,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        self.prepare_voltage_with_origin(lnb_id, LnbVoltageRequest::Voltage15V, false)
    }

    pub(crate) fn prepare_internal_fixed_off(
        &mut self,
        lnb_key: LnbRuntimeId,
        frontend_id: FrontendRuntimeId,
    ) -> Result<PreparedLnbControlTxn, HalError> {
        // 物理OFFは同じレールの全nodeに影響する。論理解放はこの準備を通らない。
        if self
            .runtime
            .registry()
            .lnb_has_active_control_worker(lnb_key)?
        {
            return Err(HalError::cleanup_failed(
                "fixed LNB power release",
                "frontend control FD worker or reader remains owned",
            ));
        }
        self.prepare_candidate(
            lnb_key,
            maleicacid_tuner_hal2_lnb::LnbElectricalState::safe(),
            ApplyOrigin::FixedPowerOff(frontend_id),
        )
    }

    pub(crate) fn validate_public_voltage(
        &self,
        lnb_id: i32,
        request: LnbVoltageRequest,
    ) -> Result<(), HalError> {
        let lnb_id = LnbRuntimeId(lnb_id);
        self.runtime
            .registry()
            .validate_lnb_control_lifetime(lnb_id)
            .map_err(map_lnb_failure)?;
        let entry = self
            .runtime
            .registry()
            .lnb(lnb_id)
            .ok_or_else(missing_lnb_error)?;
        validate_voltage_for_profile(entry.profile, request).map(|_| ())
    }

    pub(crate) fn reject_unsupported_tone(
        &self,
        lnb_id: i32,
        _request: LnbToneRequest,
    ) -> Result<(), HalError> {
        self.runtime
            .registry()
            .validate_lnb_control_lifetime(LnbRuntimeId(lnb_id))
            .map_err(map_lnb_failure)?;
        Err(HalError::Unsupported(
            "LNB tone is unavailable for this fixed profile",
        ))
    }

    pub(crate) fn reject_unsupported_satellite_position(
        &self,
        lnb_id: i32,
        _request: LnbSetSatellitePositionRequest,
    ) -> Result<(), HalError> {
        self.runtime
            .registry()
            .validate_lnb_control_lifetime(LnbRuntimeId(lnb_id))
            .map_err(map_lnb_failure)?;
        Err(HalError::Unsupported(
            "LNB satellite position is unavailable for this fixed profile",
        ))
    }

    pub(crate) fn finish(
        &mut self,
        completed: CompletedLnbControlTxn,
    ) -> Result<(), LnbTxnCompletionFailure<CompletedLnbControlTxn>> {
        let CompletedLnbControlTxn {
            lnb_key,
            runtime_apply,
            backend_result,
            failure_diagnostic,
        } = completed;
        let accepted = match self.runtime.registry_mut().finish_lnb_state_apply(
            lnb_key,
            runtime_apply,
            backend_result,
        ) {
            Ok(_) => Ok(()),
            Err(LnbCompletionFailure::Failed(failure)) => {
                Err(LnbTxnCompletionFailure::Failed(map_lnb_failure(failure)))
            }
            Err(LnbCompletionFailure::Rejected {
                failure,
                prepared,
                outcome,
            }) => {
                return Err(LnbTxnCompletionFailure::Rejected {
                    error: map_lnb_failure(failure),
                    completed: CompletedLnbControlTxn {
                        lnb_key,
                        runtime_apply: prepared,
                        backend_result: outcome,
                        failure_diagnostic,
                    },
                });
            }
        };
        if let Some(record) = failure_diagnostic {
            self.runtime.record_lnb_backend_failure_diagnostic(record);
        }
        accepted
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
        // レールの確定値を変更予約と同じregistry借用内で取得する。Applying/Closing中は
        // 同じレールへの後続の電圧変更・closeが拒否されるので、予約を跨ぐ旧snapshotは存在しない。
        let confirmed = registry.lnb_committed_rail_voltage(lnb_key);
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
        let voltage = runtime_apply.target_state().voltage;
        Ok(PreparedLnbControlTxn {
            lnb_key,
            runtime_apply,
            backend,
            reuse_confirmed_voltage: voltage != maleicacid_tuner_hal2_lnb::LnbVoltage::None
                && confirmed == Some(voltage),
        })
    }
}

#[cfg(test)]
#[test]
fn control_preparation_and_completion_are_one_shot() {
    static_assertions::assert_not_impl_any!(PreparedLnbControlTxn: Clone, Copy);
    static_assertions::assert_not_impl_any!(CompletedLnbControlTxn: Clone, Copy);
    let _: fn(PreparedLnbControlTxn, &LnbPhysicalIoPermit<'_>) -> CompletedLnbControlTxn =
        PreparedLnbControlTxn::execute;
    let _: fn(
        &mut LnbControlTxn<'static>,
        CompletedLnbControlTxn,
    ) -> Result<(), LnbTxnCompletionFailure<CompletedLnbControlTxn>> =
        LnbControlTxn::<'static>::finish;
}
