use std::sync::Mutex;

use crate::boot::TunerServiceRuntime;
use crate::error_mapping::{object_table_error_to_hal, registry_commit_error_to_hal};
use crate::method_dispatch::plan_object_method_dispatch;
use crate::object_domain_cleanup::ObjectDomainCleanupIdentity;
use crate::open_rollback::finish_open_rollback;
use crate::root_method_txn::{is_public_demux_id, published_demux_ids};
use crate::{RuntimeObjectEntry, RuntimeOwnerRelation};
use maleicacid_tuner_hal2_common::{compose_primary_cleanup_failure, fail_after_cleanup, HalError};
use maleicacid_tuner_hal2_domain_request::{
    AidlApi, AidlMethodAdapter, AidlMethodCall, AidlObjectKind,
};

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
    match runtime.unregister_demux_runtime(demux_id) {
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
    match runtime.unregister_descrambler_runtime(descrambler_id) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(HalError::cleanup_failed(
            context,
            format!("descrambler runtime is missing during rollback: id={descrambler_id}"),
        )),
        Err(error) => Err(error),
    }
}

fn preflight_root_method_dispatch(
    runtime: &mut TunerServiceRuntime,
    method: AidlMethodCall,
) -> Result<(), HalError> {
    let method_plan = AidlMethodAdapter::plan(method)?;
    plan_object_method_dispatch(
        runtime,
        method_plan.command_plan,
        method_plan.executable_request.clone(),
    )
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
    pub const fn object_kind(self) -> AidlObjectKind {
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
    /// 準備した登録の確定・取消しと資源の回収は、同じ呼出しに閉じる。
    /// 構築処理へは登録の読取り値だけを渡し、状態ロックは保持しない。
    pub fn open_root_object_shared<T>(
        runtime: &Mutex<TunerServiceRuntime>,
        request: RootOpenRequest,
        prepare: impl FnOnce(&RuntimeObjectEntry) -> Result<T, HalError>,
    ) -> Result<T, HalError> {
        let (entry, owner) = {
            let mut guard = TunerServiceRuntime::lock_shared(runtime, "ルートオブジェクト準備")?;
            let entry = guard.root_open_txn().prepare_request(request)?;
            (
                entry,
                guard.object_table().domain_cleanup_identity().clone(),
            )
        };
        let prepared = prepare(&entry);
        // 構築済みオブジェクトの破棄も状態ロックの外で行う。
        match prepared {
            Ok(object) => {
                let committed = TunerServiceRuntime::lock_shared(runtime, "ルートオブジェクト確定")
                    .and_then(|mut guard| {
                        let mut txn = guard.root_open_txn();
                        txn.ensure_prepared_entry(&entry, &owner)?;
                        txn.commit_or_rollback(entry)
                    });
                committed.map(|_| object)
            }
            Err(primary) => {
                let cleanup = TunerServiceRuntime::lock_shared(runtime, "ルートオブジェクト取消し")
                    .and_then(|mut guard| {
                        let mut txn = guard.root_open_txn();
                        txn.ensure_prepared_entry(&entry, &owner)?;
                        txn.rollback_prepared_entry(entry)
                    });
                fail_after_cleanup("root object preparation failure", primary, cleanup)
            }
        }
    }

    fn prepare_request(
        &mut self,
        request: RootOpenRequest,
    ) -> Result<RuntimeObjectEntry, HalError> {
        let method = AidlMethodCall::PublicApi {
            object: AidlObjectKind::Tuner,
            api: request.api(),
        };
        match request {
            RootOpenRequest::FrontendById(id) => {
                self.prepare_frontend_root_object_for_id(id, method)
            }
            RootOpenRequest::Demux => self.prepare_demux_root_object(method),
            RootOpenRequest::DemuxById(id) => self.prepare_demux_root_object_by_id(id, method),
            RootOpenRequest::Descrambler => self.prepare_descrambler_root_object(method),
        }
    }

    fn ensure_prepared_entry(
        &self,
        entry: &RuntimeObjectEntry,
        owner: &ObjectDomainCleanupIdentity,
    ) -> Result<(), HalError> {
        let table = self.runtime.object_table();
        if owner != table.domain_cleanup_identity() || table.entry(entry.object_id) != Some(entry) {
            return Err(HalError::invalid_state(
                maleicacid_tuner_hal2_common::HalInvalidStateKind::InvalidLifecycle,
                "root preparation no longer matches the issuing object table",
            ));
        }
        Ok(())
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

    #[cfg(any(test, feature = "aidl-service-test-support"))]
    pub fn open_frontend_root_object_for_id(
        &mut self,
        frontend_id: i32,
        method: AidlMethodCall,
    ) -> Result<RuntimeObjectEntry, HalError> {
        let entry = self.prepare_frontend_root_object_for_id(frontend_id, method)?;
        self.commit_or_rollback(entry)
    }

    fn prepare_frontend_root_object_for_id(
        &mut self,
        frontend_id: i32,
        method: AidlMethodCall,
    ) -> Result<RuntimeObjectEntry, HalError> {
        preflight_root_method_dispatch(self.runtime, method)?;
        let Some(frontend) = self.runtime.frontend_entry(frontend_id) else {
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "frontend id is not published by the capability snapshot",
            ));
        };
        if self.runtime.has_active_frontend_lease(frontend_id) {
            let occupant = self
                .runtime
                .object_table()
                .active_entry_for_runtime(
                    AidlObjectKind::Frontend,
                    maleicacid_tuner_hal2_resource_ledger::LedgerId(i64::from(frontend_id)),
                )
                .ok_or_else(|| {
                    HalError::internal(
                        maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                        "active frontend leaseにruntime object occupantがありません",
                    )
                })?;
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

    #[cfg(any(test, feature = "aidl-service-test-support"))]
    pub fn open_demux_root_object(
        &mut self,
        method: AidlMethodCall,
    ) -> Result<RuntimeObjectEntry, HalError> {
        let entry = self.prepare_demux_root_object(method)?;
        self.commit_or_rollback(entry)
    }

    fn prepare_demux_root_object(
        &mut self,
        method: AidlMethodCall,
    ) -> Result<RuntimeObjectEntry, HalError> {
        preflight_root_method_dispatch(self.runtime, method)?;
        let demux_id = published_demux_ids(self.runtime.capability_snapshot())?
            .iter()
            .copied()
            .find(|demux_id| !self.runtime.has_demux_id(*demux_id))
            .ok_or(HalError::Unsupported(
                "no published demux lease is available",
            ))?;
        let entry = self
            .runtime
            .allocate_demux_runtime_for_public_id(demux_id)
            .map_err(|error| {
                registry_commit_error_to_hal(error, "demux runtime allocation failed")
            })?;
        match register_root_object(self.runtime, AidlObjectKind::Demux, i64::from(entry.id.0)) {
            Ok(object_entry) => Ok(object_entry),
            Err(error) => {
                match unregister_demux_runtime_for_open_rollback(
                    self.runtime,
                    entry.id.0,
                    "demux root object rollback after AIDL registration failure",
                ) {
                    Ok(()) => Err(error),
                    Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                        "demux root object registration failure",
                        error,
                        cleanup_error,
                    )),
                }
            }
        }
    }

    #[cfg(any(test, feature = "aidl-service-test-support"))]
    pub fn open_demux_root_object_by_id(
        &mut self,
        demux_id: i32,
        method: AidlMethodCall,
    ) -> Result<RuntimeObjectEntry, HalError> {
        let entry = self.prepare_demux_root_object_by_id(demux_id, method)?;
        self.commit_or_rollback(entry)
    }

    fn prepare_demux_root_object_by_id(
        &mut self,
        demux_id: i32,
        method: AidlMethodCall,
    ) -> Result<RuntimeObjectEntry, HalError> {
        preflight_root_method_dispatch(self.runtime, method)?;
        if !is_public_demux_id(self.runtime.capability_snapshot(), demux_id)? {
            return Err(HalError::invalid_argument(
                maleicacid_tuner_hal2_common::HalInvalidArgumentKind::NumericRange,
                "demux id is not published by the capability snapshot",
            ));
        }
        if self.runtime.has_demux_id(demux_id) {
            return Err(HalError::Unsupported(
                "published demux id is already leased",
            ));
        }
        let entry = self
            .runtime
            .allocate_demux_runtime_for_public_id(demux_id)
            .map_err(|error| {
                registry_commit_error_to_hal(error, "demux runtime allocation failed")
            })?;
        match register_root_object(self.runtime, AidlObjectKind::Demux, i64::from(demux_id)) {
            Ok(object_entry) => Ok(object_entry),
            Err(error) => match unregister_demux_runtime_for_open_rollback(
                self.runtime,
                entry.id.0,
                "demux root object rollback after AIDL registration failure",
            ) {
                Ok(()) => Err(error),
                Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                    "demux root object registration failure",
                    error,
                    cleanup_error,
                )),
            },
        }
    }

    #[cfg(any(test, feature = "aidl-service-test-support"))]
    pub fn open_descrambler_root_object(
        &mut self,
        method: AidlMethodCall,
    ) -> Result<RuntimeObjectEntry, HalError> {
        let entry = self.prepare_descrambler_root_object(method)?;
        self.commit_or_rollback(entry)
    }

    fn prepare_descrambler_root_object(
        &mut self,
        method: AidlMethodCall,
    ) -> Result<RuntimeObjectEntry, HalError> {
        preflight_root_method_dispatch(self.runtime, method)?;
        let entry = self
            .runtime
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
            Err(error) => {
                match unregister_descrambler_runtime_for_open_rollback(
                    self.runtime,
                    entry.id.0,
                    "descrambler root object rollback after AIDL registration failure",
                ) {
                    Ok(()) => Err(error),
                    Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                        "descrambler root object registration failure",
                        error,
                        cleanup_error,
                    )),
                }
            }
        }
    }

    /// LNBの予約・公開ID/世代の確定・確定/取消しは同じRootOpenTxnで完結する。
    pub fn open_lnb_root_object_for_id(
        &mut self,
        lnb_id: i32,
        method: AidlMethodCall,
    ) -> Result<RuntimeObjectEntry, HalError> {
        self.open_lnb_root_object_for_id_inner(
            lnb_id,
            method,
            #[cfg(test)]
            None,
        )
    }

    fn open_lnb_root_object_for_id_inner(
        &mut self,
        lnb_id: i32,
        method: AidlMethodCall,
        #[cfg(test)] fail_prepared: Option<&mut Option<RuntimeObjectEntry>>,
    ) -> Result<RuntimeObjectEntry, HalError> {
        preflight_root_method_dispatch(self.runtime, method)?;
        let lnb_key = crate::registry::LnbRuntimeId(lnb_id);
        if !self.runtime.has_lnb_id(lnb_id) {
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
            .active_public_runtime_ids(AidlObjectKind::Lnb)
            .contains(&maleicacid_tuner_hal2_resource_ledger::LedgerId(i64::from(
                lnb_id,
            )))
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
        let entry = self
            .runtime
            .register_prepared_aidl_object_for_runtime_auto_generation(
                AidlObjectKind::Lnb,
                i64::from(lnb_id),
                RuntimeOwnerRelation::Root,
            )
            .map_err(object_table_error_to_hal)?;
        let result = (|| {
            #[cfg(test)]
            if let Some(failed) = fail_prepared {
                *failed = Some(entry.clone());
                return Err(HalError::Unsupported("injected handle preparation failure"));
            }
            // Preparedで割り当てたkind/id/generationはcommitで変化しない。
            self.runtime.open_lnb_for_public_id(lnb_id)?;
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
        method: AidlMethodCall,
        failed: &mut Option<RuntimeObjectEntry>,
    ) -> Result<RuntimeObjectEntry, HalError> {
        self.open_lnb_root_object_for_id_inner(lnb_id, method, Some(failed))
    }

    pub fn open_lnb_root_object_by_name(
        &mut self,
        lnb_name: &str,
        method: AidlMethodCall,
    ) -> Result<(i32, RuntimeObjectEntry), HalError> {
        preflight_root_method_dispatch(self.runtime, method)?;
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
    use crate::{ObjectMethodUseCase, ObjectMethodUseCaseBuildError, RuntimeObjectLifecycle};
    use maleicacid_tuner_hal2_common::HalInvalidStateKind;
    use std::sync::Arc;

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
            AidlObjectKind::Demux => assert_eq!(runtime.has_demux_id(id), exists),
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
    fn root_preparation_failure_cancels_only_the_open_from_the_issuing_runtime() {
        for profile in PROFILES {
            for request in REQUESTS {
                let a = Arc::new(Mutex::new(shared_power_profile_runtime(profile)));
                let b = Mutex::new(shared_power_profile_runtime(profile));
                let b_prepared =
                    RootOpenTxn::open_root_object_shared(&b, request, |entry| Ok(entry.clone()))
                        .unwrap();
                let b_live = b
                    .lock()
                    .unwrap()
                    .object_table()
                    .entry(b_prepared.object_id())
                    .unwrap()
                    .clone();
                assert_eq!(b_live.lifecycle, RuntimeObjectLifecycle::Live);
                let mut failed_entries = Vec::new();
                let mut unrelated = None;
                for attempt in 0..2 {
                    let result = RootOpenTxn::open_root_object_shared(&a, request, |prepared| {
                        if attempt == 0 {
                            // 別tableの最初の登録は数値ID、世代、種別を含めて完全に一致する。
                            assert_eq!(prepared, &b_prepared);
                        }
                        let denied_method =
                            ObjectMethodUseCase::execute_after_live::<(), HalError, (), _, _>(
                                &a,
                                prepared.object_id(),
                                prepared.generation(),
                                prepared.object_kind(),
                                || panic!("Preparedで要求変換しない"),
                                |_, _, _| panic!("Preparedで実行しない"),
                            );
                        assert!(matches!(
                            denied_method,
                            Err(ObjectMethodUseCaseBuildError::Runtime(
                                HalError::InvalidState { .. }
                            ))
                        ));
                        let guard = a.try_lock().unwrap();
                        assert_eq!(
                            guard.object_table().entry(prepared.object_id()),
                            Some(prepared)
                        );
                        assert_eq!(prepared.lifecycle, RuntimeObjectLifecycle::Prepared);
                        assert!(matches!(
                            guard.object_table().entry_for_kind(
                                prepared.object_id(),
                                prepared.generation(),
                                prepared.object_kind()
                            ),
                            Err(crate::RuntimeObjectTableError::InvalidLifecycle { .. })
                        ));
                        assert_resource(&guard, prepared, true);
                        drop(guard);
                        // 予約済みIDを要求した別openは元の準備を変更しない。
                        let occupied = match request {
                            RootOpenRequest::FrontendById(id) => {
                                Some(RootOpenRequest::FrontendById(id))
                            }
                            RootOpenRequest::Demux | RootOpenRequest::DemuxById(_) => {
                                Some(RootOpenRequest::DemuxById(
                                    i32::try_from(prepared.public_runtime_id().0).unwrap(),
                                ))
                            }
                            RootOpenRequest::Descrambler => None,
                        };
                        if let Some(occupied) = occupied {
                            let denied = RootOpenTxn::open_root_object_shared(
                                &a,
                                occupied,
                                |_| -> Result<(), HalError> {
                                    panic!("予約済みの対象に公開handleを準備しない");
                                },
                            );
                            assert!(matches!(
                                denied,
                                Err(HalError::Unsupported(_))
                                    | Err(HalError::UnsupportedDetail { .. })
                            ));
                        }
                        if attempt == 0 {
                            let other = RootOpenTxn::open_root_object_shared(
                                &a,
                                RootOpenRequest::DemuxById(2),
                                |entry| Ok(entry.object_id()),
                            )
                            .unwrap();
                            unrelated = Some(
                                a.lock()
                                    .unwrap()
                                    .object_table()
                                    .entry(other)
                                    .unwrap()
                                    .clone(),
                            );
                        }
                        failed_entries.push(prepared.clone());
                        Err::<(), _>(HalError::Unsupported("injected root preparation failure"))
                    });
                    assert_eq!(
                        result,
                        Err(HalError::Unsupported("injected root preparation failure"))
                    );
                    let a_guard = a.lock().unwrap();
                    let failed = failed_entries.last().unwrap();
                    assert!(a_guard.object_table().entry(failed.object_id()).is_none());
                    assert_resource(&a_guard, failed, false);
                    let other = unrelated.as_ref().unwrap();
                    assert_eq!(a_guard.object_table().entry(other.object_id()), Some(other));
                    assert_resource(&a_guard, other, true);
                    let b_guard = b.lock().unwrap();
                    assert_eq!(
                        b_guard.object_table().entry(b_live.object_id()),
                        Some(&b_live)
                    );
                    assert_resource(&b_guard, &b_live, true);
                }
                assert_ne!(failed_entries[0].object_id(), failed_entries[1].object_id());
                let reopened =
                    RootOpenTxn::open_root_object_shared(&a, request, |entry| Ok(entry.clone()))
                        .unwrap();
                let guard = a.lock().unwrap();
                let live = guard.object_table().entry(reopened.object_id()).unwrap();
                assert_eq!(live.lifecycle, RuntimeObjectLifecycle::Live);
                assert_resource(&guard, live, true);
                for failed in failed_entries {
                    assert_ne!(live.object_id(), failed.object_id());
                    assert!(guard.object_table().entry(failed.object_id()).is_none());
                }
            }
        }
    }

    #[test]
    fn root_preparation_result_does_not_commit_or_cancel_an_identical_replacement_table() {
        for profile in PROFILES {
            for request in REQUESTS {
                for prepare_succeeds in [true, false] {
                    let runtime = Mutex::new(shared_power_profile_runtime(profile));
                    let mut replacement = None;
                    let result = RootOpenTxn::open_root_object_shared(&runtime, request, |entry| {
                        let mut guard = runtime.try_lock().unwrap();
                        // サービス再構築を模擬し、旧表と同じID・世代・内容のPrepared登録を用意する。
                        *guard = shared_power_profile_runtime(profile);
                        let new = guard.root_open_txn().prepare_request(request).unwrap();
                        assert_eq!(entry, &new);
                        replacement = Some(new);
                        if prepare_succeeds {
                            Ok(())
                        } else {
                            Err(HalError::Unsupported("injected root preparation failure"))
                        }
                    });
                    if prepare_succeeds {
                        assert!(matches!(
                            result,
                            Err(HalError::InvalidState {
                                kind: HalInvalidStateKind::InvalidLifecycle,
                                ..
                            })
                        ));
                    } else {
                        let Err(HalError::ComposedFailure {
                            primary, cleanup, ..
                        }) = result
                        else {
                            panic!("expected composite failure: {result:?}");
                        };
                        assert_eq!(
                            *primary,
                            HalError::Unsupported("injected root preparation failure")
                        );
                        assert!(matches!(
                            *cleanup,
                            HalError::InvalidState {
                                kind: HalInvalidStateKind::InvalidLifecycle,
                                ..
                            }
                        ));
                    }
                    let mut guard = runtime.lock().unwrap();
                    let new = replacement.unwrap();
                    assert_eq!(guard.object_table().entry(new.object_id()), Some(&new));
                    assert_eq!(new.lifecycle, RuntimeObjectLifecycle::Prepared);
                    assert_resource(&guard, &new, true);
                    let live = guard.root_open_txn().commit_or_rollback(new).unwrap();
                    assert_eq!(live.lifecycle, RuntimeObjectLifecycle::Live);
                }
            }
        }
    }
}
