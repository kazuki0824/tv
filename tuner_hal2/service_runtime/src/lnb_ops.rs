use std::sync::{Arc, Mutex, MutexGuard};

#[cfg(test)]
use crate::boot::lnb_txn::lnb_control_txn::{LnbControlTxn, PreparedLnbControlTxn};
use crate::object_domain_cleanup::ObjectDomainCleanupCommand;
use crate::object_lifecycle::{
    aidl_lnb_public_runtime_id_for_close_command, aidl_lnb_public_runtime_id_for_drop_leak,
};
use crate::object_method_use_case::ObjectMethodExecutionToken;
use crate::registry::{FrontendRuntimeId, LnbPhysicalIoAuthority, LnbRuntimeId};
use maleicacid_tuner_hal2_common::{HalError, HalInternalKind, HalInvalidArgumentKind};
use maleicacid_tuner_hal2_domain_request::{
    AidlObjectGeneration, AidlObjectId, AidlObjectKind, LnbSetSatellitePositionRequest,
    LnbToneRequest, LnbVoltageRequest,
};

use crate::boot::TunerServiceRuntime;
use maleicacid_tuner_hal2_lnb::LnbRuntimeState;

impl TunerServiceRuntime {
    #[cfg(test)]
    pub(crate) fn set_frontend_lnb(
        &mut self,
        frontend_id: i32,
        lnb_id: i32,
    ) -> Result<(), HalError> {
        let authority = self
            .registry()
            .lnb_physical_io_authority(LnbRuntimeId(lnb_id))
            .ok_or_else(crate::boot::lnb_txn::missing_lnb_error)?;
        authority.execute(|_permit| {
            crate::registry::FrontendLnbRelationTxn::commit(
                self,
                FrontendRuntimeId(frontend_id),
                LnbRuntimeId(lnb_id),
            )
        })
    }

    #[cfg(test)]
    fn apply_lnb_voltage(
        &mut self,
        lnb_id: i32,
        request: LnbVoltageRequest,
    ) -> Result<(), HalError> {
        self.execute_lnb_control_for_test(lnb_id, |txn| txn.prepare_voltage(lnb_id, request))
    }

    #[cfg(test)]
    fn apply_lnb_tone(&mut self, lnb_id: i32, request: LnbToneRequest) -> Result<(), HalError> {
        self.lnb_control_txn()
            .reject_unsupported_tone(lnb_id, request)
    }

    #[cfg(test)]
    fn apply_lnb_satellite_position(
        &mut self,
        lnb_id: i32,
        request: LnbSetSatellitePositionRequest,
    ) -> Result<(), HalError> {
        self.lnb_control_txn()
            .reject_unsupported_satellite_position(lnb_id, request)
    }

    fn send_lnb_diseqc(&self, lnb_id: i32, payload: &[u8]) -> Result<(), HalError> {
        let lnb_key = LnbRuntimeId(lnb_id);
        if self.registry().lnb(lnb_key).is_none() {
            return Err(crate::boot::lnb_txn::missing_lnb_error());
        }
        self.registry()
            .validate_lnb_control_lifetime(lnb_key)
            .map_err(crate::boot::lnb_txn::map_lnb_failure)?;
        if payload.is_empty() {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DiSEqC message must not be empty",
            ));
        }
        // 現行の全profileで送信能力が未確認なので、物理I/O権限を待たず状態不変で拒否する。
        Err(HalError::Unsupported(
            "DiSEqC is unavailable for this LNB profile",
        ))
    }

    pub(crate) fn open_lnb_for_public_id(&mut self, lnb_id: i32) -> Result<(), HalError> {
        self.lnb_mutation_context().open_lnb_for_public_id(lnb_id)
    }

    pub(crate) fn commit_lnb_callback_registration(&mut self, lnb_id: i32) -> Result<(), HalError> {
        self.lnb_mutation_context()
            .commit_lnb_callback_registration(lnb_id)
    }

    pub(crate) fn clear_lnb_callback_registration(&mut self, lnb_id: i32) -> Result<(), HalError> {
        self.lnb_mutation_context()
            .clear_lnb_callback_registration(lnb_id)
    }

    pub(crate) fn record_lnb_drop_leak(&mut self, lnb_id: i32) -> Result<(), HalError> {
        self.lnb_mutation_context().record_lnb_drop_leak(lnb_id)
    }

    #[cfg(test)]
    fn execute_lnb_control_for_test<F>(&mut self, lnb_id: i32, prepare: F) -> Result<(), HalError>
    where
        F: FnOnce(&mut LnbControlTxn<'_>) -> Result<PreparedLnbControlTxn, HalError>,
    {
        let authority = self
            .registry()
            .lnb_physical_io_authority(LnbRuntimeId(lnb_id))
            .ok_or_else(crate::boot::lnb_txn::missing_lnb_error)?;
        authority.execute(|permit| {
            let prepared = prepare(&mut self.lnb_control_txn())?;
            let completed = prepared.execute(&permit);
            self.lnb_control_txn()
                .finish(completed)
                .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)
        })
    }
}

pub type SharedLnbRuntime = Arc<Mutex<TunerServiceRuntime>>;

fn lock_shared_lnb_runtime(
    runtime: &SharedLnbRuntime,
) -> Result<MutexGuard<'_, TunerServiceRuntime>, HalError> {
    TunerServiceRuntime::lock_shared(
        runtime.as_ref(),
        "LNB操作中にservice runtimeのロックが汚染されました",
    )
}

#[cfg(test)]
std::thread_local! {
    static LNB_VOLTAGE_PREVALIDATED: std::cell::RefCell<Option<std::sync::mpsc::Sender<()>>> =
        std::cell::RefCell::new(None);
}

pub fn apply_lnb_voltage_object_use_case(
    runtime: SharedLnbRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    request: LnbVoltageRequest,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    let (lnb_id, authority) = {
        let mut guard = lock_shared_lnb_runtime(&runtime)?;
        dispatch.consume_for_object(&mut guard, object_id, generation, AidlObjectKind::Lnb)?;
        let lnb_id = guard.public_runtime_id_for_object_method(
            object_id,
            generation,
            AidlObjectKind::Lnb,
        )?;
        // 物理I/O不要の未対応値は、別endpointの操作完了を待たず拒否する。
        guard
            .lnb_control_txn()
            .validate_public_voltage(lnb_id, request)?;
        let authority = guard
            .registry()
            .lnb_physical_io_authority(LnbRuntimeId(lnb_id))
            .ok_or_else(crate::boot::lnb_txn::missing_lnb_error)?;
        (lnb_id, authority)
    };
    #[cfg(test)]
    LNB_VOLTAGE_PREVALIDATED.with(|slot| {
        if let Some(sender) = slot.borrow_mut().take() {
            sender.send(()).unwrap();
        }
    });
    authority.execute(|permit| {
        let prepared = {
            let mut guard = lock_shared_lnb_runtime(&runtime)?;
            let current_lnb_id = guard.public_runtime_id_for_object_method(
                object_id,
                generation,
                AidlObjectKind::Lnb,
            )?;
            if current_lnb_id != lnb_id {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "LNB object changed physical endpoint before I/O preparation",
                ));
            }
            guard.lnb_control_txn().prepare_voltage(lnb_id, request)?
        };
        let completed = prepared.execute(&permit);
        lock_shared_lnb_runtime(&runtime)?
            .lnb_control_txn()
            .finish(completed)
            .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)
    })
}

pub fn apply_lnb_tone_object_use_case(
    runtime: SharedLnbRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    request: LnbToneRequest,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    let mut guard = lock_shared_lnb_runtime(&runtime)?;
    dispatch.consume_for_object(&mut guard, object_id, generation, AidlObjectKind::Lnb)?;
    let lnb_id =
        guard.public_runtime_id_for_object_method(object_id, generation, AidlObjectKind::Lnb)?;
    guard
        .lnb_control_txn()
        .reject_unsupported_tone(lnb_id, request)
}

pub fn apply_lnb_satellite_position_object_use_case(
    runtime: SharedLnbRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    request: LnbSetSatellitePositionRequest,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    let mut guard = lock_shared_lnb_runtime(&runtime)?;
    dispatch.consume_for_object(&mut guard, object_id, generation, AidlObjectKind::Lnb)?;
    let lnb_id =
        guard.public_runtime_id_for_object_method(object_id, generation, AidlObjectKind::Lnb)?;
    guard
        .lnb_control_txn()
        .reject_unsupported_satellite_position(lnb_id, request)
}

pub fn send_lnb_diseqc_object_use_case(
    runtime: SharedLnbRuntime,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    payload: Vec<u8>,
    dispatch: ObjectMethodExecutionToken,
) -> Result<(), HalError> {
    let mut guard = lock_shared_lnb_runtime(&runtime)?;
    dispatch.consume_for_object(&mut guard, object_id, generation, AidlObjectKind::Lnb)?;
    let lnb_id =
        guard.public_runtime_id_for_object_method(object_id, generation, AidlObjectKind::Lnb)?;
    guard.send_lnb_diseqc(lnb_id, &payload)
}

fn lnb_io_authority_for_runtime_id(
    runtime: &SharedLnbRuntime,
    lnb_id: LnbRuntimeId,
) -> Result<LnbPhysicalIoAuthority, HalError> {
    lock_shared_lnb_runtime(runtime)?
        .registry()
        .lnb_physical_io_authority(lnb_id)
        .ok_or_else(crate::boot::lnb_txn::missing_lnb_error)
}

pub fn record_lnb_drop_leak_after_domain_cleanup_command(
    runtime: SharedLnbRuntime,
    command: ObjectDomainCleanupCommand,
) -> Result<(), HalError> {
    let (lnb_id, authority) = {
        let guard = lock_shared_lnb_runtime(&runtime)?;
        let lnb_id = aidl_lnb_public_runtime_id_for_drop_leak(&guard, &command)?;
        let authority = guard
            .registry()
            .lnb_physical_io_authority(LnbRuntimeId(lnb_id))
            .ok_or_else(crate::boot::lnb_txn::missing_lnb_error)?;
        (lnb_id, authority)
    };
    // service lockを解放してから物理gateを待ち、正規の適用・close完了を先に確定させる。
    authority.execute(|_permit| {
        let mut guard = lock_shared_lnb_runtime(&runtime)?;
        if aidl_lnb_public_runtime_id_for_drop_leak(&guard, &command)? != lnb_id {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "LNB drop-leak object changed runtime id before record",
            ));
        }
        guard.record_lnb_drop_leak(lnb_id)
    })
}

fn close_lnb_runtime_with_authority(
    runtime: &SharedLnbRuntime,
    lnb_id: LnbRuntimeId,
    authority: LnbPhysicalIoAuthority,
    reason: maleicacid_tuner_hal2_lnb::LnbLifecycleReason,
) -> Result<LnbRuntimeState, HalError> {
    authority.execute(|permit| {
        let prepared = lock_shared_lnb_runtime(runtime)?
            .lnb_mutation_context()
            .prepare_lnb_lifecycle_close(lnb_id, reason)?;
        let executed = prepared.execute(&permit);
        lock_shared_lnb_runtime(runtime)?
            .lnb_mutation_context()
            .finish_lnb_lifecycle_close(executed)
            .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)
    })
}

pub fn close_lnb_explicit_after_object_close_begin_use_case(
    runtime: SharedLnbRuntime,
    command: ObjectDomainCleanupCommand,
) -> Result<(), HalError> {
    let (lnb_id, authority) = {
        let guard = lock_shared_lnb_runtime(&runtime)?;
        let lnb_id = LnbRuntimeId(aidl_lnb_public_runtime_id_for_close_command(
            &guard, &command,
        )?);
        let authority = guard
            .registry()
            .lnb_physical_io_authority(lnb_id)
            .ok_or_else(crate::boot::lnb_txn::missing_lnb_error)?;
        (lnb_id, authority)
    };
    authority.execute(|permit| {
        let prepared = {
            let mut guard = lock_shared_lnb_runtime(&runtime)?;
            if LnbRuntimeId(aidl_lnb_public_runtime_id_for_close_command(
                &guard, &command,
            )?) != lnb_id
            {
                return Err(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "LNB close object changed runtime id before apply",
                ));
            }
            guard.lnb_mutation_context().prepare_lnb_lifecycle_close(
                lnb_id,
                maleicacid_tuner_hal2_lnb::LnbLifecycleReason::PublicClose,
            )?
        };
        let executed = prepared.execute(&permit);
        let mut guard = lock_shared_lnb_runtime(&runtime)?;
        guard
            .lnb_mutation_context()
            .finish_lnb_lifecycle_close(executed)
            .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
        if LnbRuntimeId(aidl_lnb_public_runtime_id_for_close_command(
            &guard, &command,
        )?) != lnb_id
        {
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "LNB close object changed runtime id before assignment release",
            ));
        }
        for frontend_id in guard.registry().selected_frontends_for_lnb(lnb_id) {
            crate::registry::FrontendLnbRelationTxn::release(&mut guard, frontend_id);
        }
        Ok(())
    })
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum OwnerLossLnbCloseReport {
    EnumerationFailed(HalError),
    Enumerated {
        lnb_outcomes: Vec<(LnbRuntimeId, Result<LnbRuntimeState, HalError>)>,
        assignment_release_error: Option<HalError>,
    },
}

fn close_owned_lnbs_for_owner_loss(
    runtime: &SharedLnbRuntime,
    frontend_id: FrontendRuntimeId,
) -> Result<Vec<(LnbRuntimeId, Result<LnbRuntimeState, HalError>)>, HalError> {
    let owned_lnb_ids = lock_shared_lnb_runtime(runtime)?
        .registry()
        .owned_lnb_ids_for_frontend(frontend_id);
    let mut outcomes = Vec::with_capacity(owned_lnb_ids.len());
    for lnb_id in owned_lnb_ids {
        let result = lnb_io_authority_for_runtime_id(runtime, lnb_id).and_then(|authority| {
            close_lnb_runtime_with_authority(
                runtime,
                lnb_id,
                authority,
                maleicacid_tuner_hal2_lnb::LnbLifecycleReason::OwnerLoss,
            )
        });
        outcomes.push((lnb_id, result));
    }
    Ok(outcomes)
}

fn finish_owner_loss_lnb_report(
    runtime: &SharedLnbRuntime,
    frontend_id: FrontendRuntimeId,
    lnb_outcomes: Vec<(LnbRuntimeId, Result<LnbRuntimeState, HalError>)>,
) -> OwnerLossLnbCloseReport {
    // 割当解除の失敗はFrontendの失敗であり、既に確定した各LNBの結果は保持する。
    let assignment_release_error = if lnb_outcomes.iter().all(|(_, result)| result.is_ok()) {
        lock_shared_lnb_runtime(runtime)
            .map(|mut guard| {
                crate::registry::FrontendLnbRelationTxn::release(&mut guard, frontend_id)
            })
            .err()
    } else {
        None
    };
    OwnerLossLnbCloseReport::Enumerated {
        lnb_outcomes,
        assignment_release_error,
    }
}

pub(crate) fn close_lnbs_from_frontend_owner_loss_report(
    runtime: SharedLnbRuntime,
    frontend_id: FrontendRuntimeId,
) -> OwnerLossLnbCloseReport {
    match close_owned_lnbs_for_owner_loss(&runtime, frontend_id) {
        Ok(outcomes) => finish_owner_loss_lnb_report(&runtime, frontend_id, outcomes),
        Err(error) => OwnerLossLnbCloseReport::EnumerationFailed(error),
    }
}

#[cfg(test)]
pub(crate) mod wp_r11_lnb_apply_tests {
    use crate::boot::TunerServiceRuntime;
    use crate::registry::{
        FrontendCapabilitySnapshot, FrontendRegistryEntry, FrontendRuntimeId,
        FrontendScalarCapability, LnbRegistryEntry, LnbRegistryProfile, LnbRuntimeId,
        SatellitePowerTopology,
    };
    use maleicacid_tuner_hal2_common::{FrontendBackendKind, FrontendSystem, HalError};
    use maleicacid_tuner_hal2_domain_request::LnbVoltageRequest;
    use maleicacid_tuner_hal2_lnb::{LnbElectricalState, LnbRuntimeState};

    pub(crate) fn runtime_with_lnb(profile: LnbRegistryProfile) -> TunerServiceRuntime {
        runtime_with_lnb_on_device(profile, "/dev/null")
    }

    pub(crate) fn runtime_with_lnb_on_device(
        profile: LnbRegistryProfile,
        device_path: &str,
    ) -> TunerServiceRuntime {
        let mut runtime = TunerServiceRuntime::new();
        runtime
            .registry_mut_for_test()
            .register_frontend(FrontendRegistryEntry {
                id: FrontendRuntimeId(1),
                backend: if profile == LnbRegistryProfile::EarthPt1FixedLnb {
                    FrontendBackendKind::LinuxDvb
                } else {
                    FrontendBackendKind::Px4CharDevice
                },
                system: FrontendSystem::IsdbS,
                device_path: device_path.into(),
                lnb_profile: Some(profile),
                satellite_power_topology: match profile {
                    LnbRegistryProfile::Px4Device15VOnly | LnbRegistryProfile::EarthPt1FixedLnb => {
                        SatellitePowerTopology::InternalFixed15V
                    }
                    LnbRegistryProfile::NoPower => SatellitePowerTopology::ExternalOrShared,
                },
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 1_049_480_000,
                        max_frequency_hz: 2_053_000_000,
                        min_symbol_rate: 28_860_000,
                        max_symbol_rate: 28_860_000,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: match profile {
                        LnbRegistryProfile::EarthPt1FixedLnb => 0x2000_0001,
                        LnbRegistryProfile::Px4Device15VOnly | LnbRegistryProfile::NoPower => {
                            0x1000_0001
                        }
                    },
                    isdbt_segment: None,
                },
            })
            .unwrap();
        runtime
            .registry_mut_for_test()
            .register_lnb(
                LnbRegistryEntry {
                    id: LnbRuntimeId(10001),

                    name: Some("test-lnb".to_string()),
                    owner_frontend_id: FrontendRuntimeId(1),
                    profile,
                },
                "test-lnb".into(),
            )
            .unwrap();
        runtime
    }

    #[test]
    fn diseqc_empty_payload_is_invalid_argument() {
        let runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let err = runtime.send_lnb_diseqc(10001, &[]).unwrap_err();
        assert!(matches!(err, HalError::InvalidArgument { .. }));
        assert_eq!(
            runtime
                .registry()
                .lnb_runtime(LnbRuntimeId(10001))
                .unwrap()
                .state(),
            maleicacid_tuner_hal2_lnb::LnbRuntimeState::Open
        );
    }

    #[test]
    fn diseqc_valid_payload_is_profile_unsupported_not_success() {
        let runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let err = runtime
            .send_lnb_diseqc(10001, &[0xe0, 0x10, 0x5a])
            .unwrap_err();
        assert_eq!(
            err,
            HalError::Unsupported("DiSEqC is unavailable for this LNB profile")
        );
        assert_eq!(
            runtime
                .registry()
                .lnb_runtime(LnbRuntimeId(10001))
                .unwrap()
                .state(),
            maleicacid_tuner_hal2_lnb::LnbRuntimeState::Open
        );
    }

    #[test]
    fn diseqc_oversized_payload_is_still_profile_unsupported() {
        let runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let payload = vec![0_u8; maleicacid_tuner_hal2_lnb::LnbDiseqcMessage::MAX_LEN + 1];
        let err = runtime.send_lnb_diseqc(10001, &payload).unwrap_err();
        assert_eq!(
            err,
            HalError::Unsupported("DiSEqC is unavailable for this LNB profile")
        );
        assert_eq!(
            runtime
                .registry()
                .lnb_runtime(LnbRuntimeId(10001))
                .unwrap()
                .state(),
            maleicacid_tuner_hal2_lnb::LnbRuntimeState::Open
        );
    }

    fn public_lnb_control_error_for_test(
        runtime: &crate::lnb_ops::SharedLnbRuntime,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        method: maleicacid_tuner_hal2_domain_request::AidlMethodCall,
    ) -> HalError {
        use crate::object_method_use_case::{ObjectMethodUseCase, ObjectMethodUseCaseBuildError};
        use maleicacid_tuner_hal2_domain_request::{AidlMethodCall, AidlObjectKind};
        let result = ObjectMethodUseCase::execute_shared_after_live(
            runtime,
            object_id,
            generation,
            AidlObjectKind::Lnb,
            || Ok::<_, HalError>((method.clone(), method)),
            |runtime, dispatch, method| match method {
                AidlMethodCall::LnbSendDiseqc(payload) => {
                    crate::lnb_ops::send_lnb_diseqc_object_use_case(
                        runtime, object_id, generation, payload, dispatch,
                    )
                }
                AidlMethodCall::LnbSetTone(request) => {
                    crate::lnb_ops::apply_lnb_tone_object_use_case(
                        runtime, object_id, generation, request, dispatch,
                    )
                }
                AidlMethodCall::LnbSetSatellitePosition(request) => {
                    crate::lnb_ops::apply_lnb_satellite_position_object_use_case(
                        runtime, object_id, generation, request, dispatch,
                    )
                }
                AidlMethodCall::LnbSetVoltage(request) => {
                    crate::lnb_ops::apply_lnb_voltage_object_use_case(
                        runtime, object_id, generation, request, dispatch,
                    )
                }
                other => panic!("試験対象外の公開操作: {other:?}"),
            },
        );
        match result {
            Err(ObjectMethodUseCaseBuildError::Runtime(error)) => error,
            other => panic!("予期しないLNB応答: {other:?}"),
        }
    }

    const KNOWN_UNAVAILABLE_VOLTAGES: [LnbVoltageRequest; 6] = [
        LnbVoltageRequest::Voltage5V,
        LnbVoltageRequest::Voltage12V,
        LnbVoltageRequest::Voltage13V,
        LnbVoltageRequest::Voltage14V,
        LnbVoltageRequest::Voltage18V,
        LnbVoltageRequest::Voltage19V,
    ];

    #[test]
    fn unsupported_lnb_controls_do_not_wait_for_physical_gate() {
        use maleicacid_tuner_hal2_domain_request::{
            AidlMethodCall, LnbSetSatellitePositionRequest, LnbToneRequest,
        };
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason};
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        #[derive(Clone, Copy, Debug)]
        enum Phase {
            Open,
            Applying,
            Quarantined,
            Recovering,
            Closing,
        }

        let id = LnbRuntimeId(10001);
        let frontend = FrontendRuntimeId(1);

        for (profile, holder) in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::NoPower,
        ]
        .into_iter()
        .flat_map(|profile| [10001, 10002, 10003].map(|holder| (profile, holder)))
        {
            let mut service = distinct_nodes_on_shared_rail(profile);
            let object = crate::tests::open_lnb(&mut service, id.0);
            let object_id = object.object_id();
            let generation = object.generation();
            let authority = service
                .registry()
                .lnb_physical_io_authority(LnbRuntimeId(holder))
                .unwrap();
            let runtime = Arc::new(Mutex::new(service));
            for phase in [
                Phase::Open,
                Phase::Applying,
                Phase::Open,
                Phase::Quarantined,
                Phase::Recovering,
                Phase::Open,
                Phase::Applying,
                Phase::Closing,
            ] {
                if profile == LnbRegistryProfile::NoPower
                    && matches!(phase, Phase::Quarantined | Phase::Recovering)
                {
                    // 給電非対応のため固定給電の隔離回収は発生しない。
                    continue;
                }
                let observe = |service: &TunerServiceRuntime| {
                    let lnb = service.registry().lnb_runtime(id).unwrap();
                    (
                        lnb.state(),
                        lnb.generation(),
                        lnb.public_voltage_demand(),
                        lnb.registry_state(),
                        lnb.last_failure().cloned(),
                        service.registry().lnb_committed_rail_voltage(id),
                        service.diagnostics().len(),
                    )
                };
                let (done, completed) = mpsc::channel();
                let check_runtime = Arc::clone(&runtime);
                let results = std::thread::scope(|scope| {
                    let result = authority
                        .execute(|_| {
                            let (applying, close, before) = {
                                let mut service = runtime.lock().unwrap();
                                if matches!(phase, Phase::Quarantined) {
                                    // 公開給電を解除後、内部固定給電の安全状態復帰を結果不明にする。
                                    crate::tests::apply_public_voltage_for_test(
                                        &mut service,
                                        id.0,
                                        LnbVoltageRequest::None,
                                    );
                                    assert!(service
                                        .registry_mut_for_test()
                                        .retain_frontend_fixed_power_lease(frontend, id)
                                        .unwrap()
                                        .is_new());
                                    let on = service
                                        .lnb_control_txn()
                                        .prepare_internal_fixed_15v(id)
                                        .unwrap();
                                    service
                                        .lnb_control_txn()
                                        .finish(
                                            on.complete_for_test(LnbBackendApplyOutcome::Applied),
                                        )
                                        .unwrap();
                                    let off = service
                                        .lnb_control_txn()
                                        .prepare_internal_fixed_off(id, frontend)
                                        .unwrap();
                                    assert!(service
                                        .lnb_control_txn()
                                        .finish(off.complete_for_test(
                                            LnbBackendApplyOutcome::Indeterminate
                                        ))
                                        .is_err());
                                }
                                let applying = match phase {
                                    Phase::Applying => Some(
                                        service
                                            .lnb_control_txn()
                                            .prepare_voltage(
                                                id.0,
                                                if profile == LnbRegistryProfile::NoPower {
                                                    LnbVoltageRequest::None
                                                } else {
                                                    LnbVoltageRequest::Voltage15V
                                                },
                                            )
                                            .unwrap(),
                                    ),
                                    Phase::Recovering => Some(
                                        service
                                            .lnb_control_txn()
                                            .prepare_internal_fixed_off(id, frontend)
                                            .unwrap(),
                                    ),
                                    _ => None,
                                };
                                let close = matches!(phase, Phase::Closing).then(|| {
                                    service
                                        .lnb_mutation_context()
                                        .prepare_lnb_lifecycle_close(
                                            id,
                                            LnbLifecycleReason::PublicClose,
                                        )
                                        .unwrap()
                                });
                                let before = observe(&service);
                                (applying, close, before)
                            };
                            let expected_state = match phase {
                                Phase::Open => LnbRuntimeState::Open,
                                Phase::Applying => LnbRuntimeState::Applying,
                                Phase::Quarantined => LnbRuntimeState::Quarantined,
                                Phase::Recovering => LnbRuntimeState::RecoveringFixedPowerOff,
                                Phase::Closing => LnbRuntimeState::Closing { logical: false },
                            };
                            assert_eq!(before.0, expected_state, "{profile:?}/{phase:?}");
                            let worker = scope.spawn(move || {
                                let mut requests = vec![
                                    AidlMethodCall::LnbSendDiseqc(vec![]),
                                    AidlMethodCall::LnbSendDiseqc(vec![0; 2]),
                                    AidlMethodCall::LnbSendDiseqc(vec![0; 65]),
                                    AidlMethodCall::LnbSetTone(LnbToneRequest::None),
                                    AidlMethodCall::LnbSetTone(LnbToneRequest::Continuous),
                                    AidlMethodCall::LnbSetSatellitePosition(
                                        LnbSetSatellitePositionRequest { position: 0 },
                                    ),
                                    AidlMethodCall::LnbSetSatellitePosition(
                                        LnbSetSatellitePositionRequest { position: 1 },
                                    ),
                                ];
                                if profile != LnbRegistryProfile::EarthPt1FixedLnb {
                                    requests.push(AidlMethodCall::LnbSetVoltage(
                                        LnbVoltageRequest::Voltage11V,
                                    ));
                                }
                                if profile == LnbRegistryProfile::NoPower {
                                    requests.push(AidlMethodCall::LnbSetVoltage(
                                        LnbVoltageRequest::Voltage15V,
                                    ));
                                }
                                requests.extend(
                                    KNOWN_UNAVAILABLE_VOLTAGES.map(AidlMethodCall::LnbSetVoltage),
                                );
                                let errors = requests
                                    .into_iter()
                                    .map(|method| {
                                        public_lnb_control_error_for_test(
                                            &check_runtime,
                                            object_id,
                                            generation,
                                            method,
                                        )
                                    })
                                    .collect::<Vec<_>>();
                                done.send(errors).unwrap();
                            });
                            // 完了通知を待つ間は状態ロックを持たない。
                            let errors = completed.recv_timeout(Duration::from_secs(2));
                            let mut service = runtime.lock().unwrap();
                            assert_eq!(observe(&service), before);
                            // timeout時も物理gateを解放してからworkerを回収する。
                            if let Some(applying) = applying {
                                service
                                    .lnb_control_txn()
                                    .finish(
                                        applying.complete_for_test(LnbBackendApplyOutcome::Applied),
                                    )
                                    .unwrap();
                            }
                            if let Some(close) = close {
                                service
                                    .lnb_mutation_context()
                                    .finish_lnb_lifecycle_close(
                                        close.complete_for_test(LnbBackendApplyOutcome::Applied),
                                    )
                                    .unwrap();
                            }
                            Ok((errors, worker))
                        })
                        .unwrap();
                    result.1.join().unwrap();
                    result.0.unwrap()
                });
                if matches!(phase, Phase::Open | Phase::Applying) {
                    assert!(matches!(results[0], HalError::InvalidArgument { .. }));
                    for error in &results[1..3] {
                        assert_eq!(
                            *error,
                            HalError::Unsupported("DiSEqC is unavailable for this LNB profile")
                        );
                    }
                    for error in &results[3..5] {
                        assert_eq!(
                            *error,
                            HalError::Unsupported("LNB tone is unavailable for this fixed profile")
                        );
                    }
                    for error in &results[5..7] {
                        assert_eq!(
                            *error,
                            HalError::Unsupported(
                                "LNB satellite position is unavailable for this fixed profile"
                            )
                        );
                    }
                    let product_unavailable_start =
                        results.len() - KNOWN_UNAVAILABLE_VOLTAGES.len();
                    for error in &results[7..product_unavailable_start] {
                        assert_eq!(
                            *error,
                            HalError::Unsupported(
                                "LNB voltage is unavailable for this fixed profile"
                            )
                        );
                    }
                    for error in &results[product_unavailable_start..] {
                        assert_eq!(
                            *error,
                            HalError::unsupported_detail(
                                "lnb.voltage",
                                "known LNB voltage is unavailable in the product profile",
                            )
                        );
                    }
                } else {
                    assert!(results
                        .iter()
                        .all(|error| matches!(error, HalError::InvalidState { .. })));
                }
            }
        }
    }

    #[test]
    fn unsupported_control_prioritizes_own_public_voltage_quarantine_only() {
        use maleicacid_tuner_hal2_domain_request::{
            AidlMethodCall, LnbSetSatellitePositionRequest, LnbToneRequest,
        };
        use maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome;
        use std::sync::{Arc, Mutex};

        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            let mut service = distinct_nodes_on_shared_rail(profile);
            let failed = LnbRuntimeId(10001);
            let objects = [10001, 10002, 10003].map(|id| crate::tests::open_lnb(&mut service, id));
            // 自端子の公開15V適用で物理結果不明になった場合も、固定OFF失敗と同じ寿命判定を使う。
            let apply = service
                .lnb_control_txn()
                .prepare_voltage(failed.0, LnbVoltageRequest::Voltage15V)
                .unwrap();
            assert!(service
                .lnb_control_txn()
                .finish(apply.complete_for_test(LnbBackendApplyOutcome::Indeterminate))
                .is_err());
            assert_eq!(
                service.registry().lnb_runtime(failed).unwrap().state(),
                LnbRuntimeState::Quarantined
            );
            let runtime = Arc::new(Mutex::new(service));
            let observe = |service: &TunerServiceRuntime, id| {
                let lnb = service.registry().lnb_runtime(id).unwrap();
                (
                    lnb.state(),
                    lnb.generation(),
                    lnb.registry_state(),
                    lnb.public_voltage_demand(),
                    lnb.last_failure().cloned(),
                    service.registry().lnb_committed_rail_voltage(id),
                    service.diagnostics().len(),
                )
            };
            for (id, object) in [10001, 10002, 10003].into_iter().zip(objects) {
                let id = LnbRuntimeId(id);
                let mut requests = vec![
                    (
                        AidlMethodCall::LnbSetTone(LnbToneRequest::None),
                        Some(HalError::Unsupported(
                            "LNB tone is unavailable for this fixed profile",
                        )),
                    ),
                    (
                        AidlMethodCall::LnbSetTone(LnbToneRequest::Continuous),
                        Some(HalError::Unsupported(
                            "LNB tone is unavailable for this fixed profile",
                        )),
                    ),
                    (
                        AidlMethodCall::LnbSendDiseqc(vec![0, 0]),
                        Some(HalError::Unsupported(
                            "DiSEqC is unavailable for this LNB profile",
                        )),
                    ),
                ];
                // AIDL LnbPositionのUNDEFINED/A/Bはそれぞれ0/1/2。
                requests.extend([0, 1, 2].map(|position| {
                    (
                        AidlMethodCall::LnbSetSatellitePosition(LnbSetSatellitePositionRequest {
                            position,
                        }),
                        Some(HalError::Unsupported(
                            "LNB satellite position is unavailable for this fixed profile",
                        )),
                    )
                }));
                if profile == LnbRegistryProfile::Px4Device15VOnly {
                    requests.push((
                        AidlMethodCall::LnbSetVoltage(LnbVoltageRequest::Voltage11V),
                        Some(HalError::Unsupported(
                            "LNB voltage is unavailable for this fixed profile",
                        )),
                    ));
                }
                requests.extend(KNOWN_UNAVAILABLE_VOLTAGES.map(|voltage| {
                    (
                        AidlMethodCall::LnbSetVoltage(voltage),
                        Some(HalError::unsupported_detail(
                            "lnb.voltage",
                            "known LNB voltage is unavailable in the product profile",
                        )),
                    )
                }));
                if id == failed {
                    // 対応電圧も自身の隔離中は物理I/O前に拒否する。
                    requests.extend(
                        [LnbVoltageRequest::None, LnbVoltageRequest::Voltage15V]
                            .map(|voltage| (AidlMethodCall::LnbSetVoltage(voltage), None)),
                    );
                    if profile == LnbRegistryProfile::EarthPt1FixedLnb {
                        requests.push((
                            AidlMethodCall::LnbSetVoltage(LnbVoltageRequest::Voltage11V),
                            None,
                        ));
                    }
                }
                for (method, expected) in requests {
                    let before = {
                        let service = runtime.lock().unwrap();
                        (observe(&service, id), observe(&service, failed))
                    };
                    let error = public_lnb_control_error_for_test(
                        &runtime,
                        object.object_id(),
                        object.generation(),
                        method,
                    );
                    if id == failed {
                        assert!(matches!(error, HalError::InvalidState { .. }));
                    } else {
                        assert_eq!(error, expected.unwrap());
                    }
                    let service = runtime.lock().unwrap();
                    assert_eq!((observe(&service, id), observe(&service, failed)), before);
                }
            }
        }
    }

    #[test]
    fn supported_lnb_voltage_waits_and_revalidates_after_peer_gate() {
        use crate::object_method_use_case::{ObjectMethodUseCase, ObjectMethodUseCaseBuildError};
        use crate::{LnbBackendFailureClass, RuntimeObjectLifecycle, StartupDiagnosticRecord};
        use maleicacid_tuner_hal2_common::HalInvalidStateKind;
        use maleicacid_tuner_hal2_domain_request::{AidlMethodCall, AidlObjectKind};
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason};
        use maleicacid_tuner_hal2_resource_ledger::CleanupStep;
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            for (close_public, close_physical) in [(false, false), (true, false), (false, true)] {
                let mut service = distinct_nodes_on_shared_rail(profile);
                let id = LnbRuntimeId(10001);
                let peer = LnbRuntimeId(10002);
                let object = crate::tests::open_lnb(&mut service, id.0);
                let object_id = object.object_id();
                let generation = object.generation();
                let authority = service.registry().lnb_physical_io_authority(peer).unwrap();
                let runtime = Arc::new(Mutex::new(service));
                let request = LnbVoltageRequest::Voltage15V;
                let (prevalidated, entering) = mpsc::channel();
                let (done, completed) = mpsc::channel();
                std::thread::scope(|scope| {
                    let (worker, early, physical_generation) = authority
                        .execute(|_| {
                            let check_runtime = Arc::clone(&runtime);
                            let worker = scope.spawn(move || {
                                super::LNB_VOLTAGE_PREVALIDATED.with(|slot| {
                                    *slot.borrow_mut() = Some(prevalidated);
                                });
                                let result = ObjectMethodUseCase::execute_shared_after_live(
                                    &check_runtime,
                                    object_id,
                                    generation,
                                    AidlObjectKind::Lnb,
                                    || {
                                        Ok::<_, HalError>((
                                            AidlMethodCall::LnbSetVoltage(request),
                                            request,
                                        ))
                                    },
                                    |runtime, dispatch, request| {
                                        crate::lnb_ops::apply_lnb_voltage_object_use_case(
                                            runtime, object_id, generation, request, dispatch,
                                        )
                                    },
                                );
                                done.send(result).unwrap();
                            });
                            entering.recv_timeout(Duration::from_secs(2)).unwrap();
                            let early = completed.recv_timeout(Duration::from_millis(100));
                            let mut service = runtime.lock().unwrap();
                            let initial_generation =
                                service.registry().lnb_runtime(id).unwrap().generation();
                            if close_public {
                                // 事前検証通過後に公開寿命だけを閉鎖開始し、機器側はOpenに保つ。
                                let _close = service
                                    .begin_close_cascade_with_owned_lnbs(
                                        object_id,
                                        generation,
                                        CleanupStep::ReleaseBackend,
                                    )
                                    .unwrap();
                                assert!(matches!(
                                    service.object_table().entry(object_id).unwrap().lifecycle,
                                    RuntimeObjectLifecycle::Closing { .. }
                                ));
                            } else if close_physical {
                                // 公開側はLiveのまま、従来の機器側寿命の再検証も確認する。
                                let close = service
                                    .lnb_mutation_context()
                                    .prepare_lnb_lifecycle_close(
                                        id,
                                        LnbLifecycleReason::PublicClose,
                                    )
                                    .unwrap();
                                service
                                    .lnb_mutation_context()
                                    .finish_lnb_lifecycle_close(
                                        close.complete_for_test(LnbBackendApplyOutcome::Applied),
                                    )
                                    .unwrap();
                                assert_eq!(
                                    service.object_table().entry(object_id).unwrap().lifecycle,
                                    RuntimeObjectLifecycle::Live
                                );
                            }
                            let lnb = service.registry().lnb_runtime(id).unwrap();
                            let expected_state = if close_physical {
                                LnbRuntimeState::Closed
                            } else {
                                LnbRuntimeState::Open
                            };
                            assert_eq!(lnb.state(), expected_state);
                            assert_eq!(lnb.generation(), initial_generation);
                            assert_eq!(lnb.registry_state(), LnbElectricalState::safe());
                            assert!(lnb.last_failure().is_none());
                            Ok((worker, early, lnb.generation()))
                        })
                        .unwrap();
                    worker.join().unwrap();
                    assert_eq!(early.unwrap_err(), mpsc::RecvTimeoutError::Timeout);
                    let result = completed.recv_timeout(Duration::from_secs(2)).unwrap();
                    let service = runtime.lock().unwrap();
                    let lnb = service.registry().lnb_runtime(id).unwrap();
                    if close_public || close_physical {
                        assert!(matches!(
                            result,
                            Err(ObjectMethodUseCaseBuildError::Runtime(
                                HalError::InvalidState {
                                    kind: HalInvalidStateKind::InvalidLifecycle,
                                    ..
                                }
                            ))
                        ));
                        assert_eq!(
                            lnb.state(),
                            if close_physical {
                                LnbRuntimeState::Closed
                            } else {
                                LnbRuntimeState::Open
                            },
                        );
                        assert_eq!(lnb.generation(), physical_generation);
                        assert!(lnb.last_failure().is_none());
                        assert!(service.diagnostics().is_empty());
                    } else {
                        // 模擬機器では電圧ioctlが実際に失敗するため、I/O到達を型付き失敗で確認する。
                        assert!(matches!(
                            result,
                            Err(ObjectMethodUseCaseBuildError::Runtime(
                                HalError::Internal { .. }
                            ))
                        ));
                        assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
                        assert!(service.diagnostics().iter().any(|diagnostic| matches!(
                            diagnostic,
                            StartupDiagnosticRecord::LnbBackendFailure { record }
                                if record.lnb_id == id.0
                                    && record.class == LnbBackendFailureClass::Indeterminate
                        )));
                    }
                    assert_eq!(lnb.registry_state(), LnbElectricalState::safe());
                    assert_eq!(lnb.public_voltage_demand(), None);
                });
            }
        }
    }

    #[test]
    fn diseqc_input_and_profile_errors_precede_peer_rail_exclusion() {
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason, LnbVoltage};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for same_rail in [false, true] {
                for peer_condition in 0..3 {
                    let mut service = distinct_nodes_on_shared_rail(profile);
                    let peer = LnbRuntimeId(10001);
                    let target = LnbRuntimeId(if same_rail { 10002 } else { 10003 });
                    match peer_condition {
                        0 => {
                            let prepare = service
                                .registry_mut_for_test()
                                .prepare_public_lnb_voltage_apply(
                                    peer,
                                    LnbElectricalState {
                                        voltage: LnbVoltage::Voltage15V,
                                        ..LnbElectricalState::safe()
                                    },
                                )
                                .unwrap();
                            assert!(service
                                .registry_mut_for_test()
                                .finish_lnb_state_apply(
                                    peer,
                                    prepare,
                                    LnbBackendApplyOutcome::Indeterminate
                                )
                                .is_err());
                        }
                        1 => {
                            crate::tests::apply_public_voltage_for_test(
                                &mut service,
                                peer.0,
                                LnbVoltageRequest::Voltage15V,
                            );
                            service.record_lnb_drop_leak(peer.0).unwrap();
                        }
                        _ => service.record_lnb_drop_leak(peer.0).unwrap(),
                    }
                    let peer_before = service.registry().lnb_runtime(peer).unwrap().generation();
                    let target_before =
                        service.registry().lnb_runtime(target).unwrap().generation();
                    for size in [0, 2, 65] {
                        let err = service
                            .send_lnb_diseqc(target.0, &vec![0; size])
                            .unwrap_err();
                        if size == 0 {
                            assert!(
                                matches!(err, HalError::InvalidArgument { .. }),
                                "profile={profile:?} same_rail={same_rail} peer={peer_condition}"
                            );
                        } else {
                            assert_eq!(
                                err,
                                HalError::Unsupported("DiSEqC is unavailable for this LNB profile")
                            );
                        }
                        assert_eq!(
                            service.registry().lnb_runtime(peer).unwrap().generation(),
                            peer_before
                        );
                        assert_eq!(
                            service.registry().lnb_runtime(peer).unwrap().state(),
                            LnbRuntimeState::Quarantined
                        );
                        assert_eq!(
                            service.registry().lnb_runtime(target).unwrap().generation(),
                            target_before
                        );
                        assert_eq!(
                            service.registry().lnb_runtime(target).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                    }
                    let close = service
                        .registry_mut_for_test()
                        .prepare_lnb_close(peer, LnbLifecycleReason::OwnerLoss)
                        .unwrap();
                    service
                        .registry_mut_for_test()
                        .finish_lnb_close(peer, close, LnbBackendApplyOutcome::Applied)
                        .unwrap();
                    assert_eq!(
                        service.registry().lnb_runtime(peer).unwrap().state(),
                        if peer_condition == 0 {
                            LnbRuntimeState::Closed
                        } else {
                            LnbRuntimeState::Quarantined
                        }
                    );
                    for size in [0, 2, 65] {
                        // 自endpointのClosedまたは漏れ隔離なら入力やprofileより生存状態が先。
                        assert!(matches!(
                            service.send_lnb_diseqc(peer.0, &vec![0; size]).unwrap_err(),
                            HalError::InvalidState { .. }
                        ));
                    }
                }
            }
        }
    }

    #[test]
    fn lnb_root_open_rollback_preserves_preexisting_state_and_reservation() {
        use maleicacid_tuner_hal2_domain_request::{AidlApi, AidlMethodCall, AidlObjectKind};
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason, LnbVoltage};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for initially_closed in [false, true] {
                let mut service = shared_power_profile_runtime(profile);
                let lnb_id = LnbRuntimeId(10001);
                let frontend_id = FrontendRuntimeId(1);
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    10002,
                    LnbVoltageRequest::Voltage15V,
                );
                if initially_closed {
                    let prepared = service
                        .lnb_mutation_context()
                        .prepare_lnb_lifecycle_close(lnb_id, LnbLifecycleReason::PublicClose)
                        .unwrap();
                    service
                        .lnb_mutation_context()
                        .finish_lnb_lifecycle_close(
                            prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                        )
                        .unwrap();
                } else {
                    service.set_frontend_lnb(frontend_id.0, lnb_id.0).unwrap();
                }
                let before = service.registry().lnb_runtime(lnb_id).unwrap().state();
                let before_assignment = service.registry().selected_lnb_for_frontend(frontend_id);
                let open_method = || AidlMethodCall::PublicApi {
                    object: AidlObjectKind::Tuner,
                    api: AidlApi::TunerOpenLnbById,
                };
                let mut old = None;
                let failure = service
                    .root_open_txn()
                    .open_lnb_root_object_for_id_with_failed_preparation_for_test(
                        lnb_id.0,
                        open_method(),
                        &mut old,
                    );
                assert!(failure.is_err());
                let old = old.unwrap();
                assert_eq!(old.lifecycle, crate::RuntimeObjectLifecycle::Prepared);
                assert!(service.object_table().entry(old.object_id()).is_none());
                assert_eq!(
                    service.registry().lnb_runtime(lnb_id).unwrap().state(),
                    before
                );
                assert_eq!(
                    service.registry().selected_lnb_for_frontend(frontend_id),
                    before_assignment
                );
                let new = crate::tests::open_lnb(&mut service, lnb_id.0);
                assert_ne!(new.generation(), old.generation());
                assert_eq!(
                    service.registry().lnb_runtime(lnb_id).unwrap().state(),
                    LnbRuntimeState::Open
                );
                assert_eq!(
                    service.registry().selected_lnb_for_frontend(frontend_id),
                    before_assignment
                );
                if !initially_closed {
                    service.set_frontend_lnb(frontend_id.0, lnb_id.0).unwrap();
                }
                assert_eq!(
                    service
                        .registry()
                        .lnb_runtime(LnbRuntimeId(10002))
                        .unwrap()
                        .public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
                assert_eq!(
                    service.registry().lnb_committed_rail_voltage(lnb_id),
                    Some(LnbVoltage::Voltage15V)
                );
            }
        }
    }

    #[test]
    fn root_rollback_keeps_registration_of_different_kind() {
        use maleicacid_tuner_hal2_domain_request::{AidlApi, AidlMethodCall, AidlObjectKind};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            let mut frontend_service = shared_power_profile_runtime(profile);
            let frontend = frontend_service
                .root_open_txn()
                .open_frontend_root_object_for_id(
                    1,
                    AidlMethodCall::PublicApi {
                        object: AidlObjectKind::Tuner,
                        api: AidlApi::TunerOpenFrontendById,
                    },
                )
                .unwrap();
            let mut lnb_service = shared_power_profile_runtime(profile);
            let lnb = crate::tests::open_lnb(&mut lnb_service, 10001);
            assert_eq!(frontend.object_id(), lnb.object_id());
            assert_eq!(frontend.generation(), lnb.generation());
            assert!(lnb_service
                .root_open_txn()
                .rollback_root_object_entry_after_aidl_failure(frontend.clone(), false)
                .is_err());
            assert_eq!(
                lnb_service.object_table().entry(lnb.object_id()),
                Some(&lnb)
            );
            assert_eq!(lnb.lifecycle, crate::RuntimeObjectLifecycle::Live);
            frontend_service
                .root_open_txn()
                .rollback_root_object_entry_after_aidl_failure(frontend.clone(), false)
                .unwrap();
            assert!(frontend_service
                .object_table()
                .entry(frontend.object_id())
                .is_none());
        }
    }

    #[test]
    fn named_lnb_open_preserves_unsupported_contract() {
        use maleicacid_tuner_hal2_domain_request::{AidlApi, AidlMethodCall, AidlObjectKind};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            let mut service = shared_power_profile_runtime(profile);
            let method = || AidlMethodCall::PublicApi {
                object: AidlObjectKind::Tuner,
                api: AidlApi::TunerOpenLnbByName,
            };
            assert!(matches!(
                service
                    .root_open_txn()
                    .open_lnb_root_object_by_name("", method()),
                Err(HalError::InvalidArgument { .. })
            ));
            assert_eq!(
                service
                    .root_open_txn()
                    .open_lnb_root_object_by_name("test-lnb", method()),
                Err(HalError::Unsupported(
                    "named external LNB endpoints are not available"
                ))
            );
        }
    }

    #[test]
    fn px4_lnb_profile_rejects_11v_before_registry_commit() {
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let err = runtime
            .apply_lnb_voltage(10001, LnbVoltageRequest::Voltage11V)
            .unwrap_err();
        assert_eq!(
            err,
            HalError::Unsupported("LNB voltage is unavailable for this fixed profile")
        );
        let lnb = runtime.registry().lnb_runtime(LnbRuntimeId(10001)).unwrap();
        assert_eq!(lnb.registry_state(), LnbElectricalState::safe());
    }

    #[test]
    fn unsupported_tone_and_position_leave_peer_voltage_confirmed() {
        use maleicacid_tuner_hal2_domain_request::{
            LnbSetSatellitePositionRequest, LnbToneRequest,
        };
        use maleicacid_tuner_hal2_lnb::LnbVoltage;
        for (profile, requested, voltage) in [
            (
                LnbRegistryProfile::Px4Device15VOnly,
                LnbVoltageRequest::Voltage15V,
                LnbVoltage::Voltage15V,
            ),
            (
                LnbRegistryProfile::EarthPt1FixedLnb,
                LnbVoltageRequest::Voltage11V,
                LnbVoltage::Voltage11V,
            ),
        ] {
            let mut service = shared_power_profile_runtime(profile);
            crate::tests::apply_public_voltage_for_test(&mut service, 10002, requested);
            assert!(matches!(
                service.apply_lnb_tone(10001, LnbToneRequest::None),
                Err(HalError::Unsupported(_))
            ));
            assert!(matches!(
                service.apply_lnb_satellite_position(
                    10001,
                    LnbSetSatellitePositionRequest { position: 0 }
                ),
                Err(HalError::Unsupported(_))
            ));
            assert_eq!(
                service
                    .registry()
                    .lnb_runtime(LnbRuntimeId(10001))
                    .unwrap()
                    .state(),
                LnbRuntimeState::Open
            );
            assert_eq!(
                service
                    .registry()
                    .lnb_committed_rail_voltage(LnbRuntimeId(10002)),
                Some(voltage)
            );
        }
    }

    #[test]
    fn selected_lnb_backend_failure_keeps_registry_state() {
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        runtime.set_frontend_lnb(1, 10001).unwrap();

        let err = runtime
            .apply_lnb_voltage(10001, LnbVoltageRequest::Voltage15V)
            .unwrap_err();

        assert!(matches!(err, HalError::Internal { .. }));
        let lnb = runtime.registry().lnb_runtime(LnbRuntimeId(10001)).unwrap();
        assert_eq!(lnb.registry_state(), LnbElectricalState::safe());
        assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
    }

    #[test]
    fn set_frontend_lnb_commits_relation_without_applying_electrical_state() {
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        // /dev/nullは電気制御I/Oを受け付けない。それでもrelation設定自体は成功する。
        runtime.set_frontend_lnb(1, 10001).unwrap();
        assert_eq!(
            runtime
                .registry()
                .selected_lnb_for_frontend(FrontendRuntimeId(1)),
            Some(LnbRuntimeId(10001))
        );
        let lnb = runtime.registry().lnb_runtime(LnbRuntimeId(10001)).unwrap();
        assert_eq!(lnb.registry_state(), LnbElectricalState::safe());
        assert_ne!(lnb.state(), LnbRuntimeState::Quarantined);
        assert_eq!(
            runtime
                .registry()
                .lnb_registry()
                .rail_reference_count(LnbRuntimeId(10001)),
            Some(1)
        );
    }

    #[test]
    fn frontend_lnb_relation_commits_and_releases_with_assignment_lease() {
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::NoPower);

        runtime.set_frontend_lnb(1, 10001).unwrap();
        runtime.set_frontend_lnb(1, 10001).unwrap();

        assert_eq!(
            runtime
                .registry()
                .selected_lnb_for_frontend(FrontendRuntimeId(1)),
            Some(LnbRuntimeId(10001))
        );
        assert_eq!(
            runtime
                .registry()
                .lnb_registry()
                .rail_reference_count(LnbRuntimeId(10001)),
            Some(1)
        );
        crate::registry::FrontendLnbRelationTxn::release(
            &mut runtime,
            crate::registry::FrontendRuntimeId(1),
        );
        assert_eq!(
            runtime
                .registry()
                .selected_lnb_for_frontend(FrontendRuntimeId(1)),
            None
        );
        assert_eq!(
            runtime
                .registry()
                .lnb_registry()
                .rail_reference_count(LnbRuntimeId(10001)),
            Some(0)
        );
    }

    #[test]
    fn closed_lnb_is_not_a_valid_assignment_target() {
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::NoPower);
        let frontend = FrontendRuntimeId(1);
        let lnb = LnbRuntimeId(10001);
        let registry = runtime.registry_mut_for_test();
        let prepared = registry
            .prepare_lnb_close(
                lnb,
                maleicacid_tuner_hal2_lnb::LnbLifecycleReason::OwnerLoss,
            )
            .unwrap();
        registry
            .finish_lnb_close(
                lnb,
                prepared,
                maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome::Applied,
            )
            .unwrap();
        assert!(
            crate::registry::FrontendLnbRelationTxn::commit(&mut runtime, frontend, lnb).is_err()
        );
        let registry = runtime.registry_mut_for_test();
        assert_eq!(registry.selected_lnb_for_frontend(frontend), None);
        assert_eq!(registry.lnb_registry().rail_reference_count(lnb), Some(0));
        registry.reopen_lnb(lnb).unwrap();
        crate::registry::FrontendLnbRelationTxn::commit(&mut runtime, frontend, lnb).unwrap();
        let registry = runtime.registry();
        assert_eq!(registry.selected_lnb_for_frontend(frontend), Some(lnb));
        assert_eq!(registry.lnb_registry().rail_reference_count(lnb), Some(1));
    }

    #[test]
    fn replacing_assignment_requires_releasing_the_old_lease() {
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::NoPower);
        let first = LnbRuntimeId(10001);
        let replacement = LnbRuntimeId(10002);
        let frontend = FrontendRuntimeId(1);
        runtime
            .registry_mut_for_test()
            .register_lnb(
                LnbRegistryEntry {
                    id: replacement,

                    name: Some("other-lnb".into()),
                    owner_frontend_id: frontend,
                    profile: LnbRegistryProfile::NoPower,
                },
                "test-lnb".into(),
            )
            .unwrap();
        runtime.set_frontend_lnb(frontend.0, first.0).unwrap();
        // 公開backendの接続条件では既選択IDから別IDへの切替を拒否する。
        assert!(runtime.set_frontend_lnb(frontend.0, replacement.0).is_err());
        assert_eq!(
            runtime.registry().selected_lnb_for_frontend(frontend),
            Some(first)
        );
        assert_eq!(
            runtime.registry().selected_frontends_for_lnb(first),
            vec![frontend]
        );
        assert!(runtime
            .registry()
            .selected_frontends_for_lnb(replacement)
            .is_empty());
        assert_eq!(
            runtime
                .registry()
                .lnb_registry()
                .rail_reference_count(first),
            Some(1)
        );
        // 正規の解放後は別IDを指定できる。
        crate::registry::FrontendLnbRelationTxn::release(&mut runtime, frontend);
        runtime.set_frontend_lnb(frontend.0, replacement.0).unwrap();
        let registry = runtime.registry();
        assert_eq!(
            registry.selected_lnb_for_frontend(frontend),
            Some(replacement)
        );
        assert!(registry.selected_frontends_for_lnb(first).is_empty());
        assert_eq!(
            registry.selected_frontends_for_lnb(replacement),
            vec![frontend]
        );
        // 別の論理LNBでも同一制御ノードの物理レール参照数は共通。
        assert_eq!(registry.lnb_registry().rail_reference_count(first), Some(1));
        assert_eq!(
            registry.lnb_registry().rail_reference_count(replacement),
            Some(1)
        );
        crate::registry::FrontendLnbRelationTxn::release(&mut runtime, frontend);
        assert!(runtime
            .registry()
            .selected_frontends_for_lnb(replacement)
            .is_empty());
        assert_eq!(
            runtime
                .registry()
                .lnb_registry()
                .rail_reference_count(replacement),
            Some(0)
        );
    }

    #[test]
    fn service_lnb_drop_leak_keeps_pending_completion_and_records_afterwards() {
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbLifecycleReason, LnbVoltage,
        };
        for closing in [false, true] {
            let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
            let lnb_id = LnbRuntimeId(10001);
            if closing {
                let prepared = service
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(lnb_id, LnbLifecycleReason::PublicClose)
                    .unwrap();
                assert!(service.record_lnb_drop_leak(lnb_id.0).is_err());
                let runtime = service.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(runtime.state(), LnbRuntimeState::Closing { logical: false });
                assert!(runtime.last_failure().is_none());
                service
                    .lnb_mutation_context()
                    .finish_lnb_lifecycle_close(
                        prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                    )
                    .unwrap();
                service.record_lnb_drop_leak(lnb_id.0).unwrap();
                let runtime = service.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(runtime.state(), LnbRuntimeState::Closed);
                assert!(!runtime.drop_leak_recorded());
            } else {
                let prepared = service
                    .lnb_control_txn()
                    .prepare_voltage(lnb_id.0, LnbVoltageRequest::Voltage15V)
                    .unwrap();
                assert!(service.record_lnb_drop_leak(lnb_id.0).is_err());
                let runtime = service.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(runtime.state(), LnbRuntimeState::Applying);
                assert!(runtime.last_failure().is_none());
                service
                    .lnb_control_txn()
                    .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                    .unwrap();
                service.record_lnb_drop_leak(lnb_id.0).unwrap();
                let runtime = service.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(runtime.state(), LnbRuntimeState::Quarantined);
                assert_eq!(
                    runtime.backend_committed_state().voltage,
                    LnbVoltage::Voltage15V
                );
                assert_eq!(
                    runtime.last_failure().unwrap().kind,
                    LnbFailureKind::DropWithoutClose
                );
                assert!(runtime.drop_leak_recorded());
            }
        }
    }

    #[test]
    fn fixed_power_lease_is_released_only_after_successful_terminal_cleanup() {
        use crate::frontend_ops::{FrontendTuneScanTxn, FrontendWorkerTerminalEvent};
        use crate::worker_runtime::WorkerTerminalResult;
        use maleicacid_tuner_hal2_device::FrontendWorkerKind;
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        assert!(runtime
            .registry_mut_for_test()
            .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
            .unwrap()
            .is_new());
        let runtime = std::sync::Arc::new(std::sync::Mutex::new(runtime));
        for cleanup_succeeded in [false, true] {
            FrontendTuneScanTxn::accept_worker_terminal(
                &runtime,
                FrontendWorkerTerminalEvent::new(
                    frontend_id.0,
                    0,
                    FrontendWorkerKind::Tune,
                    WorkerTerminalResult::Normal(()),
                    cleanup_succeeded,
                ),
            )
            .unwrap();
            assert_eq!(
                runtime
                    .lock()
                    .unwrap()
                    .registry()
                    .frontend_fixed_power_lnb(frontend_id),
                if cleanup_succeeded {
                    None
                } else {
                    Some(lnb_id)
                }
            );
        }
    }

    #[test]
    fn stop_power_release_waits_for_prepared_next_generation() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        assert!(runtime
            .registry_mut_for_test()
            .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
            .unwrap()
            .is_new());
        let reservation = runtime
            .registry_mut_for_test()
            .reserve_fixed_power_begin(frontend_id)
            .unwrap();
        let runtime = std::sync::Arc::new(std::sync::Mutex::new(runtime));
        FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(&runtime, frontend_id, 0)
            .unwrap();
        {
            let mut guard = runtime.lock().unwrap();
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                Some(lnb_id)
            );
            guard
                .frontend_txn()
                .fence_frontend_worker_replacement_generation(frontend_id.0, 1)
                .unwrap();
            assert_eq!(
                guard
                    .registry_mut_for_test()
                    .finish_fixed_power_begin(reservation)
                    .unwrap(),
                Some(0)
            );
        }
        FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(&runtime, frontend_id, 0)
            .unwrap();
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_fixed_power_lnb(frontend_id),
            Some(lnb_id)
        );
        FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(&runtime, frontend_id, 1)
            .unwrap();
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_fixed_power_lnb(frontend_id),
            None
        );
    }

    #[test]
    fn current_terminal_power_release_survives_two_pending_begins() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        assert!(runtime
            .registry_mut_for_test()
            .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
            .unwrap()
            .is_new());
        let first_reservation = runtime
            .registry_mut_for_test()
            .reserve_fixed_power_begin(frontend_id)
            .unwrap();
        let second_reservation = runtime
            .registry_mut_for_test()
            .reserve_fixed_power_begin(frontend_id)
            .unwrap();
        let runtime = std::sync::Arc::new(std::sync::Mutex::new(runtime));
        FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(&runtime, frontend_id, 0)
            .unwrap();
        {
            let mut guard = runtime.lock().unwrap();
            assert_eq!(
                guard
                    .registry_mut_for_test()
                    .finish_fixed_power_begin(first_reservation)
                    .unwrap(),
                None
            );
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                Some(lnb_id)
            );
            assert_eq!(
                guard
                    .registry_mut_for_test()
                    .finish_fixed_power_begin(second_reservation)
                    .unwrap(),
                Some(0)
            );
        }
        FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(&runtime, frontend_id, 0)
            .unwrap();
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_fixed_power_lnb(frontend_id),
            None
        );
    }

    #[test]
    fn close_with_pending_power_begin_does_not_report_cleanup_success() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        assert!(runtime
            .registry_mut_for_test()
            .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
            .unwrap()
            .is_new());
        let reservation = runtime
            .registry_mut_for_test()
            .reserve_fixed_power_begin(frontend_id)
            .unwrap();
        let runtime = std::sync::Arc::new(std::sync::Mutex::new(runtime));
        assert!(
            FrontendTuneScanTxn::release_frontend_fixed_power_after_operation(
                &runtime,
                frontend_id
            )
            .is_err()
        );
        {
            let mut guard = runtime.lock().unwrap();
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                Some(lnb_id)
            );
            assert_eq!(
                guard
                    .registry_mut_for_test()
                    .finish_fixed_power_begin(reservation)
                    .unwrap(),
                Some(0)
            );
        }
        FrontendTuneScanTxn::release_frontend_fixed_power_after_operation(&runtime, frontend_id)
            .unwrap();
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_fixed_power_lnb(frontend_id),
            None
        );
    }

    #[test]
    fn close_does_not_treat_quarantined_safe_registry_snapshot_as_safe_hardware() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbVoltage};
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        assert!(runtime
            .registry_mut_for_test()
            .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
            .unwrap()
            .is_new());
        let target = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        };
        let prepared = runtime
            .registry_mut_for_test()
            .prepare_lnb_state_apply(lnb_id, target)
            .unwrap();
        assert!(runtime
            .registry_mut_for_test()
            .finish_lnb_state_apply(lnb_id, prepared, LnbBackendApplyOutcome::Indeterminate)
            .is_err());
        assert_eq!(
            runtime
                .registry()
                .lnb_runtime(lnb_id)
                .unwrap()
                .registry_state(),
            LnbElectricalState::safe()
        );
        assert_eq!(
            runtime.registry().lnb_runtime(lnb_id).unwrap().state(),
            LnbRuntimeState::Quarantined
        );
        let runtime = std::sync::Arc::new(std::sync::Mutex::new(runtime));
        assert!(
            FrontendTuneScanTxn::release_frontend_fixed_power_after_operation(
                &runtime,
                frontend_id
            )
            .is_err()
        );
        assert_eq!(
            runtime
                .lock()
                .unwrap()
                .registry()
                .frontend_fixed_power_lnb(frontend_id),
            Some(lnb_id)
        );
    }

    #[test]
    fn fixed_power_off_unknown_retries_preserve_quarantine_until_safe_state_is_confirmed() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbFailureStep, LnbVoltage,
        };
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);
        let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let registry = service.registry_mut_for_test();
        assert!(registry
            .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
            .unwrap()
            .is_new());
        let original = LnbElectricalState {
            voltage: LnbVoltage::Voltage15V,
            ..LnbElectricalState::safe()
        };
        let prepared = registry.prepare_lnb_state_apply(lnb_id, original).unwrap();
        registry
            .finish_lnb_state_apply(lnb_id, prepared, LnbBackendApplyOutcome::Applied)
            .unwrap();
        let runtime = std::sync::Arc::new(std::sync::Mutex::new(service));
        for _ in 0..3 {
            assert!(
                FrontendTuneScanTxn::release_frontend_fixed_power_after_operation(
                    &runtime,
                    frontend_id
                )
                .is_err()
            );
            let guard = runtime.lock().unwrap();
            let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
            assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
            assert_eq!(lnb.registry_state(), original);
            assert_eq!(
                lnb.last_failure().unwrap().kind,
                LnbFailureKind::BackendApplyFailed
            );
            assert_eq!(
                lnb.last_failure().unwrap().step,
                LnbFailureStep::ApplyBackend
            );
            assert_eq!(
                guard.registry().frontend_fixed_power_lnb(frontend_id),
                Some(lnb_id)
            );
        }
        let mut guard = runtime.lock().unwrap();
        // 通常の公開操作・closeは保持された回収義務を迂回できない。
        assert!(guard
            .lnb_control_txn()
            .prepare_voltage(lnb_id.0, LnbVoltageRequest::Voltage15V)
            .is_err());
        assert!(guard
            .registry_mut_for_test()
            .prepare_lnb_close(
                lnb_id,
                maleicacid_tuner_hal2_lnb::LnbLifecycleReason::PublicClose
            )
            .is_err());
        assert_eq!(
            guard.registry().lnb_runtime(lnb_id).unwrap().state(),
            LnbRuntimeState::Quarantined
        );
        // 既存の回収transactionへ成功結果を注入し、確認時だけsafe-stateになる。
        assert_eq!(
            guard
                .registry_mut_for_test()
                .release_frontend_fixed_power_lease(frontend_id)
                .unwrap(),
            maleicacid_tuner_hal2_lnb::FixedPowerLeaseRelease::RequiresOff(lnb_id)
        );
        let prepared = guard
            .lnb_control_txn()
            .prepare_internal_fixed_off(lnb_id, frontend_id)
            .unwrap();
        guard
            .lnb_control_txn()
            .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
            .unwrap();
        let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
        assert_eq!(lnb.state(), LnbRuntimeState::Open);
        assert_eq!(lnb.registry_state(), LnbElectricalState::safe());
        assert_eq!(lnb.backend_committed_state(), LnbElectricalState::safe());
        assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
    }

    #[test]
    fn public_lnb_unknown_voltage_recovers_through_close_or_owner_loss() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbLifecycleReason, LnbRuntimeState,
        };
        use std::sync::{Arc, Mutex};

        for reason in [
            LnbLifecycleReason::PublicClose,
            LnbLifecycleReason::OwnerLoss,
        ] {
            for prior_public_with_fixed in [false, true] {
                let frontend_id = FrontendRuntimeId(1);
                let lnb_id = LnbRuntimeId(10001);
                let mut service = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
                service
                    .lnb_mutation_context()
                    .open_lnb_for_public_id(lnb_id.0)
                    .unwrap();
                if prior_public_with_fixed {
                    crate::tests::apply_public_voltage_for_test(
                        &mut service,
                        lnb_id.0,
                        LnbVoltageRequest::Voltage15V,
                    );
                    assert!(service
                        .registry_mut_for_test()
                        .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
                        .unwrap()
                        .is_new());
                }
                // 本物のbackend呼出しで /dev/null の ioctl を失敗させる。
                assert!(service
                    .apply_lnb_voltage(lnb_id.0, LnbVoltageRequest::Voltage15V)
                    .is_err());
                let original = service
                    .registry()
                    .lnb_runtime(lnb_id)
                    .unwrap()
                    .last_failure()
                    .unwrap()
                    .clone();
                assert_eq!(original.kind, LnbFailureKind::BackendApplyFailed);
                if prior_public_with_fixed {
                    assert!(service
                        .lnb_mutation_context()
                        .prepare_lnb_lifecycle_close(lnb_id, reason)
                        .is_err());
                }
                let runtime = Arc::new(Mutex::new(service));
                if prior_public_with_fixed {
                    FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                        &runtime,
                        frontend_id,
                        0,
                    )
                    .unwrap();
                }
                for _ in 0..2 {
                    let authority =
                        super::lnb_io_authority_for_runtime_id(&runtime, lnb_id).unwrap();
                    assert!(super::close_lnb_runtime_with_authority(
                        &runtime, lnb_id, authority, reason
                    )
                    .is_err());
                    let guard = runtime.lock().unwrap();
                    let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                    assert_eq!(lnb.state(), LnbRuntimeState::Quarantined);
                    assert_eq!(lnb.last_failure(), Some(&original));
                    assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
                }
                let mut guard = runtime.lock().unwrap();
                assert!(guard
                    .lnb_control_txn()
                    .prepare_voltage(lnb_id.0, LnbVoltageRequest::None)
                    .is_err());
                // close経路の同じ一回実行権限に結果を注入して成功・明示拒否を照合する。
                let prepared = guard
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(lnb_id, reason)
                    .unwrap();
                assert!(guard
                    .lnb_mutation_context()
                    .finish_lnb_lifecycle_close(prepared.complete_for_test(
                        LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
                    ))
                    .is_err());
                assert_eq!(
                    guard.registry().lnb_runtime(lnb_id).unwrap().last_failure(),
                    Some(&original)
                );
                let prepared = guard
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(lnb_id, reason)
                    .unwrap();
                guard
                    .lnb_mutation_context()
                    .finish_lnb_lifecycle_close(
                        prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                    )
                    .unwrap();
                let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
                assert_eq!(lnb.state(), LnbRuntimeState::Closed);
                assert_eq!(lnb.registry_state(), LnbElectricalState::safe());
                assert!(!lnb.has_public_voltage_demand());
            }
        }
    }

    #[test]
    fn lnb_close_recovery_does_not_override_other_rail_demand_or_worker() {
        use crate::tests::start_frontend_worker_fixture;
        use maleicacid_tuner_hal2_device::{FrontendWorkerCancelReason, FrontendWorkerKind};
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason};
        use std::sync::mpsc;

        let lnb_id = LnbRuntimeId(10001);
        let other_lnb = LnbRuntimeId(10002);
        let mut service = shared_power_profile_runtime(LnbRegistryProfile::Px4Device15VOnly);
        crate::tests::apply_public_voltage_for_test(
            &mut service,
            other_lnb.0,
            LnbVoltageRequest::Voltage15V,
        );
        assert!(service
            .apply_lnb_voltage(lnb_id.0, LnbVoltageRequest::Voltage15V)
            .is_err());
        let original = service
            .registry()
            .lnb_runtime(lnb_id)
            .unwrap()
            .last_failure()
            .unwrap()
            .clone();
        let reason = LnbLifecycleReason::PublicClose;
        assert!(service
            .lnb_mutation_context()
            .prepare_lnb_lifecycle_close(lnb_id, reason)
            .is_err());
        crate::tests::apply_public_voltage_for_test(
            &mut service,
            other_lnb.0,
            LnbVoltageRequest::None,
        );
        assert!(service
            .registry_mut_for_test()
            .retain_frontend_fixed_power_lease(FrontendRuntimeId(2), other_lnb)
            .unwrap()
            .is_new());
        assert!(service
            .lnb_mutation_context()
            .prepare_lnb_lifecycle_close(lnb_id, reason)
            .is_err());
        assert_eq!(
            service
                .registry_mut_for_test()
                .release_frontend_fixed_power_lease(FrontendRuntimeId(2))
                .unwrap(),
            maleicacid_tuner_hal2_lnb::FixedPowerLeaseRelease::Released
        );

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        start_frontend_worker_fixture(&mut service, 2, FrontendWorkerKind::Tune, 0, move |_| {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
        .unwrap();
        started_rx.recv().unwrap();
        assert!(service
            .lnb_mutation_context()
            .prepare_lnb_lifecycle_close(lnb_id, reason)
            .is_err());
        assert_eq!(
            service
                .registry()
                .lnb_runtime(lnb_id)
                .unwrap()
                .last_failure(),
            Some(&original)
        );
        let ticket = service.frontend_txn().request_worker_stop_for_join(
            2,
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        release_tx.send(()).unwrap();
        assert!(matches!(
            ticket.complete(),
            maleicacid_tuner_hal2_device::FrontendWorkerStopOutcome::Completed {
                cleanup_result: Ok(()),
                ..
            }
        ));
        let prepared = service
            .lnb_mutation_context()
            .prepare_lnb_lifecycle_close(lnb_id, reason)
            .unwrap();
        service
            .lnb_mutation_context()
            .finish_lnb_lifecycle_close(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
            .unwrap();
        assert_eq!(
            service.registry().lnb_runtime(lnb_id).unwrap().state(),
            LnbRuntimeState::Closed
        );
    }

    #[test]
    fn explicit_public_voltage_survives_fixed_tune_stop_and_can_be_cleared() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbFailureKind, LnbVoltage};
        for (profile, public_before_fixed) in [
            (LnbRegistryProfile::Px4Device15VOnly, false),
            (LnbRegistryProfile::Px4Device15VOnly, true),
            (LnbRegistryProfile::EarthPt1FixedLnb, false),
            (LnbRegistryProfile::EarthPt1FixedLnb, true),
        ] {
            let mut runtime = runtime_with_lnb(profile);
            let frontend_id = FrontendRuntimeId(1);
            let lnb_id = LnbRuntimeId(10001);
            if public_before_fixed {
                crate::tests::apply_public_voltage_for_test(
                    &mut runtime,
                    lnb_id.0,
                    LnbVoltageRequest::Voltage15V,
                );
            }
            assert!(runtime
                .registry_mut_for_test()
                .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
                .unwrap()
                .is_new());
            let prepared = runtime
                .lnb_control_txn()
                .prepare_internal_fixed_15v(lnb_id)
                .unwrap();
            runtime
                .lnb_control_txn()
                .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                .unwrap();
            if !public_before_fixed {
                // 同じ15Vが適用済みでも、明示的な公開要求は固定給電と独立に確定する。
                assert!(!runtime.registry().rail_has_public_voltage_demand(lnb_id));
                crate::tests::apply_public_voltage_for_test(
                    &mut runtime,
                    lnb_id.0,
                    LnbVoltageRequest::Voltage15V,
                );
            }
            // 固定給電中は公開0Vを拒否し、明示済みの15V要求を失わない。
            assert!(runtime
                .lnb_control_txn()
                .prepare_voltage(lnb_id.0, LnbVoltageRequest::None)
                .is_err());
            assert!(runtime.registry().rail_has_public_voltage_demand(lnb_id));
            let lnb = runtime.registry().lnb_runtime(lnb_id).unwrap();
            assert_eq!(lnb.state(), LnbRuntimeState::Open);
            assert_eq!(lnb.registry_state().voltage, LnbVoltage::Voltage15V);
            assert_eq!(
                lnb.backend_committed_state().voltage,
                LnbVoltage::Voltage15V
            );
            let runtime = std::sync::Arc::new(std::sync::Mutex::new(runtime));
            FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                &runtime,
                frontend_id,
                0,
            )
            .unwrap();
            let mut guard = runtime.lock().unwrap();
            assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend_id), None);
            assert!(guard.registry().rail_has_public_voltage_demand(lnb_id));
            let lnb = guard.registry().lnb_runtime(lnb_id).unwrap();
            assert_eq!(lnb.state(), LnbRuntimeState::Open);
            assert_eq!(
                lnb.backend_committed_state().voltage,
                LnbVoltage::Voltage15V
            );
            assert_eq!(
                guard
                    .registry()
                    .lnb_runtime(lnb_id)
                    .unwrap()
                    .registry_state()
                    .voltage,
                LnbVoltage::Voltage15V
            );

            crate::tests::apply_public_voltage_for_test(
                &mut guard,
                lnb_id.0,
                LnbVoltageRequest::None,
            );
            assert!(!guard.registry().rail_has_public_voltage_demand(lnb_id));
            assert_eq!(
                guard
                    .registry()
                    .lnb_runtime(lnb_id)
                    .unwrap()
                    .registry_state(),
                LnbElectricalState::safe()
            );

            crate::tests::apply_public_voltage_for_test(
                &mut guard,
                lnb_id.0,
                LnbVoltageRequest::Voltage15V,
            );
            let rejected_close = guard
                .registry_mut_for_test()
                .prepare_lnb_close(
                    lnb_id,
                    maleicacid_tuner_hal2_lnb::LnbLifecycleReason::PublicClose,
                )
                .unwrap();
            assert!(guard
                .registry_mut_for_test()
                .finish_lnb_close(
                    lnb_id,
                    rejected_close,
                    LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed)
                )
                .is_err());
            assert_eq!(
                guard
                    .registry()
                    .lnb_runtime(lnb_id)
                    .unwrap()
                    .registry_state()
                    .voltage,
                LnbVoltage::Voltage15V
            );
            assert_eq!(
                guard.registry().lnb_runtime(lnb_id).unwrap().state(),
                LnbRuntimeState::Failed
            );
            assert!(guard.registry_mut_for_test().reopen_lnb(lnb_id).is_err());
            let prepared = guard
                .registry_mut_for_test()
                .prepare_lnb_close(
                    lnb_id,
                    maleicacid_tuner_hal2_lnb::LnbLifecycleReason::PublicClose,
                )
                .unwrap();
            guard
                .registry_mut_for_test()
                .finish_lnb_close(lnb_id, prepared, LnbBackendApplyOutcome::Applied)
                .unwrap();
            guard.registry_mut_for_test().reopen_lnb(lnb_id).unwrap();
            assert!(!guard.registry().rail_has_public_voltage_demand(lnb_id));
            assert_eq!(
                guard
                    .registry()
                    .lnb_runtime(lnb_id)
                    .unwrap()
                    .registry_state(),
                LnbElectricalState::safe()
            );
        }
    }

    #[test]
    fn fixed_voltage_or_rejected_public_voltage_does_not_create_public_power_demand() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbFailureKind};
        for failure in [
            LnbBackendApplyOutcome::Rejected(LnbFailureKind::BackendApplyFailed),
            LnbBackendApplyOutcome::Indeterminate,
        ] {
            let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
            let frontend_id = FrontendRuntimeId(1);
            let lnb_id = LnbRuntimeId(10001);
            assert!(runtime
                .registry_mut_for_test()
                .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
                .unwrap()
                .is_new());
            let prepared = runtime
                .lnb_control_txn()
                .prepare_internal_fixed_15v(lnb_id)
                .unwrap();
            runtime
                .lnb_control_txn()
                .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                .unwrap();
            let prepared = runtime
                .lnb_control_txn()
                .prepare_voltage(lnb_id.0, LnbVoltageRequest::Voltage15V)
                .unwrap();
            assert!(runtime
                .lnb_control_txn()
                .finish(prepared.complete_for_test(failure))
                .is_err());
            assert!(!runtime.registry().rail_has_public_voltage_demand(lnb_id));
            let runtime = std::sync::Arc::new(std::sync::Mutex::new(runtime));
            // /dev/nullはOFFを拒否する。公開要求の成功と誤認して解放成功にしない。
            assert!(
                FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                    &runtime,
                    frontend_id,
                    0
                )
                .is_err()
            );
            assert_eq!(
                runtime
                    .lock()
                    .unwrap()
                    .registry()
                    .frontend_fixed_power_lnb(frontend_id),
                Some(lnb_id)
            );
        }
    }

    #[test]
    fn earth_pt1_conflicting_voltage_is_rejected_only_on_the_same_rail() {
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbVoltage};
        for same_rail in [true, false] {
            let mut service = power_profile_pair_runtime_on_device(
                LnbRegistryProfile::EarthPt1FixedLnb,
                "/dev/null",
                if same_rail { "/dev/null" } else { "/dev/zero" },
                if same_rail { "test-lnb" } else { "another-lnb" },
            );
            let original = LnbRuntimeId(10001);
            let other_lnb = LnbRuntimeId(10002);
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                other_lnb.0,
                LnbVoltageRequest::Voltage11V,
            );
            let retain = service
                .registry_mut_for_test()
                .retain_frontend_fixed_power_lease(FrontendRuntimeId(1), original);
            assert_eq!(retain.is_err(), same_rail);
            if retain.is_ok() {
                assert_eq!(
                    service
                        .registry_mut_for_test()
                        .release_frontend_fixed_power_lease(FrontendRuntimeId(1))
                        .unwrap(),
                    maleicacid_tuner_hal2_lnb::FixedPowerLeaseRelease::Released
                );
            }
            assert_eq!(
                service
                    .registry()
                    .lnb_runtime(other_lnb)
                    .unwrap()
                    .public_voltage_demand(),
                Some(LnbVoltage::Voltage11V)
            );
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                other_lnb.0,
                LnbVoltageRequest::None,
            );
            assert!(service
                .registry_mut_for_test()
                .retain_frontend_fixed_power_lease(FrontendRuntimeId(1), original)
                .unwrap()
                .is_new());
            let result = service
                .lnb_control_txn()
                .prepare_voltage(other_lnb.0, LnbVoltageRequest::Voltage11V);
            assert_eq!(result.is_err(), same_rail);
            if let Ok(prepared) = result {
                service
                    .lnb_control_txn()
                    .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                    .unwrap();
            }
        }
    }

    pub(crate) fn shared_power_profile_runtime(profile: LnbRegistryProfile) -> TunerServiceRuntime {
        power_profile_pair_runtime_on_device(profile, "/dev/null", "/dev/null", "test-lnb")
    }

    // scan/tuneのdescriptor生成まで進む試験専用。DVBでも正規node名で実際の
    // /dev/nullへのI/Oを行い、明示open拒否は同じENOTDIRの前提を維持する。
    pub(crate) fn frontend_power_profile_runtime(
        profile: LnbRegistryProfile,
        shared: bool,
        unavailable: bool,
    ) -> (
        TunerServiceRuntime,
        Option<crate::dvb_test_adapter::DvbTestAdapter>,
    ) {
        let dvb = profile == LnbRegistryProfile::EarthPt1FixedLnb;
        let adapter = (dvb && !unavailable)
            .then(|| crate::dvb_test_adapter::DvbTestAdapter::new("/dev/null"));
        let path = adapter.as_ref().map(|adapter| adapter.frontend_path());
        let control = match (path.as_ref(), unavailable, dvb) {
            (Some(path), _, _) => path.to_str().unwrap(),
            (None, true, true) => "/dev/null/frontend0",
            (None, true, false) => "/dev/null/missing",
            _ => "/dev/null",
        };
        let runtime = if shared {
            power_profile_pair_runtime_on_device(profile, control, control, "test-lnb")
        } else {
            runtime_with_lnb_on_device(profile, control)
        };
        (runtime, adapter)
    }

    // 同一control nodeのaliasは排他グループも共有する。別nodeにはbackendのタグを
    // 保った別グループを割り当て、給電の共有だけを独立して試験できるようにする。
    pub(crate) fn fixture_frontend_on_node(
        service: &TunerServiceRuntime,
        id: i32,
        device_path: Option<&str>,
    ) -> FrontendRegistryEntry {
        let mut frontend = service
            .registry()
            .frontend(FrontendRuntimeId(1))
            .unwrap()
            .clone();
        frontend.id = FrontendRuntimeId(id);
        if let Some(path) = device_path {
            if frontend.device_path != std::path::Path::new(path) {
                frontend.device_path = path.into();
                frontend.capability.exclusive_group_id =
                    (frontend.capability.exclusive_group_id & 0x7000_0000) | id;
            }
        }
        frontend
    }

    pub(crate) fn power_profile_pair_runtime_on_device(
        profile: LnbRegistryProfile,
        device_path: &str,
        second_device_path: &str,
        second_rail_name: &str,
    ) -> TunerServiceRuntime {
        let mut service = runtime_with_lnb_on_device(profile, device_path);
        let other = fixture_frontend_on_node(&service, 2, Some(second_device_path));
        service
            .registry_mut_for_test()
            .register_frontend(other)
            .unwrap();
        service
            .registry_mut_for_test()
            .register_lnb(
                LnbRegistryEntry {
                    id: LnbRuntimeId(10002),

                    name: Some(second_rail_name.into()),
                    owner_frontend_id: FrontendRuntimeId(2),
                    profile,
                },
                second_rail_name.into(),
            )
            .unwrap();
        let fd = |id| {
            service
                .registry()
                .frontend_runtime(FrontendRuntimeId(id))
                .unwrap()
                .frontend_control_fd()
        };
        assert_eq!(fd(1) == fd(2), device_path == second_device_path);
        let group = |id| {
            service
                .registry()
                .frontend(FrontendRuntimeId(id))
                .unwrap()
                .capability
                .exclusive_group_id
        };
        assert_eq!(group(1) == group(2), device_path == second_device_path);
        service
    }

    #[test]
    fn owner_loss_report_distinguishes_enumeration_and_assignment_lock_failures() {
        use super::{
            close_owned_lnbs_for_owner_loss, finish_owner_loss_lnb_report, OwnerLossLnbCloseReport,
        };
        use std::panic::{catch_unwind, AssertUnwindSafe};
        use std::sync::{Arc, Mutex};

        let frontend = FrontendRuntimeId(1);
        let lnb = LnbRuntimeId(10001);
        for fail_before_enumeration in [true, false] {
            let mut service = runtime_with_lnb(LnbRegistryProfile::NoPower);
            service.set_frontend_lnb(frontend.0, lnb.0).unwrap();
            let failure_state = service.failure_state();
            let runtime = Arc::new(Mutex::new(service));
            let outcomes = if fail_before_enumeration {
                None
            } else {
                // 実際のLNB closeを確定した後、次のFrontend割当解除だけを失敗させる。
                let outcomes = close_owned_lnbs_for_owner_loss(&runtime, frontend).unwrap();
                assert_eq!(outcomes, vec![(lnb, Ok(LnbRuntimeState::Closed))]);
                let guard = runtime.lock().unwrap();
                assert_eq!(
                    guard.registry().lnb_runtime(lnb).unwrap().state(),
                    LnbRuntimeState::Closed
                );
                assert_eq!(
                    guard.registry().selected_lnb_for_frontend(frontend),
                    Some(lnb)
                );
                drop(guard);
                Some(outcomes)
            };
            assert!(catch_unwind(AssertUnwindSafe(|| {
                let _guard = runtime.lock().unwrap();
                panic!("service runtime lock poison fixture");
            }))
            .is_err());
            let report = match outcomes {
                None => super::close_lnbs_from_frontend_owner_loss_report(
                    Arc::clone(&runtime),
                    frontend,
                ),
                Some(outcomes) => finish_owner_loss_lnb_report(&runtime, frontend, outcomes),
            };
            assert!(failure_state.snapshot().service_critical);
            match report {
                OwnerLossLnbCloseReport::EnumerationFailed(
                    HalError::ServiceRuntimeLockPoisoned { .. },
                ) if fail_before_enumeration => {}
                OwnerLossLnbCloseReport::Enumerated {
                    lnb_outcomes,
                    assignment_release_error: Some(HalError::ServiceRuntimeLockPoisoned { .. }),
                } if !fail_before_enumeration => {
                    assert_eq!(lnb_outcomes, vec![(lnb, Ok(LnbRuntimeState::Closed))])
                }
                other => panic!("unexpected owner loss result: {other:?}"),
            }
        }
    }

    #[test]
    fn owner_loss_physical_completion_reports_actual_closed_or_quarantined_state() {
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason, LnbVoltage};
        use std::sync::{Arc, Mutex};

        let frontend = FrontendRuntimeId(1);
        let lnb = LnbRuntimeId(10001);
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for dropped in [false, true] {
                let mut service = runtime_with_lnb(profile);
                service.set_frontend_lnb(frontend.0, lnb.0).unwrap();
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    lnb.0,
                    LnbVoltageRequest::Voltage15V,
                );
                if dropped {
                    service.record_lnb_drop_leak(lnb.0).unwrap();
                    assert!(service
                        .registry()
                        .lnb_close_requires_quarantine_recovery(lnb, LnbLifecycleReason::OwnerLoss)
                        .unwrap());
                } else {
                    assert!(service
                        .registry()
                        .lnb_close_requires_backend_io(lnb, LnbLifecycleReason::OwnerLoss)
                        .unwrap());
                }
                let runtime = Arc::new(Mutex::new(service));
                let authority = super::lnb_io_authority_for_runtime_id(&runtime, lnb).unwrap();
                let state = authority
                    .execute(|_| {
                        let mut guard = runtime.lock().unwrap();
                        let prepared = guard
                            .lnb_mutation_context()
                            .prepare_lnb_lifecycle_close(lnb, LnbLifecycleReason::OwnerLoss)?;
                        // 実機IOだけを成功で置換し、正規の一回限り完了を確定する。
                        guard
                            .lnb_mutation_context()
                            .finish_lnb_lifecycle_close(
                                prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                            )
                            .map_err(
                                crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure,
                            )
                    })
                    .unwrap();
                let expected = if dropped {
                    LnbRuntimeState::Quarantined
                } else {
                    LnbRuntimeState::Closed
                };
                assert_eq!(state, expected);
                assert_eq!(
                    super::finish_owner_loss_lnb_report(&runtime, frontend, vec![(lnb, Ok(state))]),
                    super::OwnerLossLnbCloseReport::Enumerated {
                        lnb_outcomes: vec![(lnb, Ok(expected))],
                        assignment_release_error: None,
                    },
                );
                let guard = runtime.lock().unwrap();
                assert_eq!(guard.registry().lnb_runtime(lnb).unwrap().state(), expected);
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(lnb),
                    Some(LnbVoltage::None)
                );
                assert_eq!(guard.registry().selected_lnb_for_frontend(frontend), None);
            }
        }
    }

    #[test]
    fn owner_loss_closes_failed_endpoint_after_peer_confirms_off() {
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbLifecycleReason, LnbVoltage,
        };
        use std::sync::{Arc, Mutex};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for (first, peer) in [(1, 2), (2, 1)] {
                for rejected_reason in [
                    None,
                    Some(LnbLifecycleReason::PublicClose),
                    Some(LnbLifecycleReason::OwnerLoss),
                ] {
                    let mut service = shared_power_profile_runtime(profile);
                    let a = LnbRuntimeId(10000 + first);
                    let b = LnbRuntimeId(10000 + peer);
                    let peer_frontend = FrontendRuntimeId(peer);
                    service.set_frontend_lnb(first, a.0).unwrap();
                    if let Some(reason) = rejected_reason {
                        let initial = service
                            .lnb_mutation_context()
                            .prepare_lnb_lifecycle_close(a, reason)
                            .unwrap();
                        assert!(service
                            .lnb_mutation_context()
                            .finish_lnb_lifecycle_close(initial.complete_for_test(
                                LnbBackendApplyOutcome::Rejected(
                                    LnbFailureKind::BackendApplyFailed
                                )
                            ))
                            .is_err());
                        assert_eq!(
                            service.registry().lnb_runtime(a).unwrap().state(),
                            LnbRuntimeState::Failed
                        );
                    }
                    crate::tests::acquire_probe_fixed_15v(&mut service, peer_frontend, b);
                    let off = service
                        .lnb_control_txn()
                        .prepare_internal_fixed_off(b, peer_frontend)
                        .unwrap();
                    service
                        .lnb_control_txn()
                        .finish(off.complete_for_test(LnbBackendApplyOutcome::Applied))
                        .unwrap();
                    assert_eq!(
                        service.registry().lnb_committed_rail_voltage(a),
                        Some(LnbVoltage::None)
                    );
                    // /dev/nullでは余分な物理OFFが失敗するので、確定済み同一レールOFFのみで完了すべき。
                    let runtime = Arc::new(Mutex::new(service));
                    assert_eq!(
                        super::close_lnbs_from_frontend_owner_loss_report(
                            Arc::clone(&runtime),
                            FrontendRuntimeId(first)
                        ),
                        super::OwnerLossLnbCloseReport::Enumerated {
                            lnb_outcomes: vec![(a, Ok(LnbRuntimeState::Closed))],
                            assignment_release_error: None,
                        }
                    );
                    let guard = runtime.lock().unwrap();
                    assert_eq!(
                        guard.registry().lnb_runtime(a).unwrap().state(),
                        LnbRuntimeState::Closed
                    );
                    assert_eq!(
                        guard
                            .registry()
                            .selected_lnb_for_frontend(FrontendRuntimeId(first)),
                        None
                    );
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(b),
                        Some(LnbVoltage::None)
                    );
                }
            }
        }
    }

    #[test]
    fn owner_loss_after_drop_and_rejected_open_reuses_peer_confirmed_off() {
        use crate::{LnbBackendFailureClass, StartupDiagnosticRecord};
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbFailureStep, LnbLifecycleReason, LnbVoltage,
        };
        use std::sync::{Arc, Mutex};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for (first, peer) in [(1, 2), (2, 1)] {
                let mut service = power_profile_pair_runtime_on_device(
                    profile,
                    "/dev/null/missing",
                    "/dev/null/missing",
                    "test-lnb",
                );
                let a = LnbRuntimeId(10000 + first);
                let b = LnbRuntimeId(10000 + peer);
                let frontend = FrontendRuntimeId(first);
                let peer_frontend = FrontendRuntimeId(peer);
                service.set_frontend_lnb(first, a.0).unwrap();
                service.record_lnb_drop_leak(a.0).unwrap();
                let runtime = Arc::new(Mutex::new(service));
                // 初期値だけの間は実OFFを試み、open失敗は完了扱いしない。
                for _ in 0..2 {
                    let outcomes = super::close_lnbs_from_frontend_owner_loss_report(
                        Arc::clone(&runtime),
                        frontend,
                    );
                    let super::OwnerLossLnbCloseReport::Enumerated {
                        lnb_outcomes,
                        assignment_release_error,
                    } = outcomes
                    else {
                        panic!("owned LNB enumeration failed");
                    };
                    assert_eq!(assignment_release_error, None);
                    assert_eq!(lnb_outcomes.len(), 1);
                    assert_eq!(lnb_outcomes[0].0, a);
                    assert!(lnb_outcomes[0].1.is_err());
                    let guard = runtime.lock().unwrap();
                    assert_eq!(
                        guard.registry().selected_lnb_for_frontend(frontend),
                        Some(a)
                    );
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(a),
                        Some(LnbVoltage::None)
                    );
                }
                let mut guard = runtime.lock().unwrap();
                let diagnostics = guard.startup_diagnostic_snapshot();
                let records: Vec<_> = diagnostics
                    .records()
                    .iter()
                    .filter_map(|entry| {
                        if let StartupDiagnosticRecord::LnbBackendFailure { record } = entry {
                            Some(record)
                        } else {
                            None
                        }
                    })
                    .collect();
                assert_eq!(records.len(), 2);
                for record in records {
                    assert_eq!(record.lnb_id, a.0);
                    assert_eq!(record.class, LnbBackendFailureClass::Rejected);
                    assert!(matches!(record.error, HalError::OpenFailed { .. }));
                }
                // 同一レールのpeerで実OFF成功を注入する。以後Aのopenは依然失敗する。
                let off = guard
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(b, LnbLifecycleReason::PublicClose)
                    .unwrap();
                guard
                    .lnb_mutation_context()
                    .finish_lnb_lifecycle_close(
                        off.complete_for_test(LnbBackendApplyOutcome::Applied),
                    )
                    .unwrap();
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(a),
                    Some(LnbVoltage::None)
                );
                drop(guard);
                assert_eq!(
                    super::close_lnbs_from_frontend_owner_loss_report(
                        Arc::clone(&runtime),
                        frontend
                    ),
                    super::OwnerLossLnbCloseReport::Enumerated {
                        lnb_outcomes: vec![(a, Ok(LnbRuntimeState::Quarantined))],
                        assignment_release_error: None,
                    },
                    "{profile:?}, {first}"
                );
                let mut guard = runtime.lock().unwrap();
                let dropped = guard.registry().lnb_runtime(a).unwrap();
                assert_eq!(dropped.state(), LnbRuntimeState::Quarantined);
                assert!(dropped.drop_leak_recorded());
                assert_eq!(
                    dropped.last_failure().map(|r| (r.kind, r.step)),
                    Some((
                        LnbFailureKind::DropWithoutClose,
                        LnbFailureStep::DropLeakRecord
                    ))
                );
                assert_eq!(guard.registry().selected_lnb_for_frontend(frontend), None);
                assert!(guard
                    .lnb_control_txn()
                    .prepare_voltage(a.0, LnbVoltageRequest::Voltage15V)
                    .is_err());
                guard.registry_mut_for_test().reopen_lnb(b).unwrap();
                crate::tests::acquire_probe_fixed_15v(&mut guard, peer_frontend, b);
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(a),
                    Some(LnbVoltage::Voltage15V)
                );
                assert_eq!(
                    guard.startup_diagnostic_snapshot().records().len(),
                    diagnostics.records().len()
                );
            }
        }
    }

    #[test]
    fn assignment_release_is_independent_for_shared_rail_endpoints() {
        let mut service = shared_power_profile_runtime(LnbRegistryProfile::EarthPt1FixedLnb);
        let a = LnbRuntimeId(10001);
        let b = LnbRuntimeId(10002);
        service.set_frontend_lnb(1, a.0).unwrap();
        // 未割当のpeerからの解放はAの割当を消費しない。
        crate::registry::FrontendLnbRelationTxn::release(
            &mut service,
            crate::registry::FrontendRuntimeId(2),
        );
        assert_eq!(
            service
                .registry()
                .selected_lnb_for_frontend(FrontendRuntimeId(1)),
            Some(a)
        );
        service.set_frontend_lnb(2, b.0).unwrap();
        for _ in 0..2 {
            crate::registry::FrontendLnbRelationTxn::release(
                &mut service,
                crate::registry::FrontendRuntimeId(1),
            );
            assert_eq!(
                service
                    .registry()
                    .selected_lnb_for_frontend(FrontendRuntimeId(1)),
                None
            );
            assert_eq!(
                service
                    .registry()
                    .selected_lnb_for_frontend(FrontendRuntimeId(2)),
                Some(b)
            );
            assert_eq!(
                service.registry().lnb_registry().rail_reference_count(a),
                Some(1)
            );
        }
        crate::registry::FrontendLnbRelationTxn::release(
            &mut service,
            crate::registry::FrontendRuntimeId(2),
        );
        assert_eq!(
            service.registry().lnb_registry().rail_reference_count(a),
            Some(0)
        );
    }

    fn distinct_nodes_on_shared_rail(profile: LnbRegistryProfile) -> TunerServiceRuntime {
        distinct_nodes_on_shared_rail_at(profile, ["/dev/null", "/dev/zero", "/dev/full"])
    }

    fn distinct_nodes_on_shared_rail_at(
        profile: LnbRegistryProfile,
        paths: [&str; 3],
    ) -> TunerServiceRuntime {
        let mut service = runtime_with_lnb_on_device(profile, paths[0]);
        for (id, path, key) in [(2, paths[1], "test-lnb"), (3, paths[2], "another-rail")] {
            let frontend = fixture_frontend_on_node(&service, id, Some(path));
            service
                .registry_mut_for_test()
                .register_frontend(frontend)
                .unwrap();
            service
                .registry_mut_for_test()
                .register_lnb(
                    LnbRegistryEntry {
                        id: LnbRuntimeId(10000 + id),
                        name: Some(path.into()),
                        owner_frontend_id: FrontendRuntimeId(id),
                        profile,
                    },
                    key.into(),
                )
                .unwrap();
        }
        service
    }

    fn distinct_nodes_on_shared_rail_with_readers(
        profile: LnbRegistryProfile,
    ) -> (
        TunerServiceRuntime,
        Option<[crate::dvb_test_adapter::DvbTestAdapter; 3]>,
    ) {
        if profile != LnbRegistryProfile::EarthPt1FixedLnb {
            return (distinct_nodes_on_shared_rail(profile), None);
        }
        let adapters = ["/dev/null", "/dev/zero", "/dev/full"]
            .map(crate::dvb_test_adapter::DvbTestAdapter::new);
        let paths = adapters.each_ref().map(|adapter| adapter.frontend_path());
        let service = distinct_nodes_on_shared_rail_at(
            profile,
            paths.each_ref().map(|path| path.to_str().unwrap()),
        );
        (service, Some(adapters))
    }

    #[test]
    fn owner_loss_final_off_uses_accepted_peer_cleanup_without_collecting_slot() {
        use crate::frontend_ops::{FrontendTuneScanTxn, FrontendWorkerTerminalEventAcceptance};
        use maleicacid_tuner_hal2_common::{
            FrontendIsdbtPartialReceptionRequirement, FrontendStreamIdKind, FrontendTuneRequest,
        };
        use maleicacid_tuner_hal2_device::{
            FrontendWorkerCancelReason, FrontendWorkerKind, FrontendWorkerStopOutcome,
        };
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason, LnbVoltage};
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        for profile in [
            LnbRegistryProfile::EarthPt1FixedLnb,
            LnbRegistryProfile::Px4Device15VOnly,
        ] {
            // 未受付、回収失敗、回収成功の正規終端受付を比較する。別レールでは未回収も無関係。
            for (peer, cleanup) in [(2, None), (2, Some(false)), (2, Some(true)), (3, None)] {
                let (mut service, _adapters) = distinct_nodes_on_shared_rail_with_readers(profile);
                let a = LnbRuntimeId(10001);
                let b = LnbRuntimeId(10000 + peer);
                let frontend = FrontendRuntimeId(peer);
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    a.0,
                    LnbVoltageRequest::Voltage15V,
                );
                if cleanup == Some(true) {
                    crate::tests::acquire_probe_fixed_15v(&mut service, frontend, b);
                }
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
                let generation = {
                    let generation = crate::tests::commit_single_candidate_auto_scan_for_test(
                        &mut service,
                        peer,
                        &request,
                    );
                    service
                        .frontend_txn()
                        .mark_frontend_scan_session_locked_reported(peer, generation)
                        .unwrap();
                    generation
                };
                let runtime = Arc::new(Mutex::new(service));
                let worker_runtime = runtime.clone();
                let (accepted, terminal) = mpsc::channel();
                let (release, waiting) = mpsc::channel();
                let (pending, completed) = if cleanup.is_none() {
                    (Some((accepted, waiting)), None)
                } else {
                    (None, Some((accepted, waiting)))
                };
                crate::tests::start_frontend_worker_terminal_fixture(
                    &mut runtime.lock().unwrap(),
                    peer,
                    FrontendWorkerKind::Scan,
                    generation,
                    move |_| {
                        if cleanup.is_none() {
                            let (accepted, waiting) = pending.unwrap();
                            accepted.send(None).unwrap();
                            waiting.recv().unwrap();
                        }
                        maleicacid_tuner_hal2_device::FrontendWorkerCompletion::from(
                            if cleanup == Some(false) {
                                Err(HalError::Unsupported("injected scan cleanup failure"))
                            } else {
                                Ok(())
                            },
                        )
                    },
                    move |terminal| {
                        if cleanup.is_some() {
                            let acceptance =
                                FrontendTuneScanTxn::accept_worker_terminal_from_worker(
                                    &worker_runtime,
                                    terminal,
                                )
                                .unwrap();
                            let (accepted, waiting) = completed.unwrap();
                            accepted.send(Some(acceptance)).unwrap();
                            waiting.recv().unwrap();
                        }
                    },
                )
                .unwrap();
                assert_eq!(
                    terminal.recv_timeout(Duration::from_secs(2)).unwrap(),
                    cleanup.map(|_| FrontendWorkerTerminalEventAcceptance::Accepted)
                );
                let recovered = cleanup == Some(true);
                let mut guard = runtime.lock().unwrap();
                assert!(guard
                    .frontend_txn()
                    .has_uncollected_frontend_cleanup(frontend, None));
                assert_eq!(
                    guard
                        .frontend_txn()
                        .has_frontend_cleanup_obligations(frontend, None),
                    !recovered
                );
                assert_eq!(guard.registry().frontend_fixed_power_lnb(frontend), None);
                assert!(!guard.registry().lnb_has_active_control_worker(a).unwrap());
                guard.record_lnb_drop_leak(a.0).unwrap();
                let reason = LnbLifecycleReason::OwnerLoss;
                assert!(guard
                    .registry()
                    .lnb_close_requires_backend_io(a, reason)
                    .unwrap());
                #[cfg(feature = "test-px4-session")]
                if recovered {
                    // 回収票が受理済みでも、独立して残るFD/readerは物理OFFを許可しない。
                    let fd = guard
                        .registry()
                        .frontend_runtime(frontend)
                        .unwrap()
                        .frontend_control_fd();
                    use maleicacid_tuner_hal2_common::FrontendDevicePath;
                    let binding = guard.registry().frontend(frontend).unwrap();
                    let backend = binding.backend;
                    let control_path = FrontendDevicePath::new(binding.device_path.clone());
                    drop(guard);
                    let reader =
                        open_reader_and_close_session_for_test(&fd, backend, control_path, peer);
                    guard = runtime.lock().unwrap();
                    assert!(guard
                        .lnb_mutation_context()
                        .prepare_lnb_lifecycle_close(a, reason)
                        .is_err());
                    drop(guard);
                    drop(reader);
                    guard = runtime.lock().unwrap();
                }
                let close = guard
                    .lnb_mutation_context()
                    .prepare_lnb_lifecycle_close(a, reason);
                if recovered || peer == 3 {
                    let close = close.unwrap();
                    guard
                        .lnb_mutation_context()
                        .finish_lnb_lifecycle_close(
                            close.complete_for_test(LnbBackendApplyOutcome::Applied),
                        )
                        .unwrap();
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(a),
                        Some(LnbVoltage::None)
                    );
                } else {
                    assert!(close.is_err());
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(a),
                        Some(LnbVoltage::Voltage15V)
                    );
                }
                let ticket = guard.frontend_txn().request_worker_stop_for_join(
                    peer,
                    FrontendWorkerKind::Scan,
                    FrontendWorkerCancelReason::FrontendClosing,
                );
                drop(guard);
                release.send(()).unwrap();
                let outcome = ticket.complete();
                let FrontendWorkerStopOutcome::Completed {
                    frontend_id,
                    kind,
                    generation: completed_generation,
                    result,
                    cleanup_result,
                    ..
                } = outcome
                else {
                    panic!("expected completed peer scan cleanup, got {outcome:?}");
                };
                assert_eq!(
                    (frontend_id, kind, completed_generation),
                    (peer, FrontendWorkerKind::Scan, generation)
                );
                let expected = if cleanup == Some(false) {
                    Err(HalError::Unsupported("injected scan cleanup failure"))
                } else {
                    Ok(())
                };
                assert_eq!(result, expected);
                assert_eq!(cleanup_result, expected);
            }
        }
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn same_confirmed_pt1_voltage_commits_new_fixed_and_public_demands_without_io() {
        use maleicacid_tuner_hal2_device::FrontendBackendLnbApplyOutcome;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbVoltage};

        let mut service = distinct_nodes_on_shared_rail(LnbRegistryProfile::EarthPt1FixedLnb);
        let a = LnbRuntimeId(10001);
        let b = LnbRuntimeId(10002);
        let control = service
            .registry()
            .frontend_runtime(FrontendRuntimeId(1))
            .unwrap()
            .frontend_control_fd();
        let authority = service.registry().lnb_physical_io_authority(a).unwrap();
        authority
            .execute(|permit| {
                let initial = service
                    .lnb_control_txn()
                    .prepare_voltage(a.0, LnbVoltageRequest::Voltage15V)?;
                assert_eq!(
                    control.retain_dvb_power_for_test(std::fs::File::open("/dev/null").unwrap()),
                    FrontendBackendLnbApplyOutcome::Applied
                );
                service
                    .lnb_control_txn()
                    .finish(initial.complete_for_test(LnbBackendApplyOutcome::Applied))
                    .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
                let worker = control
                    .retain_worker_for_test(|| Ok(std::fs::File::open("/dev/null").unwrap()))?;
                assert!(service
                    .registry_mut_for_test()
                    .retain_frontend_fixed_power_lease(FrontendRuntimeId(2), b)?
                    .is_new());
                // 物理FDは/dev/nullなので、誤って電圧ioctlすると失敗し、需要の確定も失敗する。
                let fixed = service.lnb_control_txn().prepare_internal_fixed_15v(b)?;
                service
                    .lnb_control_txn()
                    .finish(fixed.execute(&permit))
                    .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
                assert_eq!(
                    service
                        .registry()
                        .lnb_runtime(b)
                        .unwrap()
                        .registry_state()
                        .voltage,
                    LnbVoltage::Voltage15V
                );
                assert_eq!(
                    service
                        .registry()
                        .lnb_runtime(b)
                        .unwrap()
                        .public_voltage_demand(),
                    None
                );
                let public = service
                    .lnb_control_txn()
                    .prepare_voltage(b.0, LnbVoltageRequest::Voltage15V)?;
                service
                    .lnb_control_txn()
                    .finish(public.execute(&permit))
                    .map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)?;
                assert_eq!(
                    service
                        .registry()
                        .lnb_runtime(b)
                        .unwrap()
                        .public_voltage_demand(),
                    Some(LnbVoltage::Voltage15V)
                );
                assert_eq!(
                    service.registry().lnb_committed_rail_voltage(a),
                    Some(LnbVoltage::Voltage15V)
                );
                drop(worker);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn lnb_off_checks_do_not_wait_for_physical_worker_open() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason, LnbVoltage};
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for fixed in [false, true] {
                let mut service = distinct_nodes_on_shared_rail(profile);
                let a = LnbRuntimeId(10001);
                let b = LnbRuntimeId(10002);
                let c = LnbRuntimeId(10003);
                let frontend = FrontendRuntimeId(2);
                // Bの固定給電もAのcontrol FDで行われ、B自身はまだopenしていない。
                let prepared = if fixed {
                    assert!(service
                        .registry_mut_for_test()
                        .retain_frontend_fixed_power_lease(frontend, b)
                        .unwrap()
                        .is_new());
                    service.lnb_control_txn().prepare_internal_fixed_15v(b)
                } else {
                    service
                        .lnb_control_txn()
                        .prepare_voltage(a.0, LnbVoltageRequest::Voltage15V)
                }
                .unwrap();
                service
                    .lnb_control_txn()
                    .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                    .unwrap();
                let active_fd = service
                    .registry()
                    .frontend_runtime(frontend)
                    .unwrap()
                    .frontend_control_fd();
                let authority = service.registry().lnb_physical_io_authority(a).unwrap();
                let other_authority = service.registry().lnb_physical_io_authority(c).unwrap();
                let runtime = Arc::new(Mutex::new(service));
                let (opening, entered) = mpsc::channel();
                let (release, continue_open) = mpsc::channel();
                let worker = std::thread::spawn(move || {
                    let worker = active_fd
                        .retain_worker_for_test(|| {
                            opening.send(()).unwrap();
                            continue_open.recv().unwrap();
                            Ok(std::fs::File::open("/dev/null").unwrap())
                        })
                        .unwrap();
                    drop(worker);
                    assert!(!active_fd.has_active_worker().unwrap());
                });
                entered.recv_timeout(Duration::from_secs(2)).unwrap();
                let (finished, completed) = mpsc::channel();
                let check_runtime = Arc::clone(&runtime);
                let check = std::thread::spawn(move || {
                    authority
                        .execute(|_| {
                            let mut guard = check_runtime.lock().unwrap();
                            for id in [a, b] {
                                let off = guard
                                    .lnb_control_txn()
                                    .prepare_voltage(id.0, LnbVoltageRequest::None);
                                assert!(matches!(off, Err(HalError::InvalidState { .. })));
                            }
                            assert_eq!(
                                guard.registry().lnb_committed_rail_voltage(a),
                                Some(LnbVoltage::Voltage15V)
                            );
                            if !fixed {
                                for reason in [
                                    LnbLifecycleReason::PublicClose,
                                    LnbLifecycleReason::OwnerLoss,
                                ] {
                                    assert!(matches!(
                                        guard
                                            .lnb_mutation_context()
                                            .prepare_lnb_lifecycle_close(a, reason),
                                        Err(HalError::InvalidState { .. })
                                    ));
                                }
                            }
                            Ok(())
                        })
                        .unwrap();
                    other_authority
                        .execute(|_| {
                            let mut guard = check_runtime.lock().unwrap();
                            let other_off = guard
                                .lnb_control_txn()
                                .prepare_voltage(c.0, LnbVoltageRequest::None)?;
                            guard.lnb_control_txn().finish(
                                other_off.complete_for_test(LnbBackendApplyOutcome::Applied),
                            ).map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)
                        })
                        .unwrap();
                    if fixed {
                        assert!(matches!(
                            FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                                &check_runtime,
                                frontend,
                                0,
                            ),
                            Err(HalError::CleanupFailed { .. })
                        ));
                        assert_eq!(
                            check_runtime
                                .lock()
                                .unwrap()
                                .registry()
                                .frontend_fixed_power_lnb(frontend),
                            Some(b)
                        );
                    }
                    // 固定OFFを先に確認したので、ここでは公開需要を追加してよい。
                    authority
                        .execute(|_| {
                            let mut guard = check_runtime.lock().unwrap();
                            let nonzero = guard
                                .lnb_control_txn()
                                .prepare_voltage(a.0, LnbVoltageRequest::Voltage15V)?;
                            guard
                                .lnb_control_txn()
                                .finish(nonzero.complete_for_test(LnbBackendApplyOutcome::Applied)).map_err(crate::boot::lnb_txn::LnbTxnCompletionFailure::into_issuer_failure)
                        })
                        .unwrap();
                    finished.send(()).unwrap();
                });
                // 完了通知が先でなければ、service lock内でopenの完了を待っている。
                // 旧実装でも試験プロセスを残さず回収してから失敗を報告する。
                let completed_before_open = completed.recv_timeout(Duration::from_secs(2));
                release.send(()).unwrap();
                worker.join().unwrap();
                check.join().unwrap();
                completed_before_open.unwrap();
            }
        }
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn last_fixed_power_off_checks_every_rail_control_fd_but_not_other_boards() {
        use crate::boot::lnb_txn::LnbTxnCompletionFailure;
        use crate::frontend_ops::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_lnb::LnbVoltage;
        use std::sync::{Arc, Mutex};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for active_frontend in [1, 2, 3] {
                for (direct, reader_only) in
                    [(false, false), (false, true), (true, false), (true, true)]
                {
                    let (mut service, _adapters) =
                        distinct_nodes_on_shared_rail_with_readers(profile);
                    let frontend = FrontendRuntimeId(2);
                    let lnb = LnbRuntimeId(10002);
                    crate::tests::acquire_probe_fixed_15v(&mut service, frontend, lnb);
                    let active_fd = service
                        .registry()
                        .frontend_runtime(FrontendRuntimeId(active_frontend))
                        .unwrap()
                        .frontend_control_fd();
                    let retained = if reader_only {
                        (
                            None,
                            Some(retain_reader_after_session_close(&service, active_frontend).1),
                        )
                    } else {
                        (
                            Some(
                                active_fd
                                    .retain_worker_for_test(|| {
                                        Ok(std::fs::File::open("/dev/null").unwrap())
                                    })
                                    .unwrap(),
                            ),
                            None,
                        )
                    };
                    let runtime = Arc::new(Mutex::new(service));
                    let release = || {
                        if direct {
                            // 呼出元の判断を経ず、正規準備票と同じ物理gateだけを通す。
                            let authority = runtime
                                .lock()
                                .unwrap()
                                .registry()
                                .lnb_physical_io_authority(lnb)
                                .unwrap();
                            authority.execute(|permit| {
                                let prepared = runtime
                                    .lock()
                                    .unwrap()
                                    .lnb_control_txn()
                                    .prepare_internal_fixed_off(lnb, frontend)?;
                                let completed = prepared.execute(&permit);
                                runtime
                                    .lock()
                                    .unwrap()
                                    .lnb_control_txn()
                                    .finish(completed)
                                    .map_err(LnbTxnCompletionFailure::into_issuer_failure)
                            })
                        } else {
                            FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                                &runtime, frontend, 0,
                            )
                        }
                    };
                    let diagnostics_before = runtime.lock().unwrap().diagnostics().len();
                    let result = release();
                    if active_frontend != 3 {
                        assert!(matches!(result, Err(HalError::CleanupFailed { .. })));
                        let guard = runtime.lock().unwrap();
                        assert_eq!(guard.diagnostics().len(), diagnostics_before);
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(lnb),
                            Some(LnbVoltage::Voltage15V)
                        );
                        assert_eq!(
                            guard.registry().frontend_fixed_power_lnb(frontend),
                            Some(lnb)
                        );
                        assert_eq!(
                            guard.registry().lnb_runtime(lnb).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                        drop(guard);
                        drop(retained);
                        // 全workerの参照解放後だけ物理OFFへ進む。/dev/nullのioctlは結果不明となる。
                        assert!(release().is_err());
                    } else {
                        assert!(result.is_err());
                        drop(retained);
                    }
                    let guard = runtime.lock().unwrap();
                    assert_eq!(guard.registry().lnb_committed_rail_voltage(lnb), None);
                    assert_eq!(
                        guard.registry().frontend_fixed_power_lnb(frontend),
                        Some(lnb)
                    );
                    assert_eq!(
                        guard.registry().lnb_runtime(lnb).unwrap().state(),
                        LnbRuntimeState::Quarantined
                    );
                }
            }
        }
    }

    #[cfg(feature = "test-px4-session")]
    pub(crate) fn retain_reader_after_session_close(
        service: &TunerServiceRuntime,
        active_frontend: i32,
    ) -> (
        maleicacid_tuner_hal2_device::FrontendControlFd,
        Box<dyn std::io::Read + Send>,
    ) {
        use maleicacid_tuner_hal2_common::FrontendDevicePath;

        let active_id = FrontendRuntimeId(active_frontend);
        let active_fd = service
            .registry()
            .frontend_runtime(active_id)
            .unwrap()
            .frontend_control_fd();
        let binding = service.registry().frontend(active_id).unwrap();
        let backend = binding.backend;
        let control_path = FrontendDevicePath::new(binding.device_path.clone());
        let reader = open_reader_and_close_session_for_test(
            &active_fd,
            backend,
            control_path,
            active_frontend,
        );
        (active_fd, reader)
    }

    #[cfg(feature = "test-px4-session")]
    fn open_reader_and_close_session_for_test(
        active_fd: &maleicacid_tuner_hal2_device::FrontendControlFd,
        backend: FrontendBackendKind,
        control_path: maleicacid_tuner_hal2_common::FrontendDevicePath,
        active_frontend: i32,
    ) -> Box<dyn std::io::Read + Send> {
        use maleicacid_tuner_hal2_common::FrontendDevicePath;
        use maleicacid_tuner_hal2_device::{FrontendBackendSession, FrontendLiveReaderDescriptor};

        let session = FrontendBackendSession::open_session_for_test(
            backend,
            active_fd,
            std::fs::File::open(if backend == FrontendBackendKind::LinuxDvb {
                control_path.as_path()
            } else {
                std::path::Path::new("/dev/zero")
            })
            .unwrap(),
        )
        .unwrap();
        let descriptor = match backend {
            FrontendBackendKind::LinuxDvb => FrontendLiveReaderDescriptor::dvb_dvr_device(
                active_frontend,
                FrontendDevicePath::new(
                    maleicacid_tuner_hal2_device::dvb::dvr_path_for_frontend_path(
                        control_path.as_path(),
                    )
                    .unwrap(),
                ),
            ),
            FrontendBackendKind::Px4CharDevice => {
                FrontendLiveReaderDescriptor::px4_from_control_fd(active_frontend, control_path)
            }
        };
        let mut reader = session.open_live_reader(&descriptor).unwrap();
        session.close().unwrap();
        assert_eq!(reader.read(&mut [0_u8; 1]).unwrap(), 1);
        reader
    }

    #[cfg(feature = "test-px4-session")]
    fn public_power_with_reader_after_logical_fixed_release(
        profile: LnbRegistryProfile,
        active_frontend: i32,
    ) -> (
        crate::frontend_ops::SharedFrontendRuntime,
        maleicacid_tuner_hal2_device::FrontendControlFd,
        Box<dyn std::io::Read + Send>,
        Option<[crate::dvb_test_adapter::DvbTestAdapter; 3]>,
    ) {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use std::sync::{Arc, Mutex};

        let (mut service, adapters) = distinct_nodes_on_shared_rail_with_readers(profile);
        let a = LnbRuntimeId(10001);
        let b = LnbRuntimeId(10002);
        crate::tests::apply_public_voltage_for_test(
            &mut service,
            a.0,
            LnbVoltageRequest::Voltage15V,
        );
        let frontend = FrontendRuntimeId(2);
        crate::tests::acquire_probe_fixed_15v(&mut service, frontend, b);
        let (active_fd, reader) = retain_reader_after_session_close(&service, active_frontend);
        let runtime = Arc::new(Mutex::new(service));
        // Aの公開需要が残るのでBの固定給電はreaderを残して論理解放できる。
        FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(&runtime, frontend, 0)
            .unwrap();
        assert!(runtime
            .lock()
            .unwrap()
            .registry()
            .frontend_fixed_power_lnb(frontend)
            .is_none());
        (runtime, active_fd, reader, adapters)
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn last_public_close_waits_for_reader_after_logical_fixed_release() {
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason, LnbVoltage};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for active_frontend in [1, 2, 3] {
                for reason in [
                    LnbLifecycleReason::PublicClose,
                    LnbLifecycleReason::OwnerLoss,
                ] {
                    let (runtime, active_fd, reader, _adapters) =
                        public_power_with_reader_after_logical_fixed_release(
                            profile,
                            active_frontend,
                        );
                    let a = LnbRuntimeId(10001);
                    let mut retained = Some(reader);
                    let mut guard = runtime.lock().unwrap();
                    // Aを最後に閉じる場合だけ同一レールの残存readerを待つ必要がある。
                    let close = guard
                        .lnb_mutation_context()
                        .prepare_lnb_lifecycle_close(a, reason);
                    let close = if active_frontend != 3 {
                        assert!(
                            close.is_err(),
                            "same-rail control FD still belongs to a reader"
                        );
                        assert_eq!(
                            guard.registry().lnb_runtime(a).unwrap().state(),
                            LnbRuntimeState::Open
                        );
                        assert_eq!(
                            guard.registry().lnb_committed_rail_voltage(a),
                            Some(LnbVoltage::Voltage15V)
                        );
                        assert_eq!(retained.as_mut().unwrap().read(&mut [0_u8; 1]).unwrap(), 1);
                        drop(retained.take());
                        guard
                            .lnb_mutation_context()
                            .prepare_lnb_lifecycle_close(a, reason)
                            .unwrap()
                    } else {
                        // 別基板のreaderを維持したまま閉じられる。
                        close.unwrap()
                    };
                    guard
                        .lnb_mutation_context()
                        .finish_lnb_lifecycle_close(
                            close.complete_for_test(LnbBackendApplyOutcome::Applied),
                        )
                        .unwrap();
                    assert_eq!(
                        guard.registry().lnb_runtime(a).unwrap().state(),
                        LnbRuntimeState::Closed
                    );
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(a),
                        Some(LnbVoltage::None)
                    );
                    assert_eq!(active_fd.has_active_worker().unwrap(), active_frontend == 3);
                    if let Some(reader) = retained.as_mut() {
                        assert_eq!(reader.read(&mut [0_u8; 1]).unwrap(), 1);
                    }
                    drop(retained);
                    assert!(!active_fd.has_active_worker().unwrap());
                }
            }
        }
    }

    #[test]
    #[cfg(feature = "test-px4-session")]
    fn last_public_voltage_off_waits_for_reader_after_logical_fixed_release() {
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbVoltage};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for active_frontend in [1, 2, 3] {
                let (runtime, active_fd, reader, _adapters) =
                    public_power_with_reader_after_logical_fixed_release(profile, active_frontend);
                let a = LnbRuntimeId(10001);
                let mut retained = Some(reader);
                let mut guard = runtime.lock().unwrap();
                // Aの最後の公開0Vでも同一レールの残存readerを待つ必要がある。
                let close = guard
                    .lnb_control_txn()
                    .prepare_voltage(a.0, LnbVoltageRequest::None);
                let close = if active_frontend != 3 {
                    assert!(
                        close.is_err(),
                        "same-rail control FD still belongs to a reader"
                    );
                    assert_eq!(
                        guard.registry().lnb_runtime(a).unwrap().state(),
                        LnbRuntimeState::Open
                    );
                    assert_eq!(
                        guard.registry().lnb_committed_rail_voltage(a),
                        Some(LnbVoltage::Voltage15V)
                    );
                    assert_eq!(retained.as_mut().unwrap().read(&mut [0_u8; 1]).unwrap(), 1);
                    drop(retained.take());
                    guard
                        .lnb_control_txn()
                        .prepare_voltage(a.0, LnbVoltageRequest::None)
                        .unwrap()
                } else {
                    // 別基板のreaderを維持したまま閉じられる。
                    close.unwrap()
                };
                guard
                    .lnb_control_txn()
                    .finish(close.complete_for_test(LnbBackendApplyOutcome::Applied))
                    .unwrap();
                assert_eq!(
                    guard.registry().lnb_runtime(a).unwrap().state(),
                    LnbRuntimeState::Open
                );
                assert_eq!(
                    guard.registry().lnb_committed_rail_voltage(a),
                    Some(LnbVoltage::None)
                );
                assert_eq!(active_fd.has_active_worker().unwrap(), active_frontend == 3);
                if let Some(reader) = retained.as_mut() {
                    assert_eq!(reader.read(&mut [0_u8; 1]).unwrap(), 1);
                }
                drop(retained);
                assert!(!active_fd.has_active_worker().unwrap());
            }
        }
    }

    #[test]
    fn last_fixed_power_off_is_independent_of_assignment_release_order() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use crate::registry::FrontendLnbRelationTxn;
        use maleicacid_tuner_hal2_lnb::{
            LnbBackendApplyOutcome, LnbFailureKind, LnbFailureStep, LnbLifecycleReason, LnbVoltage,
        };
        use std::sync::{Arc, Mutex};

        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for assignment_first in [false, true] {
                let mut service = shared_power_profile_runtime(profile);
                let a = LnbRuntimeId(10001);
                let b = LnbRuntimeId(10002);
                let fixed_frontend = FrontendRuntimeId(2);
                service.set_frontend_lnb(1, a.0).unwrap();
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    a.0,
                    LnbVoltageRequest::Voltage15V,
                );
                crate::tests::acquire_probe_fixed_15v(&mut service, fixed_frontend, b);
                let runtime = Arc::new(Mutex::new(service));
                let authority = super::lnb_io_authority_for_runtime_id(&runtime, a).unwrap();
                super::close_lnb_runtime_with_authority(
                    &runtime,
                    a,
                    authority,
                    LnbLifecycleReason::PublicClose,
                )
                .unwrap();
                if assignment_first {
                    FrontendLnbRelationTxn::release(
                        &mut runtime.lock().unwrap(),
                        crate::registry::FrontendRuntimeId(1),
                    );
                }
                // /dev/nullのOFF失敗は順序によらず発生し、固定給電leaseを復元する。
                assert!(
                    FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                        &runtime,
                        fixed_frontend,
                        0
                    )
                    .is_err()
                );
                if !assignment_first {
                    FrontendLnbRelationTxn::release(
                        &mut runtime.lock().unwrap(),
                        crate::registry::FrontendRuntimeId(1),
                    );
                }
                let mut service = runtime.lock().unwrap();
                let registry = service.registry();
                assert_eq!(
                    registry.selected_lnb_for_frontend(FrontendRuntimeId(1)),
                    None
                );
                assert_eq!(
                    registry.lnb_runtime(a).unwrap().state(),
                    LnbRuntimeState::Closed
                );
                assert!(!registry.lnb_runtime(a).unwrap().has_public_voltage_demand());
                assert_eq!(registry.frontend_fixed_power_lnb(fixed_frontend), Some(b));
                assert_eq!(registry.lnb_registry().rail_reference_count(a), Some(1));
                let last = registry.lnb_runtime(b).unwrap();
                assert_eq!(last.state(), LnbRuntimeState::Quarantined);
                assert_eq!(
                    last.backend_committed_state().voltage,
                    LnbVoltage::Voltage15V
                );
                assert_eq!(last.generation(), 1);
                assert_eq!(
                    last.last_failure().unwrap().kind,
                    LnbFailureKind::BackendApplyFailed
                );
                assert_eq!(
                    last.last_failure().unwrap().step,
                    LnbFailureStep::ApplyBackend
                );

                // 既存の物理回収transactionに成功結果を注入し、安全な最終状態を確認する。
                assert_eq!(
                    service
                        .registry_mut_for_test()
                        .release_frontend_fixed_power_lease(fixed_frontend)
                        .unwrap(),
                    maleicacid_tuner_hal2_lnb::FixedPowerLeaseRelease::RequiresOff(b)
                );
                let prepared = service
                    .lnb_control_txn()
                    .prepare_internal_fixed_off(b, fixed_frontend)
                    .unwrap();
                service
                    .lnb_control_txn()
                    .finish(prepared.complete_for_test(LnbBackendApplyOutcome::Applied))
                    .unwrap();
                let registry = service.registry();
                assert_eq!(registry.frontend_fixed_power_lnb(fixed_frontend), None);
                assert_eq!(registry.lnb_registry().rail_reference_count(b), Some(0));
                let last = registry.lnb_runtime(b).unwrap();
                assert_eq!(last.state(), LnbRuntimeState::Open);
                assert_eq!(last.backend_committed_state(), LnbElectricalState::safe());
                assert_eq!(last.generation(), 2);
            }
        }
    }

    #[test]
    fn peer_voltage_demand_prevents_fixed_power_off() {
        use crate::frontend_ops::FrontendTuneScanTxn;
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbVoltage};
        use std::sync::{Arc, Mutex};
        for profile in [
            LnbRegistryProfile::Px4Device15VOnly,
            LnbRegistryProfile::EarthPt1FixedLnb,
        ] {
            for public in [false, true] {
                let mut service = shared_power_profile_runtime(profile);
                let a = LnbRuntimeId(10001);
                let b = LnbRuntimeId(10002);
                let first_frontend = FrontendRuntimeId(1);
                let last_frontend = FrontendRuntimeId(2);
                let target = LnbElectricalState {
                    voltage: LnbVoltage::Voltage15V,
                    ..LnbElectricalState::safe()
                };
                let registry = service.registry_mut_for_test();
                let first = if public {
                    registry
                        .prepare_public_lnb_voltage_apply(a, target)
                        .unwrap()
                } else {
                    assert!(registry
                        .retain_frontend_fixed_power_lease(first_frontend, a)
                        .unwrap()
                        .is_new());
                    registry.prepare_lnb_state_apply(a, target).unwrap()
                };
                registry
                    .finish_lnb_state_apply(a, first, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                assert!(registry
                    .retain_frontend_fixed_power_lease(last_frontend, b)
                    .unwrap()
                    .is_new());
                let second = registry.prepare_lnb_state_apply(b, target).unwrap();
                registry
                    .finish_lnb_state_apply(b, second, LnbBackendApplyOutcome::Applied)
                    .unwrap();
                let runtime = Arc::new(Mutex::new(service));
                FrontendTuneScanTxn::release_frontend_fixed_power_for_generation(
                    &runtime,
                    last_frontend,
                    0,
                )
                .unwrap();
                let service = runtime.lock().unwrap();
                let registry = service.registry();
                assert_eq!(registry.frontend_fixed_power_lnb(last_frontend), None);
                assert_eq!(
                    registry.frontend_fixed_power_lnb(first_frontend),
                    (!public).then_some(a)
                );
                assert_eq!(
                    registry.lnb_runtime(a).unwrap().public_voltage_demand(),
                    public.then_some(LnbVoltage::Voltage15V)
                );
                assert_eq!(
                    registry.lnb_runtime(b).unwrap().state(),
                    LnbRuntimeState::Open
                );
                assert_eq!(
                    registry.lnb_runtime(b).unwrap().backend_committed_state(),
                    target
                );
                assert_eq!(registry.lnb_runtime(b).unwrap().generation(), 1);
            }
        }
    }

    #[test]
    fn matching_shared_public_voltage_demands_can_close_in_either_order() {
        use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbLifecycleReason, LnbVoltage};
        use std::sync::{Arc, Mutex};

        for (first_id, last_id) in [(10001, 10002), (10002, 10001)] {
            let mut service = shared_power_profile_runtime(LnbRegistryProfile::EarthPt1FixedLnb);
            for id in [10001, 10002] {
                crate::tests::apply_public_voltage_for_test(
                    &mut service,
                    id,
                    LnbVoltageRequest::Voltage15V,
                );
            }
            assert!(service
                .lnb_control_txn()
                .prepare_voltage(first_id, LnbVoltageRequest::Voltage11V)
                .is_err());
            assert!(service
                .lnb_control_txn()
                .prepare_voltage(first_id, LnbVoltageRequest::None)
                .is_err());
            let runtime = Arc::new(Mutex::new(service));
            let authority =
                super::lnb_io_authority_for_runtime_id(&runtime, LnbRuntimeId(first_id)).unwrap();
            super::close_lnb_runtime_with_authority(
                &runtime,
                LnbRuntimeId(first_id),
                authority,
                LnbLifecycleReason::PublicClose,
            )
            .unwrap();
            {
                let guard = runtime.lock().unwrap();
                let first = guard
                    .registry()
                    .lnb_runtime(LnbRuntimeId(first_id))
                    .unwrap();
                let last = guard.registry().lnb_runtime(LnbRuntimeId(last_id)).unwrap();
                assert_eq!(first.state(), LnbRuntimeState::Closed);
                assert!(!first.has_public_voltage_demand());
                assert_eq!(
                    first.backend_committed_state().voltage,
                    LnbVoltage::Voltage15V
                );
                assert_eq!(last.state(), LnbRuntimeState::Open);
                assert_eq!(last.public_voltage_demand(), Some(LnbVoltage::Voltage15V));
                assert_eq!(last.registry_state().voltage, LnbVoltage::Voltage15V);
                assert_eq!(
                    last.backend_committed_state().voltage,
                    LnbVoltage::Voltage15V
                );
            }
            let authority =
                super::lnb_io_authority_for_runtime_id(&runtime, LnbRuntimeId(last_id)).unwrap();
            assert!(
                super::close_lnb_runtime_with_authority(
                    &runtime,
                    LnbRuntimeId(last_id),
                    authority,
                    LnbLifecycleReason::PublicClose
                )
                .is_err(),
                "last owner must attempt OFF on /dev/null"
            );
            let mut guard = runtime.lock().unwrap();
            let prepared = guard
                .lnb_mutation_context()
                .prepare_lnb_lifecycle_close(LnbRuntimeId(last_id), LnbLifecycleReason::PublicClose)
                .unwrap();
            guard
                .lnb_mutation_context()
                .finish_lnb_lifecycle_close(
                    prepared.complete_for_test(LnbBackendApplyOutcome::Applied),
                )
                .unwrap();
            let last = guard.registry().lnb_runtime(LnbRuntimeId(last_id)).unwrap();
            assert_eq!(last.state(), LnbRuntimeState::Closed);
            assert_eq!(last.registry_state(), LnbElectricalState::safe());
            assert!(!last.has_public_voltage_demand());
            let first = guard
                .registry()
                .lnb_runtime(LnbRuntimeId(first_id))
                .unwrap();
            assert_eq!(
                first.backend_committed_state().voltage,
                LnbVoltage::Voltage15V
            );
            assert_eq!(first.registry_state(), LnbElectricalState::safe());
            guard
                .lnb_mutation_context()
                .open_lnb_for_public_id(first_id)
                .unwrap();
            for position in [false, true] {
                let result = if position {
                    guard
                        .lnb_control_txn()
                        .reject_unsupported_satellite_position(
                            first_id,
                            maleicacid_tuner_hal2_domain_request::LnbSetSatellitePositionRequest {
                                position: 0,
                            },
                        )
                } else {
                    guard.lnb_control_txn().reject_unsupported_tone(
                        first_id,
                        maleicacid_tuner_hal2_domain_request::LnbToneRequest::None,
                    )
                };
                assert!(matches!(result, Err(HalError::Unsupported(_))));
                let first = guard
                    .registry()
                    .lnb_runtime(LnbRuntimeId(first_id))
                    .unwrap();
                assert_eq!(first.registry_state().voltage, LnbVoltage::None);
                assert_eq!(
                    first.backend_committed_state().voltage,
                    LnbVoltage::Voltage15V
                );
                assert!(!first.has_public_voltage_demand());
            }
        }
    }

    #[test]
    fn public_power_demand_is_scoped_to_the_existing_physical_rail() {
        use maleicacid_tuner_hal2_lnb::LnbVoltage;
        let profile = LnbRegistryProfile::Px4Device15VOnly;
        let mut runtime = shared_power_profile_runtime(profile);
        let frontend = fixture_frontend_on_node(&runtime, 3, Some("/dev/px4video3"));
        runtime
            .registry_mut_for_test()
            .register_frontend(frontend)
            .unwrap();
        runtime
            .registry_mut_for_test()
            .register_lnb(
                LnbRegistryEntry {
                    id: LnbRuntimeId(10003),

                    name: Some("another-lnb".into()),
                    owner_frontend_id: FrontendRuntimeId(3),
                    profile,
                },
                "another-lnb".into(),
            )
            .unwrap();
        crate::tests::apply_public_voltage_for_test(
            &mut runtime,
            10002,
            LnbVoltageRequest::Voltage15V,
        );
        assert!(runtime
            .registry()
            .rail_has_public_voltage_demand(LnbRuntimeId(10001)));
        assert!(runtime
            .registry()
            .rail_has_public_voltage_demand(LnbRuntimeId(10002)));
        assert!(!runtime
            .registry()
            .rail_has_public_voltage_demand(LnbRuntimeId(10003)));
        let source = runtime.registry().lnb_runtime(LnbRuntimeId(10002)).unwrap();
        assert_eq!(source.state(), LnbRuntimeState::Open);
        assert_eq!(source.registry_state().voltage, LnbVoltage::Voltage15V);
        assert_eq!(
            source.backend_committed_state().voltage,
            LnbVoltage::Voltage15V
        );
    }

    #[test]
    fn fixed_power_retention_retains_rollback_right_and_unblocks_peer_voltage() {
        use maleicacid_tuner_hal2_lnb::FixedPowerLeaseRetention;

        for same_rail in [false, true] {
            let mut service = power_profile_pair_runtime_on_device(
                LnbRegistryProfile::EarthPt1FixedLnb,
                "/dev/null",
                if same_rail { "/dev/null" } else { "/dev/zero" },
                if same_rail { "test-lnb" } else { "another-lnb" },
            );
            let owner = FrontendRuntimeId(1);
            let original = LnbRuntimeId(10001);
            let peer = LnbRuntimeId(10002);
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                peer.0,
                LnbVoltageRequest::Voltage11V,
            );
            let first = service
                .registry_mut_for_test()
                .retain_frontend_fixed_power_lease(owner, original);
            if same_rail {
                assert!(first.is_err());
                assert_eq!(service.registry().frontend_fixed_power_lnb(owner), None);
            } else {
                let FixedPowerLeaseRetention::New(ticket) = first.unwrap() else {
                    panic!("expected new fixed-power lease")
                };
                service
                    .registry_mut_for_test()
                    .rollback_frontend_fixed_power_acquisition(ticket)
                    .unwrap();
            }
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                peer.0,
                LnbVoltageRequest::None,
            );
            let FixedPowerLeaseRetention::New(ticket) = service
                .registry_mut_for_test()
                .retain_frontend_fixed_power_lease(owner, original)
                .unwrap()
            else {
                panic!("expected new fixed-power lease")
            };
            assert!(matches!(
                service
                    .registry_mut_for_test()
                    .retain_frontend_fixed_power_lease(owner, original)
                    .unwrap(),
                FixedPowerLeaseRetention::Existing,
            ));
            assert_eq!(
                service.registry().frontend_fixed_power_lnb(owner),
                Some(original)
            );
            let attempt = service
                .lnb_control_txn()
                .prepare_voltage(peer.0, LnbVoltageRequest::Voltage11V);
            assert_eq!(attempt.is_err(), same_rail);
            if let Ok(prepared) = attempt {
                service
                    .lnb_control_txn()
                    .finish(prepared.complete_for_test(
                        maleicacid_tuner_hal2_lnb::LnbBackendApplyOutcome::Applied,
                    ))
                    .unwrap();
            }
            service
                .registry_mut_for_test()
                .rollback_frontend_fixed_power_acquisition(ticket)
                .unwrap();
            assert_eq!(service.registry().frontend_fixed_power_lnb(owner), None);
            crate::tests::apply_public_voltage_for_test(
                &mut service,
                peer.0,
                LnbVoltageRequest::Voltage11V,
            );
        }
    }

    #[test]
    fn fixed_power_lease_is_idempotent_and_blocks_incompatible_voltage() {
        let mut runtime = runtime_with_lnb(LnbRegistryProfile::Px4Device15VOnly);
        let frontend_id = FrontendRuntimeId(1);
        let lnb_id = LnbRuntimeId(10001);

        assert!(runtime
            .registry_mut_for_test()
            .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
            .unwrap()
            .is_new());
        assert!(!runtime
            .registry_mut_for_test()
            .retain_frontend_fixed_power_lease(frontend_id, lnb_id)
            .unwrap()
            .is_new());
        assert_eq!(
            runtime
                .registry()
                .lnb_registry()
                .rail_reference_count(lnb_id),
            Some(1)
        );
        assert!(runtime
            .registry_mut_for_test()
            .prepare_lnb_state_apply(lnb_id, LnbElectricalState::safe())
            .is_err());

        assert_eq!(
            runtime
                .registry_mut_for_test()
                .release_frontend_fixed_power_lease(frontend_id)
                .unwrap(),
            maleicacid_tuner_hal2_lnb::FixedPowerLeaseRelease::Released
        );
    }
}

impl TunerServiceRuntime {
    pub fn commit_lnb_callback_registration_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        dispatch.consume_for_object(
            self,
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Lnb,
        )?;

        let lnb_id = self.public_runtime_id_for_object_method(
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Lnb,
        )?;
        self.commit_lnb_callback_registration(lnb_id)
    }

    pub fn clear_lnb_callback_registration_for_object(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<(), HalError> {
        dispatch.consume_for_object(
            self,
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Lnb,
        )?;

        let lnb_id = self.public_runtime_id_for_object_method(
            object_id,
            generation,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Lnb,
        )?;
        self.clear_lnb_callback_registration(lnb_id)
    }
}
