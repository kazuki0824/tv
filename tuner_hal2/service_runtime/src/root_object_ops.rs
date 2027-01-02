use crate::boot::TunerServiceRuntime;
use crate::error_mapping::{object_table_error_to_hal, registry_commit_error_to_hal};
use crate::open_rollback::finish_open_rollback;
use crate::root_method_txn::{
    is_public_demux_id, preflight_root_method_dispatch, public_root_api, published_demux_ids,
};
use crate::{RuntimeObjectEntry, RuntimeOwnerRelation};
use maleicacid_tuner_hal2_common::{fail_after_cleanup, HalError};
use maleicacid_tuner_hal2_domain_request::{AidlApi, AidlObjectKind};

fn register_root_object(
    runtime: &mut TunerServiceRuntime,
    object_kind: AidlObjectKind,
    public_runtime_id: i64,
) -> Result<RuntimeObjectEntry, HalError> {
    runtime
        .register_prepared_aidl_object_for_runtime_auto_generation(
            object_kind,
            public_runtime_id,
            RuntimeOwnerRelation::Root,
        )
        .map_err(object_table_error_to_hal)
}

fn unregister_demux_runtime_for_open_rollback(
    runtime: &mut TunerServiceRuntime,
    demux_id: i32,
    context: &'static str,
) -> Result<(), HalError> {
    match runtime.transact_unregister_demux_runtime(demux_id) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(HalError::cleanup_failed(
            context,
            format!("demux runtime is missing during rollback: id={demux_id}"),
        )),
        Err(error) => Err(error),
    }
}

fn unregister_descrambler_runtime_for_open_rollback(
    runtime: &mut TunerServiceRuntime,
    descrambler_id: i32,
    context: &'static str,
) -> Result<(), HalError> {
    match runtime
        .descrambler_session_cleanup_txn()
        .unregister_runtime(descrambler_id)
    {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(HalError::cleanup_failed(
            context,
            format!("descrambler runtime is missing during rollback: id={descrambler_id}"),
        )),
        Err(error) => Err(error),
    }
}

/// 公開root objectのopen transactionごとに生成する、呼出し単位のowner。
///
/// 永続する資源・runtime・object tableの状態は各正本ownerが保持し、
/// この値は1回のopenの呼出し順序だけを管理する。
pub struct RootOpenTxn<'a> {
    runtime: &'a mut TunerServiceRuntime,
}

impl TunerServiceRuntime {
    pub fn root_open_txn(&mut self) -> RootOpenTxn<'_> {
        RootOpenTxn { runtime: self }
    }
}

/// ルートオブジェクト構築の公開入口を一意に指定する読取り専用の要求。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RootOpenRequest {
    FrontendById(i32),
    Demux,
    DemuxById(i32),
    Descrambler,
}

impl RootOpenRequest {
    const fn object_kind(self) -> AidlObjectKind {
        match self {
            Self::FrontendById(_) => AidlObjectKind::Frontend,
            Self::Demux | Self::DemuxById(_) => AidlObjectKind::Demux,
            Self::Descrambler => AidlObjectKind::Descrambler,
        }
    }

    fn api(self) -> AidlApi {
        match self {
            Self::FrontendById(_) => AidlApi::TunerOpenFrontendById,
            Self::Demux => AidlApi::TunerOpenDemux,
            Self::DemuxById(_) => AidlApi::TunerOpenDemuxById,
            Self::Descrambler => AidlApi::TunerOpenDescrambler,
        }
    }
}

impl RootOpenTxn<'_> {
    /// 公開handleの種別とIDを同じ状態ロック内で検証し、登録を確定する。
    pub fn open_root_object(
        &mut self,
        request: RootOpenRequest,
    ) -> Result<(RuntimeObjectEntry, i32), HalError> {
        let entry = self.prepare_request(request)?;
        self.finish_prepared_root(entry, request.object_kind())
    }

    fn finish_prepared_root(
        &mut self,
        entry: RuntimeObjectEntry,
        expected: AidlObjectKind,
    ) -> Result<(RuntimeObjectEntry, i32), HalError> {
        let public_id = i32::try_from(entry.public_runtime_id().0)
            .map_err(|_| {
                HalError::internal(
                    maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                    "root runtime id is outside i32 range",
                )
            })
            .and_then(|id| {
                if entry.object_kind() != expected {
                    return Err(HalError::internal(
                        maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                        "object kind mismatch",
                    ));
                }
                Ok(id)
            });
        match public_id {
            Ok(id) => self.commit_or_rollback(entry).map(|live| (live, id)),
            Err(primary) => fail_after_cleanup(
                "root object preparation failure",
                primary,
                self.rollback_prepared_entry(entry),
            ),
        }
    }

    fn prepare_request(
        &mut self,
        request: RootOpenRequest,
    ) -> Result<RuntimeObjectEntry, HalError> {
        preflight_root_method_dispatch(self.runtime, public_root_api(request.api()))?;
        match request {
            RootOpenRequest::FrontendById(id) => self.prepare_frontend_root_object_for_id(id),
            RootOpenRequest::Demux => self.prepare_demux_root_object(),
            RootOpenRequest::DemuxById(id) => self.prepare_demux_root_object_by_id(id),
            RootOpenRequest::Descrambler => self.prepare_descrambler_root_object(),
        }
    }

    fn commit_or_rollback(
        &mut self,
        entry: RuntimeObjectEntry,
    ) -> Result<RuntimeObjectEntry, HalError> {
        match self
            .runtime
            .object_table_mut()
            .commit_prepared(entry.object_id, entry.generation)
            .map_err(object_table_error_to_hal)
        {
            Ok(committed) => Ok(committed),
            Err(primary) => fail_after_cleanup(
                "root object commit failure",
                primary,
                self.rollback_prepared_entry(entry),
            ),
        }
    }

    fn prepare_frontend_root_object_for_id(
        &mut self,
        frontend_id: i32,
    ) -> Result<RuntimeObjectEntry, HalError> {
        let Some(frontend) = self
            .runtime
            .query()
            .frontend_entry(maleicacid_tuner_hal2_common::FrontendRuntimeId(frontend_id))
        else {
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "frontend id is not published by the capability snapshot",
            ));
        };
        if let Some(occupant) = self.runtime.object_table().active_entry_for_runtime(
            AidlObjectKind::Frontend,
            maleicacid_tuner_hal2_resource_ledger::LedgerId(i64::from(frontend_id)),
        ) {
            return Err(HalError::unsupported_detail(
                "frontend.open",
                format!(
                    "frontend leaseは占有中です: frontend_id={frontend_id} object_id={} generation={} lifecycle={:?}",
                    occupant.object_id().0,
                    occupant.generation().0,
                    occupant.lifecycle,
                ),
            ));
        }
        if self
            .runtime
            .has_active_frontend_group_lease(frontend.capability.exclusive_group_id)
        {
            return Err(HalError::Unsupported(
                "frontend physical group is already leased by a live object",
            ));
        }
        if self.runtime.active_frontend_lease_count(frontend.system)
            >= self
                .runtime
                .current_max_number_of_frontends(frontend.system)
        {
            return Err(HalError::Unsupported(
                "frontend lease limit is reached for this frontend type",
            ));
        }
        register_root_object(
            self.runtime,
            AidlObjectKind::Frontend,
            i64::from(frontend_id),
        )
    }

    fn prepare_demux_root_object(&mut self) -> Result<RuntimeObjectEntry, HalError> {
        let demux_id = published_demux_ids(self.runtime.capability_snapshot())?
            .iter()
            .copied()
            .find(|demux_id| self.demux_id_is_available(*demux_id))
            .ok_or(HalError::Unsupported(
                "no published demux lease is available",
            ))?;
        self.prepare_demux_for_available_id(demux_id)
    }

    fn prepare_demux_root_object_by_id(
        &mut self,
        demux_id: i32,
    ) -> Result<RuntimeObjectEntry, HalError> {
        if !is_public_demux_id(self.runtime.capability_snapshot(), demux_id)? {
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "demux id is not published by the capability snapshot",
            ));
        }
        if !self.demux_id_is_available(demux_id) {
            return Err(HalError::Unsupported(
                "published demux id is already leased",
            ));
        }
        self.prepare_demux_for_available_id(demux_id)
    }

    fn demux_id_is_available(&self, demux_id: i32) -> bool {
        !self.runtime.query().has_demux_id(demux_id)
            && !self.runtime.object_table().runtime_binding_is_occupied(
                AidlObjectKind::Demux,
                maleicacid_tuner_hal2_resource_ledger::LedgerId(i64::from(demux_id)),
            )
    }

    fn prepare_demux_for_available_id(
        &mut self,
        demux_id: i32,
    ) -> Result<RuntimeObjectEntry, HalError> {
        let entry = self
            .runtime
            .transact_allocate_demux_runtime_for_public_id(demux_id)
            .map_err(|error| {
                registry_commit_error_to_hal(error, "demux runtime allocation failed")
            })?;
        match register_root_object(self.runtime, AidlObjectKind::Demux, i64::from(entry.id.0)) {
            Ok(object_entry) => Ok(object_entry),
            Err(error) => fail_after_cleanup(
                "demux root object registration failure",
                error,
                unregister_demux_runtime_for_open_rollback(
                    self.runtime,
                    entry.id.0,
                    "demux root object rollback after AIDL registration failure",
                ),
            ),
        }
    }

    fn prepare_descrambler_root_object(&mut self) -> Result<RuntimeObjectEntry, HalError> {
        let entry = self
            .runtime
            .descrambler_mutation_context()
            .allocate_descrambler_runtime()
            .map_err(|error| {
                registry_commit_error_to_hal(error, "descrambler runtime allocation failed")
            })?;
        match register_root_object(
            self.runtime,
            AidlObjectKind::Descrambler,
            i64::from(entry.id.0),
        ) {
            Ok(object_entry) => Ok(object_entry),
            Err(error) => fail_after_cleanup(
                "descrambler root object registration failure",
                error,
                unregister_descrambler_runtime_for_open_rollback(
                    self.runtime,
                    entry.id.0,
                    "descrambler root object rollback after AIDL registration failure",
                ),
            ),
        }
    }

    /// LNBの予約・公開ID/世代の確定・確定/取消しは同じRootOpenTxnで完結する。
    pub fn open_lnb_root_object_for_id(
        &mut self,
        lnb_id: i32,
    ) -> Result<RuntimeObjectEntry, HalError> {
        self.open_lnb_root_object_for_id_inner(
            lnb_id,
            #[cfg(test)]
            None,
        )
    }

    fn open_lnb_root_object_for_id_inner(
        &mut self,
        lnb_id: i32,
        #[cfg(test)] fail_prepared: Option<&mut Option<RuntimeObjectEntry>>,
    ) -> Result<RuntimeObjectEntry, HalError> {
        preflight_root_method_dispatch(self.runtime, public_root_api(AidlApi::TunerOpenLnbById))?;
        let lnb_key = crate::registry::LnbRuntimeId(lnb_id);
        if !self.runtime.query().has_lnb_id(lnb_id) {
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "LNB id is not published by the capability snapshot",
            ));
        }
        // OwnerLossの物理回収と公開世代の確定の間に次の公開世代を開かない。
        if self
            .runtime
            .registry()
            .lnb(lnb_key)
            .and_then(|entry| {
                self.runtime.object_table().active_entry_for_runtime(
                    AidlObjectKind::Frontend,
                    maleicacid_tuner_hal2_resource_ledger::LedgerId(i64::from(
                        entry.owner_frontend_id.0,
                    )),
                )
            })
            .is_some_and(|entry| !entry.lifecycle.is_live())
        {
            return Err(HalError::Unsupported(
                "LNB owner frontend is closing or quarantined",
            ));
        }
        if self
            .runtime
            .object_table()
            .active_entry_for_runtime(
                AidlObjectKind::Lnb,
                maleicacid_tuner_hal2_resource_ledger::LedgerId(i64::from(lnb_id)),
            )
            .is_some()
            || !self
                .runtime
                .registry()
                .lnb_runtime(lnb_key)
                .is_some_and(|runtime| {
                    matches!(
                        runtime.state(),
                        maleicacid_tuner_hal2_lnb::LnbRuntimeState::Open
                            | maleicacid_tuner_hal2_lnb::LnbRuntimeState::Closed
                    )
                })
        {
            return Err(HalError::Unsupported(
                "published LNB endpoint is not currently available",
            ));
        }
        let entry = register_root_object(self.runtime, AidlObjectKind::Lnb, i64::from(lnb_id))?;
        let result = (|| {
            #[cfg(test)]
            if let Some(failed) = fail_prepared {
                *failed = Some(entry.clone());
                return Err(HalError::Unsupported("injected handle preparation failure"));
            }
            // Preparedで割り当てたkind/id/generationはcommitで変化しない。
            self.runtime
                .lnb_mutation_context()
                .open_lnb_for_public_id(lnb_id)?;
            self.runtime
                .object_table_mut()
                .commit_prepared(entry.object_id, entry.generation)
                .map_err(object_table_error_to_hal)
        })();
        match result {
            Ok(committed) => Ok(committed),
            Err(primary) => fail_after_cleanup(
                "LNB root object open failure",
                primary,
                self.runtime
                    .object_table_mut()
                    .cancel_prepared(entry.object_id, entry.generation)
                    .map(|_| ())
                    .map_err(object_table_error_to_hal),
            ),
        }
    }

    #[cfg(test)]
    pub(crate) fn open_lnb_root_object_for_id_with_failed_preparation_for_test(
        &mut self,
        lnb_id: i32,
        failed: &mut Option<RuntimeObjectEntry>,
    ) -> Result<RuntimeObjectEntry, HalError> {
        self.open_lnb_root_object_for_id_inner(lnb_id, Some(failed))
    }

    pub fn open_lnb_root_object_by_name(
        &mut self,
        lnb_name: &str,
    ) -> Result<(i32, RuntimeObjectEntry), HalError> {
        preflight_root_method_dispatch(self.runtime, public_root_api(AidlApi::TunerOpenLnbByName))?;
        if lnb_name.is_empty() {
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "LNB name must not be empty",
            ));
        }
        Err(HalError::Unsupported(
            "named external LNB endpoints are not available",
        ))
    }

    fn rollback_prepared_entry(&mut self, entry: RuntimeObjectEntry) -> Result<(), HalError> {
        let object_registration_rollback = self
            .runtime
            .object_table_mut()
            .cancel_prepared(entry.object_id, entry.generation)
            .map(|_| ())
            .map_err(object_table_error_to_hal);
        finish_open_rollback(
            object_registration_rollback,
            || match entry.object_kind {
                AidlObjectKind::Demux => {
                    let public_runtime_id = i32::try_from(entry.ledger_id.0).map_err(|_| {
                        HalError::internal(
                            maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                            "demux runtime id is outside i32 range during root object rollback",
                        )
                    })?;
                    unregister_demux_runtime_for_open_rollback(
                        self.runtime,
                        public_runtime_id,
                        "demux root object open rollback",
                    )
                }
                AidlObjectKind::Descrambler => {
                    let public_runtime_id = i32::try_from(entry.ledger_id.0).map_err(|_| {
                        HalError::internal(
                            maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                            "descrambler runtime id is outside i32 range during root object rollback",
                        )
                    })?;
                    unregister_descrambler_runtime_for_open_rollback(
                        self.runtime,
                        public_runtime_id,
                        "descrambler root object open rollback",
                    )
                }
                _ => Ok(()),
            },
            "root object open rollback",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lnb_ops::wp_r11_lnb_apply_tests::shared_power_profile_runtime;
    use crate::registry::{DescramblerRuntimeId, LnbRegistryProfile};
    use crate::RuntimeObjectLifecycle;

    const REQUESTS: [RootOpenRequest; 4] = [
        RootOpenRequest::FrontendById(1),
        RootOpenRequest::Demux,
        RootOpenRequest::DemuxById(1),
        RootOpenRequest::Descrambler,
    ];
    const PROFILES: [LnbRegistryProfile; 2] = [
        LnbRegistryProfile::Px4Device15VOnly,
        LnbRegistryProfile::EarthPt1FixedLnb,
    ];

    fn assert_resource(runtime: &TunerServiceRuntime, entry: &RuntimeObjectEntry, exists: bool) {
        let id = i32::try_from(entry.public_runtime_id().0).unwrap();
        match entry.object_kind() {
            AidlObjectKind::Frontend => assert_eq!(runtime.has_active_frontend_lease(id), exists),
            AidlObjectKind::Demux => assert_eq!(runtime.query().has_demux_id(id), exists),
            AidlObjectKind::Descrambler => assert_eq!(
                runtime
                    .registry()
                    .descrambler_runtime_exists(DescramblerRuntimeId(id)),
                exists
            ),
            other => panic!("unexpected kind: {other:?}"),
        }
    }

    #[test]
    fn demux_open_waits_for_object_close_after_domain_unregister() {
        use crate::object_close_txn::CloseCleanupAttemptOutcome;
        use maleicacid_tuner_hal2_common::HalInvalidArgumentKind;
        use maleicacid_tuner_hal2_resource_ledger::CleanupStep;

        for quarantine in [false, true] {
            let mut runtime = shared_power_profile_runtime(LnbRegistryProfile::Px4Device15VOnly);
            let (old, id) = runtime
                .root_open_txn()
                .open_root_object(RootOpenRequest::DemuxById(1))
                .unwrap();
            assert_eq!(id, 1);
            assert!(matches!(
                runtime
                    .root_open_txn()
                    .open_root_object(RootOpenRequest::DemuxById(id)),
                Err(HalError::Unsupported(_))
            ));

            let attempt = if quarantine {
                assert!(runtime
                    .begin_quarantine_cleanup_with_owned_lnbs(old.object_id(), old.generation())
                    .unwrap()
                    .is_some());
                None
            } else {
                let (_, authority) = runtime
                    .begin_close_cascade_with_owned_lnbs(
                        old.object_id(),
                        old.generation(),
                        CleanupStep::UnregisterRuntime,
                    )
                    .unwrap();
                Some(
                    runtime
                        .object_table_mut()
                        .begin_close_cleanup_attempt(old.object_id(), old.generation(), authority)
                        .unwrap(),
                )
            };
            assert!(runtime
                .transact_unregister_demux_runtime(id)
                .unwrap()
                .is_some());
            assert_resource(&runtime, &old, false);
            let pending = runtime
                .object_table()
                .entry(old.object_id())
                .unwrap()
                .clone();
            assert_eq!(
                pending.lifecycle,
                if quarantine {
                    RuntimeObjectLifecycle::Quarantined
                } else {
                    RuntimeObjectLifecycle::Closing {
                        step: CleanupStep::UnregisterRuntime,
                    }
                }
            );

            // 公開IDのruntime解放だけでは古い公開世代の回収完了にならない。
            assert!(matches!(
                runtime
                    .root_open_txn()
                    .open_root_object(RootOpenRequest::DemuxById(id)),
                Err(HalError::Unsupported(_))
            ));
            assert_resource(&runtime, &old, false);
            let (other, other_id) = runtime
                .root_open_txn()
                .open_root_object(RootOpenRequest::Demux)
                .unwrap();
            assert_eq!(other_id, 2);
            for remaining in published_demux_ids(runtime.capability_snapshot()).unwrap() {
                if remaining != id && remaining != other_id {
                    runtime
                        .root_open_txn()
                        .open_root_object(RootOpenRequest::DemuxById(remaining))
                        .unwrap();
                }
            }
            assert!(matches!(
                runtime
                    .root_open_txn()
                    .open_root_object(RootOpenRequest::Demux),
                Err(HalError::Unsupported(_))
            ));
            assert_eq!(
                runtime
                    .root_open_txn()
                    .open_root_object(RootOpenRequest::DemuxById(-1)),
                Err(HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "demux id is not published by the capability snapshot",
                ))
            );
            assert_resource(&runtime, &old, false);
            assert_eq!(
                runtime.object_table().entry(old.object_id()),
                Some(&pending)
            );

            if let Some(attempt) = attempt {
                runtime
                    .object_table_mut()
                    .finish_close_cleanup_attempt(
                        old.object_id(),
                        old.generation(),
                        attempt,
                        CloseCleanupAttemptOutcome::Complete,
                    )
                    .unwrap();
            } else {
                assert!(runtime
                    .object_table_mut()
                    .finish_quarantined_cleanup_report(old.object_id(), old.generation(), &[])
                    .unwrap());
            }
            assert_eq!(
                runtime
                    .object_table()
                    .entry(old.object_id())
                    .unwrap()
                    .lifecycle,
                RuntimeObjectLifecycle::Closed
            );
            let (reopened, reopened_id) = runtime
                .root_open_txn()
                .open_root_object(if quarantine {
                    RootOpenRequest::DemuxById(id)
                } else {
                    RootOpenRequest::Demux
                })
                .unwrap();
            assert_eq!(reopened_id, id);
            assert_ne!(reopened.object_id(), old.object_id());
            assert_eq!(reopened.lifecycle, RuntimeObjectLifecycle::Live);
            assert_resource(&runtime, &reopened, true);
            assert_resource(&runtime, &other, true);
            assert_eq!(
                runtime.object_table().entry(other.object_id()),
                Some(&other)
            );
        }
    }

    #[test]
    fn demux_open_skips_registry_only_allocation() {
        let mut runtime = shared_power_profile_runtime(LnbRegistryProfile::Px4Device15VOnly);
        runtime
            .transact_allocate_demux_runtime_for_public_id(1)
            .unwrap();
        assert!(matches!(
            runtime
                .root_open_txn()
                .open_root_object(RootOpenRequest::DemuxById(1)),
            Err(HalError::Unsupported(_))
        ));
        let (_, id) = runtime
            .root_open_txn()
            .open_root_object(RootOpenRequest::Demux)
            .unwrap();
        assert_eq!(id, 2);
        for remaining in published_demux_ids(runtime.capability_snapshot()).unwrap() {
            if remaining != 1 && remaining != id {
                runtime
                    .root_open_txn()
                    .open_root_object(RootOpenRequest::DemuxById(remaining))
                    .unwrap();
            }
        }
        assert!(matches!(
            runtime
                .root_open_txn()
                .open_root_object(RootOpenRequest::Demux),
            Err(HalError::Unsupported(_))
        ));
    }

    #[test]
    fn root_preparation_and_registration_rollback_failure_still_releases_new_demux() {
        use crate::registry::{DemuxRuntimeId, FrontendRuntimeId};
        use maleicacid_tuner_hal2_common::{HalInternalKind, HalInvalidStateKind};

        let mut runtime = shared_power_profile_runtime(LnbRegistryProfile::Px4Device15VOnly);
        let (other, other_id) = runtime
            .root_open_txn()
            .open_root_object(RootOpenRequest::DemuxById(2))
            .unwrap();
        assert_eq!(other_id, 2);
        runtime.set_demux_frontend_data_source(other_id, 1).unwrap();
        let other_demux_id = DemuxRuntimeId(other_id);
        let other_demux = runtime.registry().demux_runtime(other_demux_id).unwrap();
        let (other_generation, other_state) = (other_demux.generation(), other_demux.state());

        let prepared = runtime
            .root_open_txn()
            .prepare_request(RootOpenRequest::Demux)
            .unwrap();
        assert_eq!(prepared.lifecycle, RuntimeObjectLifecycle::Prepared);
        assert_eq!(prepared.public_runtime_id().0, 1);
        assert_resource(&runtime, &prepared, true);
        // 登録取消のみ先行させ、確保したDemux runtimeはそのまま残す。
        let cancelled = runtime
            .object_table_mut()
            .cancel_prepared(prepared.object_id(), prepared.generation())
            .unwrap();
        assert_eq!(cancelled, prepared);
        assert_resource(&runtime, &prepared, true);
        let result = runtime
            .root_open_txn()
            .finish_prepared_root(prepared.clone(), AidlObjectKind::Lnb);
        assert_eq!(
            result,
            Err(HalError::ComposedFailure {
                context: "root object preparation failure",
                primary: Box::new(HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "object kind mismatch",
                )),
                cleanup: Box::new(HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "AIDL object is closed or missing",
                )),
            })
        );
        assert!(runtime.object_table().entry(prepared.object_id()).is_none());
        assert_resource(&runtime, &prepared, false);
        assert!(runtime
            .registry()
            .demux_runtime(DemuxRuntimeId(1))
            .is_none());
        assert_eq!(
            runtime.object_table().entry(other.object_id()),
            Some(&other)
        );
        assert_resource(&runtime, &other, true);
        let other_demux = runtime.registry().demux_runtime(other_demux_id).unwrap();
        assert_eq!(other_demux.generation(), other_generation);
        assert_eq!(other_demux.state(), other_state);
        assert_eq!(
            runtime.registry().frontend_bound_to_demux(other_demux_id),
            Some(FrontendRuntimeId(1))
        );

        // 失敗したopenの使用枠は復帰し、次のopenが同じ公開IDを使える。
        let (live, id) = runtime
            .root_open_txn()
            .open_root_object(RootOpenRequest::Demux)
            .unwrap();
        assert_eq!(id, 1);
        assert_eq!(live.lifecycle, RuntimeObjectLifecycle::Live);
        assert_ne!(live.object_id(), prepared.object_id());
        assert_resource(&runtime, &live, true);
    }

    #[test]
    fn root_preparation_and_runtime_rollback_failure_still_cancels_prepared_registration() {
        use crate::registry::{DemuxRuntimeId, FrontendRuntimeId};
        use maleicacid_tuner_hal2_common::{HalInternalKind, HalInvalidStateKind};

        for request in [
            RootOpenRequest::Demux,
            RootOpenRequest::DemuxById(1),
            RootOpenRequest::Descrambler,
        ] {
            let mut runtime = shared_power_profile_runtime(LnbRegistryProfile::Px4Device15VOnly);
            let (other, other_id) = runtime
                .root_open_txn()
                .open_root_object(RootOpenRequest::DemuxById(2))
                .unwrap();
            assert_eq!(other_id, 2);
            runtime.set_demux_frontend_data_source(other_id, 1).unwrap();
            let other_demux_id = DemuxRuntimeId(other_id);
            let other_demux = runtime.registry().demux_runtime(other_demux_id).unwrap();
            let (other_generation, other_state) = (other_demux.generation(), other_demux.state());

            let prepared = runtime.root_open_txn().prepare_request(request).unwrap();
            assert_eq!(prepared.lifecycle, RuntimeObjectLifecycle::Prepared);
            assert_eq!(prepared.object_kind(), request.object_kind());
            assert_resource(&runtime, &prepared, true);
            let id = i32::try_from(prepared.public_runtime_id().0).unwrap();
            // runtimeの登録解除のみ先行させ、Preparedの登録は残す。
            let cleanup = match request {
                RootOpenRequest::Demux | RootOpenRequest::DemuxById(_) => {
                    assert_eq!(id, 1);
                    assert_eq!(
                        runtime
                            .transact_unregister_demux_runtime(id)
                            .unwrap()
                            .unwrap()
                            .id
                            .0,
                        id
                    );
                    assert!(runtime
                        .registry()
                        .demux_runtime(DemuxRuntimeId(id))
                        .is_none());
                    HalError::cleanup_failed(
                        "demux root object open rollback",
                        format!("demux runtime is missing during rollback: id={id}"),
                    )
                }
                RootOpenRequest::Descrambler => {
                    assert_eq!(
                        runtime
                            .descrambler_session_cleanup_txn()
                            .unregister_runtime(id)
                            .unwrap()
                            .unwrap()
                            .id
                            .0,
                        id
                    );
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "descrambler session is closed",
                    )
                }
                RootOpenRequest::FrontendById(_) => {
                    // ループの入力はDemux、DemuxById(1)、Descramblerに限定される。
                    unreachable!()
                }
            };
            assert_resource(&runtime, &prepared, false);
            assert_eq!(
                runtime.object_table().entry(prepared.object_id()),
                Some(&prepared)
            );

            let result = runtime
                .root_open_txn()
                .finish_prepared_root(prepared.clone(), AidlObjectKind::Lnb);
            assert_eq!(
                result,
                Err(HalError::ComposedFailure {
                    context: "root object preparation failure",
                    primary: Box::new(HalError::internal(
                        HalInternalKind::InvariantViolation,
                        "object kind mismatch",
                    )),
                    cleanup: Box::new(cleanup),
                }),
                "{request:?}"
            );
            assert!(runtime.object_table().entry(prepared.object_id()).is_none());
            assert_resource(&runtime, &prepared, false);
            assert_eq!(
                runtime.object_table().entry(other.object_id()),
                Some(&other)
            );
            assert_resource(&runtime, &other, true);
            let other_demux = runtime.registry().demux_runtime(other_demux_id).unwrap();
            assert_eq!(other_demux.generation(), other_generation);
            assert_eq!(other_demux.state(), other_state);
            assert_eq!(
                runtime.registry().frontend_bound_to_demux(other_demux_id),
                Some(FrontendRuntimeId(1))
            );

            let (live, next_id) = runtime.root_open_txn().open_root_object(request).unwrap();
            assert_eq!(live.lifecycle, RuntimeObjectLifecycle::Live);
            assert_ne!(live.object_id(), prepared.object_id());
            assert_resource(&runtime, &live, true);
            if request != RootOpenRequest::Descrambler {
                assert_eq!(next_id, id);
            }
        }
    }

    #[test]
    fn root_preparation_failure_cancels_only_the_open_from_the_issuing_runtime() {
        for profile in PROFILES {
            for request in REQUESTS {
                let mut a = shared_power_profile_runtime(profile);
                let mut b = shared_power_profile_runtime(profile);
                let (other, _) = a
                    .root_open_txn()
                    .open_root_object(RootOpenRequest::DemuxById(2))
                    .unwrap();
                let lnb = crate::tests::open_lnb(&mut a, 10001);
                b.root_open_txn()
                    .open_root_object(RootOpenRequest::DemuxById(2))
                    .unwrap();
                crate::tests::open_lnb(&mut b, 10001);
                let (b_live, _) = b.root_open_txn().open_root_object(request).unwrap();
                let mut failed_ids = Vec::new();
                for attempt in 0..2 {
                    let prepared = a.root_open_txn().prepare_request(request).unwrap();
                    assert_eq!(prepared.lifecycle, RuntimeObjectLifecycle::Prepared);
                    assert!(matches!(
                        a.object_table().entry_for_kind(
                            prepared.object_id(),
                            prepared.generation(),
                            prepared.object_kind()
                        ),
                        Err(crate::RuntimeObjectTableError::InvalidLifecycle { .. })
                    ));
                    assert_resource(&a, &prepared, true);
                    let failed_id = prepared.object_id();
                    if attempt == 0 {
                        assert_eq!(failed_id, b_live.object_id());
                        assert_eq!(prepared.generation(), b_live.generation());
                        assert_eq!(prepared.public_runtime_id(), b_live.public_runtime_id());
                        assert_eq!(prepared.object_kind(), b_live.object_kind());
                    }
                    let result = a
                        .root_open_txn()
                        .finish_prepared_root(prepared.clone(), AidlObjectKind::Lnb);
                    assert_eq!(
                        result,
                        Err(HalError::internal(
                            maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                            "object kind mismatch",
                        ))
                    );
                    assert!(a.object_table().entry(failed_id).is_none());
                    assert_resource(&a, &prepared, false);
                    assert_eq!(a.object_table().entry(other.object_id()), Some(&other));
                    assert_resource(&a, &other, true);
                    assert_eq!(a.object_table().entry(lnb.object_id()), Some(&lnb));
                    assert_eq!(b.object_table().entry(b_live.object_id()), Some(&b_live));
                    assert_resource(&b, &b_live, true);
                    failed_ids.push(failed_id);
                }
                assert_ne!(failed_ids[0], failed_ids[1]);
                let (live, id) = a.root_open_txn().open_root_object(request).unwrap();
                assert_eq!(live.lifecycle, RuntimeObjectLifecycle::Live);
                assert_eq!(live.object_kind(), request.object_kind());
                assert_eq!(i64::from(id), live.public_runtime_id().0);
                assert_resource(&a, &live, true);
                assert!(!failed_ids.contains(&live.object_id()));
                assert!(failed_ids
                    .iter()
                    .all(|id| a.object_table().entry(*id).is_none()));
                assert_eq!(a.object_table().entry(other.object_id()), Some(&other));
                assert_eq!(a.object_table().entry(lnb.object_id()), Some(&lnb));
                let occupied = match request {
                    RootOpenRequest::FrontendById(id) => Some(RootOpenRequest::FrontendById(id)),
                    RootOpenRequest::Demux | RootOpenRequest::DemuxById(_) => {
                        Some(RootOpenRequest::DemuxById(id))
                    }
                    RootOpenRequest::Descrambler => None,
                };
                if let Some(occupied) = occupied {
                    assert!(matches!(
                        a.root_open_txn().open_root_object(occupied),
                        Err(HalError::Unsupported(_)) | Err(HalError::UnsupportedDetail { .. })
                    ));
                    assert_eq!(a.object_table().entry(live.object_id()), Some(&live));
                }
            }
        }
    }
}
