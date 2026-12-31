use super::{DemuxRuntimeId, PipelineDiagnostic};
use crate::descrambler_key_table::DescramblerPacketKeys;
use std::collections::BTreeSet;

use super::{
    demux_runtime_error_to_hal, DescrambleFailure, DescramblePacketDecision, DescramblePacketFlow,
    FilterCallbackBatch, FilterCallbackBatchFailure, FilterEventDeliverySnapshot,
    FrontendRuntimeId, HalError, HalInvalidStateKind, PipelineBoundaryReason, PipelineReport,
    StreamBoundaryReport, TsInputOrigin, TsPacketValidationError, TunerServiceRuntime,
    ValidatedTsPacket, TS_PACKET_SIZE,
};
use crate::registry::ResolvedDescramblerPacketFlow;

fn descramble_failure_for_ts_validation_error(error: TsPacketValidationError) -> DescrambleFailure {
    match error {
        TsPacketValidationError::WrongLength => DescrambleFailure::InvalidPacketSize,
        TsPacketValidationError::MissingSyncByte => DescrambleFailure::BadSyncByte,
        TsPacketValidationError::InvalidAdaptationControl => DescrambleFailure::InvalidAfc,
        TsPacketValidationError::InvalidAdaptationLength => {
            DescrambleFailure::InvalidAdaptationField
        }
    }
}

impl TunerServiceRuntime {
    pub(crate) fn set_demux_frontend_data_source(
        &mut self,
        demux_id: i32,
        frontend_id: i32,
    ) -> Result<StreamBoundaryReport, HalError> {
        super::demux_filter_dvr_ops::DemuxFrontendSourceTxn::new(demux_id, frontend_id)
            .execute(self)
    }

    // 境界確定済みの先頭部分は再照合せず、失敗した対象から末尾までを呼出元へ返す。
    pub(crate) fn reset_bound_demuxes_for_frontend_tune_start<'a>(
        &mut self,
        mut remaining: &'a [DemuxRuntimeId],
    ) -> Result<(), (HalError, &'a [DemuxRuntimeId])> {
        while let Some((&demux_id, rest)) = remaining.split_first() {
            let Some(demux_runtime) = self.registry.demux_runtime_mut(demux_id) else {
                return Err((
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux runtime is missing during tune boundary reset",
                    ),
                    remaining,
                ));
            };
            demux_runtime
                .apply_stream_boundary_from_typed_request(
                    maleicacid_tuner_hal2_demux::DemuxStreamBoundaryRequest::new(
                        PipelineBoundaryReason::TuneStart,
                    ),
                )
                .map_err(|error| (demux_runtime_error_to_hal(error.error()), remaining))?;
            remaining = rest;
        }
        Ok(())
    }

    pub(super) fn reset_and_unbind_bound_demuxes_for_frontend(
        &mut self,
        frontend_id: FrontendRuntimeId,
        reason: PipelineBoundaryReason,
    ) -> Result<(), HalError> {
        if self.registry.frontend(frontend_id).is_none() {
            return Err(HalError::Unsupported(
                "frontend id is not available for demux unbind",
            ));
        }
        let demux_ids = self.registry.frontend_bound_demux_ids(frontend_id);
        for demux_id in demux_ids {
            super::demux_filter_dvr_ops::DemuxFrontendSourceTxn::unbind(
                demux_id,
                frontend_id,
                reason,
            )
            .execute(self)?;
        }
        Ok(())
    }

    pub(crate) fn push_frontend_ts_packet_to_bound_demuxes(
        &mut self,
        frontend_id: FrontendRuntimeId,
        packet: &[u8; TS_PACKET_SIZE],
        packet_keys: &DescramblerPacketKeys,
    ) -> Result<Vec<PipelineReport>, HalError> {
        let demux_ids = self.query().frontend_demux_delivery_targets(frontend_id)?;
        let frontend_generation = self
            .registry
            .frontend_runtime(frontend_id)
            .map(|runtime| runtime.generation())
            .ok_or_else(|| {
                HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "frontend runtime is missing during live TS delivery",
                )
            })?;
        let mut reports = Vec::with_capacity(demux_ids.len());
        for demux_id in demux_ids {
            let generation = self
                .registry
                .demux_runtime(demux_id)
                .map(|runtime| runtime.generation())
                .ok_or_else(|| {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux runtime is missing",
                    )
                })?;
            let decision =
                self.decide_descrambled_packet(demux_id.0, generation, packet, packet_keys);
            let packet_for_demux = match decision.flow {
                DescramblePacketFlow::Drop | DescramblePacketFlow::DiagnoseOnly => {
                    let mut report = PipelineReport::default();
                    report.extend_diagnostics(decision.diagnostics);
                    self.record_packet_pipeline_diagnostics(
                        demux_id.0,
                        generation,
                        &report,
                        decision.validated_input,
                    );
                    reports.push(report);
                    continue;
                }
                DescramblePacketFlow::Clear
                | DescramblePacketFlow::Descrambled
                | DescramblePacketFlow::RecordPassThroughAndDropAssembly => {
                    (decision.packet, decision.diagnostics)
                }
            };
            let pending_descrambler_diagnostics = packet_for_demux.1.clone();
            let input_observation = if self.packet_pipeline_diagnostics.limit() != 0 {
                decision
                    .validated_input
                    .as_ref()
                    .map(maleicacid_tuner_hal2_demux::PacketHeaderObservation::from_validated)
            } else {
                None
            };
            let (demux_generation, mut report) = {
                let Some(demux_runtime) = self.registry.demux_runtime_mut(demux_id) else {
                    return Err(HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "bound demux runtime is missing",
                    ));
                };
                let demux_generation = demux_runtime.generation();
                let validated = ValidatedTsPacket::validate(&packet_for_demux.0).map_err(|_| {
                    HalError::internal(
                        super::HalInternalKind::InvariantViolation,
                        "descrambler produced an invalid TS packet",
                    )
                })?;
                let mut request = maleicacid_tuner_hal2_demux::ValidatedPacketIngressRequest::new(
                    &validated,
                    TsInputOrigin::Frontend {
                        frontend_generation,
                    },
                );
                if let Some(input) = input_observation {
                    request = request.with_input_observation(input);
                }
                let report = demux_runtime.push_validated_ts_packet_from_typed_request(request);
                (demux_generation, report)
            };
            report.extend_diagnostics(pending_descrambler_diagnostics);
            self.record_packet_pipeline_diagnostics(
                demux_id.0,
                demux_generation,
                &report,
                decision.validated_input,
            );
            reports.push(report);
        }
        Ok(reports)
    }

    /// FilterRuntime/FilterProducerDrainGateの正本から、期限到来済みの遅延Filterイベントを取得する。
    /// 独立した遅延状態を持たず、確定済みイベントを既存のcallback配送経路へ投影する。
    pub fn poll_filter_delay_delivery(
        &mut self,
    ) -> Result<FilterCallbackBatch, FilterCallbackBatchFailure> {
        let demux_ids = self.registry.demux_ids();
        let mut orders = Vec::new();
        let mut failure = None;
        for demux_id in &demux_ids {
            let Some(demux_runtime) = self.registry.demux_runtime_mut(*demux_id) else {
                super::FilterProjectionFailure::Projection(HalError::invalid_state(
                    HalInvalidStateKind::InvalidLifecycle,
                    "demux runtime is missing while polling delayed filter events",
                ))
                .collect(&mut failure);
                continue;
            };
            match demux_runtime.take_ready_filter_callback_report() {
                Ok(mut report) => orders.extend(report.take_callback_orders()),
                Err(extraction_failure) => {
                    let (error, mut report) = extraction_failure.into_parts();
                    let settlement = matches!(
                        error.kind,
                        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::AvBackingFailure
                    );
                    let error = demux_runtime_error_to_hal(error);
                    if settlement {
                        super::FilterProjectionFailure::Settlement(error)
                    } else {
                        super::FilterProjectionFailure::Projection(error)
                    }
                    .collect(&mut failure);
                    orders.extend(report.take_callback_orders());
                }
            }
        }
        let result = self.filter_order_delivery_snapshots(orders, &mut BTreeSet::new(), failure);
        let (mut snapshots, failure) = match result {
            Ok(snapshots) => (snapshots, None),
            Err(FilterCallbackBatchFailure { error, snapshots }) => (snapshots, Some(error)),
        };
        FilterEventDeliverySnapshot::order_delivery_batch(&mut snapshots);
        let next_deadline = demux_ids
            .into_iter()
            .filter_map(|demux_id| {
                self.registry
                    .demux_runtime(demux_id)
                    .and_then(|demux| demux.next_filter_delivery_deadline())
            })
            .min();
        match failure {
            None => Ok(FilterCallbackBatch {
                snapshots,
                next_deadline,
            }),
            Some(error) => Err(FilterCallbackBatchFailure { error, snapshots }),
        }
    }

    pub(super) fn decide_descrambled_packet<'packet>(
        &mut self,
        demux_id: i32,
        demux_generation: u64,
        packet: &'packet [u8; TS_PACKET_SIZE],
        packet_keys: &DescramblerPacketKeys,
    ) -> DescramblePacketDecision<'packet> {
        let validated_packet = match ValidatedTsPacket::validate(packet) {
            Ok(packet) => packet,
            Err(failure) => {
                let failure = descramble_failure_for_ts_validation_error(failure);
                let decision = self
                    .registry
                    .descrambler_validation_failure_without_pid_decision(demux_id, failure);
                for record in decision.diagnostic_records {
                    self.record_descrambler_diagnostic(record);
                }
                return DescramblePacketDecision {
                    validated_input: None,
                    packet: *packet,
                    flow: match decision.flow {
                        ResolvedDescramblerPacketFlow::Clear => DescramblePacketFlow::Clear,
                        ResolvedDescramblerPacketFlow::Descrambled => {
                            DescramblePacketFlow::Descrambled
                        }
                        ResolvedDescramblerPacketFlow::RecordPassThroughAndDropAssembly => {
                            DescramblePacketFlow::RecordPassThroughAndDropAssembly
                        }
                        ResolvedDescramblerPacketFlow::Drop => DescramblePacketFlow::Drop,
                        ResolvedDescramblerPacketFlow::DiagnoseOnly => {
                            DescramblePacketFlow::DiagnoseOnly
                        }
                    },
                    diagnostics: Vec::new(),
                };
            }
        };
        let packet_pid = validated_packet.pid();
        if validated_packet.scrambling_control() == 0 {
            return DescramblePacketDecision {
                validated_input: Some(validated_packet),
                packet: *packet,
                flow: DescramblePacketFlow::Clear,
                diagnostics: Vec::new(),
            };
        }

        let decision = self
            .registry
            .resolved_descrambler_packet_material_for_demux(
                demux_id,
                demux_generation,
                packet_pid,
                packet_keys,
            )
            .decide_descrambled_packet(demux_id, packet_pid, packet);
        for record in decision.diagnostic_records {
            self.record_descrambler_diagnostic(record);
        }
        DescramblePacketDecision {
            validated_input: Some(validated_packet),
            packet: decision.packet,
            flow: match decision.flow {
                ResolvedDescramblerPacketFlow::Clear => DescramblePacketFlow::Clear,
                ResolvedDescramblerPacketFlow::Descrambled => DescramblePacketFlow::Descrambled,
                ResolvedDescramblerPacketFlow::RecordPassThroughAndDropAssembly => {
                    DescramblePacketFlow::RecordPassThroughAndDropAssembly
                }
                ResolvedDescramblerPacketFlow::Drop => DescramblePacketFlow::Drop,
                ResolvedDescramblerPacketFlow::DiagnoseOnly => DescramblePacketFlow::DiagnoseOnly,
            },
            diagnostics: decision.diagnostics,
        }
    }

    pub(super) fn record_packet_pipeline_diagnostics(
        &mut self,
        demux_id: i32,
        demux_generation: u64,
        report: &PipelineReport,
        packet: Option<ValidatedTsPacket<'_>>,
    ) {
        let mut input_sample = None;
        #[cfg(target_os = "android")]
        if let Some(demux) = self.registry.demux_runtime_mut(DemuxRuntimeId(demux_id)) {
            for (filter_id, previous, threshold, snapshot) in demux.take_av_flow_delivery_samples()
            {
                log::info!(
                    "HAL_AV_FLOW kind=av_event_allocated demux={} generation={} filter={} allocated={} crossed_threshold={} previous_threshold={} client_released={} undelivered_discarded={} shortage={} event_local={} active_bytes={}",
                    demux_id, demux_generation, filter_id,
                    snapshot.delivered, threshold, previous, snapshot.released,
                    snapshot.discarded_undelivered, snapshot.allocation_failures, snapshot.active_event_local,
                    snapshot.active_bytes,
                );
            }
        }
        #[cfg(target_os = "android")]
        if let Some(demux) = self.registry.demux_runtime_mut(DemuxRuntimeId(demux_id)) {
            for (filter_id, previous, threshold, snapshot) in demux.take_av_flow_shortage_samples()
            {
                // 同一report内の診断はfilterの正本PIDを保持している。
                let pid =
                    report.observations().diagnostics.iter().find_map(
                        |diagnostic| match diagnostic {
                            PipelineDiagnostic::AvSharedBackingFailure {
                                pid,
                                filter_id: reported_id,
                                ..
                            } if *reported_id == filter_id => Some(*pid),
                            _ => None,
                        },
                    );
                log::warn!(
                    "HAL_AV_FLOW kind=allocation_failed demux={} generation={} pid={:?} filter={} shortage={} crossed_threshold={} previous_threshold={} delivered={} released={} discarded={} event_local={} active_bytes={}",
                    demux_id, demux_generation, pid, filter_id,
                    snapshot.allocation_failures, threshold, previous, snapshot.delivered,
                    snapshot.released, snapshot.discarded_undelivered, snapshot.active_event_local,
                    snapshot.active_bytes,
                );
            }
        }
        for diagnostic in report.observations().diagnostics {
            // 正常な無ペイロードと、既存の鍵診断の保持対象は重複記録しない。
            if matches!(diagnostic,
                maleicacid_tuner_hal2_demux::PipelineDiagnostic::NoPayloadAssemblySuppressed { .. }
                | maleicacid_tuner_hal2_demux::PipelineDiagnostic::KeylessScrambledAssemblySuppressed { .. }
            ) {
                continue;
            }
            // 有界のメモリ診断記録は古いAV失敗情報を破棄することがある。
            // Androidのlogcatへ正本backingの使用状態を併記する。
            // 枯渇件数が2の累乗に達したときのみ出力し、配送動作は変えない。
            #[cfg(target_os = "android")]
            match diagnostic {
                PipelineDiagnostic::AvSharedBackingFailure { pid, filter_id, .. }
                | PipelineDiagnostic::AvSharedBackingMissing { pid, filter_id } => {
                    log::error!(
                        "HAL_AV_FLOW kind=backing_failure demux={} generation={} pid={:?} filter={} diagnostic={:?}",
                        demux_id, demux_generation, pid, filter_id, diagnostic,
                    );
                }
                _ => {}
            }
            // Record DVRのGate障害はFilter FMQ payload配送とは別のdata plane。
            let is_filter_fmq_payload = match diagnostic {
                PipelineDiagnostic::FilterQueuePayloadDeliveryFailure { filter_id, .. }
                | PipelineDiagnostic::FilterQueueWakeDeferred { filter_id, .. } => self
                    .registry
                    .demux_runtime(DemuxRuntimeId(demux_id))
                    .and_then(|demux| demux.filter_snapshot(*filter_id).ok())
                    .is_some_and(|snapshot| snapshot.open_type.uses_filter_fmq_for_payload()),
                _ => false,
            };
            if is_filter_fmq_payload {
                self.packet_delivery_failure_totals.record(diagnostic);
            }
            self.packet_pipeline_diagnostics.push_with(|| {
                let (recorded_unix_us, frontend_input) = *input_sample.get_or_insert_with(|| {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .and_then(|elapsed| u64::try_from(elapsed.as_micros()).ok());
                    (now, packet.map(crate::FrontendPacketHeader::from_validated))
                });
                crate::diagnostics::PacketPipelineDiagnosticRecord {
                    demux_id,
                    demux_generation,
                    diagnostic: diagnostic.clone(),
                    recorded_unix_us,
                    frontend_input,
                }
            });
        }
        let records = self
            .registry
            .packet_pipeline_diagnostic_records_for_demux_report(
                demux_id,
                demux_generation,
                report,
            );
        for record in records {
            self.record_descrambler_diagnostic(record);
        }
    }
}
