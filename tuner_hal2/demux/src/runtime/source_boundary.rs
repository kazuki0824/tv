use crate::packet_pipeline::{PipelineOpenKind, PipelineResetReport};

use super::demux::{DemuxRuntime, DemuxRuntimeError, DemuxRuntimeErrorKind, RawBoundaryProgress};
use super::filter::FilterSource;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceBoundaryStep {
    ValidateSink,
    ValidateSource,
    ValidateSinkLifecycle,
    ValidateSourceLifecycle,
    ValidateSourceSubtype,
    ValidateSinkSubtype,
    ValidatePid,
    ValidateQueue,
    PrepareRelation,
    StreamBoundary,
    Commit,
    Quarantine,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceBoundaryOutcome {
    Committed,
    Isolated {
        step: SourceBoundaryStep,
        primary_error: DemuxRuntimeErrorKind,
    },
    Failed {
        step: SourceBoundaryStep,
        primary_error: DemuxRuntimeErrorKind,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceBoundaryReport {
    sink_filter_id: i32,
    source_filter_id: Option<i32>,
    steps: Vec<SourceBoundaryStep>,
    outcome: SourceBoundaryOutcome,
    reset_report: Option<PipelineResetReport>,
}

impl SourceBoundaryReport {
    pub const fn sink_filter_id(&self) -> i32 {
        self.sink_filter_id
    }

    pub const fn source_filter_id(&self) -> Option<i32> {
        self.source_filter_id
    }

    pub fn steps(&self) -> &[SourceBoundaryStep] {
        &self.steps
    }

    pub const fn outcome(&self) -> SourceBoundaryOutcome {
        self.outcome
    }

    pub fn reset_report(&self) -> Option<&PipelineResetReport> {
        self.reset_report.as_ref()
    }
}

// FilterRuntimeに従属する分類Aの接続先・関係世代の正本。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SourceBoundaryTxn {
    source: FilterSource,
    generation: u64,
}

// 境界処理が成功した場合にだけ消費する、呼出し内の関係世代更新。
#[must_use = "この準備済み関係世代の更新票は正規の確定入口で消費してください"]
pub(super) struct PreparedSourceRelationMutation {
    expected_generation: u64,
    next_generation: u64,
}

impl SourceBoundaryTxn {
    pub(super) const fn new() -> Self {
        Self {
            source: FilterSource::DemuxInput,
            generation: 1,
        }
    }

    pub(super) const fn source(&self) -> FilterSource {
        self.source
    }

    pub(super) const fn generation(&self) -> u64 {
        self.generation
    }

    fn prepare(expected_generation: u64) -> Option<PreparedSourceRelationMutation> {
        let next_generation = expected_generation
            .checked_add(1)
            .filter(|generation| *generation != 0)?;
        Some(PreparedSourceRelationMutation {
            expected_generation,
            next_generation,
        })
    }

    pub(super) fn commit(
        &mut self,
        prepared: PreparedSourceRelationMutation,
        next_source: FilterSource,
    ) -> bool {
        if self.generation != prepared.expected_generation {
            return false;
        }
        self.source = next_source;
        self.generation = prepared.next_generation;
        true
    }

    #[cfg(test)]
    pub(super) fn restore_for_test(&mut self, source: FilterSource, generation: u64) {
        self.source = source;
        self.generation = generation;
    }

    #[cfg(test)]
    pub(super) fn set_source_filter_for_test(
        &mut self,
        source_filter_id: i32,
        source_filter_generation: u64,
    ) -> bool {
        let Some(prepared) = Self::prepare(self.generation) else {
            return false;
        };
        self.commit(
            prepared,
            FilterSource::SourceFilter {
                source_filter_id,
                source_filter_generation,
            },
        )
    }

    #[cfg(test)]
    pub(super) fn set_generation_for_test(&mut self, generation: u64) {
        self.generation = generation;
    }

    // 上流close/再構成は稼働中・隔離済みsinkも後片付けの対象にする。
    // 通常操作と同じく境界処理の成功後だけ接続を確定し、失敗時の旧relationを再試行に残す。
    pub(super) fn reset_existing_connection(
        demux: &mut DemuxRuntime,
        sink_filter_id: i32,
        source_filter_id: i32,
        next_source_generation: Option<u64>,
        progress: &mut RawBoundaryProgress,
    ) -> Result<(), DemuxRuntimeError> {
        if progress.relation_processed(sink_filter_id) {
            return Ok(());
        }
        let filter = demux.filter_runtime(sink_filter_id)?;
        if !matches!(
            filter.source(),
            FilterSource::SourceFilter {
                source_filter_id: stored_source_filter_id,
                ..
            } if stored_source_filter_id == source_filter_id
        ) {
            return Ok(());
        }
        let prepared = Self::prepare(filter.source_relation_generation())
            .ok_or_else(|| DemuxRuntimeError::generation_exhausted(Some(sink_filter_id)))?;
        demux.reset_connected_source_output_boundary(
            sink_filter_id,
            next_source_generation.is_none(),
            progress,
        )?;
        demux.commit_source_relation(
            sink_filter_id,
            prepared,
            next_source_generation.map_or(FilterSource::DemuxInput, |source_filter_generation| {
                FilterSource::SourceFilter {
                    source_filter_id,
                    source_filter_generation,
                }
            }),
        )?;
        progress.record_relation_commit(sink_filter_id);
        Ok(())
    }
}

#[derive(Debug)]
struct SourceBoundaryOperation {
    sink_filter_id: i32,
    next_source: Option<i32>,
    steps: Vec<SourceBoundaryStep>,
    outcome: Option<SourceBoundaryOutcome>,
    reset_report: Option<PipelineResetReport>,
}

impl SourceBoundaryOperation {
    fn new(sink_filter_id: i32) -> Self {
        Self {
            sink_filter_id,
            next_source: None,
            steps: Vec::new(),
            outcome: None,
            reset_report: None,
        }
    }
    fn with_new_source(mut self, source_filter_id: i32) -> Self {
        self.next_source = Some(source_filter_id);
        self
    }

    fn record_step(&mut self, step: SourceBoundaryStep) {
        self.steps.push(step);
    }
    fn into_report(self) -> SourceBoundaryReport {
        SourceBoundaryReport {
            sink_filter_id: self.sink_filter_id,
            source_filter_id: self.next_source,
            steps: self.steps,
            outcome: self.outcome.unwrap_or(SourceBoundaryOutcome::Failed {
                step: SourceBoundaryStep::ValidateSink,
                primary_error: DemuxRuntimeErrorKind::InvalidState,
            }),
            reset_report: self.reset_report,
        }
    }

    fn apply(
        mut self,
        demux: &mut DemuxRuntime,
    ) -> (Self, Result<SourceBoundaryOutcome, DemuxRuntimeError>) {
        self.record_step(SourceBoundaryStep::ValidateSink);
        let sink = match demux.filter_runtime(self.sink_filter_id) {
            Ok(filter) => filter,
            Err(err) => {
                let outcome = SourceBoundaryOutcome::Failed {
                    step: SourceBoundaryStep::ValidateSink,
                    primary_error: err.kind,
                };
                self.outcome = Some(outcome);
                return (self, Err(err));
            }
        };
        self.record_step(SourceBoundaryStep::ValidateSinkLifecycle);
        if sink.state().is_closed_or_failed()
            || sink.state() == super::filter::FilterRuntimeState::Started
        {
            let err = DemuxRuntimeError::sink_lifecycle(self.sink_filter_id);
            let outcome = SourceBoundaryOutcome::Failed {
                step: SourceBoundaryStep::ValidateSinkLifecycle,
                primary_error: err.kind,
            };
            self.outcome = Some(outcome);
            return (self, Err(err));
        }
        self.record_step(SourceBoundaryStep::PrepareRelation);
        let Some(prepared_relation) = SourceBoundaryTxn::prepare(sink.source_relation_generation())
        else {
            let err = DemuxRuntimeError::generation_exhausted(Some(self.sink_filter_id));
            self.record_step(SourceBoundaryStep::Quarantine);
            let err =
                err.with_isolation_result(demux.quarantine_filter_runtime(self.sink_filter_id));
            let outcome = SourceBoundaryOutcome::Isolated {
                step: SourceBoundaryStep::PrepareRelation,
                primary_error: err.kind,
            };
            self.outcome = Some(outcome);
            return (self, Err(err));
        };
        let mut validated_next_source = FilterSource::DemuxInput;
        if let Some(source_filter_id) = self.next_source {
            self.record_step(SourceBoundaryStep::ValidateSource);
            if source_filter_id == self.sink_filter_id {
                let err = DemuxRuntimeError::self_reference(self.sink_filter_id);
                let outcome = SourceBoundaryOutcome::Failed {
                    step: SourceBoundaryStep::ValidateSource,
                    primary_error: err.kind,
                };
                self.outcome = Some(outcome);
                return (self, Err(err));
            }
            if demux.source_connection_would_cycle(self.sink_filter_id, source_filter_id) {
                let err = DemuxRuntimeError::self_reference(self.sink_filter_id);
                let outcome = SourceBoundaryOutcome::Failed {
                    step: SourceBoundaryStep::ValidateSource,
                    primary_error: err.kind,
                };
                self.outcome = Some(outcome);
                return (self, Err(err));
            }
            let source = match demux.filter_runtime(source_filter_id) {
                Ok(filter) => filter,
                Err(err) => {
                    let outcome = SourceBoundaryOutcome::Failed {
                        step: SourceBoundaryStep::ValidateSource,
                        primary_error: err.kind,
                    };
                    self.outcome = Some(outcome);
                    return (self, Err(err));
                }
            };
            self.record_step(SourceBoundaryStep::ValidateSourceLifecycle);
            if source.state().is_closed_or_failed() {
                let err = DemuxRuntimeError::source_lifecycle(source_filter_id);
                let outcome = SourceBoundaryOutcome::Failed {
                    step: SourceBoundaryStep::ValidateSourceLifecycle,
                    primary_error: err.kind,
                };
                self.outcome = Some(outcome);
                return (self, Err(err));
            }
            self.record_step(SourceBoundaryStep::ValidateSourceSubtype);
            if source.open_kind() != PipelineOpenKind::Raw {
                let err = DemuxRuntimeError::invalid_source_subtype(source_filter_id);
                let outcome = SourceBoundaryOutcome::Failed {
                    step: SourceBoundaryStep::ValidateSourceSubtype,
                    primary_error: err.kind,
                };
                self.outcome = Some(outcome);
                return (self, Err(err));
            }
            self.record_step(SourceBoundaryStep::ValidateSinkSubtype);
            if !matches!(
                sink.open_kind(),
                PipelineOpenKind::Raw
                    | PipelineOpenKind::Section
                    | PipelineOpenKind::Pes
                    | PipelineOpenKind::Av
                    | PipelineOpenKind::Pcr
                    | PipelineOpenKind::Record
            ) {
                let err = DemuxRuntimeError::invalid_sink_subtype(self.sink_filter_id);
                let outcome = SourceBoundaryOutcome::Failed {
                    step: SourceBoundaryStep::ValidateSinkSubtype,
                    primary_error: err.kind,
                };
                self.outcome = Some(outcome);
                return (self, Err(err));
            }
            self.record_step(SourceBoundaryStep::ValidatePid);
            if sink.tpid().is_some() && source.tpid().is_some() && sink.tpid() != source.tpid() {
                let err = DemuxRuntimeError::pid_mismatch(source_filter_id);
                let outcome = SourceBoundaryOutcome::Failed {
                    step: SourceBoundaryStep::ValidatePid,
                    primary_error: err.kind,
                };
                self.outcome = Some(outcome);
                return (self, Err(err));
            }
            validated_next_source = FilterSource::SourceFilter {
                source_filter_id,
                source_filter_generation: source.generation(),
            };
        }

        self.record_step(SourceBoundaryStep::ValidateQueue);
        if let Err(err) = demux.validate_filter_delivery_boundary(self.sink_filter_id) {
            let outcome = SourceBoundaryOutcome::Failed {
                step: SourceBoundaryStep::ValidateQueue,
                primary_error: err.kind,
            };
            self.outcome = Some(outcome);
            return (self, Err(err));
        }

        self.record_step(SourceBoundaryStep::StreamBoundary);
        let mut progress = RawBoundaryProgress::default();
        let stream_boundary_result =
            demux.apply_filter_source_stream_boundary(self.sink_filter_id, &mut progress);
        match stream_boundary_result {
            Ok(reset_report) => self.reset_report = Some(reset_report),
            Err(err) => {
                self.record_step(SourceBoundaryStep::Quarantine);
                let err = err.with_isolation_result(
                    demux.quarantine_filter_runtime_in_boundary(self.sink_filter_id, &mut progress),
                );
                let outcome = SourceBoundaryOutcome::Isolated {
                    step: SourceBoundaryStep::StreamBoundary,
                    primary_error: err.kind,
                };
                self.outcome = Some(outcome);
                return (self, Err(err));
            }
        }

        self.record_step(SourceBoundaryStep::Commit);
        let commit_result = demux.commit_source_relation(
            self.sink_filter_id,
            prepared_relation,
            validated_next_source,
        );
        if let Err(err) = commit_result {
            self.record_step(SourceBoundaryStep::Quarantine);
            let err = err.with_isolation_result(
                demux.quarantine_filter_runtime_in_boundary(self.sink_filter_id, &mut progress),
            );
            let outcome = SourceBoundaryOutcome::Isolated {
                step: SourceBoundaryStep::Commit,
                primary_error: err.kind,
            };
            self.outcome = Some(outcome);
            return (self, Err(err));
        }
        let outcome = SourceBoundaryOutcome::Committed;
        self.outcome = Some(outcome);
        (self, Ok(outcome))
    }
}

pub(crate) fn apply_filter_source_boundary_change(
    demux: &mut DemuxRuntime,
    sink_filter_id: i32,
    next_source: Option<i32>,
) -> (
    SourceBoundaryReport,
    Result<SourceBoundaryOutcome, DemuxRuntimeError>,
) {
    let txn = SourceBoundaryOperation::new(sink_filter_id);
    let txn = match next_source {
        Some(source_filter_id) => txn.with_new_source(source_filter_id),
        None => txn,
    };
    let (txn, result) = txn.apply(demux);
    (txn.into_report(), result)
}

pub(crate) fn connect_filter_source_boundary_change(
    demux: &mut DemuxRuntime,
    sink_filter_id: i32,
    source_filter_id: i32,
) -> (
    SourceBoundaryReport,
    Result<SourceBoundaryOutcome, DemuxRuntimeError>,
) {
    apply_filter_source_boundary_change(demux, sink_filter_id, Some(source_filter_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet_pipeline::{FilterPipelineConfig, PipelineOpenKind};
    use crate::{FilterOpenType, OpenFilterRequest};

    fn configured_filter(
        filter_id: i32,
        generation: u64,
        kind: PipelineOpenKind,
    ) -> super::super::filter::FilterRuntime {
        let open_type = match kind {
            PipelineOpenKind::Raw => FilterOpenType::TsRaw,
            PipelineOpenKind::Pcr => FilterOpenType::TsPcr,
            PipelineOpenKind::Av => FilterOpenType::TsVideo,
            PipelineOpenKind::Section => FilterOpenType::TsSection,
            PipelineOpenKind::Pes => FilterOpenType::TsPes,
            PipelineOpenKind::Record => FilterOpenType::TsRecord,
            PipelineOpenKind::Other => FilterOpenType::TsUndefined,
        };
        super::super::demux::DemuxRuntime::open_filter_runtime_from_request(
            filter_id,
            generation,
            &OpenFilterRequest {
                open_type,
                buffer_size: 4096,
                callback_present: false,
            },
            Some(FilterPipelineConfig {
                tpid: Some(0x0100),
                raw: false,
                record_index: None,
            }),
        )
    }

    #[test]
    fn source_boundary_connects_source_filter_and_records_reset() {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_filter(configured_filter(10, 1, PipelineOpenKind::Raw))
            .unwrap();
        demux
            .register_filter(configured_filter(20, 1, PipelineOpenKind::Raw))
            .unwrap();

        demux.set_filter_source_non_null(20, 10).1.unwrap();

        assert_eq!(
            demux.filter(20).unwrap().pipeline_view().source_filter,
            Some((10, 1))
        );
        assert_eq!(demux.filter(20).unwrap().source_relation_generation(), 2);
    }

    #[test]
    fn source_boundary_accepts_every_published_ts_packet_sink_kind() {
        for (index, sink_kind) in [
            PipelineOpenKind::Raw,
            PipelineOpenKind::Section,
            PipelineOpenKind::Pes,
            PipelineOpenKind::Av,
            PipelineOpenKind::Pcr,
            PipelineOpenKind::Record,
        ]
        .into_iter()
        .enumerate()
        {
            let mut demux = DemuxRuntime::new(100 + index as i32, 1);
            demux
                .register_filter(configured_filter(10, 1, PipelineOpenKind::Raw))
                .unwrap();
            demux
                .register_filter(configured_filter(20, 1, sink_kind))
                .unwrap();

            demux.set_filter_source_non_null(20, 10).1.unwrap();

            assert_eq!(
                demux.filter(20).unwrap().pipeline_view().source_filter,
                Some((10, 1))
            );
        }
    }

    #[test]
    fn source_boundary_disconnects_to_demux_input() {
        let mut demux = DemuxRuntime::new(2, 1);
        demux
            .register_filter(configured_filter(10, 1, PipelineOpenKind::Raw))
            .unwrap();
        demux
            .register_filter(configured_filter(20, 1, PipelineOpenKind::Raw))
            .unwrap();
        demux.set_filter_source_non_null(20, 10).1.unwrap();
        demux.create_filter_queue(20).unwrap();

        demux.disconnect_filter_source(20).1.unwrap();

        assert_eq!(
            demux.filter(20).unwrap().pipeline_view().source_filter,
            None
        );
        assert_eq!(demux.filter(20).unwrap().source_relation_generation(), 3);
    }

    #[test]
    fn source_boundary_failure_keeps_existing_source() {
        let mut demux = DemuxRuntime::new(3, 1);
        demux
            .register_filter(configured_filter(10, 1, PipelineOpenKind::Raw))
            .unwrap();
        demux
            .register_filter(configured_filter(20, 1, PipelineOpenKind::Raw))
            .unwrap();
        demux.set_filter_source_non_null(20, 10).1.unwrap();

        let result = demux.set_filter_source_non_null(20, 99).1;

        assert!(result.is_err());
        assert_eq!(
            demux.filter(20).unwrap().pipeline_view().source_filter,
            Some((10, 1))
        );
        assert_eq!(demux.filter(20).unwrap().source_relation_generation(), 2);
    }

    #[test]
    fn source_boundary_uses_one_stream_boundary_step() {
        let mut demux = DemuxRuntime::new(4, 1);
        demux
            .register_filter(configured_filter(10, 1, PipelineOpenKind::Raw))
            .unwrap();
        demux
            .register_filter(configured_filter(20, 1, PipelineOpenKind::Raw))
            .unwrap();

        let (report, result) = demux.set_filter_source_non_null(20, 10);
        result.unwrap();

        assert_eq!(
            report
                .steps()
                .iter()
                .filter(|step| **step == SourceBoundaryStep::StreamBoundary)
                .count(),
            1
        );
    }

    #[test]
    fn upstream_change_reports_boundary_and_commit_without_disconnect_of_downstreams() {
        for downstream_kind in [
            PipelineOpenKind::Raw,
            PipelineOpenKind::Section,
            PipelineOpenKind::Pes,
            PipelineOpenKind::Av,
            PipelineOpenKind::Pcr,
            PipelineOpenKind::Record,
        ] {
            for downstream_connected in [false, true] {
                let mut demux = DemuxRuntime::new(1, 1);
                for filter_id in [10, 20, 40] {
                    demux
                        .register_filter(configured_filter(filter_id, 1, PipelineOpenKind::Raw))
                        .unwrap();
                }
                demux
                    .register_filter(configured_filter(30, 1, downstream_kind))
                    .unwrap();
                if downstream_connected {
                    demux.set_filter_source_non_null(30, 20).1.unwrap();
                }
                for source in [Some(10), Some(40), None] {
                    let (report, result) =
                        apply_filter_source_boundary_change(&mut demux, 20, source);
                    assert_eq!(result, Ok(SourceBoundaryOutcome::Committed));
                    let mut expected = vec![
                        SourceBoundaryStep::ValidateSink,
                        SourceBoundaryStep::ValidateSinkLifecycle,
                        SourceBoundaryStep::PrepareRelation,
                    ];
                    if source.is_some() {
                        expected.extend([
                            SourceBoundaryStep::ValidateSource,
                            SourceBoundaryStep::ValidateSourceLifecycle,
                            SourceBoundaryStep::ValidateSourceSubtype,
                            SourceBoundaryStep::ValidateSinkSubtype,
                            SourceBoundaryStep::ValidatePid,
                        ]);
                    }
                    expected.extend([
                        SourceBoundaryStep::ValidateQueue,
                        SourceBoundaryStep::StreamBoundary,
                        SourceBoundaryStep::Commit,
                    ]);
                    assert_eq!(report.steps(), expected);
                    assert_eq!(report.source_filter_id(), source);
                    assert_eq!(
                        demux
                            .filter(20)
                            .unwrap()
                            .pipeline_view()
                            .source_filter
                            .map(|(id, _)| id),
                        source
                    );
                    assert_eq!(
                        demux
                            .filter(30)
                            .unwrap()
                            .pipeline_view()
                            .source_filter
                            .map(|(id, _)| id),
                        downstream_connected.then_some(20)
                    );
                }
            }
        }
    }

    #[test]
    fn rejected_source_connections_report_the_actual_validation_step() {
        for chain_length in [1, 2, 3] {
            let mut demux = DemuxRuntime::new(1, 1);
            for id in 1..=chain_length {
                demux
                    .register_filter(configured_filter(id, 1, PipelineOpenKind::Raw))
                    .unwrap();
            }
            for sink in 2..=chain_length {
                demux.set_filter_source_non_null(sink, sink - 1).1.unwrap();
            }
            let before = demux.filter(1).unwrap().pipeline_view().source_filter;
            let (report, result) =
                apply_filter_source_boundary_change(&mut demux, 1, Some(chain_length));
            assert_eq!(
                result.unwrap_err().kind,
                DemuxRuntimeErrorKind::SelfReference
            );
            assert_eq!(
                report.outcome(),
                SourceBoundaryOutcome::Failed {
                    step: SourceBoundaryStep::ValidateSource,
                    primary_error: DemuxRuntimeErrorKind::SelfReference,
                }
            );
            assert_eq!(
                report.steps(),
                [
                    SourceBoundaryStep::ValidateSink,
                    SourceBoundaryStep::ValidateSinkLifecycle,
                    SourceBoundaryStep::PrepareRelation,
                    SourceBoundaryStep::ValidateSource,
                ]
            );
            assert_eq!(
                demux.filter(1).unwrap().pipeline_view().source_filter,
                before
            );
        }
    }

    #[test]
    fn source_relation_generation_exhaustion_never_reuses_or_wraps() {
        // 初回接続と既接続の更新・unlink・上流flush・closeで共通の世代上限を検査する。
        for operation in 0..5 {
            let mut demux = DemuxRuntime::new(5, 1);
            demux
                .register_filter(configured_filter(10, 1, PipelineOpenKind::Raw))
                .unwrap();
            demux
                .register_filter(configured_filter(20, 1, PipelineOpenKind::Raw))
                .unwrap();
            if operation != 0 {
                demux.set_filter_source_non_null(20, 10).1.unwrap();
            }
            demux
                .filter_mut(20)
                .unwrap()
                .set_source_relation_generation_for_test(u64::MAX);
            let before = demux.filter_snapshot(20).unwrap();

            let error = match operation {
                0 | 1 => demux.set_filter_source_non_null(20, 10).1.map(|_| ()),
                2 => demux.disconnect_filter_source(20).1,
                3 => demux.flush_filter_runtime(10).map(|_| ()),
                4 => demux.remove_filter(10).map(|_| ()),
                _ => panic!("未定義の試験操作"),
            }
            .unwrap_err();

            assert_eq!(error.kind, DemuxRuntimeErrorKind::GenerationExhausted);
            let after = demux.filter_snapshot(20).unwrap();
            assert_eq!(after.source_relation_generation, u64::MAX);
            assert_eq!(after.source, before.source);
        }
    }
}
