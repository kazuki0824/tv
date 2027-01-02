use maleicacid_tuner_hal2_common::{
    FrontendBackendKind, FrontendDevicePath, HalError, HalInternalKind,
};
use maleicacid_tuner_hal2_device::{
    apply_frontend_backend_lnb_voltage_classified, FrontendBackendLnbApplyOutcome,
    FrontendBackendLnbApplyPlan, FrontendControlFd, FrontendLnbVoltage,
};
use maleicacid_tuner_hal2_lnb::{
    LnbBackendApplyOutcome, LnbElectricalState, LnbFailureKind, LnbFailureRecord, LnbFailureStep,
    LnbTone, LnbVoltage,
};

use super::map_lnb_failure;
use crate::boot::TunerServiceRuntime;
use crate::registry::{
    FrontendRuntimeId, LnbPhysicalIoAuthority, LnbPhysicalIoPermit, LnbRegistryProfile,
    LnbRuntimeId,
};
use crate::{LnbBackendFailureClass, LnbBackendFailureDiagnosticRecord};

#[derive(Debug)]
struct LnbFrontendIoSnapshot {
    frontend_id: FrontendRuntimeId,
    backend: FrontendBackendKind,
    device_path: std::path::PathBuf,
    control_fd: FrontendControlFd,
}

#[derive(Debug)]
pub(super) struct ServiceRuntimeLnbBackendSnapshot {
    target_lnb_id: LnbRuntimeId,
    profile: LnbRegistryProfile,
    frontend: LnbFrontendIoSnapshot,
    authority: LnbPhysicalIoAuthority,
}

impl ServiceRuntimeLnbBackendSnapshot {
    pub(super) fn new(
        service: &mut TunerServiceRuntime,
        target_lnb_id: LnbRuntimeId,
    ) -> Result<Self, HalError> {
        let failed = |kind| {
            map_lnb_failure(LnbFailureRecord {
                lnb_id: target_lnb_id.0,
                kind,
                step: LnbFailureStep::ApplyBackend,
            })
        };
        let registry = service.registry();
        let entry = registry
            .lnb(target_lnb_id)
            .ok_or_else(|| failed(LnbFailureKind::BackendApplyFailed))?;
        registry.validated_lnb_frontend(entry).map_err(failed)?;
        let frontend_entry = registry
            .lnb_control_frontend(target_lnb_id)
            .ok_or_else(|| failed(LnbFailureKind::BackendApplyFailed))?;
        let Some(runtime) = registry.frontend_runtime(frontend_entry.id) else {
            let error = HalError::internal(
                HalInternalKind::InvariantViolation,
                "LNB voltage application requires shared control FD",
            );
            let record = LnbBackendFailureDiagnosticRecord {
                lnb_id: target_lnb_id.0,
                frontend_id: frontend_entry.id.0,
                backend: frontend_entry.backend,
                device_path: frontend_entry.device_path.clone(),
                class: LnbBackendFailureClass::Rejected,
                error: error.clone(),
            };
            service.record_lnb_backend_failure_diagnostic(record);
            return Err(error);
        };
        let frontend = LnbFrontendIoSnapshot {
            frontend_id: frontend_entry.id,
            backend: frontend_entry.backend,
            device_path: frontend_entry.device_path.clone(),
            control_fd: runtime.frontend_control_fd(),
        };
        let authority = registry
            .lnb_physical_io_authority(target_lnb_id)
            .ok_or_else(|| failed(LnbFailureKind::BackendApplyFailed))?;
        Ok(Self {
            target_lnb_id,
            profile: entry.profile,
            frontend,
            authority,
        })
    }
}

pub(super) struct ServiceRuntimeLnbProfileAdapter<'permit, 'gate> {
    snapshot: ServiceRuntimeLnbBackendSnapshot,
    _permit: &'permit LnbPhysicalIoPermit<'gate>,
    failure_diagnostic: Option<LnbBackendFailureDiagnosticRecord>,
}

impl<'permit, 'gate> ServiceRuntimeLnbProfileAdapter<'permit, 'gate> {
    pub(super) fn new(
        snapshot: ServiceRuntimeLnbBackendSnapshot,
        permit: &'permit LnbPhysicalIoPermit<'gate>,
    ) -> Option<Self> {
        if !snapshot.authority.matches_permit(permit) {
            return None;
        }
        Some(Self {
            snapshot,
            _permit: permit,
            failure_diagnostic: None,
        })
    }

    /// 同じFDの保持だけを照会する。電圧の確定値・省略可否は準備済み変更の所有者が扱う。
    pub(super) fn has_retained_dvb_power(
        &self,
        lnb_id: LnbRuntimeId,
        state: LnbElectricalState,
    ) -> Result<bool, HalError> {
        if lnb_id != self.snapshot.target_lnb_id
            || self.snapshot.frontend.backend != FrontendBackendKind::LinuxDvb
            || state.voltage == LnbVoltage::None
            || !profile_accepts_state(self.snapshot.profile, state)
        {
            return Ok(false);
        }
        self.snapshot.frontend.control_fd.has_retained_power()
    }

    pub(super) fn record_rejected_control_error(
        &mut self,
        lnb_id: i32,
        error: HalError,
    ) -> LnbBackendApplyOutcome {
        self.record_backend_failure(lnb_id, LnbBackendFailureClass::Rejected, error)
    }

    fn record_backend_failure(
        &mut self,
        lnb_id: i32,
        class: LnbBackendFailureClass,
        error: HalError,
    ) -> LnbBackendApplyOutcome {
        let frontend = &self.snapshot.frontend;
        self.failure_diagnostic = Some(LnbBackendFailureDiagnosticRecord {
            lnb_id,
            frontend_id: frontend.frontend_id.0,
            backend: frontend.backend,
            device_path: frontend.device_path.clone(),
            class,
            error,
        });
        match class {
            LnbBackendFailureClass::Rejected => {
                LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
            }
            LnbBackendFailureClass::Indeterminate => LnbBackendApplyOutcome::Indeterminate,
        }
    }

    pub(super) fn take_failure_diagnostic(&mut self) -> Option<LnbBackendFailureDiagnosticRecord> {
        self.failure_diagnostic.take()
    }

    pub(super) fn apply_lnb_state(
        &mut self,
        lnb_id: LnbRuntimeId,
        state: LnbElectricalState,
    ) -> LnbBackendApplyOutcome {
        if lnb_id != self.snapshot.target_lnb_id {
            return LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed);
        }
        let profile = self.snapshot.profile;
        if !profile_accepts_state(profile, state) {
            return LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed);
        }
        if profile != LnbRegistryProfile::NoPower {
            let frontend = &self.snapshot.frontend;
            let plan = FrontendBackendLnbApplyPlan::new(
                frontend.backend,
                FrontendDevicePath::new(frontend.device_path.clone()),
                device_voltage(state.voltage),
                frontend.control_fd.clone(),
            );
            let outcome = apply_frontend_backend_lnb_voltage_classified(&plan);
            match outcome {
                FrontendBackendLnbApplyOutcome::Applied => {}
                FrontendBackendLnbApplyOutcome::Rejected(error) => {
                    return self.record_backend_failure(
                        lnb_id.0,
                        LnbBackendFailureClass::Rejected,
                        error,
                    )
                }
                FrontendBackendLnbApplyOutcome::Indeterminate(error) => {
                    return self.record_backend_failure(
                        lnb_id.0,
                        LnbBackendFailureClass::Indeterminate,
                        error,
                    )
                }
            }
        }
        LnbBackendApplyOutcome::Applied
    }
}

fn device_voltage(voltage: LnbVoltage) -> FrontendLnbVoltage {
    match voltage {
        LnbVoltage::None => FrontendLnbVoltage::None,
        LnbVoltage::Voltage11V => FrontendLnbVoltage::Voltage11V,
        LnbVoltage::Voltage15V => FrontendLnbVoltage::Voltage15V,
    }
}

fn profile_accepts_state(profile: LnbRegistryProfile, state: LnbElectricalState) -> bool {
    match profile {
        LnbRegistryProfile::Px4Device15VOnly => {
            matches!(state.voltage, LnbVoltage::None | LnbVoltage::Voltage15V)
                && state.tone == LnbTone::Off
                && state.satellite_position.is_none()
        }
        LnbRegistryProfile::EarthPt1FixedLnb => {
            state.tone == LnbTone::Off && state.satellite_position.is_none()
        }
        LnbRegistryProfile::NoPower => state == LnbElectricalState::safe(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
    use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;

    #[test]
    fn no_power_safe_apply_requires_no_retained_fd_or_physical_io() {
        let id = LnbRuntimeId(10001);
        let mut service = runtime_with_lnb(LnbRegistryProfile::NoPower);
        let authority = service.registry().lnb_physical_io_authority(id).unwrap();
        authority
            .execute(|permit| {
                let snapshot = ServiceRuntimeLnbBackendSnapshot::new(&mut service, id)?;
                assert!(!snapshot.frontend.control_fd.has_retained_power()?);
                let mut adapter = ServiceRuntimeLnbProfileAdapter::new(snapshot, &permit).unwrap();
                assert_eq!(
                    adapter.apply_lnb_state(id, LnbElectricalState::safe()),
                    LnbBackendApplyOutcome::Applied
                );
                assert!(adapter.take_failure_diagnostic().is_none());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn quarantined_close_checks_owner_for_logical_and_entire_rail_for_physical() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::frontend_power_profile_runtime;
        use maleicacid_tuner_hal2_common::{
            FrontendIsdbtPartialReceptionRequirement, FrontendStreamIdKind, FrontendSystem,
            FrontendTuneRequest, HalInvalidStateKind,
        };
        use maleicacid_tuner_hal2_device::{FrontendWorkerCancelReason, FrontendWorkerKind};
        use maleicacid_tuner_hal2_lnb::{LnbLifecycleReason, LnbRuntimeState};
        use std::sync::mpsc;
        use std::time::Duration;

        let a = LnbRuntimeId(10001);
        let b = LnbRuntimeId(10002);
        let reason = LnbLifecycleReason::OwnerLoss;
        let request = FrontendTuneRequest {
            system: FrontendSystem::IsdbS,
            frequency: 1_049_480_000,
            end_frequency: None,
            stream_id: Some(0x4010),
            stream_id_kind: Some(FrontendStreamIdKind::AbsoluteStreamId),
            bandwidth_hz: None,
            symbol_rate: Some(28_860_000),
            isdbt_layer_settings: Vec::new(),
            partial_reception: FrontendIsdbtPartialReceptionRequirement::Unspecified,
        };
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for logical in [false, true] {
                for worker_id in [1, 2] {
                    let (mut service, _adapter) =
                        frontend_power_profile_runtime(profile, true, false);
                    crate::tests::apply_public_voltage_for_test(
                        &mut service,
                        a.0,
                        LnbVoltageRequest::Voltage15V,
                    );
                    if logical {
                        crate::tests::apply_public_voltage_for_test(
                            &mut service,
                            b.0,
                            LnbVoltageRequest::Voltage15V,
                        );
                    }
                    let generation = crate::tests::commit_single_candidate_auto_scan_for_test(
                        &mut service,
                        worker_id,
                        &request,
                    );
                    let (started, running) = mpsc::channel();
                    let (release, waiting) = mpsc::channel();
                    crate::tests::start_frontend_worker_fixture(
                        &mut service,
                        worker_id,
                        FrontendWorkerKind::Scan,
                        generation,
                        move |_| {
                            started.send(()).unwrap();
                            let _ = waiting.recv();
                            Ok(())
                        },
                    )
                    .unwrap();
                    running.recv_timeout(Duration::from_secs(2)).unwrap();
                    assert!(service
                        .has_frontend_cleanup_obligations(FrontendRuntimeId(worker_id), None));
                    assert!(!service.registry().lnb_has_active_control_worker(a).unwrap());
                    service
                        .lnb_mutation_context()
                        .record_lnb_drop_leak(a.0)
                        .unwrap();
                    assert_eq!(
                        service
                            .registry()
                            .lnb_close_requires_quarantine_recovery(a, reason),
                        Ok(!logical)
                    );
                    let authority = service.registry().lnb_physical_io_authority(a).unwrap();
                    authority
                        .execute(|_| {
                            let prepared = service
                                .lnb_mutation_context()
                                .prepare_lnb_lifecycle_close(a, reason);
                            if logical && worker_id == 2 {
                                let completed = prepared
                                    .unwrap()
                                    .complete_for_test(LnbBackendApplyOutcome::Applied);
                                assert_eq!(
                                    service
                                        .lnb_mutation_context()
                                        .finish_lnb_lifecycle_close(completed)
                                        .unwrap(),
                                    LnbRuntimeState::Quarantined
                                );
                                assert_eq!(
                                    service
                                        .registry()
                                        .lnb_runtime(a)
                                        .unwrap()
                                        .public_voltage_demand(),
                                    None
                                );
                            } else {
                                assert_eq!(
                                    prepared.err(),
                                    Some(HalError::invalid_state(
                                        HalInvalidStateKind::InvalidLifecycle,
                                        "LNB close recovery still has frontend cleanup obligations"
                                    ))
                                );
                                assert_eq!(
                                    service
                                        .registry()
                                        .lnb_runtime(a)
                                        .unwrap()
                                        .public_voltage_demand(),
                                    Some(LnbVoltage::Voltage15V)
                                );
                            }
                            assert_eq!(
                                service.registry().lnb_committed_rail_voltage(a),
                                Some(LnbVoltage::Voltage15V)
                            );
                            assert_eq!(
                                service
                                    .registry()
                                    .lnb_runtime(b)
                                    .unwrap()
                                    .public_voltage_demand(),
                                logical.then_some(LnbVoltage::Voltage15V)
                            );
                            Ok(())
                        })
                        .unwrap();
                    let ticket = service.frontend_txn().request_worker_stop_for_join(
                        FrontendRuntimeId(worker_id),
                        FrontendWorkerKind::Scan,
                        FrontendWorkerCancelReason::FrontendClosing,
                    );
                    release.send(()).unwrap();
                    assert!(matches!(
                        ticket.complete(),
                        maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome::Completed {
                            result: Ok(()),
                            cleanup_result: Ok(()),
                            ..
                        }
                    ));
                }
            }
        }
    }

    #[cfg(feature = "test-px4-session")]
    fn confirm_public_voltage_for_test(
        service: &mut crate::TunerServiceRuntime,
        id: LnbRuntimeId,
        voltage: LnbVoltageRequest,
        retain_fd: bool,
    ) -> Result<FrontendControlFd, HalError> {
        let initial = service.lnb_control_txn().prepare_voltage(id.0, voltage)?;
        let control = service
            .registry()
            .frontend_runtime(FrontendRuntimeId(1))
            .unwrap()
            .frontend_control_fd();
        if retain_fd {
            assert_eq!(
                control.retain_dvb_power_for_test(std::fs::File::open("/dev/null").unwrap()),
                FrontendBackendLnbApplyOutcome::Applied
            );
        }
        service
            .lnb_control_txn()
            .finish(initial.complete_for_test(LnbBackendApplyOutcome::Applied))
            .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
        Ok(control)
    }

    #[test]
    fn completed_lnb_io_returns_to_issuing_service_with_its_failure_diagnostic() {
        use crate::boot::lnb_txn::LnbTxnCompletionFailure;
        use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb_on_device;
        use crate::StartupDiagnosticRecord;
        use maleicacid_tuner_hal2_lnb::{LnbLifecycleReason, LnbRuntimeState};

        #[derive(Clone, Copy, Debug)]
        enum Operation {
            Public15,
            PublicOff,
            FixedOff,
            Close(LnbLifecycleReason),
        }

        let id = LnbRuntimeId(10001);
        let frontend = FrontendRuntimeId(1);
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            // 成功は完了結果を注入し、明示拒否(open失敗)・結果不明(ioctl失敗)は実FDで得る。
            for operation in [
                Operation::Public15,
                Operation::PublicOff,
                Operation::FixedOff,
                Operation::Close(LnbLifecycleReason::PublicClose),
                Operation::Close(LnbLifecycleReason::OwnerLoss),
            ] {
                for (expected, path, diagnostic_class) in [
                    (LnbBackendApplyOutcome::Applied, "/dev/null", None),
                    (
                        LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
                        "/dev/null/missing",
                        Some(LnbBackendFailureClass::Rejected),
                    ),
                    (
                        LnbBackendApplyOutcome::Indeterminate,
                        "/dev/null",
                        Some(LnbBackendFailureClass::Indeterminate),
                    ),
                ] {
                    let mut issuer = runtime_with_lnb_on_device(profile, path);
                    let mut other = runtime_with_lnb_on_device(profile, "/dev/zero");
                    if matches!(operation, Operation::FixedOff) {
                        assert!(issuer
                            .registry_mut_for_test()
                            .retain_frontend_fixed_power_lease(frontend, id)
                            .unwrap()
                            .is_new());
                        let on = issuer
                            .lnb_control_txn()
                            .prepare_internal_fixed_15v(id)
                            .unwrap();
                        issuer
                            .lnb_control_txn()
                            .finish(on.complete_for_test(LnbBackendApplyOutcome::Applied))
                            .unwrap();
                    } else if !matches!(operation, Operation::Public15) {
                        crate::tests::apply_public_voltage_for_test(
                            &mut issuer,
                            id.0,
                            LnbVoltageRequest::Voltage15V,
                        );
                    }

                    let initial_voltage = issuer.registry().lnb_committed_rail_voltage(id);
                    let target_voltage = if matches!(operation, Operation::Public15) {
                        Some(LnbVoltage::Voltage15V)
                    } else {
                        Some(LnbVoltage::None)
                    };
                    let issuer_diagnostics = issuer.diagnostics().len();
                    let other_diagnostics = other.diagnostics().len();
                    let other_authority = other.registry().lnb_physical_io_authority(id).unwrap();
                    let other_completed = other_authority
                        .execute(|_| {
                            Ok(other
                                .lnb_control_txn()
                                .prepare_voltage(id.0, LnbVoltageRequest::Voltage15V)?
                                .complete_for_test(LnbBackendApplyOutcome::Applied))
                        })
                        .unwrap();
                    let authority = issuer.registry().lnb_physical_io_authority(id).unwrap();
                    authority
                        .execute(|permit| {
                            if let Operation::Close(reason) = operation {
                                let prepared = issuer
                                    .lnb_mutation_context()
                                    .prepare_lnb_lifecycle_close(id, reason)?;
                                let completed = if expected == LnbBackendApplyOutcome::Applied {
                                    prepared.complete_for_test(expected)
                                } else {
                                    prepared.execute(&permit)
                                };
                                assert_eq!(
                                    completed.backend_result, expected,
                                    "{profile:?}/{operation:?}"
                                );
                                let issuing_state =
                                    issuer.registry().lnb_runtime(id).unwrap().state();
                                let Err(LnbTxnCompletionFailure::Rejected { completed, .. }) =
                                    other
                                        .lnb_mutation_context()
                                        .finish_lnb_lifecycle_close(completed)
                                else {
                                    panic!("wrong service must return close completion")
                                };
                                assert_eq!(
                                    issuer.registry().lnb_runtime(id).unwrap().state(),
                                    issuing_state
                                );
                                assert_eq!(issuer.diagnostics().len(), issuer_diagnostics);
                                assert_eq!(other.diagnostics().len(), other_diagnostics);
                                assert_eq!(completed.backend_result, expected);
                                let result = issuer
                                    .lnb_mutation_context()
                                    .finish_lnb_lifecycle_close(completed);
                                if expected == LnbBackendApplyOutcome::Applied {
                                    result.unwrap();
                                } else {
                                    assert!(matches!(
                                        result,
                                        Err(LnbTxnCompletionFailure::Failed(_))
                                    ));
                                }
                            } else {
                                let mut txn = issuer.lnb_control_txn();
                                let prepared = match operation {
                                    Operation::Public15 => {
                                        txn.prepare_voltage(id.0, LnbVoltageRequest::Voltage15V)?
                                    }
                                    Operation::PublicOff => {
                                        txn.prepare_voltage(id.0, LnbVoltageRequest::None)?
                                    }
                                    Operation::FixedOff => {
                                        txn.prepare_internal_fixed_off(id, frontend)?
                                    }
                                    // closeは直前のif letで処理済みのため到達しない。
                                    Operation::Close(_) => unreachable!(),
                                };
                                let completed = if expected == LnbBackendApplyOutcome::Applied {
                                    prepared.complete_for_test(expected)
                                } else {
                                    prepared.execute(&permit)
                                };
                                assert_eq!(
                                    completed.backend_result(),
                                    expected,
                                    "{profile:?}/{operation:?}"
                                );
                                let Err(LnbTxnCompletionFailure::Rejected { completed, .. }) =
                                    other.lnb_control_txn().finish(completed)
                                else {
                                    panic!("wrong service must return control completion")
                                };
                                assert_eq!(
                                    issuer.registry().lnb_runtime(id).unwrap().state(),
                                    LnbRuntimeState::Applying
                                );
                                assert_eq!(issuer.diagnostics().len(), issuer_diagnostics);
                                assert_eq!(other.diagnostics().len(), other_diagnostics);
                                assert_eq!(completed.backend_result(), expected);
                                let result = issuer.lnb_control_txn().finish(completed);
                                if expected == LnbBackendApplyOutcome::Applied {
                                    result.unwrap();
                                } else {
                                    assert!(matches!(
                                        result,
                                        Err(LnbTxnCompletionFailure::Failed(_))
                                    ));
                                }
                            }
                            assert_eq!(
                                other.registry().lnb_runtime(id).unwrap().state(),
                                LnbRuntimeState::Applying
                            );
                            assert_eq!(other.diagnostics().len(), other_diagnostics);
                            let (state, committed) = match expected {
                                LnbBackendApplyOutcome::Applied => (
                                    if matches!(operation, Operation::Close(_)) {
                                        LnbRuntimeState::Closed
                                    } else {
                                        LnbRuntimeState::Open
                                    },
                                    target_voltage,
                                ),
                                LnbBackendApplyOutcome::Rejected(_) => (
                                    if matches!(operation, Operation::Close(_)) {
                                        LnbRuntimeState::Failed
                                    } else {
                                        LnbRuntimeState::Open
                                    },
                                    initial_voltage,
                                ),
                                LnbBackendApplyOutcome::Indeterminate => {
                                    (LnbRuntimeState::Quarantined, None)
                                }
                            };
                            assert_eq!(
                                issuer.registry().lnb_runtime(id).unwrap().state(),
                                state,
                                "{profile:?}/{operation:?}/{expected:?}"
                            );
                            assert_eq!(issuer.registry().lnb_committed_rail_voltage(id), committed);
                            assert_eq!(
                                issuer.diagnostics().len(),
                                issuer_diagnostics + usize::from(diagnostic_class.is_some())
                            );
                            if let Some(class) = diagnostic_class {
                                let StartupDiagnosticRecord::LnbBackendFailure { record } =
                                    issuer.diagnostics().last().unwrap()
                                else {
                                    panic!("issuer must receive original backend diagnostic")
                                };
                                assert_eq!(record.device_path, std::path::Path::new(path));
                                assert_eq!(record.class, class);
                            }
                            if matches!(operation, Operation::FixedOff) {
                                assert_eq!(
                                    issuer.registry().frontend_fixed_power_lnb(frontend),
                                    if expected == LnbBackendApplyOutcome::Applied {
                                        None
                                    } else {
                                        Some(id)
                                    }
                                );
                            }
                            if expected != LnbBackendApplyOutcome::Indeterminate {
                                return Ok(());
                            }
                            if matches!(operation, Operation::FixedOff) {
                                assert_eq!(
                                    issuer.registry().frontend_fixed_power_lnb(frontend),
                                    Some(id)
                                );
                                let recovery = issuer
                                    .lnb_control_txn()
                                    .prepare_internal_fixed_off(id, frontend)?;
                                assert!(matches!(
                                    issuer.lnb_control_txn().finish(
                                        recovery.complete_for_test(
                                            LnbBackendApplyOutcome::Indeterminate
                                        )
                                    ),
                                    Err(LnbTxnCompletionFailure::Failed(_))
                                ));
                            } else {
                                let recovery =
                                    issuer.lnb_mutation_context().prepare_lnb_lifecycle_close(
                                        id,
                                        LnbLifecycleReason::OwnerLoss,
                                    )?;
                                assert!(matches!(
                                    issuer.lnb_mutation_context().finish_lnb_lifecycle_close(
                                        recovery.complete_for_test(
                                            LnbBackendApplyOutcome::Indeterminate
                                        )
                                    ),
                                    Err(LnbTxnCompletionFailure::Failed(_))
                                ));
                            }
                            Ok(())
                        })
                        .unwrap();
                    other_authority
                        .execute(|_| {
                            other.lnb_control_txn().finish(other_completed).unwrap();
                            assert_eq!(
                                other.registry().lnb_runtime(id).unwrap().state(),
                                LnbRuntimeState::Open
                            );
                            assert_eq!(
                                other.registry().lnb_committed_rail_voltage(id),
                                Some(LnbVoltage::Voltage15V)
                            );
                            assert_eq!(other.diagnostics().len(), other_diagnostics);
                            Ok(())
                        })
                        .unwrap();
                }
            }
        }
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn adapter_never_reuses_confirmed_voltage_even_across_off_failure() {
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;

        let id = LnbRuntimeId(10001);
        let nonzero = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        };
        let failed = LnbBackendApplyOutcome::Indeterminate;
        for off_failure in [false, true] {
            let mut service = runtime_with_lnb(LnbRegistryProfile::EarthPt1FixedLnb);
            let authority = service.registry().lnb_physical_io_authority(id).unwrap();
            let (control, snapshot) = authority
                .execute(|_| {
                    let control = confirm_public_voltage_for_test(
                        &mut service,
                        id,
                        LnbVoltageRequest::Voltage15V,
                        true,
                    )?;
                    assert!(control.has_retained_power()?);
                    assert_eq!(
                        service.registry().lnb_committed_rail_voltage(id),
                        Some(LnbVoltage::Voltage15V)
                    );
                    Ok((
                        control,
                        ServiceRuntimeLnbBackendSnapshot::new(&mut service, id).unwrap(),
                    ))
                })
                .unwrap();

            if off_failure {
                // 物理I/O排他を解放した旧snapshotを保持したまま、正規のOFFを実行・確定する。
                authority
                    .execute(|permit| {
                        let completed = service
                            .lnb_control_txn()
                            .prepare_voltage(id.0, LnbVoltageRequest::None)?
                            .execute(&permit);
                        assert_eq!(completed.backend_result(), failed);
                        assert!(service.lnb_control_txn().finish(completed).is_err());
                        assert_eq!(
                            service.registry().lnb_runtime(id).unwrap().state(),
                            LnbRuntimeState::Quarantined
                        );
                        assert_eq!(service.registry().lnb_committed_rail_voltage(id), None);
                        assert!(control.has_retained_power()?);
                        Ok(())
                    })
                    .unwrap();
            }

            authority
                .execute(|permit| {
                    let fresh = ServiceRuntimeLnbBackendSnapshot::new(&mut service, id).unwrap();
                    // 旧・新どちらの読取りsnapshotも準備済み変更ではない。実ioctlを省略しない。
                    for snapshot in [snapshot, fresh] {
                        let mut adapter =
                            ServiceRuntimeLnbProfileAdapter::new(snapshot, &permit).unwrap();
                        assert_eq!(adapter.apply_lnb_state(id, nonzero), failed);
                        let diagnostic = adapter.take_failure_diagnostic().unwrap();
                        assert_eq!(diagnostic.class, LnbBackendFailureClass::Indeterminate);
                        assert!(matches!(
                            diagnostic.error,
                            HalError::IoctlFailed { errno: 25, .. }
                        ));
                        assert!(control.has_retained_power()?);
                    }
                    Ok(())
                })
                .unwrap();
        }
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn prepared_confirmed_voltage_cannot_be_overtaken_by_an_off_change() {
        let id = LnbRuntimeId(10001);
        let mut service = runtime_with_lnb(LnbRegistryProfile::EarthPt1FixedLnb);
        let authority = service.registry().lnb_physical_io_authority(id).unwrap();
        let prepared = authority
            .execute(|_| {
                let control = confirm_public_voltage_for_test(
                    &mut service,
                    id,
                    LnbVoltageRequest::Voltage15V,
                    true,
                )?;
                assert!(control.has_retained_power()?);
                service
                    .lnb_control_txn()
                    .prepare_voltage(id.0, LnbVoltageRequest::Voltage15V)
            })
            .unwrap();
        assert_eq!(service.registry().lnb_committed_rail_voltage(id), None);
        // 有効な準備済み変更がレールを占有しているため、別の正規物理変更は割り込めない。
        authority
            .execute(|permit| {
                assert!(service
                    .lnb_control_txn()
                    .prepare_voltage(id.0, LnbVoltageRequest::None)
                    .is_err());
                let result = prepared.execute(&permit);
                assert_eq!(result.backend_result(), LnbBackendApplyOutcome::Applied);
                service
                    .lnb_control_txn()
                    .finish(result)
                    .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
                assert_eq!(
                    service.registry().lnb_committed_rail_voltage(id),
                    Some(LnbVoltage::Voltage15V)
                );
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn voltage_readiness_is_unconfirmed_until_same_voltage_completion_is_accepted() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::power_profile_pair_runtime_on_device;
        use crate::object_method_use_case::{
            ObjectFrontendStatusReadinessValue, ObjectFrontendStatusType,
            ObjectFrontendStatusValue, ObjectMethodUseCase, ObjectQueryRequest,
            ObjectQueryResponse,
        };
        use maleicacid_tuner_hal2_domain_request::AidlObjectKind;
        use std::sync::{Arc, Mutex};

        for (request, stable_value, fixed) in [
            (
                LnbVoltageRequest::Voltage11V,
                ObjectFrontendStatusValue::LnbVoltage11V,
                false,
            ),
            (
                LnbVoltageRequest::Voltage15V,
                ObjectFrontendStatusValue::LnbVoltage15V,
                false,
            ),
            (
                LnbVoltageRequest::Voltage15V,
                ObjectFrontendStatusValue::LnbVoltage15V,
                true,
            ),
        ] {
            for (shared, target) in [(true, 1), (true, 2), (false, 1)] {
                for retain_fd in [
                    #[cfg(feature = "test-px4-session")]
                    true,
                    false,
                ] {
                    let a = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
                    let b = crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null");
                    let mut service = power_profile_pair_runtime_on_device(
                        LnbRegistryProfile::EarthPt1FixedLnb,
                        a.frontend_path().to_str().unwrap(),
                        b.frontend_path().to_str().unwrap(),
                        shared,
                    );
                    let frontends = [1, 2].map(|id| {
                        service
                            .root_open_txn()
                            .open_root_object(crate::RootOpenRequest::FrontendById(id))
                            .map(|(entry, _)| entry)
                            .unwrap()
                    });
                    crate::tests::open_lnb(&mut service, 10001);
                    crate::tests::open_lnb(&mut service, 10002);
                    #[cfg(feature = "test-px4-session")]
                    if retain_fd {
                        confirm_public_voltage_for_test(
                            &mut service,
                            LnbRuntimeId(10001),
                            request,
                            true,
                        )
                        .unwrap();
                    }
                    if !retain_fd {
                        crate::tests::apply_public_voltage_for_test(&mut service, 10001, request);
                    }
                    let id = LnbRuntimeId(10000 + target);
                    if fixed {
                        assert!(service
                            .registry_mut_for_test()
                            .retain_frontend_fixed_power_lease(FrontendRuntimeId(target), id,)
                            .unwrap()
                            .is_new());
                    }
                    let runtime = Arc::new(Mutex::new(service));
                    let check = |unconfirmed: bool| {
                        for (n, frontend) in frontends.iter().enumerate() {
                            let affected = shared || n == 0;
                            let unavailable = affected && unconfirmed;
                            let expected = if affected {
                                stable_value.clone()
                            } else {
                                ObjectFrontendStatusValue::LnbVoltageNone
                            };
                            let query = |request| {
                                ObjectMethodUseCase::execute_query_after_live(
                                    &runtime,
                                    frontend.object_id(),
                                    frontend.generation(),
                                    AidlObjectKind::Frontend,
                                    request,
                                )
                            };
                            let value = query(ObjectQueryRequest::FrontendGetStatus {
                                status_types: vec![ObjectFrontendStatusType::LnbVoltage],
                            });
                            if unavailable {
                                assert!(
                                    matches!(value, Err(HalError::Unsupported(_))),
                                    "{value:?}"
                                );
                            } else {
                                assert!(
                                    matches!(value, Ok(ObjectQueryResponse::FrontendStatus(ref values))
                                    if values == &vec![expected]),
                                    "{value:?}"
                                );
                            }
                            assert!(matches!(
                                query(ObjectQueryRequest::FrontendGetFrontendStatusReadiness {
                                    status_types: vec![ObjectFrontendStatusType::LnbVoltage],
                                }),
                                Ok(ObjectQueryResponse::FrontendStatusReadiness(ref values)) if values == &vec![
                                    if unavailable { ObjectFrontendStatusReadinessValue::Unavailable }
                                    else { ObjectFrontendStatusReadinessValue::Stable }
                                ]
                            ));
                        }
                    };
                    check(false);
                    let authority = runtime
                        .lock()
                        .unwrap()
                        .registry()
                        .lnb_physical_io_authority(id)
                        .unwrap();
                    authority
                        .execute(|permit| {
                            let prepared = {
                                let mut guard = runtime.lock().unwrap();
                                if fixed {
                                    guard.lnb_control_txn().prepare_internal_fixed_15v(id)?
                                } else {
                                    guard.lnb_control_txn().prepare_voltage(id.0, request)?
                                }
                            };
                            check(true);
                            let completed = prepared.execute(&permit);
                            assert_eq!(
                                completed.backend_result(),
                                if retain_fd {
                                    LnbBackendApplyOutcome::Applied
                                } else {
                                    LnbBackendApplyOutcome::Indeterminate
                                }
                            );
                            // 同値再利用でも完了票の受理前はレール確定値を公開しない。
                            check(true);
                            assert_eq!(
                                runtime
                                    .lock()
                                    .unwrap()
                                    .lnb_control_txn()
                                    .finish(completed)
                                    .is_ok(),
                                retain_fd
                            );
                            check(!retain_fd);
                            Ok(())
                        })
                        .unwrap();
                }
            }
        }
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn retained_fd_reuses_only_the_exact_confirmed_voltage() {
        use maleicacid_tuner_hal2_lnb::LnbRuntimeState;

        let id = LnbRuntimeId(10001);
        let voltages = [
            (LnbVoltageRequest::Voltage11V, LnbVoltage::Voltage11V),
            (LnbVoltageRequest::Voltage15V, LnbVoltage::Voltage15V),
        ];
        for (initial_request, initial_voltage) in voltages {
            for (request, voltage) in voltages {
                for retain_fd in [false, true] {
                    let mut service = runtime_with_lnb(LnbRegistryProfile::EarthPt1FixedLnb);
                    let authority = service.registry().lnb_physical_io_authority(id).unwrap();
                    authority
                        .execute(|permit| {
                            let control = confirm_public_voltage_for_test(
                                &mut service,
                                id,
                                initial_request,
                                retain_fd,
                            )?;
                            assert_eq!(control.has_retained_power()?, retain_fd);
                            let snapshot =
                                ServiceRuntimeLnbBackendSnapshot::new(&mut service, id).unwrap();
                            let adapter =
                                ServiceRuntimeLnbProfileAdapter::new(snapshot, &permit).unwrap();
                            let confirmed_state = LnbElectricalState {
                                voltage: initial_voltage,
                                ..LnbElectricalState::safe()
                            };
                            assert_eq!(
                                adapter.has_retained_dvb_power(id, confirmed_state)?,
                                retain_fd
                            );
                            assert!(!adapter
                                .has_retained_dvb_power(LnbRuntimeId(10002), confirmed_state)?);
                            // 毎回新しいsnapshotで、適用済みの値と今回の要求を比較する。
                            let completed = service
                                .lnb_control_txn()
                                .prepare_voltage(id.0, request)?
                                .execute(&permit);
                            let same_retained = retain_fd && initial_voltage == voltage;
                            assert_eq!(
                                completed.backend_result(),
                                if same_retained {
                                    LnbBackendApplyOutcome::Applied
                                } else {
                                    LnbBackendApplyOutcome::Indeterminate
                                }
                            );
                            assert_eq!(
                                service.lnb_control_txn().finish(completed).is_ok(),
                                same_retained
                            );
                            let registry = service.registry();
                            let runtime = registry.lnb_runtime(id).unwrap();
                            assert_eq!(runtime.public_voltage_demand(), Some(initial_voltage));
                            assert_eq!(
                                runtime.state(),
                                if same_retained {
                                    LnbRuntimeState::Open
                                } else {
                                    LnbRuntimeState::Quarantined
                                }
                            );
                            assert!(control.has_retained_power()?);
                            Ok(())
                        })
                        .unwrap();
                }
            }
        }
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn wrong_rail_or_service_permit_never_applies_prepared_voltage_or_close() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::power_profile_pair_runtime_on_device;
        use maleicacid_tuner_hal2_lnb::{LnbLifecycleReason, LnbRuntimeState};

        #[derive(Clone, Copy, Debug)]
        enum Operation {
            Public15,
            PublicOff,
            Fixed15,
            FixedOff,
            Close(LnbLifecycleReason),
        }
        fn run(
            service: &mut crate::TunerServiceRuntime,
            permit: &LnbPhysicalIoPermit<'_>,
            operation: Operation,
        ) -> Result<(LnbBackendApplyOutcome, bool), HalError> {
            let id = LnbRuntimeId(10001);
            let frontend = FrontendRuntimeId(1);
            if let Operation::Close(reason) = operation {
                let executed = service
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(id, reason)?
                    .execute(permit);
                let outcome = executed.backend_result;
                return Ok((
                    outcome,
                    service
                        .lnb_mutation_context()
                        .finish_lnb_lifecycle_close(executed)
                        .is_ok(),
                ));
            }
            let mut txn = service.lnb_control_txn();
            let prepared = match operation {
                Operation::Public15 => txn.prepare_voltage(id.0, LnbVoltageRequest::Voltage15V)?,
                Operation::PublicOff => txn.prepare_voltage(id.0, LnbVoltageRequest::None)?,
                Operation::Fixed15 => txn.prepare_internal_fixed_15v(id)?,
                Operation::FixedOff => txn.prepare_internal_fixed_off(id, frontend)?,
                // closeは上で処理済みで、ここには到達しない。
                Operation::Close(_) => unreachable!(),
            };
            let completed = prepared.execute(permit);
            let outcome = completed.backend_result();
            Ok((outcome, service.lnb_control_txn().finish(completed).is_ok()))
        }

        let id = LnbRuntimeId(10001);
        let peer = LnbRuntimeId(10002);
        let frontend = FrontendRuntimeId(1);
        let rejected = LnbBackendApplyOutcome::Rejected(LnbFailureKind::InvalidState);
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for other_service in [false, true] {
                for operation in [
                    Operation::Public15,
                    Operation::PublicOff,
                    Operation::Fixed15,
                    Operation::FixedOff,
                    Operation::Close(LnbLifecycleReason::PublicClose),
                    Operation::Close(LnbLifecycleReason::OwnerLoss),
                ] {
                    let mut service = power_profile_pair_runtime_on_device(
                        profile,
                        "/dev/null",
                        "/dev/zero",
                        false,
                    );
                    let authority = service.registry().lnb_physical_io_authority(id).unwrap();
                    let wrong_authority = if other_service {
                        runtime_with_lnb(profile)
                            .registry()
                            .lnb_physical_io_authority(id)
                            .unwrap()
                    } else {
                        service.registry().lnb_physical_io_authority(peer).unwrap()
                    };
                    if matches!(operation, Operation::Fixed15 | Operation::FixedOff) {
                        assert!(service
                            .registry_mut_for_test()
                            .retain_frontend_fixed_power_lease(frontend, id)
                            .unwrap()
                            .is_new());
                        let initial = service
                            .lnb_control_txn()
                            .prepare_internal_fixed_15v(id)
                            .unwrap();
                        service
                            .lnb_control_txn()
                            .finish(initial.complete_for_test(LnbBackendApplyOutcome::Applied))
                            .unwrap();
                        if profile == LnbRegistryProfile::EarthPt1FixedLnb {
                            let fd = service
                                .registry()
                                .frontend_runtime(frontend)
                                .unwrap()
                                .frontend_control_fd();
                            assert_eq!(
                                fd.retain_dvb_power_for_test(
                                    std::fs::File::open("/dev/null").unwrap()
                                ),
                                FrontendBackendLnbApplyOutcome::Applied
                            );
                        }
                    } else {
                        confirm_public_voltage_for_test(
                            &mut service,
                            id,
                            LnbVoltageRequest::Voltage15V,
                            profile == LnbRegistryProfile::EarthPt1FixedLnb,
                        )
                        .unwrap();
                    }

                    assert_eq!(
                        service.registry().lnb_committed_rail_voltage(id),
                        Some(LnbVoltage::Voltage15V)
                    );
                    // 同じレールのgateを別threadに保持させ、別gateでは実行できないことを検査する。
                    std::thread::scope(|scope| {
                        let (held_tx, held_rx) = std::sync::mpsc::channel();
                        let (release_tx, release_rx) = std::sync::mpsc::channel();
                        let authority_ref = &authority;
                        let holding = scope.spawn(move || {
                            authority_ref.execute(|_| {
                                held_tx.send(()).unwrap();
                                release_rx.recv().unwrap();
                                Ok(())
                            })
                        });
                        held_rx.recv().unwrap();
                        wrong_authority
                            .execute(|permit| {
                                assert_eq!(
                                    run(&mut service, &permit, operation)?,
                                    (rejected, false),
                                    "{profile:?}/{operation:?}"
                                );
                                let registry = service.registry();
                                assert_eq!(
                                    registry.lnb_committed_rail_voltage(id),
                                    Some(LnbVoltage::Voltage15V)
                                );
                                assert_ne!(
                                    registry.lnb_runtime(id).unwrap().state(),
                                    LnbRuntimeState::Quarantined
                                );
                                if matches!(operation, Operation::Fixed15 | Operation::FixedOff) {
                                    assert_eq!(
                                        registry.frontend_fixed_power_lnb(frontend),
                                        Some(id)
                                    );
                                } else {
                                    assert_eq!(
                                        registry.lnb_runtime(id).unwrap().public_voltage_demand(),
                                        Some(LnbVoltage::Voltage15V)
                                    );
                                }
                                Ok(())
                            })
                            .unwrap();
                        release_tx.send(()).unwrap();
                        holding.join().unwrap().unwrap();
                    });

                    // 元のgateでは再準備・実行可能であり、/dev/nullの実I/O失敗も消さない。
                    authority
                        .execute(|permit| {
                            let same_retained = profile == LnbRegistryProfile::EarthPt1FixedLnb
                                && matches!(operation, Operation::Public15 | Operation::Fixed15);
                            assert_eq!(
                                run(&mut service, &permit, operation)?,
                                (
                                    if same_retained {
                                        LnbBackendApplyOutcome::Applied
                                    } else {
                                        LnbBackendApplyOutcome::Indeterminate
                                    },
                                    same_retained
                                ),
                                "{profile:?}/{operation:?}"
                            );
                            Ok(())
                        })
                        .unwrap();
                }
            }
        }
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn same_rail_peer_permit_is_valid_for_voltage_and_logical_close() {
        use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
        use maleicacid_tuner_hal2_lnb::LnbLifecycleReason;
        let a = LnbRuntimeId(10001);
        let b = LnbRuntimeId(10002);
        let mut service = shared_power_profile_runtime(LnbRegistryProfile::EarthPt1FixedLnb);
        confirm_public_voltage_for_test(&mut service, a, LnbVoltageRequest::Voltage15V, true)
            .unwrap();
        let authority = service.registry().lnb_physical_io_authority(b).unwrap();
        authority
            .execute(|permit| {
                let completed = service
                    .lnb_control_txn()
                    .prepare_voltage(a.0, LnbVoltageRequest::Voltage15V)?
                    .execute(&permit);
                assert_eq!(completed.backend_result(), LnbBackendApplyOutcome::Applied);
                service
                    .lnb_control_txn()
                    .finish(completed)
                    .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
                let completed = service
                    .lnb_control_txn()
                    .prepare_voltage(b.0, LnbVoltageRequest::Voltage15V)?
                    .execute(&permit);
                assert_eq!(completed.backend_result(), LnbBackendApplyOutcome::Applied);
                service
                    .lnb_control_txn()
                    .finish(completed)
                    .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
                Ok(())
            })
            .unwrap();
        let wrong_authority = runtime_with_lnb(LnbRegistryProfile::EarthPt1FixedLnb)
            .registry()
            .lnb_physical_io_authority(a)
            .unwrap();
        wrong_authority
            .execute(|permit| {
                let close = service
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(a, LnbLifecycleReason::PublicClose)?
                    .execute(&permit);
                assert_eq!(
                    close.backend_result,
                    LnbBackendApplyOutcome::Rejected(LnbFailureKind::InvalidState)
                );
                assert!(service
                    .lnb_mutation_context()
                    .finish_lnb_lifecycle_close(close)
                    .is_err());
                assert_eq!(
                    service
                        .registry()
                        .lnb_runtime(a)
                        .unwrap()
                        .public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
                Ok(())
            })
            .unwrap();
        authority
            .execute(|permit| {
                let close = service
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(a, LnbLifecycleReason::PublicClose)?
                    .execute(&permit);
                assert_eq!(close.backend_result, LnbBackendApplyOutcome::Applied);
                service
                    .lnb_mutation_context()
                    .finish_lnb_lifecycle_close(close)
                    .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
                assert_eq!(
                    service
                        .registry()
                        .lnb_runtime(a)
                        .unwrap()
                        .public_voltage_demand(),
                    None
                );
                assert_eq!(
                    service
                        .registry()
                        .lnb_runtime(b)
                        .unwrap()
                        .public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
                assert_eq!(
                    service.registry().lnb_committed_rail_voltage(b),
                    Some(LnbVoltage::Voltage15V)
                );
                Ok(())
            })
            .unwrap();
        wrong_authority
            .execute(|permit| {
                let close = service
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(a, LnbLifecycleReason::PublicClose)?
                    .execute(&permit);
                assert_eq!(
                    close.backend_result,
                    LnbBackendApplyOutcome::Rejected(LnbFailureKind::InvalidState)
                );
                assert!(matches!(
                    service
                        .lnb_mutation_context()
                        .finish_lnb_lifecycle_close(close),
                    Err(crate::boot::lnb_txn::LnbTxnCompletionFailure::Failed(
                        HalError::InvalidState { .. }
                    ))
                ));
                Ok(())
            })
            .unwrap();
        authority
            .execute(|permit| {
                let repeated = service
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(a, LnbLifecycleReason::PublicClose)?
                    .execute(&permit);
                assert_eq!(repeated.backend_result, LnbBackendApplyOutcome::Applied);
                service
                    .lnb_mutation_context()
                    .finish_lnb_lifecycle_close(repeated)
                    .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
                assert_eq!(
                    service.registry().lnb_runtime(a).unwrap().state(),
                    maleicacid_tuner_hal2_lnb::LnbRuntimeState::Closed
                );
                assert_eq!(
                    service.registry().lnb_committed_rail_voltage(b),
                    Some(LnbVoltage::Voltage15V)
                );
                Ok(())
            })
            .unwrap();
    }
}
