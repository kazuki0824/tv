use maleicacid_tuner_hal2_common::{
    FrontendBackendKind, FrontendDevicePath, HalError, HalInternalKind,
};
use maleicacid_tuner_hal2_device::{
    apply_frontend_backend_lnb_voltage_classified, FrontendBackendLnbApplyOutcome,
    FrontendBackendLnbApplyPlan, FrontendControlFd, FrontendLnbVoltage,
};
use maleicacid_tuner_hal2_lnb::{
    LnbBackendApplyOutcome, LnbBackendOps, LnbDiseqcMessage, LnbElectricalState, LnbFailureKind,
    LnbTone, LnbVoltage,
};

use crate::registry::{
    FrontendRuntimeId, LnbPhysicalIoPermit, LnbRegistryProfile, LnbRuntimeId, RuntimeRegistry,
};
use crate::{LnbBackendFailureClass, LnbBackendFailureDiagnosticRecord};

#[derive(Debug)]
struct LnbFrontendIoSnapshot {
    frontend_id: FrontendRuntimeId,
    backend: FrontendBackendKind,
    device_path: std::path::PathBuf,
    control_fd: Option<FrontendControlFd>,
}

#[derive(Debug)]
pub(crate) struct ServiceRuntimeLnbBackendSnapshot {
    target_lnb_id: LnbRuntimeId,
    profile: LnbRegistryProfile,
    frontend: LnbFrontendIoSnapshot,
}

impl ServiceRuntimeLnbBackendSnapshot {
    pub(crate) fn new(
        registry: &RuntimeRegistry,
        target_lnb_id: LnbRuntimeId,
    ) -> Result<Self, LnbFailureKind> {
        let entry = registry
            .lnb(target_lnb_id)
            .ok_or(LnbFailureKind::BackendApplyFailed)?;
        registry.validated_lnb_frontend(entry)?;
        let frontend_entry = registry
            .lnb_control_frontend(target_lnb_id)
            .ok_or(LnbFailureKind::BackendApplyFailed)?;
        let frontend = LnbFrontendIoSnapshot {
            frontend_id: frontend_entry.id,
            backend: frontend_entry.backend,
            device_path: frontend_entry.device_path.clone(),
            control_fd: registry
                .frontend_runtime(frontend_entry.id)
                .map(|runtime| runtime.frontend_control_fd()),
        };
        Ok(Self {
            target_lnb_id,
            profile: entry.profile,
            frontend,
        })
    }

    pub(crate) const fn supports_diseqc(&self) -> bool {
        false
    }
}

pub(crate) struct ServiceRuntimeLnbProfileAdapter<'permit, 'gate> {
    snapshot: ServiceRuntimeLnbBackendSnapshot,
    _permit: &'permit LnbPhysicalIoPermit<'gate>,
    failure_diagnostic: Option<LnbBackendFailureDiagnosticRecord>,
}

impl<'permit, 'gate> ServiceRuntimeLnbProfileAdapter<'permit, 'gate> {
    pub(crate) fn new(
        snapshot: ServiceRuntimeLnbBackendSnapshot,
        permit: &'permit LnbPhysicalIoPermit<'gate>,
    ) -> Self {
        Self {
            snapshot,
            _permit: permit,
            failure_diagnostic: None,
        }
    }

    /// 同じFDの保持だけを照会する。電圧の確定値・省略可否は準備済み変更の所有者が扱う。
    pub(crate) fn has_retained_dvb_power(
        &self,
        lnb_id: i32,
        state: LnbElectricalState,
    ) -> Result<bool, HalError> {
        if lnb_id != self.snapshot.target_lnb_id.0
            || self.snapshot.frontend.backend != FrontendBackendKind::LinuxDvb
            || state.voltage == LnbVoltage::None
            || !profile_accepts_state(self.snapshot.profile, state)
        {
            return Ok(false);
        }
        self.snapshot
            .frontend
            .control_fd
            .as_ref()
            .map_or(Ok(false), FrontendControlFd::has_retained_power)
    }

    pub(crate) fn record_rejected_control_error(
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
            LnbBackendFailureClass::Indeterminate => {
                LnbBackendApplyOutcome::Indeterminate
            }
        }
    }

    pub(crate) fn take_failure_diagnostic(&mut self) -> Option<LnbBackendFailureDiagnosticRecord> {
        self.failure_diagnostic.take()
    }
}

impl LnbBackendOps for ServiceRuntimeLnbProfileAdapter<'_, '_> {
    fn apply_lnb_state(
        &mut self,
        lnb_id: i32,
        state: LnbElectricalState,
    ) -> LnbBackendApplyOutcome {
        if lnb_id != self.snapshot.target_lnb_id.0 {
            return LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed);
        }
        let profile = self.snapshot.profile;
        if !profile_accepts_state(profile, state) {
            return LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed);
        }
        if profile != LnbRegistryProfile::NoPower {
            let frontend = &self.snapshot.frontend;
            let outcome = if let Some(control_fd) = &frontend.control_fd {
                let plan = FrontendBackendLnbApplyPlan::new(
                    frontend.frontend_id.0,
                    frontend.backend,
                    FrontendDevicePath::new(frontend.device_path.clone()),
                    device_voltage(state.voltage),
                    control_fd.clone(),
                );
                apply_frontend_backend_lnb_voltage_classified(&plan)
            } else {
                FrontendBackendLnbApplyOutcome::Rejected(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "LNB voltage application requires shared control FD",
                ))
            };
            match outcome {
                FrontendBackendLnbApplyOutcome::Applied => {}
                FrontendBackendLnbApplyOutcome::Rejected(error) => {
                    return self.record_backend_failure(
                        lnb_id,
                        LnbBackendFailureClass::Rejected,
                        error,
                    )
                }
                FrontendBackendLnbApplyOutcome::Indeterminate(error) => {
                    return self.record_backend_failure(
                        lnb_id,
                        LnbBackendFailureClass::Indeterminate,
                        error,
                    )
                }
            }
        }
        LnbBackendApplyOutcome::Applied
    }

    fn send_diseqc_message(
        &mut self,
        lnb_id: i32,
        _message: &LnbDiseqcMessage,
    ) -> LnbBackendApplyOutcome {
        if lnb_id != self.snapshot.target_lnb_id.0 {
            return LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed);
        }
        LnbBackendApplyOutcome::Rejected(LnbFailureKind::DiseqcUnsupported)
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

#[cfg(all(test, feature = "test-px4-session"))]
mod tests {
    use super::*;
    use crate::lnb_ops::wp_r11_lnb_apply_tests::runtime_with_lnb;
    use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;

    #[test]
    fn missing_control_fd_is_rejected_before_voltage_plan_construction() {
        let id = LnbRuntimeId(10001);
        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::NoPower,
        ] {
            let service = runtime_with_lnb(profile);
            let authority = service.registry().lnb_physical_io_authority(id).unwrap();
            authority
                .execute(|permit| {
                    let mut snapshot =
                        ServiceRuntimeLnbBackendSnapshot::new(service.registry(), id).unwrap();
                    snapshot.frontend.control_fd = None;
                    let mut adapter = ServiceRuntimeLnbProfileAdapter::new(snapshot, &permit);
                    let state = LnbElectricalState::safe();
                    let outcome = adapter.apply_lnb_state(id.0, state);
                    let diagnostic = adapter.take_failure_diagnostic();
                    if profile == LnbRegistryProfile::NoPower {
                        assert_eq!(outcome, LnbBackendApplyOutcome::Applied);
                        assert!(diagnostic.is_none());
                    } else {
                        assert_eq!(
                            outcome,
                            LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
                        );
                        let record = diagnostic.unwrap();
                        assert_eq!(record.lnb_id, id.0);
                        assert_eq!(record.frontend_id, 1);
                        assert_eq!(record.class, LnbBackendFailureClass::Rejected);
                        assert!(matches!(record.error, HalError::Internal { .. }));
                    }
                    Ok(())
                })
                .unwrap();
        }
    }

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
            .finish(initial.complete_for_test(LnbBackendApplyOutcome::Applied))?;
        Ok(control)
    }

    #[test]
    fn unprepared_snapshot_never_reuses_confirmed_voltage_even_across_off_failure() {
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
                        ServiceRuntimeLnbBackendSnapshot::new(service.registry(), id).unwrap(),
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
                    let fresh =
                        ServiceRuntimeLnbBackendSnapshot::new(service.registry(), id).unwrap();
                    // 旧・新どちらの読取りsnapshotも準備済み変更ではない。実ioctlを省略しない。
                    for snapshot in [snapshot, fresh] {
                        let mut adapter = ServiceRuntimeLnbProfileAdapter::new(snapshot, &permit);
                        assert_eq!(adapter.apply_lnb_state(id.0, nonzero), failed);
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
                service.lnb_control_txn().finish(result)?;
                assert_eq!(
                    service.registry().lnb_committed_rail_voltage(id),
                    Some(LnbVoltage::Voltage15V)
                );
                Ok(())
            })
            .unwrap();
    }

    #[test]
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
}
