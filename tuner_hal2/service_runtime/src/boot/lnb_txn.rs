use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, HalError, HalInternalKind, HalInvalidArgumentKind,
    HalInvalidStateKind,
};
use maleicacid_tuner_hal2_domain_request::{
    LnbSetSatellitePositionRequest, LnbToneRequest, LnbVoltageRequest,
};
use maleicacid_tuner_hal2_lnb::{
    LnbBackendApplyOutcome, LnbBackendOps, LnbDiseqcMessage, LnbElectricalState, LnbFailureKind,
    LnbFailureRecord, LnbFailureStep, LnbLifecycleReason, LnbRuntime, LnbRuntimeState,
    LnbTone as RuntimeLnbTone, LnbVoltage as RuntimeLnbVoltage, PreparedLnbClose,
    PreparedLnbDiseqcCompletion,
};

use super::TunerServiceRuntime;
use crate::lnb_backend_adapter::{
    ServiceRuntimeLnbBackendSnapshot, ServiceRuntimeLnbProfileAdapter,
};
use crate::registry::{
    FrontendRuntimeId, LnbPhysicalIoPermit, LnbRegistryProfile, LnbRuntimeId,
    PreparedLnbAssignmentLease,
};
use crate::LnbBackendFailureDiagnosticRecord;

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) enum PreparedFrontendLnbAssignment {
    Unchanged,
    Apply {
        prepared_lease: PreparedLnbAssignmentLease,
    },
}

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) enum ExecutedFrontendLnbAssignment {
    Unchanged,
    Apply {
        prepared_lease: PreparedLnbAssignmentLease,
    },
}

impl PreparedFrontendLnbAssignment {
    pub(crate) fn execute(
        self,
        _permit: &LnbPhysicalIoPermit<'_>,
    ) -> ExecutedFrontendLnbAssignment {
        match self {
            Self::Unchanged => ExecutedFrontendLnbAssignment::Unchanged,
            Self::Apply { prepared_lease } => {
                // FrontendLnbRelationTxnはrelation/lease mutationだけを所有する。
                // setLnb()はここでelectrical-state backend I/Oを行わず、permitは既存caller向けの
                // serialization fenceとして維持し、electrical-state ownerはLnbRegistry/LnbControlTxnだけとする。
                ExecutedFrontendLnbAssignment::Apply { prepared_lease }
            }
        }
    }
}

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) struct PreparedLnbDiseqc {
    lnb_key: LnbRuntimeId,
    completion: PreparedLnbDiseqcCompletion,
    lnb_id: i32,
    message: LnbDiseqcMessage,
    backend: ServiceRuntimeLnbBackendSnapshot,
}

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) struct ExecutedLnbDiseqc {
    lnb_key: LnbRuntimeId,
    completion: PreparedLnbDiseqcCompletion,
    outcome: LnbBackendApplyOutcome,
}

impl PreparedLnbDiseqc {
    pub(crate) fn execute(self, permit: &LnbPhysicalIoPermit<'_>) -> ExecutedLnbDiseqc {
        let mut backend = ServiceRuntimeLnbProfileAdapter::new(self.backend, permit);
        let outcome = backend.send_diseqc_message(self.lnb_id, &self.message);
        ExecutedLnbDiseqc {
            lnb_key: self.lnb_key,
            completion: self.completion,
            outcome,
        }
    }
}

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) struct PreparedLnbLifecycleClose {
    lnb_key: LnbRuntimeId,
    runtime_close: PreparedLnbClose,
    backend: ServiceRuntimeLnbBackendSnapshot,
}

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) struct ExecutedLnbLifecycleClose {
    lnb_key: LnbRuntimeId,
    runtime_close: PreparedLnbClose,
    backend_result: LnbBackendApplyOutcome,
    failure_diagnostic: Option<LnbBackendFailureDiagnosticRecord>,
}

impl PreparedLnbLifecycleClose {
    #[cfg(test)]
    pub(crate) fn complete_for_test(
        self,
        backend_result: LnbBackendApplyOutcome,
    ) -> ExecutedLnbLifecycleClose {
        ExecutedLnbLifecycleClose {
            lnb_key: self.lnb_key,
            runtime_close: self.runtime_close,
            backend_result,
            failure_diagnostic: None,
        }
    }

    pub(crate) fn execute(self, permit: &LnbPhysicalIoPermit<'_>) -> ExecutedLnbLifecycleClose {
        let (backend_result, failure_diagnostic) = if self.runtime_close.requires_backend_io() {
            let mut backend = ServiceRuntimeLnbProfileAdapter::new(self.backend, permit);
            let result =
                backend.apply_lnb_state(self.runtime_close.lnb_id(), LnbElectricalState::safe());
            (result, backend.take_failure_diagnostic())
        } else {
            (LnbBackendApplyOutcome::Applied, None)
        };
        ExecutedLnbLifecycleClose {
            lnb_key: self.lnb_key,
            runtime_close: self.runtime_close,
            backend_result,
            failure_diagnostic,
        }
    }
}

/// LNB registryのmutation primitiveへアクセスするcall-local context。
///
/// relationとcontrolの正規authorityは`FrontendLnbRelationTxn`と
/// `LnbControlTxn`が保持する。このcontextは状態も呼出しを跨ぐtransaction境界も
/// 所有しない。
pub(crate) struct LnbMutationContext<'a> {
    runtime: &'a mut TunerServiceRuntime,
}

impl TunerServiceRuntime {
    pub(crate) fn lnb_mutation_context(&mut self) -> LnbMutationContext<'_> {
        LnbMutationContext { runtime: self }
    }
}

impl<'a> LnbMutationContext<'a> {
    pub(crate) fn prepare_frontend_lnb_assignment(
        &mut self,
        frontend_id: i32,
        lnb_id: i32,
    ) -> Result<PreparedFrontendLnbAssignment, HalError> {
        let frontend_key = FrontendRuntimeId(frontend_id);
        let lnb_key = LnbRuntimeId(lnb_id);
        if self.runtime.registry().frontend(frontend_key).is_none() {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "frontend id is missing for LNB binding",
            ));
        }
        let Some(entry) = self.runtime.registry().lnb(lnb_key) else {
            return Err(missing_lnb_error());
        };
        if entry.owner_frontend_id != frontend_key {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "LNB does not belong to this frontend",
            ));
        }
        ensure_lnb_open(
            self.runtime
                .registry()
                .lnb_runtime(lnb_key)
                .ok_or_else(missing_lnb_error)?,
        )?;
        let Some(prepared_lease) = self
            .runtime
            .registry_mut()
            .prepare_lnb_assignment_lease(frontend_key, lnb_key)?
        else {
            return Ok(PreparedFrontendLnbAssignment::Unchanged);
        };

        // setLnb()はfrontend-to-LNB relationとそのleaseだけを所有する。
        // pending relationを選択backendで表現可能か検証するが、ここでLNB electrical stateを再適用しない。
        // 永続electrical stateと物理I/OはLnbRegistry/LnbControlTxnが引き続き所有する。
        if let Err(error) = ServiceRuntimeLnbBackendSnapshot::new_with_pending_frontend(
            self.runtime.registry(),
            lnb_key,
            frontend_key,
        ) {
            if self
                .runtime
                .registry_mut()
                .abort_prepared_lnb_assignment_lease(prepared_lease)
            {
                return Err(map_lnb_failure(LnbFailureRecord {
                    lnb_id,
                    kind: error,
                    step: LnbFailureStep::ApplyBackend,
                }));
            }
            return Err(compose_primary_cleanup_failure(
                "LNB assignment backend validation failed and prepared lease abort failed",
                map_lnb_failure(LnbFailureRecord {
                    lnb_id,
                    kind: error,
                    step: LnbFailureStep::ApplyBackend,
                }),
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "prepared LNB assignment lease disappeared before abort",
                ),
            ));
        }

        Ok(PreparedFrontendLnbAssignment::Apply { prepared_lease })
    }

    pub(crate) fn commit_frontend_lnb_assignment(
        &mut self,
        executed: ExecutedFrontendLnbAssignment,
    ) -> Result<(), HalError> {
        let ExecutedFrontendLnbAssignment::Apply { prepared_lease } = executed else {
            return Ok(());
        };
        match self
            .runtime
            .registry_mut()
            .commit_prepared_lnb_assignment(prepared_lease)
        {
            Ok(()) => Ok(()),
            Err(commit_error) => {
                let (error, prepared_lease) = commit_error.into_parts();
                if self
                    .runtime
                    .registry_mut()
                    .abort_prepared_lnb_assignment_lease(prepared_lease)
                {
                    return Err(error);
                }
                Err(compose_primary_cleanup_failure(
                    "LNB assignment composite commit failed and prepared lease abort failed",
                    error,
                    HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "prepared LNB assignment lease disappeared after commit failure",
                    ),
                ))
            }
        }
    }

    pub(crate) fn prepare_lnb_diseqc(
        &mut self,
        lnb_id: i32,
        payload: &[u8],
    ) -> Result<PreparedLnbDiseqc, HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        if self.runtime.registry().lnb(lnb_key).is_none() {
            return Err(missing_lnb_error());
        }
        self.runtime
            .registry()
            .validate_lnb_diseqc(lnb_key)
            .map_err(map_lnb_failure)?;
        if payload.is_empty() {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DiSEqC message must not be empty",
            ));
        }
        let backend = ServiceRuntimeLnbBackendSnapshot::new(self.runtime.registry(), lnb_key)
            .map_err(|kind| {
                map_lnb_failure(LnbFailureRecord {
                    lnb_id,
                    kind,
                    step: LnbFailureStep::SendDiseqc,
                })
            })?;
        if !backend.supports_diseqc() {
            return Err(HalError::Unsupported(
                "DiSEqC is unavailable for this LNB profile",
            ));
        }
        let message = LnbDiseqcMessage::new(lnb_id, payload).map_err(map_lnb_failure)?;
        let completion = self
            .runtime
            .registry_mut()
            .prepare_lnb_diseqc(lnb_key)
            .map_err(map_lnb_failure)?;
        Ok(PreparedLnbDiseqc {
            lnb_key,
            completion,
            lnb_id,
            message,
            backend,
        })
    }

    pub(crate) fn finish_lnb_diseqc(
        &mut self,
        executed: ExecutedLnbDiseqc,
    ) -> Result<(), HalError> {
        self.runtime
            .registry_mut()
            .finish_lnb_diseqc(executed.lnb_key, executed.completion, executed.outcome)
            .map_err(map_lnb_failure)
    }

    pub(crate) fn open_lnb_for_public_id(&mut self, lnb_id: i32) -> Result<(), HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        if self.runtime.registry().lnb(lnb_key).is_none() {
            return Err(missing_lnb_error());
        }
        self.runtime
            .registry_mut()
            .reopen_lnb(lnb_key)
            .map_err(map_lnb_failure)
    }

    pub(crate) fn commit_lnb_callback_registration(&mut self, lnb_id: i32) -> Result<(), HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        if self.runtime.registry().lnb(lnb_key).is_none() {
            return Err(missing_lnb_error());
        }
        self.runtime
            .registry_mut()
            .set_lnb_callback_registered(lnb_key, true)
            .map_err(map_lnb_failure)
    }

    pub(crate) fn clear_lnb_callback_registration(&mut self, lnb_id: i32) -> Result<(), HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        if self.runtime.registry().lnb(lnb_key).is_none() {
            return Err(missing_lnb_error());
        }
        self.runtime
            .registry_mut()
            .set_lnb_callback_registered(lnb_key, false)
            .map_err(map_lnb_failure)
    }

    pub(crate) fn owned_lnb_ids_for_frontend(&mut self, frontend_id: i32) -> Vec<i32> {
        let frontend_key = FrontendRuntimeId(frontend_id);
        self.runtime
            .registry()
            .lnb_ids()
            .into_iter()
            .filter(|lnb_id| {
                self.runtime
                    .registry()
                    .lnb(*lnb_id)
                    .map(|entry| entry.owner_frontend_id == frontend_key)
                    .unwrap_or(false)
            })
            .map(|lnb_id| lnb_id.0)
            .collect()
    }

    pub(crate) fn prepare_lnb_lifecycle_close(
        &mut self,
        lnb_id: i32,
        reason: LnbLifecycleReason,
    ) -> Result<PreparedLnbLifecycleClose, HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        let registry = self.runtime.registry();
        let owner_frontend_id = registry
            .lnb(lnb_key)
            .ok_or_else(missing_lnb_error)?
            .owner_frontend_id;
        let quarantined = registry
            .lnb_runtime(lnb_key)
            .is_some_and(|lnb| lnb.state() == LnbRuntimeState::Quarantined);
        let physical_recovery = registry
            .lnb_close_requires_quarantine_recovery(lnb_key, reason)
            .map_err(map_lnb_failure)?;
        if quarantined {
            for frontend_id in self.runtime.registry().lnb_rail_frontend_ids(lnb_key) {
                // 論理解放でpeerの物理給電・workerには触れない。物理回収する場合だけレール全体を照合する。
                if !physical_recovery && frontend_id != owner_frontend_id {
                    continue;
                }
                let control_fd = self
                    .runtime
                    .registry()
                    .frontend_runtime(frontend_id)
                    .and_then(|frontend| frontend.px4_control_fd());
                if let Some(control_fd) = control_fd {
                    if control_fd.has_active_worker()? {
                        return Err(HalError::invalid_state(
                            HalInvalidStateKind::InvalidLifecycle,
                            "LNB close recovery still has an active worker",
                        ));
                    }
                }
                if self
                    .runtime
                    .frontend_txn()
                    .has_uncollected_frontend_cleanup(frontend_id.0, None)
                {
                    return Err(HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "LNB close recovery still has frontend cleanup obligations",
                    ));
                }
            }
        }
        let backend = ServiceRuntimeLnbBackendSnapshot::new(self.runtime.registry(), lnb_key)
            .map_err(|kind| {
                map_lnb_failure(LnbFailureRecord {
                    lnb_id,
                    kind,
                    step: LnbFailureStep::ApplyBackend,
                })
            })?;
        let runtime_close = self
            .runtime
            .registry_mut()
            .prepare_lnb_close(lnb_key, reason)
            .map_err(map_lnb_failure)?;
        Ok(PreparedLnbLifecycleClose {
            lnb_key,
            runtime_close,
            backend,
        })
    }

    pub(crate) fn finish_lnb_lifecycle_close(
        &mut self,
        executed: ExecutedLnbLifecycleClose,
    ) -> Result<(), HalError> {
        if let Some(record) = executed.failure_diagnostic.clone() {
            self.runtime.record_lnb_backend_failure_diagnostic(record);
        }
        self.runtime
            .registry_mut()
            .finish_lnb_close(
                executed.lnb_key,
                executed.runtime_close,
                executed.backend_result,
            )
            .map_err(map_lnb_failure)
    }

    pub(crate) fn record_lnb_drop_leak(&mut self, lnb_id: i32) -> Result<(), HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        if self.runtime.registry().lnb(lnb_key).is_none() {
            return Err(missing_lnb_error());
        }
        self.runtime
            .registry_mut()
            .record_lnb_drop_leak(lnb_key)
            .map_err(map_lnb_failure)
    }
}

pub(crate) fn missing_lnb_error() -> HalError {
    HalError::invalid_argument(
        HalInvalidArgumentKind::NumericRange,
        "LNB runtime id is missing",
    )
}

fn lnb_state_error() -> HalError {
    HalError::invalid_state(
        HalInvalidStateKind::InvalidLifecycle,
        "LNB runtime is not open",
    )
}

pub(crate) fn ensure_lnb_open(runtime: &LnbRuntime) -> Result<(), HalError> {
    if runtime.state() == LnbRuntimeState::Open {
        Ok(())
    } else {
        Err(lnb_state_error())
    }
}

pub(crate) fn map_lnb_failure(record: LnbFailureRecord) -> HalError {
    match record.kind {
        LnbFailureKind::InvalidState => lnb_state_error(),
        LnbFailureKind::GenerationOverflow => HalError::internal(
            HalInternalKind::InvariantViolation,
            "LNB generation overflow",
        ),
        LnbFailureKind::DiseqcInvalidMessage => HalError::invalid_argument(
            HalInvalidArgumentKind::NumericRange,
            "DiSEqC message length is invalid",
        ),
        LnbFailureKind::DiseqcUnsupported => {
            HalError::Unsupported("DiSEqC is unavailable for this LNB profile")
        }
        LnbFailureKind::BackendApplyFailed | LnbFailureKind::DropWithoutClose => {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "LNB transaction failed",
            )
        }
    }
}

fn runtime_voltage(request: LnbVoltageRequest) -> RuntimeLnbVoltage {
    match request {
        LnbVoltageRequest::None => RuntimeLnbVoltage::None,
        LnbVoltageRequest::Voltage11V => RuntimeLnbVoltage::Voltage11V,
        LnbVoltageRequest::Voltage15V => RuntimeLnbVoltage::Voltage15V,
    }
}

pub(crate) fn validate_voltage_for_profile(
    profile: LnbRegistryProfile,
    request: LnbVoltageRequest,
) -> Result<RuntimeLnbVoltage, HalError> {
    match (profile, request) {
        (_, LnbVoltageRequest::None)
        | (LnbRegistryProfile::EarthPt1FixedLnb, LnbVoltageRequest::Voltage11V)
        | (LnbRegistryProfile::EarthPt1FixedLnb, LnbVoltageRequest::Voltage15V)
        | (LnbRegistryProfile::Px4Device15VOnly, LnbVoltageRequest::Voltage15V) => {
            Ok(runtime_voltage(request))
        }
        (LnbRegistryProfile::Px4Device15VOnly, LnbVoltageRequest::Voltage11V)
        | (LnbRegistryProfile::NoPower, LnbVoltageRequest::Voltage11V)
        | (LnbRegistryProfile::NoPower, LnbVoltageRequest::Voltage15V) => Err(
            HalError::Unsupported("LNB voltage is unavailable for this fixed profile"),
        ),
    }
}

pub(crate) fn validate_tone_for_profile(
    request: LnbToneRequest,
) -> Result<RuntimeLnbTone, HalError> {
    match request {
        LnbToneRequest::None => Ok(RuntimeLnbTone::Off),
        LnbToneRequest::Continuous => Err(HalError::Unsupported(
            "LNB continuous tone is unavailable for this fixed profile",
        )),
    }
}

pub(crate) fn validate_position_for_profile(
    request: LnbSetSatellitePositionRequest,
) -> Result<Option<i32>, HalError> {
    if request.position == 0 {
        Ok(None)
    } else {
        Err(HalError::Unsupported(
            "LNB satellite position is unavailable for this fixed profile",
        ))
    }
}
