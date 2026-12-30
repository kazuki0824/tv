mod lnb_backend_adapter;
pub(crate) mod lnb_control_txn;

use maleicacid_tuner_hal2_common::{
    HalError, HalInternalKind, HalInvalidArgumentKind, HalInvalidStateKind,
};
use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
use maleicacid_tuner_hal2_lnb::{
    LnbBackendApplyOutcome, LnbBackendOps, LnbCompletionFailure, LnbDiseqcMessage,
    LnbElectricalState, LnbFailureKind, LnbFailureRecord, LnbFailureStep, LnbLifecycleReason,
    LnbRuntimeState, LnbVoltage as RuntimeLnbVoltage, PreparedLnbClose,
    PreparedLnbDiseqcCompletion,
};

use self::lnb_backend_adapter::{
    ServiceRuntimeLnbBackendSnapshot, ServiceRuntimeLnbProfileAdapter,
};
use super::TunerServiceRuntime;
use crate::registry::{LnbPhysicalIoPermit, LnbRegistryProfile, LnbRuntimeId};
use crate::LnbBackendFailureDiagnosticRecord;

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]

pub(crate) struct PreparedLnbDiseqc {
    lnb_key: LnbRuntimeId,
    completion: PreparedLnbDiseqcCompletion,
    lnb_id: i32,
    message: LnbDiseqcMessage,
    backend: ServiceRuntimeLnbBackendSnapshot,
}

#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
#[derive(Debug)]
pub(crate) struct ExecutedLnbDiseqc {
    lnb_key: LnbRuntimeId,
    completion: PreparedLnbDiseqcCompletion,
    outcome: LnbBackendApplyOutcome,
}

/// 完了先が拒否した場合だけ、診断を含む既知の結果と一回限りの票を返す。
#[must_use = "拒否された完了票は発行元runtimeへ戻す必要があります"]
#[derive(Debug)]
pub(crate) enum LnbTxnCompletionFailure<T> {
    Rejected { error: HalError, completed: T },
    Failed(HalError),
}

impl<T> LnbTxnCompletionFailure<T> {
    /// 呼出し側が発行元runtimeを保持する出口でのみHalErrorへ変換する。
    pub(crate) fn into_issuer_failure(self) -> HalError {
        match self {
            Self::Rejected { error, completed } => {
                // 発行元と同じruntime・物理gateを保持する呼出しでのみ到達する不整合。
                drop(completed);
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    format!("issuing LNB runtime rejected its own completion: {error:?}"),
                )
            }
            Self::Failed(error) => error,
        }
    }
}

impl PreparedLnbDiseqc {
    pub(crate) fn execute(self, permit: &LnbPhysicalIoPermit<'_>) -> ExecutedLnbDiseqc {
        let outcome = ServiceRuntimeLnbProfileAdapter::new(self.backend, permit).map_or(
            LnbBackendApplyOutcome::Rejected(LnbFailureKind::InvalidState),
            |mut backend| backend.send_diseqc_message(self.lnb_id, &self.message),
        );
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
#[derive(Debug)]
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
        let (backend_result, failure_diagnostic) =
            match ServiceRuntimeLnbProfileAdapter::new(self.backend, permit) {
                Some(mut backend) if self.runtime_close.requires_backend_io() => {
                    let result = backend
                        .apply_lnb_state(self.runtime_close.lnb_id(), LnbElectricalState::safe());
                    (result, backend.take_failure_diagnostic())
                }
                Some(_) => (LnbBackendApplyOutcome::Applied, None),
                None => (
                    LnbBackendApplyOutcome::Rejected(LnbFailureKind::InvalidState),
                    None,
                ),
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
    ) -> Result<(), LnbTxnCompletionFailure<ExecutedLnbDiseqc>> {
        let lnb_key = executed.lnb_key;
        match self.runtime.registry_mut().finish_lnb_diseqc(
            lnb_key,
            executed.completion,
            executed.outcome,
        ) {
            Ok(()) => Ok(()),
            Err(LnbCompletionFailure::Failed(failure)) => {
                Err(LnbTxnCompletionFailure::Failed(map_lnb_failure(failure)))
            }
            Err(LnbCompletionFailure::Rejected {
                failure,
                prepared,
                outcome,
            }) => Err(LnbTxnCompletionFailure::Rejected {
                error: map_lnb_failure(failure),
                completed: ExecutedLnbDiseqc {
                    lnb_key,
                    completion: prepared,
                    outcome,
                },
            }),
        }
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

    pub(crate) fn prepare_lnb_lifecycle_close(
        &mut self,
        lnb_key: LnbRuntimeId,
        reason: LnbLifecycleReason,
    ) -> Result<PreparedLnbLifecycleClose, HalError> {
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
        // 論理解放済みのpeerに残っているreaderも、最後の物理OFFの対象となる。
        let physical_close = if quarantined {
            physical_recovery
        } else {
            registry
                .lnb_close_requires_backend_io(lnb_key, reason)
                .map_err(map_lnb_failure)?
        };
        if physical_close && registry.lnb_has_active_control_worker(lnb_key)? {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "LNB physical close still has an active worker",
            ));
        }
        if quarantined {
            let frontend_ids: Vec<_> = self
                .runtime
                .registry()
                .lnb_rail_frontend_ids(lnb_key)
                .collect();
            for frontend_id in frontend_ids {
                // 論理解放でpeerの物理給電・workerには触れない。物理回収する場合だけレール全体を照合する。
                if !physical_recovery && frontend_id != owner_frontend_id {
                    continue;
                }
                // 固定給電解放と同じく正規の物理回収受付を照合し、slotの残存だけでは拒否しない。
                if self
                    .runtime
                    .frontend_txn()
                    .has_frontend_cleanup_obligations(frontend_id, None)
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
                    lnb_id: lnb_key.0,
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
    ) -> Result<(), LnbTxnCompletionFailure<ExecutedLnbLifecycleClose>> {
        let ExecutedLnbLifecycleClose {
            lnb_key,
            runtime_close,
            backend_result,
            failure_diagnostic,
        } = executed;
        let accepted = match self.runtime.registry_mut().finish_lnb_close(
            lnb_key,
            runtime_close,
            backend_result,
        ) {
            Ok(()) => Ok(()),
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
                    completed: ExecutedLnbLifecycleClose {
                        lnb_key,
                        runtime_close: prepared,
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

#[cfg(test)]
#[test]
fn close_and_diseqc_preparation_and_completion_are_one_shot() {
    static_assertions::assert_not_impl_any!(PreparedLnbLifecycleClose: Clone, Copy);
    static_assertions::assert_not_impl_any!(ExecutedLnbLifecycleClose: Clone, Copy);
    static_assertions::assert_not_impl_any!(PreparedLnbDiseqc: Clone, Copy);
    static_assertions::assert_not_impl_any!(ExecutedLnbDiseqc: Clone, Copy);
    let _: fn(PreparedLnbLifecycleClose, &LnbPhysicalIoPermit<'_>) -> ExecutedLnbLifecycleClose =
        PreparedLnbLifecycleClose::execute;
    let _: fn(
        &mut LnbMutationContext<'static>,
        ExecutedLnbLifecycleClose,
    ) -> Result<(), LnbTxnCompletionFailure<ExecutedLnbLifecycleClose>> =
        LnbMutationContext::<'static>::finish_lnb_lifecycle_close;
    let _: fn(PreparedLnbDiseqc, &LnbPhysicalIoPermit<'_>) -> ExecutedLnbDiseqc =
        PreparedLnbDiseqc::execute;
    let _: fn(
        &mut LnbMutationContext<'static>,
        ExecutedLnbDiseqc,
    ) -> Result<(), LnbTxnCompletionFailure<ExecutedLnbDiseqc>> =
        LnbMutationContext::<'static>::finish_lnb_diseqc;
}
