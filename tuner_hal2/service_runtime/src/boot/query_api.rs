use super::{
    AidlObjectGeneration, AidlObjectId, AidlObjectKind, DemuxRuntimeId, DvrRuntimeId,
    FilterOpenType, FilterRuntimeId, FrontendLiveReaderDescriptor, FrontendRuntimeId, HalError,
    HalInternalKind, HalInvalidArgumentKind, HalInvalidStateKind, LnbRuntimeId, RuntimeObjectTable,
    RuntimeObjectTableError, RuntimeOwnerRelation, RuntimeRegistry, TunerServiceRuntime,
};
use crate::object_method_use_case::ObjectFrontendStatusSnapshot;
#[cfg(test)]
use maleicacid_tuner_hal2_demux::{
    DemuxRuntimeRollbackToken, DemuxRuntimeRollbackTokenPrepareRequest,
};
use maleicacid_tuner_hal2_demux::{
    DemuxStreamGeneration, DvrKind, DvrRuntimeState, DvrStatusEvent, FilterRuntimeState,
    QueueDescriptorExportPlan as DemuxQueueDescriptorExportPlan, QueueDescriptorExportTarget,
    QueueDescriptorQueryError, QueueDescriptorSnapshot, QueueRuntimeError,
};

#[derive(Debug)]
pub(crate) struct QueueDescriptorExportPlan {
    object_kind: AidlObjectKind,
    object_id: AidlObjectId,
    generation: AidlObjectGeneration,
    runtime_id: i32,
    handle: DemuxQueueDescriptorExportPlan,
}

impl QueueDescriptorExportPlan {
    fn new(
        object_kind: AidlObjectKind,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        runtime_id: i32,
        handle: DemuxQueueDescriptorExportPlan,
    ) -> Self {
        debug_assert!(
            matches!(
                (object_kind, handle.target()),
                (
                    AidlObjectKind::Filter,
                    QueueDescriptorExportTarget::Filter { filter_id }
                ) if filter_id == runtime_id
            ) || matches!(
                (object_kind, handle.target()),
                (AidlObjectKind::Dvr, QueueDescriptorExportTarget::Dvr { dvr_id }) if dvr_id == runtime_id
            )
        );
        Self {
            object_kind,
            object_id,
            generation,
            runtime_id,
            handle,
        }
    }

    pub(crate) const fn object_kind(&self) -> AidlObjectKind {
        self.object_kind
    }

    pub(crate) const fn object_id(&self) -> AidlObjectId {
        self.object_id
    }

    pub(crate) const fn generation(&self) -> AidlObjectGeneration {
        self.generation
    }

    pub(crate) const fn runtime_id(&self) -> i32 {
        self.runtime_id
    }

    pub(crate) fn export_descriptor(self) -> Result<QueueDescriptorSnapshot, QueueRuntimeError> {
        self.handle.export_descriptor()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RuntimeObjectQueryError {
    DuplicateObjectId,
    DuplicateRuntimeBinding,
    MissingObject,
    ObjectKindMismatch,
    GenerationMismatch,
    InvalidOwner,
    MissingOwner,
    OwnerGenerationMismatch,
    OwnerKindMismatch,
    OwnerNotLive,
    InvalidLifecycle,
    UnsupportedObjectKind,
    GenerationOverflow,
    ObjectIdOverflow,
    PublicIdOutOfRange,
}

impl RuntimeObjectQueryError {
    fn from_object_table_error(error: RuntimeObjectTableError) -> Self {
        match error {
            RuntimeObjectTableError::DuplicateObjectId { .. } => Self::DuplicateObjectId,
            RuntimeObjectTableError::DuplicateRuntimeBinding { .. } => {
                Self::DuplicateRuntimeBinding
            }
            RuntimeObjectTableError::MissingObject { .. } => Self::MissingObject,
            RuntimeObjectTableError::ObjectKindMismatch { .. } => Self::ObjectKindMismatch,
            RuntimeObjectTableError::GenerationMismatch { .. } => Self::GenerationMismatch,
            RuntimeObjectTableError::InvalidOwner { .. } => Self::InvalidOwner,
            RuntimeObjectTableError::MissingOwner { .. } => Self::MissingOwner,
            RuntimeObjectTableError::OwnerGenerationMismatch { .. } => {
                Self::OwnerGenerationMismatch
            }
            RuntimeObjectTableError::OwnerKindMismatch { .. } => Self::OwnerKindMismatch,
            RuntimeObjectTableError::OwnerNotLive { .. } => Self::OwnerNotLive,
            RuntimeObjectTableError::InvalidLifecycle { .. } => Self::InvalidLifecycle,
            RuntimeObjectTableError::UnsupportedObjectKind { .. } => Self::UnsupportedObjectKind,
            RuntimeObjectTableError::GenerationOverflow => Self::GenerationOverflow,
            RuntimeObjectTableError::ObjectIdOverflow => Self::ObjectIdOverflow,
        }
    }

    pub(crate) fn into_hal_for_object_method(self) -> HalError {
        match self {
            Self::DuplicateObjectId => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object id has a duplicate live registration",
            ),
            Self::DuplicateRuntimeBinding => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL public runtime id has a duplicate live binding",
            ),
            Self::MissingObject => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object is missing for object method",
            ),
            Self::ObjectKindMismatch => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object kind mismatch for object method",
            ),
            Self::GenerationMismatch => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object generation mismatch for object method",
            ),
            Self::InvalidOwner => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object owner relation is invalid for object method",
            ),
            Self::MissingOwner => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object owner is missing for object method",
            ),
            Self::OwnerGenerationMismatch => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object owner generation mismatch for object method",
            ),
            Self::OwnerKindMismatch => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object owner kind mismatch for object method",
            ),
            Self::OwnerNotLive => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object owner is not live for object method",
            ),
            Self::InvalidLifecycle => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object is not live for object method",
            ),
            Self::UnsupportedObjectKind => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "AIDL object kind is unsupported for object method",
            ),
            Self::GenerationOverflow => HalError::internal(
                HalInternalKind::InvariantViolation,
                "AIDL object generation overflow while resolving object query",
            ),
            Self::ObjectIdOverflow => HalError::internal(
                HalInternalKind::InvariantViolation,
                "AIDL object id overflow while resolving object query",
            ),
            Self::PublicIdOutOfRange => HalError::internal(
                HalInternalKind::InvariantViolation,
                "AIDL public runtime id is out of range for object method",
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RuntimeObjectPublicEntry {
    public_id: i32,
    owner: RuntimeOwnerRelation,
}

impl RuntimeObjectPublicEntry {
    pub(crate) fn from_checked_entry(
        entry: &crate::RuntimeObjectEntry,
    ) -> Result<Self, RuntimeObjectQueryError> {
        let public_id = i32::try_from(entry.ledger_id.0)
            .map_err(|_| RuntimeObjectQueryError::PublicIdOutOfRange)?;
        Ok(Self {
            public_id,
            owner: entry.owner,
        })
    }

    pub(crate) fn public_id(&self) -> i32 {
        self.public_id
    }

    pub(crate) fn owner(&self) -> RuntimeOwnerRelation {
        self.owner
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DvrStatusPollSnapshot {
    pub event: Option<DvrStatusEvent>,
    pub interval_ms: u64,
    pub started: bool,
    pub callback_present: bool,
    pub callback_unhealthy: bool,
    pub status_reporting_enabled: bool,
    pub is_playback: bool,
}

// 公開IDが再利用されても、別のオブジェクト寿命のストリーム世代を比較しない。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BoundDemuxGeneration {
    pub(crate) demux_id: DemuxRuntimeId,
    pub(crate) object_id: AidlObjectId,
    pub(crate) object_generation: AidlObjectGeneration,
    pub(crate) stream_generation: DemuxStreamGeneration,
}

impl BoundDemuxGeneration {
    pub(crate) fn same_lifetime(self, other: Self) -> bool {
        self.demux_id == other.demux_id
            && self.object_id == other.object_id
            && self.object_generation == other.object_generation
    }
}

pub(crate) struct RuntimeQuery<'a> {
    registry: &'a RuntimeRegistry,
    object_table: &'a RuntimeObjectTable,
}

impl TunerServiceRuntime {
    pub(crate) fn query(&self) -> RuntimeQuery<'_> {
        RuntimeQuery {
            registry: &self.registry,
            object_table: &self.object_table,
        }
    }

    #[cfg(test)]
    pub(crate) fn prepare_bound_demux_runtime_rollback_tokens(
        &mut self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<Vec<(DemuxRuntimeId, DemuxRuntimeRollbackToken)>, HalError> {
        let demux_ids = self.registry.frontend_bound_demux_ids(frontend_id);
        let mut tokens = Vec::with_capacity(demux_ids.len());
        for demux_id in demux_ids {
            let prepared = self
                .registry
                .demux_runtime_mut(demux_id)
                .ok_or_else(|| {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux runtime is missing while preparing tune rollback token",
                    )
                })
                .and_then(|demux| {
                    demux
                        .rollback_token_from_typed_request(
                            DemuxRuntimeRollbackTokenPrepareRequest::new(demux_id.0),
                        )
                        .map_err(super::demux_runtime_error_to_hal)
                });
            match prepared {
                Ok(token) => tokens.push((demux_id, token)),
                Err(primary) => {
                    // 準備段階ではまだ状態変更がない。発行済みの票を各発行元で
                    // 確定し、保存分だけを解放する。
                    return maleicacid_tuner_hal2_common::fail_after_cleanup(
                        "bound demux rollback token preparation cleanup",
                        primary,
                        self.frontend_txn()
                            .commit_bound_demux_runtime_rollback_tokens(tokens),
                    );
                }
            }
        }
        Ok(tokens)
    }

    pub fn dvr_status_poll_snapshot_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<DvrStatusPollSnapshot, HalError> {
        self.query()
            .dvr_status_poll_snapshot_for_aidl_object(object_id, generation)
    }

    pub fn dvr_status_metadata_snapshot_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<DvrStatusPollSnapshot, HalError> {
        self.query()
            .dvr_status_metadata_snapshot_for_aidl_object(object_id, generation)
    }
}

pub(crate) fn map_queue_descriptor_query_error(error: QueueDescriptorQueryError) -> HalError {
    match error {
        QueueDescriptorQueryError::FilterMissing(id)
        | QueueDescriptorQueryError::DvrMissing(id)
        | QueueDescriptorQueryError::InvalidState(id) => HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            format!("queue descriptor runtime is not available: id={id}"),
        ),
        QueueDescriptorQueryError::Unavailable(_) => {
            HalError::Unsupported("queue descriptor is unavailable in current runtime state")
        }
        QueueDescriptorQueryError::RuntimeMissing(id) => HalError::internal(
            HalInternalKind::InvariantViolation,
            format!("queue descriptor runtime is missing: id={id}"),
        ),
        QueueDescriptorQueryError::Runtime(error) => HalError::fmq_failed(
            "queue_descriptor_export",
            format!(
                "queue descriptor export failed: runtime_kind={:?} detail={}",
                error.kind, error.detail
            ),
        ),
    }
}
impl<'a> RuntimeQuery<'a> {
    pub(crate) fn filter_queue_descriptor_export_plan_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<QueueDescriptorExportPlan, HalError> {
        let filter_id = self
            .public_runtime_id_for_aidl_object(object_id, generation, AidlObjectKind::Filter)
            .map_err(RuntimeObjectQueryError::into_hal_for_object_method)?;
        let owner_demux_id = self
            .registry
            .filter(FilterRuntimeId(filter_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "filter runtime entry is missing",
                )
            })?
            .owner_demux_id;
        let demux = self
            .registry
            .demux_runtime(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "owner demux runtime is missing for filter queue descriptor",
                )
            })?;
        demux
            .filter_queue_descriptor_export_plan(filter_id)
            .map(|handle| {
                QueueDescriptorExportPlan::new(
                    AidlObjectKind::Filter,
                    object_id,
                    generation,
                    filter_id,
                    handle,
                )
            })
            .map_err(map_queue_descriptor_query_error)
    }

    pub(crate) fn dvr_queue_descriptor_export_plan_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<QueueDescriptorExportPlan, HalError> {
        let dvr_id = self
            .public_runtime_id_for_aidl_object(object_id, generation, AidlObjectKind::Dvr)
            .map_err(RuntimeObjectQueryError::into_hal_for_object_method)?;
        let owner_demux_id = self
            .registry
            .dvr(DvrRuntimeId(dvr_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "DVR runtime entry is missing",
                )
            })?
            .owner_demux_id;
        let demux = self
            .registry
            .demux_runtime(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "owner demux runtime is missing for DVR queue descriptor",
                )
            })?;
        demux
            .dvr_queue_descriptor_export_plan(dvr_id)
            .map(|handle| {
                QueueDescriptorExportPlan::new(
                    AidlObjectKind::Dvr,
                    object_id,
                    generation,
                    dvr_id,
                    handle,
                )
            })
            .map_err(map_queue_descriptor_query_error)
    }

    pub(crate) fn dvr_status_poll_snapshot_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<DvrStatusPollSnapshot, HalError> {
        self.dvr_status_snapshot_for_aidl_object(object_id, generation, true)
    }

    pub(crate) fn dvr_status_metadata_snapshot_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<DvrStatusPollSnapshot, HalError> {
        self.dvr_status_snapshot_for_aidl_object(object_id, generation, false)
    }

    fn dvr_status_snapshot_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        consume_event: bool,
    ) -> Result<DvrStatusPollSnapshot, HalError> {
        let dvr_id = self
            .public_runtime_id_for_aidl_object(object_id, generation, AidlObjectKind::Dvr)
            .map_err(RuntimeObjectQueryError::into_hal_for_object_method)?;
        let owner_demux_id = self
            .registry
            .dvr(DvrRuntimeId(dvr_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "DVR runtime entry is missing",
                )
            })?
            .owner_demux_id;
        let demux = self
            .registry
            .demux_runtime(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "owner demux runtime is missing for DVR status poll",
                )
            })?;
        let dvr = demux.dvr_snapshot(dvr_id).map_err(|_| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "DVR runtime is missing for DVR status poll",
            )
        })?;
        let started = matches!(dvr.state, DvrRuntimeState::Started);
        let callback_unhealthy = dvr.callback_unhealthy;
        let event = if consume_event && started && !callback_unhealthy {
            demux.dvr_status_event(dvr_id).map_err(|_| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "DVR status event is not available",
                )
            })?
        } else {
            None
        };
        Ok(DvrStatusPollSnapshot {
            event,
            interval_ms: dvr.status_check_interval_ms,
            started,
            callback_present: dvr.callback_present,
            callback_unhealthy,
            status_reporting_enabled: dvr.status_mask != 0,
            is_playback: dvr.kind == DvrKind::Playback,
        })
    }

    pub(crate) fn public_entry_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        expected_kind: AidlObjectKind,
    ) -> Result<RuntimeObjectPublicEntry, RuntimeObjectQueryError> {
        let entry = self
            .object_table
            .entry_for_kind(object_id, generation, expected_kind)
            .map_err(RuntimeObjectQueryError::from_object_table_error)?;
        RuntimeObjectPublicEntry::from_checked_entry(entry)
    }

    pub(crate) fn public_runtime_id_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        expected_kind: AidlObjectKind,
    ) -> Result<i32, RuntimeObjectQueryError> {
        self.public_entry_for_aidl_object(object_id, generation, expected_kind)
            .map(|entry| entry.public_id())
    }

    pub(crate) fn public_runtime_id_for_object_method(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        expected_kind: AidlObjectKind,
    ) -> Result<i32, HalError> {
        self.public_runtime_id_for_aidl_object(object_id, generation, expected_kind)
            .map_err(RuntimeObjectQueryError::into_hal_for_object_method)
    }

    pub(crate) fn public_entry_for_object_method(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        expected_kind: AidlObjectKind,
    ) -> Result<RuntimeObjectPublicEntry, HalError> {
        self.public_entry_for_aidl_object(object_id, generation, expected_kind)
            .map_err(RuntimeObjectQueryError::into_hal_for_object_method)
    }

    pub(crate) fn frontend_ids(&self) -> Vec<i32> {
        self.registry
            .frontend_ids()
            .into_iter()
            .map(|id| id.0)
            .collect()
    }

    pub(crate) fn frontend_entry(
        &self,
        id: FrontendRuntimeId,
    ) -> Option<&'a crate::registry::FrontendRegistryEntry> {
        self.registry.frontend(id)
    }

    pub(crate) fn frontend_entry_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<&'a crate::registry::FrontendRegistryEntry, HalError> {
        let public_id = self
            .public_runtime_id_for_aidl_object(object_id, generation, AidlObjectKind::Frontend)
            .map_err(RuntimeObjectQueryError::into_hal_for_object_method)?;
        self.frontend_entry_for_public_id(FrontendRuntimeId(public_id))
    }

    pub(crate) fn frontend_entry_for_public_id(
        &self,
        id: FrontendRuntimeId,
    ) -> Result<&'a crate::registry::FrontendRegistryEntry, HalError> {
        self.frontend_entry(id).ok_or(HalError::Unsupported(
            "frontend runtime entry is not available",
        ))
    }

    pub(crate) fn frontend_status_query_for_aidl_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
    ) -> Result<(ObjectFrontendStatusSnapshot, Option<&'a [i32]>, bool), HalError> {
        let entry = self.frontend_entry_for_aidl_object(object_id, generation)?;
        let runtime = self.frontend_runtime(entry.id)?;
        let lnb_voltage = self
            .registry
            .lnb_for_frontend(entry.id)
            .and_then(|lnb| self.registry.lnb_committed_rail_voltage(lnb.id));
        Ok((
            ObjectFrontendStatusSnapshot {
                backend: entry.backend,
                system: entry.system,
                lnb_profile: entry.lnb_profile,
                runtime_state: runtime.state(),
                signal_state: runtime.signal_state(),
                lnb_voltage,
            },
            runtime.stream_id_list(),
            runtime.stream_id_list_pending(),
        ))
    }

    pub(crate) fn has_demux_id(&self, id: i32) -> bool {
        self.registry.demux(DemuxRuntimeId(id)).is_some()
    }

    pub(crate) fn lnb_ids(&self) -> Vec<i32> {
        self.registry.lnb_ids().into_iter().map(|id| id.0).collect()
    }

    pub(crate) fn has_lnb_id(&self, id: i32) -> bool {
        self.registry.lnb(LnbRuntimeId(id)).is_some()
    }

    pub(crate) fn lnb_for_frontend_id(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Option<&'a crate::registry::LnbRegistryEntry> {
        self.registry.lnb_for_frontend(frontend_id)
    }

    #[cfg(test)]
    pub(crate) fn frontend_runtime_snapshot(
        &self,
        frontend_id: i32,
    ) -> Result<maleicacid_tuner_hal2_device::FrontendRuntimeSnapshot, HalError> {
        Ok(self
            .frontend_runtime(FrontendRuntimeId(frontend_id))?
            .snapshot())
    }

    pub(crate) fn frontend_runtime_generation(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<u64, HalError> {
        Ok(self.frontend_runtime(frontend_id)?.generation())
    }

    pub(crate) fn frontend_runtime(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<&'a maleicacid_tuner_hal2_device::FrontendRuntime, HalError> {
        self.registry.frontend_runtime(frontend_id).ok_or_else(|| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "frontend runtime is missing for advertised frontend",
            )
        })
    }

    pub(crate) fn bound_demux_ids_for_replacement(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<Vec<DemuxRuntimeId>, HalError> {
        self.registry
            .iter_frontend_bound_demux_ids(frontend_id)
            .map(|id| {
                if self.registry.demux_runtime(id).is_none() {
                    return Err(HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux runtime is missing during tune replacement",
                    ));
                }
                Ok(id)
            })
            .collect()
    }

    pub(crate) fn iter_bound_demux_runtime_generations(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> impl Iterator<Item = Result<BoundDemuxGeneration, HalError>> + 'a {
        let registry = self.registry;
        let object_table = self.object_table;
        registry
            .iter_frontend_bound_demux_ids(frontend_id)
            .map(move |demux_id| {
                let demux = registry.demux_runtime(demux_id).ok_or_else(|| {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux runtime is missing while reading stream generation",
                    )
                })?;
                let object = object_table
                    .active_entry_for_runtime(
                        AidlObjectKind::Demux,
                        maleicacid_tuner_hal2_resource_ledger::LedgerId(i64::from(demux_id.0)),
                    )
                    .ok_or_else(|| {
                        HalError::invalid_state(
                            HalInvalidStateKind::InvalidLifecycle,
                            "bound demux public object is missing while reading stream generation",
                        )
                    })?;
                Ok(BoundDemuxGeneration {
                    demux_id,
                    object_id: object.object_id(),
                    object_generation: object.generation(),
                    stream_generation: DemuxStreamGeneration(demux.generation()),
                })
            })
    }

    pub(crate) fn bound_demux_runtime_generations(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<Vec<BoundDemuxGeneration>, HalError> {
        self.iter_bound_demux_runtime_generations(frontend_id)
            .collect()
    }

    pub(crate) fn frontend_live_reader_descriptor_for_live_pump(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<Option<FrontendLiveReaderDescriptor>, HalError> {
        if self.registry.frontend(frontend_id).is_none() {
            return Err(HalError::Unsupported(
                "frontend id is not available for live pump",
            ));
        }
        if self
            .registry
            .iter_frontend_bound_demux_ids(frontend_id)
            .next()
            .is_none()
        {
            return Ok(None);
        }
        let runtime = self.frontend_runtime(frontend_id)?;
        runtime
            .live_reader_descriptor()
            .cloned()
            .map(Some)
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "frontend has bound demux but no live reader descriptor",
                )
            })
    }

    pub(crate) fn filter_open_type(&self, filter_id: i32) -> Option<FilterOpenType> {
        let entry = self.registry.filter(FilterRuntimeId(filter_id))?;
        let demux = self
            .registry
            .demux_runtime(DemuxRuntimeId(entry.owner_demux_id))?;
        demux
            .filter_snapshot(filter_id)
            .map(|snapshot| snapshot.open_type)
            .ok()
    }

    pub(crate) fn filter_runtime_state(&self, filter_id: i32) -> Option<FilterRuntimeState> {
        let entry = self.registry.filter(FilterRuntimeId(filter_id))?;
        let demux = self
            .registry
            .demux_runtime(DemuxRuntimeId(entry.owner_demux_id))?;
        demux
            .filter_snapshot(filter_id)
            .map(|snapshot| snapshot.state)
            .ok()
    }

    pub(crate) fn ensure_media_filter_for_demux_object(
        &self,
        demux_object_id: AidlObjectId,
        demux_generation: AidlObjectGeneration,
        filter_object_id: AidlObjectId,
        filter_generation: AidlObjectGeneration,
    ) -> Result<(), HalError> {
        self.public_entry_for_object_method(
            demux_object_id,
            demux_generation,
            AidlObjectKind::Demux,
        )?;
        let filter_entry = self.public_entry_for_object_method(
            filter_object_id,
            filter_generation,
            AidlObjectKind::Filter,
        )?;
        let RuntimeOwnerRelation::Demux { demux, generation } = filter_entry.owner() else {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "AV sync filter must be owned by a demux",
            ));
        };
        if demux != demux_object_id || generation != demux_generation {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "AV sync filter must belong to the target demux",
            ));
        }
        let open_type = self
            .filter_open_type(filter_entry.public_id())
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "AV sync filter runtime is not live",
                )
            })?;
        if !open_type.is_media_filter() {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "AV sync hardware id requires an audio or video media filter",
            ));
        }
        Ok(())
    }

    pub(crate) fn is_live_pcr_filter_for_demux_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        filter_id: i32,
    ) -> Result<bool, HalError> {
        let demux_id =
            self.public_runtime_id_for_object_method(object_id, generation, AidlObjectKind::Demux)?;
        Ok(self.is_live_pcr_filter_for_demux(demux_id, filter_id))
    }

    pub(crate) fn pcr_filter_id_for_av_sync_hw_id_for_demux_object(
        &self,
        object_id: AidlObjectId,
        generation: AidlObjectGeneration,
        av_sync_hw_id: i32,
    ) -> Result<Option<i32>, HalError> {
        let demux_id =
            self.public_runtime_id_for_object_method(object_id, generation, AidlObjectKind::Demux)?;
        Ok(self
            .registry
            .demux_runtime(DemuxRuntimeId(demux_id))
            .and_then(|demux| demux.pcr_filter_id_for_av_sync_hw_id(av_sync_hw_id)))
    }

    pub(crate) fn av_sync_hw_id_for_media_filter(
        &self,
        demux_id: i32,
        filter_id: i32,
    ) -> Option<i32> {
        self.registry
            .demux_runtime(DemuxRuntimeId(demux_id))?
            .av_sync_hw_id_for_media_filter(filter_id)
    }

    pub(crate) fn is_live_pcr_filter_for_demux(&self, demux_id: i32, filter_id: i32) -> bool {
        let Some(entry) = self.registry.filter(FilterRuntimeId(filter_id)) else {
            return false;
        };
        if entry.owner_demux_id != demux_id {
            return false;
        }
        let Some(demux) = self.registry.demux_runtime(DemuxRuntimeId(demux_id)) else {
            return false;
        };
        demux
            .filter_snapshot(filter_id)
            .map(|snapshot| {
                snapshot.open_type == FilterOpenType::TsPcr && snapshot.state.is_started()
            })
            .unwrap_or(false)
    }

    pub(crate) fn pcr_clock_time_90khz_for_demux(
        &self,
        demux_id: i32,
        filter_id: i32,
    ) -> Option<u64> {
        self.registry
            .demux_runtime(DemuxRuntimeId(demux_id))?
            .pcr_clock_time_90khz(filter_id)
    }

    pub(crate) fn frontend_demux_delivery_targets(
        &self,
        frontend_id: FrontendRuntimeId,
    ) -> Result<Vec<DemuxRuntimeId>, HalError> {
        if self.registry.frontend(frontend_id).is_none() {
            return Err(HalError::Unsupported(
                "frontend id is not available for live TS delivery",
            ));
        }
        Ok(self.registry.frontend_bound_demux_ids(frontend_id))
    }
}
