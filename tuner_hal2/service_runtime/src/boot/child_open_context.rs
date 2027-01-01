use super::{
    AvStreamKind, AvStreamTypeConfig, ChildOpenTxn, DemuxRuntimeError, DemuxRuntimeErrorKind,
    DemuxRuntimeId, DvrChildRuntimeOpen, DvrConfigureKind, DvrConfigureRequest, DvrKind,
    DvrOpenKind, DvrRuntimeId, FilterAvStreamKind, FilterAvStreamTypeRequest,
    FilterChildRuntimeOpen, FilterConfig, FilterDelayHint, FilterDelayHintKind,
    FilterDelayHintRequest, FilterOpenType, FilterRuntimeId, HalError, HalInternalKind,
    HalInvalidArgumentKind, HalInvalidStateKind, OpenDvrRequest, OpenFilterRequest,
    PipelineResetReport, RegistryCommitError, TunerServiceRuntime,
};
#[cfg(test)]
use crate::diagnostics::ChildOpenRollbackKind;
use crate::diagnostics::{
    ChildOpenRollbackDiagnosticRecord, ChildOpenRollbackOutcome, ChildOpenRollbackPhase,
    DemuxTransactionDiagnosticId, DemuxTransactionDiagnosticRecord, DemuxUnregisterTarget,
};
use crate::error_mapping::{object_table_error_to_hal, registry_commit_error_to_hal};
use crate::object_method_use_case::ObjectMethodExecutionToken;
use crate::open_rollback::finish_open_rollback;
use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, fail_after_cleanup, FirstErrorCollector,
};
use maleicacid_tuner_hal2_demux::{
    DvrDataFormat as RuntimeDvrDataFormat, FilterRuntimeState, ReleaseOnlyFilterAvRetention,
    SourceBoundaryReport,
};
use maleicacid_tuner_hal2_domain_request::DvrDataFormat as DomainDvrDataFormat;

const DVR_PACKET_SIZE_TS_188: i64 = 188;

fn format_filter_configure_report(
    diagnostic_id: DemuxTransactionDiagnosticId,
    report: &maleicacid_tuner_hal2_demux::FilterConfigureReport,
) -> String {
    format!(
        "demux runtime filter設定に失敗しました; 診断ID={}; 結果={:?}; 手順={:?}; source boundary報告={:?}",
        diagnostic_id.value(),
        report.outcome(),
        report.steps(),
        report.source_boundary_report()
    )
}

fn format_dvr_configure_report(
    diagnostic_id: DemuxTransactionDiagnosticId,
    report: &maleicacid_tuner_hal2_demux::DvrConfigureReport,
) -> String {
    format!(
        "demux runtime DVR設定に失敗しました; 診断ID={}; 結果={:?}; 手順={:?}",
        diagnostic_id.value(),
        report.outcome(),
        report.steps()
    )
}

pub(crate) fn format_filter_runtime_operation_report(
    diagnostic_id: DemuxTransactionDiagnosticId,
    report: &maleicacid_tuner_hal2_demux::FilterRuntimeOperationReport,
) -> String {
    format!(
        "demux runtime filter操作に失敗しました; 診断ID={}; 操作={:?}; filter ID={}; 結果={:?}; 手順={:?}",
        diagnostic_id.value(),
        report.operation(),
        report.filter_id(),
        report.outcome(),
        report.steps()
    )
}

pub(crate) fn format_dvr_queue_cleanup_report(
    diagnostic_id: DemuxTransactionDiagnosticId,
    report: &maleicacid_tuner_hal2_demux::DvrQueueCleanupReport,
) -> String {
    format!(
        "demux runtime DVR queueの後片付けに失敗しました; 診断ID={}; DVR ID={}; 結果={:?}; 手順={:?}",
        diagnostic_id.value(),
        report.dvr_id(),
        report.outcome(),
        report.steps()
    )
}

fn format_source_boundary_report(
    diagnostic_id: DemuxTransactionDiagnosticId,
    report: &SourceBoundaryReport,
) -> String {
    format!(
        "source boundaryに失敗しました; 診断ID={}; sink filter ID={}; source filter ID={:?}; 結果={:?}; 手順={:?}; reset報告={:?}",
        diagnostic_id.value(),
        report.sink_filter_id(),
        report.source_filter_id(),
        report.outcome(),
        report.steps(),
        report.reset_report()
    )
}

pub(crate) fn attach_diagnostic_detail_to_public_error(
    primary: HalError,
    detail: String,
) -> HalError {
    match primary {
        HalError::InvalidArgument {
            kind,
            detail: existing,
        } => HalError::invalid_argument(kind, format!("{}; {detail}", existing.detail)),
        HalError::InvalidState {
            kind,
            detail: existing,
        } => HalError::invalid_state(kind, format!("{}; {detail}", existing.detail)),
        HalError::Internal {
            kind,
            detail: existing,
        } => HalError::internal(kind, format!("{}; {detail}", existing.detail)),
        HalError::CleanupFailed {
            resource,
            detail: existing,
        } => HalError::cleanup_failed(resource, format!("{}; {detail}", existing.detail)),
        HalError::Unsupported(feature) => HalError::unsupported_detail(feature, detail),
        HalError::UnsupportedDetail {
            feature,
            detail: existing,
        } => HalError::unsupported_detail(feature, format!("{}; {detail}", existing.detail)),
        // 詳細は既に型付き診断へ保存されている。実際の二次失敗と混同しない。
        other => other,
    }
}

impl TunerServiceRuntime {
    fn supported_record_status_mask() -> i32 {
        (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3)
    }

    fn supported_playback_status_mask() -> i32 {
        (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3)
    }

    fn validate_dvr_configure_request(
        buffer_size: i32,
        request: DvrConfigureRequest,
    ) -> Result<(usize, usize), HalError> {
        match request.data_format {
            DomainDvrDataFormat::Ts => {}
        }
        if request.packet_size <= 0 {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DVR packet sizeは正数である必要があります",
            ));
        }
        if request.packet_size != DVR_PACKET_SIZE_TS_188 {
            return Err(HalError::unsupported_detail(
                "dvr.packetSize",
                "188以外の正数DVR packet sizeはTSで利用できません",
            ));
        }
        if request.low_threshold_bytes < 0 || request.high_threshold_bytes < 0 {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DVR thresholdは0以上である必要があります",
            ));
        }
        if request.low_threshold_bytes > request.high_threshold_bytes {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DVR low thresholdはhigh threshold以下である必要があります",
            ));
        }
        let capacity = usize::try_from(buffer_size).map_err(|_| {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DVR buffer sizeは正数である必要があります",
            )
        })?;
        let low_threshold = usize::try_from(request.low_threshold_bytes).map_err(|_| {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DVR low thresholdをusizeで表現できません",
            )
        })?;
        let high_threshold = usize::try_from(request.high_threshold_bytes).map_err(|_| {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DVR high thresholdをusizeで表現できません",
            )
        })?;
        if low_threshold > capacity || high_threshold > capacity {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DVR thresholdはbuffer sizeを超えてはなりません",
            ));
        }
        let supported_mask = match request.kind {
            DvrConfigureKind::Record => Self::supported_record_status_mask(),
            DvrConfigureKind::Playback => Self::supported_playback_status_mask(),
        };
        if (request.status_mask & !supported_mask) != 0 {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DVR status maskに未対応bitが含まれています",
            ));
        }
        Ok((low_threshold, high_threshold))
    }

    #[cfg(test)]
    pub(crate) fn transact_allocate_demux_runtime(
        &mut self,
    ) -> Result<crate::registry::DemuxRegistryEntry, RegistryCommitError> {
        self.registry.allocate_demux()
    }

    pub(crate) fn transact_allocate_demux_runtime_for_public_id(
        &mut self,
        id: i32,
    ) -> Result<crate::registry::DemuxRegistryEntry, RegistryCommitError> {
        let entry = crate::registry::DemuxRegistryEntry {
            id: DemuxRuntimeId(id),
        };
        self.registry.register_demux(entry.clone())?;
        Ok(entry)
    }

    pub(crate) fn transact_unregister_demux_runtime(
        &mut self,
        id: i32,
    ) -> Result<Option<crate::registry::DemuxRegistryEntry>, HalError> {
        self.descrambler_session_cleanup_txn()
            .cleanup_for_demux_owner_loss(id)?;
        self.registry.unregister_demux(DemuxRuntimeId(id))
    }

    pub(crate) fn transact_allocate_filter_runtime(
        &mut self,
        owner_demux_id: i32,
    ) -> Result<crate::registry::FilterRegistryEntry, RegistryCommitError> {
        self.registry.allocate_filter(owner_demux_id)
    }

    pub(crate) fn transact_unregister_filter_runtime(
        &mut self,
        id: i32,
    ) -> Result<Option<crate::registry::FilterRegistryEntry>, HalError> {
        let entry = self.registry.filter(FilterRuntimeId(id)).cloned();
        let Some(entry_ref) = entry.as_ref() else {
            return Ok(None);
        };
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(entry_ref.owner_demux_id))
        else {
            return Err(HalError::cleanup_failed(
                "filter runtime登録解除時のowner後片付け",
                format!("filter登録解除中にowner demux runtimeが見つかりません: filter ID={id} owner demux ID={}", entry_ref.owner_demux_id),
            ));
        };
        let open_type = demux_runtime
            .filter_snapshot(id)
            .map(|snapshot| snapshot.open_type)
            .map_err(Self::map_filter_runtime_error)?;
        let last_reference_ended = self
            .object_table
            .active_entry_for_runtime(
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
                maleicacid_tuner_hal2_resource_ledger::LedgerId(i64::from(id)),
            )
            .is_some_and(|entry| entry.last_reference_ended);
        let release_only_backing = match demux_runtime.take_filter_av_backing_for_release_only(id) {
            Ok(backing) => backing,
            Err(error) => {
                let refusal = Self::map_filter_runtime_error(error.clone());
                return Err(self.record_child_unregister_failure(
                    entry_ref.owner_demux_id,
                    DemuxUnregisterTarget::Filter(FilterRuntimeId(id)),
                    error,
                    refusal,
                ));
            }
        };
        if let Err(error) = demux_runtime.remove_filter_from_typed_request(
            maleicacid_tuner_hal2_demux::FilterRuntimeOperationRequest::new(id),
        ) {
            if let ReleaseOnlyFilterAvRetention::Retained(backing) = release_only_backing {
                if let Err(backing) =
                    demux_runtime.restore_filter_av_backing_after_failed_remove(backing)
                {
                    // 後片付け失敗時も元gate付きの割当てを失わない。
                    self.release_only_filter_av_backings.insert(id, *backing);
                    self.release_only_filter_types.insert(id, open_type);
                }
            }
            let error =
                error.with_isolation_result(demux_runtime.quarantine_runtime_from_typed_request(
                    maleicacid_tuner_hal2_demux::DemuxRuntimeQuarantineRequest::new(),
                ));
            let refusal = HalError::cleanup_failed(
                "filter runtime登録解除時のowner後片付け",
                format!("登録解除中にdemux runtimeがfilter削除を拒否しました: filter ID={id} owner demux ID={}", entry_ref.owner_demux_id),
            );
            return Err(self.record_child_unregister_failure(
                entry_ref.owner_demux_id,
                DemuxUnregisterTarget::Filter(FilterRuntimeId(id)),
                error,
                refusal,
            ));
        }
        let removed = self.registry.unregister_filter(FilterRuntimeId(id));
        if let ReleaseOnlyFilterAvRetention::Retained(backing) = release_only_backing {
            if last_reference_ended || backing.release_is_complete() {
                // 最終参照終了または解放完了が確定した保有物だけを破棄する。
                drop(backing);
            } else {
                self.release_only_filter_av_backings.insert(id, backing);
                self.release_only_filter_types.insert(id, open_type);
            }
        }
        if removed.is_some() {
            self.capacity_ledger.release_filter(id)?;
        }
        Ok(removed)
    }

    fn record_child_unregister_failure(
        &mut self,
        demux_id: i32,
        target: DemuxUnregisterTarget,
        runtime_error: DemuxRuntimeError,
        refusal: HalError,
    ) -> HalError {
        // 後片付けは公開上の削除拒否を維持し、内部の実際の失敗対象・種別を記録する。
        // 汚染等の型付き障害は既存の変換入口を使い、実在した隔離失敗だけを合成する。
        let error = match runtime_error.kind {
            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
            | DemuxRuntimeErrorKind::QueueRuntimeFailureWithRollback { .. }
            | DemuxRuntimeErrorKind::FmqDeliveryFailed(_)
            | DemuxRuntimeErrorKind::FmqDeliveryRollbackFailed { .. } => {
                super::demux_runtime_error_to_hal(runtime_error.clone())
            }
            _ => super::demux_error::attach_demux_isolation_error(refusal, runtime_error.clone()),
        };
        let diagnostic_id = self.allocate_demux_transaction_diagnostic_id();
        self.record_demux_transaction_diagnostic(
            DemuxTransactionDiagnosticRecord::ChildUnregister {
                diagnostic_id,
                demux_id,
                target,
                runtime_error,
                error: error.clone(),
            },
        );
        error
    }

    pub(crate) fn transact_register_demux_filter_runtime(
        &mut self,
        owner_demux_id: i32,
        filter_id: i32,
        request: &OpenFilterRequest,
    ) -> Result<(), HalError> {
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "owner demux runtimeが見つかりません",
            ));
        };
        demux_runtime
            .register_filter_from_typed_request(
                maleicacid_tuner_hal2_demux::FilterRuntimeRegistrationRequest::new(
                    filter_id,
                    request,
                    self.capability_snapshot
                        .filter_pending_event_capacity_per_filter,
                ),
            )
            .map_err(|_| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "filter runtimeの登録に失敗しました",
                )
            })
    }

    pub(crate) fn map_filter_runtime_error(error: DemuxRuntimeError) -> HalError {
        let primary = match error.kind {
            DemuxRuntimeErrorKind::FilterMissing => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "filter runtimeが見つかりません",
            ),
            DemuxRuntimeErrorKind::SourceLifecycle
            | DemuxRuntimeErrorKind::SinkLifecycle
            | DemuxRuntimeErrorKind::InvalidState => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "filter lifecycleが要求された操作に対して不正です",
            ),
            DemuxRuntimeErrorKind::InvalidSourceSubtype
            | DemuxRuntimeErrorKind::InvalidSinkSubtype => {
                HalError::Unsupported("filter subtypeは要求された操作に未対応です")
            }
            DemuxRuntimeErrorKind::UnsupportedDvrOperation => {
                HalError::Unsupported("このDVR種別ではDVR操作を利用できません")
            }
            DemuxRuntimeErrorKind::PidMismatch => HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "filter PIDが要求された操作と一致しません",
            ),
            DemuxRuntimeErrorKind::SelfReference => HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "filterは自身をdata sourceにできません",
            ),
            DemuxRuntimeErrorKind::GenerationExhausted => HalError::internal(
                HalInternalKind::InvariantViolation,
                "filterの世代を発行できません",
            ),
            DemuxRuntimeErrorKind::SourceBoundaryRollbackFailed => HalError::cleanup_failed(
                "filter source boundaryを巻き戻せません",
                "source boundaryの巻き戻し失敗後、demux runtimeを隔離しました",
            ),
            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
            | DemuxRuntimeErrorKind::QueueRuntimeFailureWithRollback { .. }
            | DemuxRuntimeErrorKind::CallbackProjectionAvCleanupFailed { .. }
            | DemuxRuntimeErrorKind::AvBackingFailure
            | DemuxRuntimeErrorKind::FmqDeliveryFailed(_)
            | DemuxRuntimeErrorKind::FmqDeliveryRollbackFailed { .. } => {
                super::demux_runtime_error_to_hal(error.primary_error())
            }
            DemuxRuntimeErrorKind::PipelineFailed
            | DemuxRuntimeErrorKind::RelationCommitUnknown
            | DemuxRuntimeErrorKind::DvrMissing
            | DemuxRuntimeErrorKind::InvalidDvrFilter
            | DemuxRuntimeErrorKind::QueueMissing
            | DemuxRuntimeErrorKind::QueueRuntimeFailure
            | DemuxRuntimeErrorKind::QueueCapacityExceeded => HalError::internal(
                HalInternalKind::InvariantViolation,
                "filter runtime pipeline操作に失敗しました",
            ),
        };
        super::demux_error::attach_demux_isolation_error(primary, error)
    }

    fn owner_demux_id_for_filter(&self, filter_id: i32) -> Result<i32, HalError> {
        self.registry
            .filter(FilterRuntimeId(filter_id))
            .map(|entry| entry.owner_demux_id)
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "filter registry項目が見つかりません",
                )
            })
    }

    pub(crate) fn transact_configure_filter_runtime_request(
        &mut self,
        filter_id: i32,
        config: FilterConfig,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_filter(filter_id)?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        let (report, result) = demux_runtime.configure_filter_runtime_with_typed_request(
            maleicacid_tuner_hal2_demux::FilterRuntimeConfigureRequest::new(filter_id, config),
        );
        match result {
            Ok(_) => Ok(()),
            Err(error) => {
                let primary = Self::map_filter_runtime_error(error);
                let diagnostic_id = self.allocate_demux_transaction_diagnostic_id();
                self.record_demux_transaction_diagnostic(
                    DemuxTransactionDiagnosticRecord::filter_configure(
                        diagnostic_id,
                        owner_demux_id,
                        filter_id,
                        report.clone(),
                        primary.clone(),
                    ),
                );
                match report.outcome() {
                    Some(maleicacid_tuner_hal2_demux::FilterConfigureOutcome::Quarantined {
                        ..
                    }) => Err(primary),
                    Some(
                        maleicacid_tuner_hal2_demux::FilterConfigureOutcome::QuarantinedBeforeCommit {
                            cleanup_error: Some(cleanup),
                            ..
                        },
                    ) => Err(compose_primary_cleanup_failure(
                        "filter設定の事前検査と隔離後片付けの両方に失敗しました",
                        primary,
                        Self::map_filter_runtime_error(cleanup),
                    )),
                    Some(
                        maleicacid_tuner_hal2_demux::FilterConfigureOutcome::QuarantinedBeforeCommit {
                            cleanup_error: None,
                            ..
                        },
                    ) => Err(primary),
                    _ => Err(attach_diagnostic_detail_to_public_error(
                        primary,
                        format_filter_configure_report(diagnostic_id, &report),
                    )),
                }
            }
        }
    }

    pub(crate) fn transact_start_filter_runtime(&mut self, filter_id: i32) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_filter(filter_id)?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        demux_runtime
            .start_filter_runtime_from_typed_request(
                maleicacid_tuner_hal2_demux::FilterRuntimeOperationRequest::new(filter_id),
            )
            .map_err(Self::map_filter_runtime_error)
    }

    pub(crate) fn transact_stop_filter_runtime(&mut self, filter_id: i32) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_filter(filter_id)?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        let (report, result) = demux_runtime.stop_filter_runtime_with_typed_request(
            maleicacid_tuner_hal2_demux::FilterRuntimeOperationRequest::new(filter_id),
        );
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                let primary = Self::map_filter_runtime_error(error);
                let diagnostic_id = self.allocate_demux_transaction_diagnostic_id();
                self.record_demux_transaction_diagnostic(
                    DemuxTransactionDiagnosticRecord::filter_runtime_operation(
                        diagnostic_id,
                        owner_demux_id,
                        filter_id,
                        report.clone(),
                        primary.clone(),
                    ),
                );
                Err(attach_diagnostic_detail_to_public_error(
                    primary,
                    format_filter_runtime_operation_report(diagnostic_id, &report),
                ))
            }
        }
    }

    pub(crate) fn transact_export_filter_av_shared_handle(
        &mut self,
        filter_id: i32,
    ) -> Result<maleicacid_tuner_hal2_demux::AvSharedHandleExport, HalError> {
        let owner_demux_id = self.owner_demux_id_for_filter(filter_id)?;
        let demux = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "owner demux runtimeが見つかりません",
                )
            })?;
        demux
            .export_filter_av_shared_handle_from_typed_request(
                maleicacid_tuner_hal2_demux::FilterRuntimeOperationRequest::new(filter_id),
            )
            .map_err(Self::map_filter_runtime_error)
    }

    pub(crate) fn transact_release_filter_av_handle(
        &mut self,
        filter_id: i32,
        descriptor: maleicacid_tuner_hal2_demux::AvHandleReleaseDescriptor,
        av_data_id: i64,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_filter(filter_id)?;
        let demux = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "owner demux runtimeが見つかりません",
                )
            })?;
        let outcome = demux
            .release_filter_av_handle_from_typed_request(
                maleicacid_tuner_hal2_demux::FilterAvHandleReleaseRequest::new(
                    filter_id, descriptor, av_data_id,
                ),
            )
            .map_err(Self::map_filter_runtime_error)?;
        #[cfg(target_os = "android")]
        if matches!(
            outcome,
            maleicacid_tuner_hal2_demux::AvHandleReleaseOutcome::AllocationReleased { .. }
        ) {
            if let Some(snapshot) = demux.av_flow_diagnostic_snapshot(filter_id) {
                // 枯渇を一度観測した後の解放だけを間引いて記録する。
                // 頻繁なAVデータ処理でlogcatを過剰に出力しない。
                if snapshot.allocation_failures > 0 && snapshot.released.is_power_of_two() {
                    log::warn!(
                        "HAL_AV_FLOW kind=allocation_released demux={} generation={} filter={} shortage={} delivered={} released={} discarded={} event_local={} active_bytes={}",
                        owner_demux_id,
                        demux.generation(),
                        filter_id,
                        snapshot.allocation_failures,
                        snapshot.delivered,
                        snapshot.released,
                        snapshot.discarded_undelivered,
                        snapshot.active_event_local,
                        snapshot.active_bytes,
                    );
                }
            }
        }
        Self::map_av_handle_release_outcome(outcome)
    }

    fn map_av_handle_release_outcome(
        outcome: maleicacid_tuner_hal2_demux::AvHandleReleaseOutcome,
    ) -> Result<(), HalError> {
        use maleicacid_tuner_hal2_demux::AvHandleReleaseOutcome;
        match outcome {
            AvHandleReleaseOutcome::EmptyHandleAccepted
            | AvHandleReleaseOutcome::EventLocalHandleReleased { .. }
            | AvHandleReleaseOutcome::EventLocalHandleAlreadyReleased { .. }
            | AvHandleReleaseOutcome::AllocationReleased { .. } => Ok(()),
            AvHandleReleaseOutcome::InvalidDataId
            | AvHandleReleaseOutcome::InvalidHandleForAllocationRelease
            | AvHandleReleaseOutcome::UnknownDataId => Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "AV handle解放入力が不正です",
            )),
            AvHandleReleaseOutcome::RegistryFailure => Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "AV allocation registryで安全に解放を分類できません",
            )),
        }
    }

    fn filter_id_for_av_handle_release_lifecycle(
        &self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
    ) -> Result<i32, HalError> {
        let entry = self.object_table.entry(object_id).ok_or_else(|| {
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "filter AIDL objectが見つかりません",
            )
        })?;
        if entry.generation != generation
            || entry.object_kind != maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter
        {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "filter AIDL objectの識別情報が解放要求と一致しません",
            ));
        }
        if entry.lifecycle == crate::RuntimeObjectLifecycle::Quarantined {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "隔離済みfilterのAV解放は内部後片付けからのみ受け付けます",
            ));
        }
        i32::try_from(entry.ledger_id.0).map_err(|_| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "filter runtime IDがi32の範囲外です",
            )
        })
    }

    pub fn preflight_filter_av_handle_release_for_any_lifecycle(
        &self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
    ) -> Result<(), HalError> {
        self.filter_id_for_av_handle_release_lifecycle(object_id, generation)
            .map(|_| ())
    }

    pub fn release_filter_av_handle_for_any_lifecycle(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        descriptor: maleicacid_tuner_hal2_demux::AvHandleReleaseDescriptor,
        av_data_id: i64,
    ) -> Result<(), HalError> {
        if av_data_id < 0 {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "AV data IDは負数にできません",
            ));
        }
        let filter_id = self.filter_id_for_av_handle_release_lifecycle(object_id, generation)?;
        self.release_filter_av_allocation(filter_id, descriptor, av_data_id)
    }

    /// 未配送通知を全件精算し、先頭の主因と実際のAV回収副因を保持する。
    pub fn discard_undelivered_filter_media_batch(
        &mut self,
        snapshots: &[crate::FilterEventDeliverySnapshot],
    ) -> Result<(), HalError> {
        let mut failure = None;
        for snapshot in snapshots {
            super::collect_filter_callback_av_recovery_result(
                self.discard_undelivered_filter_media(snapshot),
                &mut failure,
            );
        }
        failure.map_or(Ok(()), Err)
    }

    pub fn discard_undelivered_filter_media(
        &mut self,
        snapshot: &crate::FilterEventDeliverySnapshot,
    ) -> Result<(), HalError> {
        self.discard_undelivered_filter_media_after_validation(snapshot, Ok(()))
    }

    pub(super) fn discard_undelivered_filter_media_after_validation(
        &mut self,
        snapshot: &crate::FilterEventDeliverySnapshot,
        prior_validation: Result<(), HalError>,
    ) -> Result<(), HalError> {
        if !matches!(snapshot.event(), crate::FilterEventDelivery::Media(_)) {
            return prior_validation;
        }
        // 数値IDが一致しても別登録簿の票は回収権限にならない。
        if let Err(error) = self.validate_callback_snapshot_origin(snapshot) {
            return prior_validation.and(Err(error));
        }
        let entry = self
            .object_table
            .entry(snapshot.object_id())
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "未配送AVのobjectがありません",
                )
            })
            .and_then(|entry| {
                if entry.generation != snapshot.generation()
                    || entry.object_kind
                        != maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter
                    || entry.ledger_id.0 != i64::from(snapshot.filter_id())
                {
                    return Err(HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "未配送AVの所有者が一致しません",
                    ));
                }
                Ok(entry)
            });
        if let Some(order) = snapshot.callback_order() {
            // public登録情報の成否とは独立に、実際の発行gateからのみ未配送Mediaを回収する。
            if let Some(issuer) = self.issuing_filter_callback_demux(order) {
                let validation = prior_validation.and(entry.map(|_| ())).and_then(|()| {
                    if let Some(registered) =
                        self.registry.filter(FilterRuntimeId(snapshot.filter_id()))
                    {
                        if self
                            .registry
                            .demux_runtime(DemuxRuntimeId(registered.owner_demux_id))
                            .is_none()
                        {
                            return Err(HalError::invalid_state(
                                HalInvalidStateKind::InvalidLifecycle,
                                "owner demux runtimeが見つかりません",
                            ));
                        }
                    }
                    Ok(())
                });
                let cleanup = self
                    .registry
                    .demux_runtime_mut(issuer)
                    .ok_or_else(|| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "照合した未配送AVの発行demuxがありません",
                        )
                    })
                    .and_then(|demux| {
                        demux
                            .discard_owned_undelivered_media(order)
                            .map_err(super::demux_runtime_error_to_hal)
                    });
                // 同一票の登録簿不整合と実割当て回収失敗は別の失敗として保持する。
                return match validation {
                    Ok(()) => cleanup,
                    Err(primary) => fail_after_cleanup(
                        "未配送AVの所有者照合と実割当て回収がともに失敗しました",
                        primary,
                        cleanup,
                    ),
                };
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => return prior_validation.and(Err(error)),
            };
            // gate退役後は同じservice・object世代の解放専用backingだけを対象とする。
            // 現行登録先への数値IDによる解放は行わない。
            let filter_id = snapshot.filter_id();
            if entry.last_reference_ended
                && self.registry.filter(FilterRuntimeId(filter_id)).is_none()
            {
                return prior_validation;
            }
            if let Some(backing) = self.release_only_filter_av_backings.get_mut(&filter_id) {
                let cleanup = backing
                    .discard_owned_undelivered_media(order)
                    .map_err(super::demux_runtime_error_to_hal);
                if cleanup.is_ok() && backing.release_is_complete() {
                    drop(self.release_only_filter_av_backings.remove(&filter_id));
                    self.release_only_filter_types.remove(&filter_id);
                }
                return match prior_validation {
                    Ok(()) => cleanup,
                    Err(primary) => fail_after_cleanup(
                        "未配送AVの所有者照合と解放専用backing回収がともに失敗しました",
                        primary,
                        cleanup,
                    ),
                };
            }
            if let Some(registered) = self.registry.filter(FilterRuntimeId(filter_id)) {
                if self
                    .registry
                    .demux_runtime(DemuxRuntimeId(registered.owner_demux_id))
                    .is_none()
                {
                    return prior_validation.and(Err(HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "owner demux runtimeが見つかりません",
                    )));
                }
            }
            return prior_validation;
        }
        // 実順序票を持たない数値解放はAIDL試験専用fixtureからだけ到達可能。
        #[cfg(feature = "aidl-service-test-support")]
        if let super::FilterCallbackSnapshotDelivery::Fixture(crate::FilterEventDelivery::Media(
            event,
        )) = &snapshot.delivery
        {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => return prior_validation.and(Err(error)),
            };
            if entry.last_reference_ended
                && self
                    .registry
                    .filter(FilterRuntimeId(snapshot.filter_id()))
                    .is_none()
            {
                return prior_validation;
            }
            let cleanup = self.release_filter_av_allocation(
                snapshot.filter_id(),
                maleicacid_tuner_hal2_demux::AvHandleReleaseDescriptor::Empty,
                event.data_id.0,
            );
            return match prior_validation {
                Ok(()) => cleanup,
                Err(primary) => fail_after_cleanup(
                    "未配送AVの所有者照合と試験用割当て回収がともに失敗しました",
                    primary,
                    cleanup,
                ),
            };
        }
        prior_validation.and(Err(HalError::internal(
            HalInternalKind::InvariantViolation,
            "未配送Mediaにcallback順序票がありません",
        )))
    }

    fn release_filter_av_allocation(
        &mut self,
        filter_id: i32,
        descriptor: maleicacid_tuner_hal2_demux::AvHandleReleaseDescriptor,
        av_data_id: i64,
    ) -> Result<(), HalError> {
        if self.registry.filter(FilterRuntimeId(filter_id)).is_some() {
            return self.transact_release_filter_av_handle(filter_id, descriptor, av_data_id);
        }
        self.release_filter_av_after_close(filter_id, descriptor, av_data_id)
    }

    fn release_filter_av_after_close(
        &mut self,
        filter_id: i32,
        descriptor: maleicacid_tuner_hal2_demux::AvHandleReleaseDescriptor,
        av_data_id: i64,
    ) -> Result<(), HalError> {
        let data_id = maleicacid_tuner_hal2_demux::AvDataId(av_data_id);
        let Some(backing) = self.release_only_filter_av_backings.get_mut(&filter_id) else {
            return if av_data_id == 0
                && descriptor == maleicacid_tuner_hal2_demux::AvHandleReleaseDescriptor::Empty
            {
                Ok(())
            } else {
                Err(HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "AV handle解放要求が保持中の割当てと一致しません",
                ))
            };
        };
        let outcome = backing.apply_release_after_close(descriptor, data_id);
        let complete = backing.release_is_complete();
        Self::map_av_handle_release_outcome(outcome)?;
        if complete {
            drop(self.release_only_filter_av_backings.remove(&filter_id));
            self.release_only_filter_types.remove(&filter_id);
        }
        Ok(())
    }

    pub fn finalize_filter_av_release_state_after_last_reference(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
    ) -> Result<(), HalError> {
        let entry = self.object_table.entry(object_id).ok_or_else(|| {
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "最終AV解放状態の後片付けでfilter AIDL objectが見つかりません",
            )
        })?;
        if entry.generation != generation
            || entry.object_kind != maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter
        {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "最終AV解放状態の後片付け前にfilter AIDL objectの識別情報が変化しました",
            ));
        }
        let terminal = entry.lifecycle.is_terminal();
        let ledger_id = entry.ledger_id;
        self.object_table
            .mark_last_reference_ended(object_id, generation)
            .map_err(object_table_error_to_hal)?;
        let filter_id = i32::try_from(ledger_id.0).map_err(|_| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "最終AV後片付け中にfilter runtime IDがi32の範囲外です",
            )
        })?;
        if self.registry.filter(FilterRuntimeId(filter_id)).is_some() {
            if !terminal {
                // 登録解除前なら正本objectに記録した終了通知を後続cleanupへ渡す。
                return Ok(());
            }
            return Err(HalError::cleanup_failed(
                "最終filter AV解放状態の後片付け",
                "終了処理後もfilter runtimeが登録されています",
            ));
        }

        let backing = self.release_only_filter_av_backings.remove(&filter_id);
        let open_type = self.release_only_filter_types.remove(&filter_id);
        if backing.is_some() != open_type.is_some() {
            drop(backing);
            return Err(HalError::internal(
                HalInternalKind::InvariantViolation,
                "解放専用AV backing/type lifetime registryに不整合があります",
            ));
        }
        drop(backing);
        Ok(())
    }

    pub(crate) fn transact_mark_filter_callback_unhealthy(
        &mut self,
        filter_id: i32,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_filter(filter_id)?;
        let demux = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "owner demux runtimeが見つかりません",
                )
            })?;
        demux
            .mark_filter_callback_unhealthy_from_typed_request(
                maleicacid_tuner_hal2_demux::FilterRuntimeOperationRequest::new(filter_id),
            )
            .map_err(Self::map_filter_runtime_error)
    }

    pub(crate) fn transact_configure_filter_av_stream_type_request(
        &mut self,
        filter_id: i32,
        request: FilterAvStreamTypeRequest,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_filter(filter_id)?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        let snapshot = demux_runtime
            .filter_snapshot(filter_id)
            .map_err(Self::map_filter_runtime_error)?;
        match snapshot.state {
            FilterRuntimeState::Open
            | FilterRuntimeState::Configured
            | FilterRuntimeState::Stopped => {}
            FilterRuntimeState::Started => {
                return Err(HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "filter起動中はAV stream typeを変更できません",
                ));
            }
            FilterRuntimeState::Closing
            | FilterRuntimeState::CleanupFailed
            | FilterRuntimeState::Closed
            | FilterRuntimeState::Failed => {
                return Err(HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "filterは稼働中ではありません",
                ));
            }
        }
        let expected_kind = match snapshot.open_type {
            FilterOpenType::TsAudio => AvStreamKind::Audio,
            FilterOpenType::TsVideo => AvStreamKind::Video,
            _ => {
                return Err(HalError::Unsupported(
                    "configureAvStreamTypeはAV filterでのみ利用できます",
                ));
            }
        };
        let requested_kind = match request.kind {
            FilterAvStreamKind::Audio => AvStreamKind::Audio,
            FilterAvStreamKind::Video => AvStreamKind::Video,
        };
        if requested_kind != expected_kind {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::UnsupportedStreamSelector,
                "AV stream type種別はfilter open subtypeと一致する必要があります",
            ));
        }
        demux_runtime
            .configure_filter_av_stream_type_from_typed_request(
                maleicacid_tuner_hal2_demux::FilterAvStreamTypeRuntimeRequest::new(
                    filter_id,
                    AvStreamTypeConfig {
                        kind: requested_kind,
                        stream_type: request.stream_type,
                    },
                ),
            )
            .map_err(Self::map_filter_runtime_error)
    }

    pub(crate) fn transact_set_filter_delay_hint_request(
        &mut self,
        filter_id: i32,
        request: FilterDelayHintRequest,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_filter(filter_id)?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        let snapshot = demux_runtime
            .filter_snapshot(filter_id)
            .map_err(Self::map_filter_runtime_error)?;
        if snapshot.state.is_closed_or_failed() {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "filterは稼働中ではありません",
            ));
        }
        if matches!(
            snapshot.open_type,
            FilterOpenType::TsAudio | FilterOpenType::TsVideo
        ) {
            return Err(HalError::Unsupported(
                "FilterDelayHintはmedia filterで利用できません",
            ));
        }
        let hint = match request.kind {
            FilterDelayHintKind::TimeDelayMs => {
                FilterDelayHint::TimeDelayMs(u64::try_from(request.value).map_err(|_| {
                    HalError::invalid_argument(
                        HalInvalidArgumentKind::NumericRange,
                        "filter delay hint値は0以上である必要があります",
                    )
                })?)
            }
            FilterDelayHintKind::DataSizeDelayBytes => FilterDelayHint::DataSizeDelayBytes(
                usize::try_from(request.value).map_err(|_| {
                    HalError::invalid_argument(
                        HalInvalidArgumentKind::NumericRange,
                        "filter delay hint値が大きすぎます",
                    )
                })?,
            ),
        };
        demux_runtime
            .set_filter_delay_hint_from_typed_request(
                maleicacid_tuner_hal2_demux::FilterDelayHintRuntimeRequest::new(filter_id, hint),
            )
            .map_err(Self::map_filter_runtime_error)
    }

    pub(crate) fn transact_set_filter_data_source_non_null(
        &mut self,
        demux_id: i32,
        sink_filter_id: i32,
        source_filter_id: i32,
    ) -> Result<PipelineResetReport, HalError> {
        let sink_entry = self
            .registry
            .filter(FilterRuntimeId(sink_filter_id))
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "sink filter registry項目が見つかりません",
                )
            })?;
        let source_entry = self
            .registry
            .filter(FilterRuntimeId(source_filter_id))
            .ok_or_else(|| {
                HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "source filter registry項目が見つかりません",
                )
            })?;
        if sink_entry.owner_demux_id != demux_id || source_entry.owner_demux_id != demux_id {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "source filterのowner demuxが一致しません",
            ));
        }
        let Some(demux_runtime) = self.registry.demux_runtime_mut(DemuxRuntimeId(demux_id)) else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        let (report, result) = demux_runtime.set_filter_source_non_null_from_typed_request(
            maleicacid_tuner_hal2_demux::FilterSourceConnectRequest::new(
                sink_filter_id,
                source_filter_id,
            ),
        );
        match result {
            Ok(reset_report) => Ok(reset_report),
            Err(err) => {
                let diagnostic_id = self.allocate_demux_transaction_diagnostic_id();
                let hal_error = match err.kind {
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::FilterMissing => {
                        HalError::invalid_argument(HalInvalidArgumentKind::NumericRange, format!("sourceまたはsink filter runtimeが見つかりません; {}", format_source_boundary_report(diagnostic_id, &report)))
                    }
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SourceLifecycle
                    | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SinkLifecycle
                    | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::InvalidState => {
                        HalError::invalid_state(HalInvalidStateKind::InvalidLifecycle, format!("sourceまたはsink filter lifecycleが不正です; {}", format_source_boundary_report(diagnostic_id, &report)))
                    }
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::InvalidSourceSubtype
                    | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::InvalidSinkSubtype => {
                        HalError::unsupported_detail(
                            "sourceまたはsink filter subtypeは未対応です",
                            format_source_boundary_report(diagnostic_id, &report),
                        )
                    }
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::PidMismatch => {
                        HalError::invalid_argument(HalInvalidArgumentKind::NumericRange, format!("sourceとsink filterのPIDが一致しません; {}", format_source_boundary_report(diagnostic_id, &report)))
                    }
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SelfReference => {
                        HalError::invalid_argument(
                            HalInvalidArgumentKind::NumericRange,
                            format!(
                                "filterは自身をdata sourceにできません; {}",
                                format_source_boundary_report(diagnostic_id, &report)
                            ),
                        )
                    }
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                    | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::AvBackingFailure => {
                        super::demux_runtime_error_to_hal(err.primary_error())
                    }
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SourceBoundaryRollbackFailed => {
                        HalError::cleanup_failed("filter source boundaryを巻き戻せません", format_source_boundary_report(diagnostic_id, &report))
                    }
                    _ => HalError::internal(maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation, format_source_boundary_report(diagnostic_id, &report)),
                };
                let hal_error = super::demux_error::attach_demux_isolation_error(hal_error, err);
                self.record_demux_transaction_diagnostic(
                    DemuxTransactionDiagnosticRecord::source_boundary(
                        diagnostic_id,
                        demux_id,
                        report,
                        hal_error.clone(),
                    ),
                );
                Err(hal_error)
            }
        }
    }

    pub(crate) fn transact_disconnect_filter_data_source(
        &mut self,
        demux_id: i32,
        sink_filter_id: i32,
    ) -> Result<(), HalError> {
        let sink_entry = self
            .registry
            .filter(FilterRuntimeId(sink_filter_id))
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "sink filter registry項目が見つかりません",
                )
            })?;
        if sink_entry.owner_demux_id != demux_id {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "sink filterのowner demuxが一致しません",
            ));
        }
        let Some(demux_runtime) = self.registry.demux_runtime_mut(DemuxRuntimeId(demux_id)) else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        let (report, result) = demux_runtime.disconnect_filter_source_from_typed_request(
            maleicacid_tuner_hal2_demux::FilterSourceDisconnectRequest::new(sink_filter_id),
        );
        match result {
            Ok(()) => Ok(()),
            Err(err) => {
                let diagnostic_id = self.allocate_demux_transaction_diagnostic_id();
                let hal_error = match err.kind {
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::FilterMissing => {
                        HalError::invalid_argument(
                            HalInvalidArgumentKind::NumericRange,
                            format!("sink filter runtimeが見つかりません; {}", format_source_boundary_report(diagnostic_id, &report)),
                        )
                    }
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SinkLifecycle
                    | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::InvalidState => {
                        HalError::invalid_state(
                            HalInvalidStateKind::InvalidLifecycle,
                            format!(
                                "sink filter lifecycleが不正です; {}",
                                format_source_boundary_report(diagnostic_id, &report)
                            ),
                        )
                    }
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
                    | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::AvBackingFailure => {
                        super::demux_runtime_error_to_hal(err.primary_error())
                    }
                    maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SourceBoundaryRollbackFailed => {
                        HalError::cleanup_failed("filter source boundaryを巻き戻せません", format_source_boundary_report(diagnostic_id, &report))
                    }
                    _ => HalError::internal(
                        maleicacid_tuner_hal2_common::HalInternalKind::InvariantViolation,
                        format_source_boundary_report(diagnostic_id, &report),
                    ),
                };
                let hal_error = super::demux_error::attach_demux_isolation_error(hal_error, err);
                self.record_demux_transaction_diagnostic(
                    DemuxTransactionDiagnosticRecord::source_boundary(
                        diagnostic_id,
                        demux_id,
                        report,
                        hal_error.clone(),
                    ),
                );
                Err(hal_error)
            }
        }
    }

    pub(crate) fn transact_allocate_dvr_runtime(
        &mut self,
        owner_demux_id: i32,
    ) -> Result<crate::registry::DvrRegistryEntry, RegistryCommitError> {
        self.registry.allocate_dvr(owner_demux_id)
    }

    pub(crate) fn transact_unregister_dvr_runtime(
        &mut self,
        id: i32,
    ) -> Result<Option<crate::registry::DvrRegistryEntry>, HalError> {
        let entry = self.registry.dvr(DvrRuntimeId(id)).cloned();
        let Some(entry_ref) = entry.as_ref() else {
            return Ok(None);
        };
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(entry_ref.owner_demux_id))
        else {
            return Err(HalError::cleanup_failed(
                "DVR runtime登録解除時のowner後片付け",
                format!("DVR登録解除中にowner demux runtimeが見つかりません: DVR ID={id} owner demux ID={}", entry_ref.owner_demux_id),
            ));
        };
        let dropped_bytes = self
            .playback_consume_txns
            .get_mut(&id)
            .map(|txn| txn.discard_for_boundary())
            .unwrap_or(0);
        let mut cleanup_failures = FirstErrorCollector::new();
        if dropped_bytes > 0 {
            cleanup_failures.push_result(
                demux_runtime
                    .note_playback_consume_boundary_discard(id, dropped_bytes)
                    .map_err(Self::map_dvr_runtime_error),
            );
            eprintln!(
                "maleicacid-tuner-hal2-dvr-playback-diagnostic: dvr_id={} boundary=close dropped_bytes={}",
                id, dropped_bytes,
            );
        }
        if let Err(error) = demux_runtime.remove_dvr_from_typed_request(
            maleicacid_tuner_hal2_demux::DvrRuntimeOperationRequest::new(id),
        ) {
            let error =
                error.with_isolation_result(demux_runtime.quarantine_runtime_from_typed_request(
                    maleicacid_tuner_hal2_demux::DemuxRuntimeQuarantineRequest::new(),
                ));
            let refusal = HalError::cleanup_failed(
                "DVR runtime登録解除時のowner後片付け",
                format!("登録解除中にdemux runtimeがDVR削除を拒否しました: DVR ID={id} owner demux ID={}", entry_ref.owner_demux_id),
            );
            let primary = self.record_child_unregister_failure(
                entry_ref.owner_demux_id,
                DemuxUnregisterTarget::Dvr(DvrRuntimeId(id)),
                error,
                refusal,
            );
            return match cleanup_failures.into_result() {
                Ok(()) => Err(primary),
                Err(cleanup) => Err(compose_primary_cleanup_failure(
                    "DVR runtime登録解除時の再生記録に失敗しました",
                    primary,
                    cleanup,
                )),
            };
        }
        let removed = self.registry.unregister_dvr(DvrRuntimeId(id));
        if removed.is_some() {
            cleanup_failures.push_result(self.capacity_ledger.release_dvr(id));
            self.playback_consume_txns.remove(&id);
        }
        match cleanup_failures.into_result() {
            Ok(()) => Ok(removed),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn transact_register_demux_dvr_runtime(
        &mut self,
        owner_demux_id: i32,
        dvr_id: i32,
        request: &OpenDvrRequest,
        callback_present: bool,
    ) -> Result<(), HalError> {
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "owner demux runtimeが見つかりません",
            ));
        };
        let kind = match request.kind {
            DvrOpenKind::Record => DvrKind::Record,
            DvrOpenKind::Playback => DvrKind::Playback,
        };
        demux_runtime
            .register_dvr_from_typed_request(
                maleicacid_tuner_hal2_demux::DvrRuntimeRegistrationRequest::new(
                    dvr_id,
                    kind,
                    request.buffer_size,
                    callback_present,
                ),
            )
            .map_err(|_| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "DVR runtimeの登録に失敗しました",
                )
            })
    }

    fn owner_demux_id_for_dvr(&self, dvr_id: DvrRuntimeId) -> Result<i32, HalError> {
        self.registry
            .dvr(dvr_id)
            .map(|entry| entry.owner_demux_id)
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "DVR registry項目が見つかりません",
                )
            })
    }

    fn owner_demux_id_for_dvr_filter_relation(
        &self,
        dvr_id: DvrRuntimeId,
        filter_id: FilterRuntimeId,
    ) -> Result<i32, HalError> {
        let owner_demux_id = self.owner_demux_id_for_dvr(dvr_id)?;
        let filter_entry = self.registry.filter(filter_id).ok_or_else(|| {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "filter registry項目が見つかりません",
            )
        })?;
        if filter_entry.owner_demux_id != owner_demux_id {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "filterのowner demuxがDVRのowner demuxと一致しません",
            ));
        }
        Ok(owner_demux_id)
    }

    pub(crate) fn map_dvr_runtime_error(error: DemuxRuntimeError) -> HalError {
        let primary = match error.kind {
            DemuxRuntimeErrorKind::DvrMissing => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "DVR runtimeが見つかりません",
            ),
            DemuxRuntimeErrorKind::FilterMissing | DemuxRuntimeErrorKind::InvalidDvrFilter => {
                HalError::invalid_argument(
                    HalInvalidArgumentKind::NumericRange,
                    "要求されたDVR操作に対してfilterが不正です",
                )
            }
            DemuxRuntimeErrorKind::InvalidState => HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "DVR lifecycleが要求された操作に対して不正です",
            ),
            DemuxRuntimeErrorKind::UnsupportedDvrOperation => {
                HalError::Unsupported("このDVR種別ではDVR操作を利用できません")
            }
            DemuxRuntimeErrorKind::GenerationExhausted => HalError::internal(
                HalInternalKind::InvariantViolation,
                "DVRの世代を発行できません",
            ),
            DemuxRuntimeErrorKind::SourceBoundaryRollbackFailed => HalError::cleanup_failed(
                "DVR source boundaryを巻き戻せません",
                "source boundaryの巻き戻し失敗後、demux runtimeを隔離しました",
            ),
            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(_)
            | DemuxRuntimeErrorKind::QueueRuntimeFailureWithRollback { .. }
            | DemuxRuntimeErrorKind::CallbackProjectionAvCleanupFailed { .. }
            | DemuxRuntimeErrorKind::AvBackingFailure
            | DemuxRuntimeErrorKind::FmqDeliveryFailed(_)
            | DemuxRuntimeErrorKind::FmqDeliveryRollbackFailed { .. } => {
                super::demux_runtime_error_to_hal(error.primary_error())
            }
            DemuxRuntimeErrorKind::PipelineFailed
            | DemuxRuntimeErrorKind::RelationCommitUnknown
            | DemuxRuntimeErrorKind::QueueMissing
            | DemuxRuntimeErrorKind::QueueRuntimeFailure
            | DemuxRuntimeErrorKind::QueueCapacityExceeded
            | DemuxRuntimeErrorKind::SourceLifecycle
            | DemuxRuntimeErrorKind::SinkLifecycle
            | DemuxRuntimeErrorKind::InvalidSourceSubtype
            | DemuxRuntimeErrorKind::InvalidSinkSubtype
            | DemuxRuntimeErrorKind::SelfReference
            | DemuxRuntimeErrorKind::PidMismatch => HalError::internal(
                HalInternalKind::InvariantViolation,
                "DVR runtime操作に失敗しました",
            ),
        };
        super::demux_error::attach_demux_isolation_error(primary, error)
    }

    pub(crate) fn transact_configure_dvr_runtime_request(
        &mut self,
        dvr_id: i32,
        request: DvrConfigureRequest,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_dvr(DvrRuntimeId(dvr_id))?;
        let dvr = self
            .registry
            .demux_runtime(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "owner demux runtimeが見つかりません",
                )
            })?
            .dvr_snapshot(dvr_id)
            .map_err(|_| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "DVR runtimeが見つかりません",
                )
            })?;
        let newly_reserved = self.capacity_ledger.reserve_playback_processing(
            self.capability_snapshot,
            dvr_id,
            dvr.kind,
            dvr.buffer_size,
        )?;
        let prepared_playback_consume_txn_result = if dvr.kind == DvrKind::Playback {
            match self.playback_consume_txns.get(&dvr_id) {
                Some(existing) if existing.capacity_matches(dvr.buffer_size) => Ok(None),
                Some(_) => {
                    Err(HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "1つのDVR lifetime内で再生処理容量が変化しました",
                    ))
                }
                None => crate::playback_consume_txn::PlaybackConsumeTxn::prepare(
                    dvr_id,
                    dvr.buffer_size,
                )
                .map(Some)
                .map_err(|error| match error {
                    crate::playback_consume_txn::PlaybackConsumeTxnPrepareError::InvalidCapacity => {
                        HalError::invalid_argument(
                            HalInvalidArgumentKind::NumericRange,
                            "再生処理容量は正数である必要があります",
                        )
                    }
                    crate::playback_consume_txn::PlaybackConsumeTxnPrepareError::OutOfMemory => {
                        HalError::out_of_memory(
                            "playback processing buffer",
                            "再生処理bufferの確保に失敗しました",
                        )
                    }
                }),
            }
        } else {
            Ok(None)
        };
        let prepared_playback_consume_txn = match prepared_playback_consume_txn_result {
            Ok(txn) => txn,
            Err(primary) => {
                if newly_reserved {
                    if let Err(cleanup_error) =
                        self.capacity_ledger.rollback_playback_processing(dvr_id)
                    {
                        return Err(compose_primary_cleanup_failure(
                            "playback processing allocation 巻き戻しに失敗しました",
                            primary,
                            cleanup_error,
                        ));
                    }
                }
                return Err(primary);
            }
        };
        let result = self.transact_configure_dvr_runtime_request_inner(dvr_id, request);
        match result {
            Ok(()) => {
                if let Some(txn) = prepared_playback_consume_txn {
                    self.playback_consume_txns.insert(dvr_id, txn);
                }
                Ok(())
            }
            Err(primary) => {
                if newly_reserved {
                    if let Err(cleanup_error) =
                        self.capacity_ledger.rollback_playback_processing(dvr_id)
                    {
                        return Err(compose_primary_cleanup_failure(
                            "DVR configure capacity 巻き戻しに失敗しました",
                            primary,
                            cleanup_error,
                        ));
                    }
                }
                Err(primary)
            }
        }
    }

    fn transact_configure_dvr_runtime_request_inner(
        &mut self,
        dvr_id: i32,
        request: DvrConfigureRequest,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_dvr(DvrRuntimeId(dvr_id))?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        let dvr = demux_runtime.dvr_snapshot(dvr_id).map_err(|_| {
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "DVR runtimeが見つかりません",
            )
        })?;
        let expected_kind = match dvr.kind {
            DvrKind::Record => DvrConfigureKind::Record,
            DvrKind::Playback => DvrConfigureKind::Playback,
        };
        if request.kind != expected_kind {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "DVR settings種別がopen済みDVR種別と一致しません",
            ));
        }
        let state = dvr.state;
        if state.is_closed_or_failed() {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "DVRは稼働中ではありません",
            ));
        }
        if state == super::DvrRuntimeState::Started {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "起動中のDVRは再設定できません",
            ));
        }
        let (low_threshold, high_threshold) =
            Self::validate_dvr_configure_request(dvr.buffer_size, request)?;
        let rollback_token = demux_runtime
            .rollback_token_from_typed_request(
                maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackTokenPrepareRequest::new(
                    owner_demux_id,
                ),
            )
            .map_err(Self::map_dvr_runtime_error)?;
        let (report, result) = demux_runtime.configure_dvr_runtime_with_typed_request(
            maleicacid_tuner_hal2_demux::DvrRuntimeConfigureRequest::new(dvr_id),
        );
        match result {
            Ok(_) => {
                if let Err(error) = demux_runtime.configure_dvr_status_reporting_from_typed_request(
                    maleicacid_tuner_hal2_demux::DvrStatusReportingRequest::new(
                        dvr_id,
                        request.status_mask,
                        low_threshold,
                        high_threshold,
                        RuntimeDvrDataFormat::Ts,
                        request.packet_size,
                    ),
                ) {
                    let primary = Self::map_dvr_runtime_error(error);
                    let rollback_result = demux_runtime.restore_from_rollback_request(
                        maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackRestoreRequest::new(
                            rollback_token,
                        ),
                    );
                    let rollback_result = rollback_result.map_err(|failure| {
                        super::demux_rollback_issuer_failure(failure).with_isolation_result(
                            demux_runtime.quarantine_runtime_from_typed_request(
                                maleicacid_tuner_hal2_demux::DemuxRuntimeQuarantineRequest::new(),
                            ),
                        )
                    });
                    let diagnostic_id = self.allocate_demux_transaction_diagnostic_id();
                    let primary = attach_diagnostic_detail_to_public_error(
                        primary,
                        format_dvr_configure_report(diagnostic_id, &report),
                    );
                    if let Err(rollback_error) = rollback_result {
                        let composed = compose_primary_cleanup_failure(
                            "DVR configure status reporting 巻き戻しに失敗しました",
                            primary,
                            Self::map_dvr_runtime_error(rollback_error),
                        );
                        self.record_demux_transaction_diagnostic(
                            DemuxTransactionDiagnosticRecord::dvr_configure(
                                diagnostic_id,
                                owner_demux_id,
                                dvr_id,
                                report.clone(),
                                composed.clone(),
                            ),
                        );
                        return Err(composed);
                    }
                    self.record_demux_transaction_diagnostic(
                        DemuxTransactionDiagnosticRecord::dvr_configure(
                            diagnostic_id,
                            owner_demux_id,
                            dvr_id,
                            report.clone(),
                            primary.clone(),
                        ),
                    );
                    return Err(primary);
                }
                demux_runtime
                    .commit_rollback_request(
                        maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackCommitRequest::new(
                            rollback_token,
                        ),
                    )
                    .map_err(|failure| {
                        Self::map_dvr_runtime_error(super::demux_rollback_issuer_failure(failure))
                    })
            }
            Err(error) => {
                if let Err(commit_error) = demux_runtime.commit_rollback_request(
                    maleicacid_tuner_hal2_demux::DemuxRuntimeRollbackCommitRequest::new(
                        rollback_token,
                    ),
                ) {
                    let commit_error = super::demux_rollback_issuer_failure(commit_error)
                        .with_isolation_result(
                            demux_runtime.quarantine_runtime_from_typed_request(
                                maleicacid_tuner_hal2_demux::DemuxRuntimeQuarantineRequest::new(),
                            ),
                        );
                    return Err(compose_primary_cleanup_failure(
                        "DVR設定巻き戻しtokenの後片付けに失敗しました",
                        Self::map_dvr_runtime_error(error),
                        Self::map_dvr_runtime_error(commit_error),
                    ));
                }
                let primary = Self::map_dvr_runtime_error(error);
                let diagnostic_id = self.allocate_demux_transaction_diagnostic_id();
                self.record_demux_transaction_diagnostic(
                    DemuxTransactionDiagnosticRecord::dvr_configure(
                        diagnostic_id,
                        owner_demux_id,
                        dvr_id,
                        report.clone(),
                        primary.clone(),
                    ),
                );
                if matches!(
                    report.outcome(),
                    Some(maleicacid_tuner_hal2_demux::DvrConfigureOutcome::Quarantined { .. })
                ) {
                    Err(compose_primary_cleanup_failure(
                        "DVRの設定と巻き戻しの両方に失敗しました",
                        primary,
                        HalError::cleanup_failed(
                            "DVR設定の巻き戻し",
                            format_dvr_configure_report(diagnostic_id, &report),
                        ),
                    ))
                } else {
                    Err(attach_diagnostic_detail_to_public_error(
                        primary,
                        format_dvr_configure_report(diagnostic_id, &report),
                    ))
                }
            }
        }
    }

    pub(crate) fn transact_start_dvr_runtime(&mut self, dvr_id: i32) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_dvr(DvrRuntimeId(dvr_id))?;
        let dvr_snapshot = self
            .registry
            .demux_runtime(DemuxRuntimeId(owner_demux_id))
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "owner demux runtimeが見つかりません",
                )
            })?
            .dvr_snapshot(dvr_id)
            .map_err(Self::map_dvr_runtime_error)?;
        if dvr_snapshot.kind == DvrKind::Playback
            && self
                .registry
                .frontend_bound_to_demux(DemuxRuntimeId(owner_demux_id))
                .is_some()
        {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "demuxがfrontendに結合されている間はPlayback DVRを開始できません",
            ));
        }
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        demux_runtime
            .start_dvr_runtime_from_typed_request(
                maleicacid_tuner_hal2_demux::DvrRuntimeOperationRequest::new(dvr_id),
            )
            .map_err(Self::map_dvr_runtime_error)
    }

    pub(crate) fn transact_attach_dvr_filter(
        &mut self,
        dvr_id: DvrRuntimeId,
        filter_id: FilterRuntimeId,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_dvr_filter_relation(dvr_id, filter_id)?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        demux_runtime
            .attach_dvr_filter_from_typed_request(
                maleicacid_tuner_hal2_demux::DvrFilterLinkRequest::new(dvr_id.0, filter_id.0),
            )
            .map_err(Self::map_dvr_runtime_error)
    }

    pub(crate) fn transact_detach_dvr_filter(
        &mut self,
        dvr_id: DvrRuntimeId,
        filter_id: FilterRuntimeId,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_dvr_filter_relation(dvr_id, filter_id)?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        demux_runtime
            .detach_dvr_filter_from_typed_request(
                maleicacid_tuner_hal2_demux::DvrFilterLinkRequest::new(dvr_id.0, filter_id.0),
            )
            .map_err(Self::map_dvr_runtime_error)
    }

    pub(crate) fn transact_stop_dvr_runtime(&mut self, dvr_id: i32) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_dvr(DvrRuntimeId(dvr_id))?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        demux_runtime
            .stop_dvr_runtime_from_typed_request(
                maleicacid_tuner_hal2_demux::DvrRuntimeOperationRequest::new(dvr_id),
            )
            .map_err(Self::map_dvr_runtime_error)
    }

    pub(crate) fn transact_set_dvr_status_check_interval(
        &mut self,
        dvr_id: i32,
        interval_ms: u64,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_dvr(DvrRuntimeId(dvr_id))?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        demux_runtime
            .set_dvr_status_check_interval_from_typed_request(
                maleicacid_tuner_hal2_demux::DvrStatusIntervalRuntimeRequest::new(
                    dvr_id,
                    interval_ms,
                ),
            )
            .map_err(Self::map_dvr_runtime_error)
    }

    pub(crate) fn transact_mark_dvr_callback_unhealthy(
        &mut self,
        dvr_id: i32,
    ) -> Result<(), HalError> {
        let owner_demux_id = self.owner_demux_id_for_dvr(DvrRuntimeId(dvr_id))?;
        let Some(demux_runtime) = self
            .registry
            .demux_runtime_mut(DemuxRuntimeId(owner_demux_id))
        else {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "owner demux runtimeが見つかりません",
            ));
        };
        demux_runtime
            .mark_dvr_callback_unhealthy_from_typed_request(
                maleicacid_tuner_hal2_demux::DvrRuntimeOperationRequest::new(dvr_id),
            )
            .map_err(Self::map_dvr_runtime_error)
    }
}

impl ChildOpenTxn<'_> {
    fn unregister_filter_runtime_for_open_rollback(
        &mut self,
        filter_id: i32,
        context: &'static str,
    ) -> Result<(), HalError> {
        match self.runtime.transact_unregister_filter_runtime(filter_id) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(HalError::cleanup_failed(
                context,
                format!("巻き戻し中にfilter runtimeが見つかりません: ID={filter_id}"),
            )),
            Err(error) => Err(error),
        }
    }

    fn unregister_dvr_runtime_for_open_rollback(
        &mut self,
        dvr_id: i32,
        context: &'static str,
    ) -> Result<(), HalError> {
        match self.runtime.transact_unregister_dvr_runtime(dvr_id) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(HalError::cleanup_failed(
                context,
                format!("巻き戻し中にDVR runtimeが見つかりません: ID={dvr_id}"),
            )),
            Err(error) => Err(error),
        }
    }

    pub fn open_filter_child_runtime_for_demux_object(
        &mut self,
        owner_object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        owner_generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        request: &OpenFilterRequest,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<FilterChildRuntimeOpen, HalError> {
        let owner_demux_id = dispatch
            .consume_for_object(
                self.runtime,
                owner_object_id,
                owner_generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Demux,
            )?
            .public_id();
        let capacity = self
            .runtime
            .capability_snapshot
            .filter_capacity(request.open_type);
        let capacity = usize::try_from(capacity).map_err(|_| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "公開filter容量をusizeで表現できません",
            )
        })?;
        let live_capacity_use = match request.open_type {
            FilterOpenType::TsUndefined | FilterOpenType::TsRaw | FilterOpenType::TsRecord => {
                let undefined_count = self
                    .runtime
                    .registry
                    .filter_open_type_count(FilterOpenType::TsUndefined)?;
                let raw_count = self
                    .runtime
                    .registry
                    .filter_open_type_count(FilterOpenType::TsRaw)?;
                let record_count = self
                    .runtime
                    .registry
                    .filter_open_type_count(FilterOpenType::TsRecord)?;
                undefined_count
                    .checked_add(raw_count)
                    .and_then(|count| count.checked_add(record_count))
                    .ok_or_else(|| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "共有TS filter容量counterが上限を超えました",
                        )
                    })?
            }
            _ => self
                .runtime
                .registry
                .filter_open_type_count(request.open_type)?,
        };
        let release_only_capacity_use = self
            .runtime
            .release_only_filter_types
            .values()
            .filter(|open_type| **open_type == request.open_type)
            .count();
        let capacity_use = live_capacity_use
            .checked_add(release_only_capacity_use)
            .ok_or_else(|| {
                HalError::internal(
                    HalInternalKind::InvariantViolation,
                    "filter容量counterが上限を超えました",
                )
            })?;
        if capacity_use >= capacity {
            return Err(HalError::Unsupported(
                "要求されたsubtypeのfilter capability leaseを使い切りました",
            ));
        }
        let filter_entry = self
            .runtime
            .transact_allocate_filter_runtime(owner_demux_id)
            .map_err(|error| {
                registry_commit_error_to_hal(error, "filter runtimeの割当てに失敗しました")
            })?;
        if let Err(error) = self.runtime.capacity_ledger.reserve_filter(
            self.runtime.capability_snapshot,
            filter_entry.id.0,
            request.open_type,
            request.buffer_size,
        ) {
            let removed = self
                .runtime
                .registry
                .unregister_filter(FilterRuntimeId(filter_entry.id.0));
            return if removed.is_some() {
                Err(error)
            } else {
                Err(compose_primary_cleanup_failure(
                    "filter capacity reservation 巻き戻しに失敗しました",
                    error,
                    HalError::cleanup_failed(
                        "filter registryの巻き戻し",
                        "容量予約失敗後にfilter registry項目が消失しました",
                    ),
                ))
            };
        }
        if let Err(error) = self.runtime.transact_register_demux_filter_runtime(
            owner_demux_id,
            filter_entry.id.0,
            request,
        ) {
            return match self.unregister_filter_runtime_for_open_rollback(
                filter_entry.id.0,
                "demux登録失敗後にfilter child runtimeを巻き戻せません",
            ) {
                Ok(()) => Err(error),
                Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                    "filter child runtimeを開けません",
                    error,
                    cleanup_error,
                )),
            };
        }
        let owner = crate::RuntimeOwnerRelation::Demux {
            demux: owner_object_id,
            generation: owner_generation,
        };
        match self
            .runtime
            .register_prepared_aidl_object_for_runtime_auto_generation(
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
                i64::from(filter_entry.id.0),
                owner,
            ) {
            Ok(entry) => Ok(FilterChildRuntimeOpen {
                runtime_entry: entry,
                filter_id: filter_entry.id.0,
            }),
            Err(error) => {
                let primary = object_table_error_to_hal(error);
                match self.unregister_filter_runtime_for_open_rollback(
                    filter_entry.id.0,
                    "AIDL object登録失敗後にfilter child runtimeを巻き戻せません",
                ) {
                    Ok(()) => Err(primary),
                    Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                        "filter child AIDL objectの登録に失敗しました",
                        primary,
                        cleanup_error,
                    )),
                }
            }
        }
    }

    pub fn open_dvr_child_runtime_for_demux_object(
        &mut self,
        owner_object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        owner_generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        request: OpenDvrRequest,
        dispatch: ObjectMethodExecutionToken,
    ) -> Result<DvrChildRuntimeOpen, HalError> {
        let owner_demux_id = dispatch
            .consume_for_object(
                self.runtime,
                owner_object_id,
                owner_generation,
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Demux,
            )?
            .public_id();
        let dvr_kind = match request.kind {
            DvrOpenKind::Record => DvrKind::Record,
            DvrOpenKind::Playback => DvrKind::Playback,
        };
        let dvr_capacity = match dvr_kind {
            DvrKind::Record => self.runtime.capability_snapshot.num_record,
            DvrKind::Playback => self.runtime.capability_snapshot.num_playback,
        };
        let dvr_capacity = usize::try_from(dvr_capacity).map_err(|_| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "公開DVR容量をusizeで表現できません",
            )
        })?;
        if self.runtime.registry.dvr_kind_count(dvr_kind)? >= dvr_capacity
            || self
                .runtime
                .registry
                .demux_has_dvr_kind(owner_demux_id, dvr_kind)?
        {
            return Err(HalError::Unsupported(
                "要求された種別のDVR capability leaseを使い切りました",
            ));
        }
        let dvr_entry = self
            .runtime
            .transact_allocate_dvr_runtime(owner_demux_id)
            .map_err(|error| {
                registry_commit_error_to_hal(error, "DVR runtimeの割当てに失敗しました")
            })?;
        if let Err(error) = self.runtime.capacity_ledger.reserve_dvr(
            self.runtime.capability_snapshot,
            dvr_entry.id.0,
            request.buffer_size,
        ) {
            let removed = self
                .runtime
                .registry
                .unregister_dvr(DvrRuntimeId(dvr_entry.id.0));
            return if removed.is_some() {
                Err(error)
            } else {
                Err(compose_primary_cleanup_failure(
                    "DVR capacity reservation 巻き戻しに失敗しました",
                    error,
                    HalError::cleanup_failed(
                        "DVR registryの巻き戻し",
                        "容量予約失敗後にDVR registry項目が消失しました",
                    ),
                ))
            };
        }
        if let Err(error) = self.runtime.transact_register_demux_dvr_runtime(
            owner_demux_id,
            dvr_entry.id.0,
            &request,
            true,
        ) {
            return match self.unregister_dvr_runtime_for_open_rollback(
                dvr_entry.id.0,
                "demux登録失敗後にDVR child runtimeを巻き戻せません",
            ) {
                Ok(()) => Err(error),
                Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                    "DVR child runtimeを開けません",
                    error,
                    cleanup_error,
                )),
            };
        }
        let owner = crate::RuntimeOwnerRelation::Demux {
            demux: owner_object_id,
            generation: owner_generation,
        };
        match self
            .runtime
            .register_prepared_aidl_object_for_runtime_auto_generation(
                maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
                i64::from(dvr_entry.id.0),
                owner,
            ) {
            Ok(entry) => Ok(DvrChildRuntimeOpen {
                runtime_entry: entry,
                dvr_id: dvr_entry.id.0,
            }),
            Err(error) => {
                let primary = object_table_error_to_hal(error);
                match self.unregister_dvr_runtime_for_open_rollback(
                    dvr_entry.id.0,
                    "AIDL object登録失敗後にDVR child runtimeを巻き戻せません",
                ) {
                    Ok(()) => Err(primary),
                    Err(cleanup_error) => Err(compose_primary_cleanup_failure(
                        "DVR child AIDL objectの登録に失敗しました",
                        primary,
                        cleanup_error,
                    )),
                }
            }
        }
    }

    pub fn rollback_filter_child_open_after_aidl_failure(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        filter_id: i32,
    ) -> Result<(), HalError> {
        let object_registration_rollback = self
            .runtime
            .unregister_aidl_object_after_registration_failure(object_id, generation)
            .map(|_| ())
            .map_err(object_table_error_to_hal);
        let runtime_cleanup = match self.runtime.transact_unregister_filter_runtime(filter_id) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "filter runtimeの巻き戻し対象が見つかりません",
            )),
            Err(error) => Err(error),
        };
        let object_error = object_registration_rollback.as_ref().err().cloned();
        let runtime_error = runtime_cleanup.as_ref().err().cloned();
        if let Some(record) = child_open_rollback_diagnostic_record(
            ChildOpenRollbackPhase::FilterOpen,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            object_id,
            generation,
            filter_id,
            object_error,
            runtime_error,
        ) {
            self.runtime.record_child_open_rollback_diagnostic(record);
        }
        finish_open_rollback(
            object_registration_rollback,
            || runtime_cleanup,
            "filter child object openの巻き戻し",
        )
    }

    pub fn rollback_dvr_child_open_after_aidl_failure(
        &mut self,
        object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
        generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
        dvr_id: i32,
    ) -> Result<(), HalError> {
        let object_registration_rollback = self
            .runtime
            .unregister_aidl_object_after_registration_failure(object_id, generation)
            .map(|_| ())
            .map_err(object_table_error_to_hal);
        let runtime_cleanup = match self.runtime.transact_unregister_dvr_runtime(dvr_id) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "DVR runtimeの巻き戻し対象が見つかりません",
            )),
            Err(error) => Err(error),
        };
        let object_error = object_registration_rollback.as_ref().err().cloned();
        let runtime_error = runtime_cleanup.as_ref().err().cloned();
        if let Some(record) = child_open_rollback_diagnostic_record(
            ChildOpenRollbackPhase::DvrOpen,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
            object_id,
            generation,
            dvr_id,
            object_error,
            runtime_error,
        ) {
            self.runtime.record_child_open_rollback_diagnostic(record);
        }
        finish_open_rollback(
            object_registration_rollback,
            || runtime_cleanup,
            "DVR child object openの巻き戻し",
        )
    }
}

fn child_open_rollback_diagnostic_record(
    phase: ChildOpenRollbackPhase,
    object_kind: maleicacid_tuner_hal2_domain_request::AidlObjectKind,
    object_id: maleicacid_tuner_hal2_domain_request::AidlObjectId,
    generation: maleicacid_tuner_hal2_domain_request::AidlObjectGeneration,
    runtime_id: i32,
    object_rollback_error: Option<HalError>,
    runtime_cleanup_failure: Option<HalError>,
) -> Option<ChildOpenRollbackDiagnosticRecord> {
    match (object_rollback_error, runtime_cleanup_failure) {
        (Some(object_error), Some(runtime_error)) => Some(ChildOpenRollbackDiagnosticRecord::new(
            phase,
            object_kind,
            object_id,
            generation,
            runtime_id,
            ChildOpenRollbackOutcome::BothFailed {
                object_error,
                runtime_cleanup_error: runtime_error,
            },
        )),
        (Some(error), None) => Some(ChildOpenRollbackDiagnosticRecord::new(
            phase,
            object_kind,
            object_id,
            generation,
            runtime_id,
            ChildOpenRollbackOutcome::ObjectRegistrationRollbackFailed {
                object_error: error,
            },
        )),
        (None, Some(error)) => Some(ChildOpenRollbackDiagnosticRecord::new(
            phase,
            object_kind,
            object_id,
            generation,
            runtime_id,
            ChildOpenRollbackOutcome::RuntimeCleanupMissing {
                runtime_cleanup_error: error,
            },
        )),
        (None, None) => None,
    }
}

#[cfg(test)]
mod child_open_rollback_diagnostic_tests {
    use super::*;

    #[test]
    fn child_open_rollback_diagnostic_records_both_errors() {
        let object_error = HalError::internal(
            HalInternalKind::InvariantViolation,
            "object 巻き戻しに失敗しました",
        );
        let runtime_error = HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "runtime後片付け対象が見つかりません",
        );

        let record = child_open_rollback_diagnostic_record(
            ChildOpenRollbackPhase::FilterOpen,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Filter,
            maleicacid_tuner_hal2_domain_request::AidlObjectId(9001),
            maleicacid_tuner_hal2_domain_request::AidlObjectGeneration(7),
            42,
            Some(object_error.clone()),
            Some(runtime_error.clone()),
        )
        .expect("診断を記録しました");

        assert_eq!(record.kind(), ChildOpenRollbackKind::BothFailed);
        assert_eq!(
            record.outcome,
            ChildOpenRollbackOutcome::BothFailed {
                object_error,
                runtime_cleanup_error: runtime_error,
            }
        );
    }

    #[test]
    fn child_open_rollback_diagnostic_omits_successful_rollback() {
        assert!(child_open_rollback_diagnostic_record(
            ChildOpenRollbackPhase::DvrOpen,
            maleicacid_tuner_hal2_domain_request::AidlObjectKind::Dvr,
            maleicacid_tuner_hal2_domain_request::AidlObjectId(9002),
            maleicacid_tuner_hal2_domain_request::AidlObjectGeneration(3),
            43,
            None,
            None,
        )
        .is_none());
    }
}
