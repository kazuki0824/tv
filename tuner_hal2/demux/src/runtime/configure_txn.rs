use super::demux::{DemuxRuntime, DemuxRuntimeError, DemuxRuntimeErrorKind};
use super::dvr::DvrRuntimeSnapshot;
use super::filter::{FilterRuntimeSnapshot, FilterRuntimeState, FilterSource};
use super::source_boundary::SourceBoundaryReport;
use crate::config::{FilterConfig, SectionRuntimeConfig};
use crate::packet_pipeline::{FilterPipelineConfig, PipelineOpenKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterConfigureStep {
    ValidateState,
    ValidateSettings,
    ValidateCallbackDelivery,
    QuarantineAfterValidationFailure,
    ClearOldFmq,
    ClearOldAvBacking,
    DisconnectOldSource,
    ApplySoftDemuxConfig,
    Commit,
    RollbackSoftDemuxConfig,
    QuarantineOnRollbackFailure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrConfigureStep {
    ValidateState,
    ValidateSettings,
    ClearQueue,
    ResetPlaybackAssembler,
    ApplySoftDemuxConfig,
    Commit,
    RollbackSoftDemuxConfig,
    QuarantineOnRollbackFailure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterConfigureOutcome {
    Committed,
    Noop,
    Failed {
        failed_step: FilterConfigureStep,
    },
    QuarantinedBeforeCommit {
        failed_step: FilterConfigureStep,
        cleanup_error: Option<DemuxRuntimeError>,
    },
    RolledBack {
        failed_step: FilterConfigureStep,
        rollback_step: FilterConfigureStep,
    },
    Quarantined {
        failed_step: FilterConfigureStep,
        rollback_step: FilterConfigureStep,
        rollback_error: DemuxRuntimeErrorKind,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrConfigureOutcome {
    Committed,
    Failed {
        failed_step: DvrConfigureStep,
    },
    RolledBack {
        failed_step: DvrConfigureStep,
        rollback_step: DvrConfigureStep,
    },
    Quarantined {
        failed_step: DvrConfigureStep,
        rollback_step: DvrConfigureStep,
        rollback_error: DemuxRuntimeErrorKind,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilterConfigureReport {
    steps: Vec<FilterConfigureStep>,
    outcome: Option<FilterConfigureOutcome>,
    source_boundary_report: Option<SourceBoundaryReport>,
}

impl FilterConfigureReport {
    pub fn steps(&self) -> &[FilterConfigureStep] {
        &self.steps
    }

    pub const fn outcome(&self) -> Option<FilterConfigureOutcome> {
        self.outcome
    }

    pub fn source_boundary_report(&self) -> Option<&SourceBoundaryReport> {
        self.source_boundary_report.as_ref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DvrConfigureReport {
    steps: Vec<DvrConfigureStep>,
    outcome: Option<DvrConfigureOutcome>,
}

impl DvrConfigureReport {
    pub fn steps(&self) -> &[DvrConfigureStep] {
        &self.steps
    }

    pub const fn outcome(&self) -> Option<DvrConfigureOutcome> {
        self.outcome
    }
}

#[derive(Debug, Default)]
pub(crate) struct FilterConfigureTxn {
    filter_id: i32,
    steps: Vec<FilterConfigureStep>,
    outcome: Option<FilterConfigureOutcome>,
    source_boundary_report: Option<SourceBoundaryReport>,
}
#[derive(Debug, Default)]
pub(crate) struct DvrConfigureTxn {
    dvr_id: i32,
    steps: Vec<DvrConfigureStep>,
    outcome: Option<DvrConfigureOutcome>,
}

impl FilterConfigureTxn {
    pub(crate) fn new(filter_id: i32) -> Self {
        Self {
            filter_id,
            steps: Vec::new(),
            outcome: None,
            source_boundary_report: None,
        }
    }
    fn record_step(&mut self, step: FilterConfigureStep) {
        self.steps.push(step);
    }
    #[cfg(test)]
    pub(crate) fn outcome(&self) -> Option<FilterConfigureOutcome> {
        self.outcome
    }
    fn report(&self) -> FilterConfigureReport {
        FilterConfigureReport {
            steps: self.steps.clone(),
            outcome: self.outcome,
            source_boundary_report: self.source_boundary_report.clone(),
        }
    }

    #[cfg(test)]
    pub(crate) fn configure(
        self,
        demux: &mut DemuxRuntime,
        open_kind: PipelineOpenKind,
        config: FilterPipelineConfig,
    ) -> (Self, Result<FilterConfigureOutcome, DemuxRuntimeError>) {
        let section_config =
            (open_kind == PipelineOpenKind::Section).then(SectionRuntimeConfig::match_all_repeat);
        self.configure_with_pes_stream_id(demux, open_kind, config, None, section_config)
    }

    pub(crate) fn configure_with_pes_stream_id(
        mut self,
        demux: &mut DemuxRuntime,
        open_kind: PipelineOpenKind,
        config: FilterPipelineConfig,
        pes_stream_id: Option<i32>,
        section_config: Option<SectionRuntimeConfig>,
    ) -> (Self, Result<FilterConfigureOutcome, DemuxRuntimeError>) {
        self.record_step(FilterConfigureStep::ValidateState);
        let snapshot: FilterRuntimeSnapshot = match demux.filter_snapshot(self.filter_id) {
            Ok(snapshot) => snapshot,
            Err(err) => {
                self.outcome = Some(FilterConfigureOutcome::Failed {
                    failed_step: FilterConfigureStep::ValidateState,
                });
                return (self, Err(err));
            }
        };
        if snapshot.state.is_closed_or_failed() || snapshot.state == FilterRuntimeState::Started {
            let filter_id = self.filter_id;
            self.outcome = Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateState,
            });
            return (self, Err(DemuxRuntimeError::invalid_state(filter_id)));
        }
        self.record_step(FilterConfigureStep::ValidateSettings);
        if config.tpid.is_none() {
            let filter_id = self.filter_id;
            self.outcome = Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateSettings,
            });
            return (self, Err(DemuxRuntimeError::invalid_state(filter_id)));
        }
        if snapshot.open_kind != open_kind {
            let filter_id = self.filter_id;
            self.outcome = Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateSettings,
            });
            return (self, Err(DemuxRuntimeError::invalid_state(filter_id)));
        }
        if let FilterSource::SourceFilter {
            source_filter_id,
            source_filter_generation,
        } = snapshot.source
        {
            let source_snapshot = match demux.filter_snapshot(source_filter_id) {
                Ok(snapshot) => snapshot,
                Err(_) => {
                    let filter_id = self.filter_id;
                    self.outcome = Some(FilterConfigureOutcome::Failed {
                        failed_step: FilterConfigureStep::ValidateSettings,
                    });
                    return (self, Err(DemuxRuntimeError::invalid_state(filter_id)));
                }
            };
            if source_snapshot.generation != source_filter_generation
                || source_snapshot.state.is_closed_or_failed()
                || source_snapshot.tpid.is_some()
                    && config.tpid.is_some()
                    && source_snapshot.tpid != config.tpid
            {
                let filter_id = self.filter_id;
                self.outcome = Some(FilterConfigureOutcome::Failed {
                    failed_step: FilterConfigureStep::ValidateSettings,
                });
                return (self, Err(DemuxRuntimeError::invalid_state(filter_id)));
            }
        }
        if let Err(error) = demux.validate_source_filter_reconfigure(self.filter_id, config.tpid) {
            self.outcome = Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateSettings,
            });
            return (self, Err(error));
        }
        // 設定の同異にかかわらず、予約不能ならFMQ・設定を変更する前に拒否する。
        if snapshot.has_started_once && snapshot.next_start_id.checked_add(1).is_none() {
            self.outcome = Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::Commit,
            });
            let filter_id = self.filter_id;
            return (
                self,
                Err(DemuxRuntimeError::generation_exhausted(Some(filter_id))),
            );
        }
        if snapshot.pipeline_config.as_ref() == Some(&config)
            && snapshot.pes_stream_id == pes_stream_id
            && snapshot.section_config == section_config
        {
            // 同一設定ではFMQと対応する未配送通知（投影済みを含む）を保持する。
            // 古いstartIdだけを新しい予約で置換する。
            if snapshot.has_started_once {
                self.record_step(FilterConfigureStep::ValidateCallbackDelivery);
                if let Err(error) =
                    demux.validate_callback_delivery_for_same_configure(self.filter_id)
                {
                    self.record_step(FilterConfigureStep::QuarantineAfterValidationFailure);
                    self.outcome = Some(FilterConfigureOutcome::QuarantinedBeforeCommit {
                        failed_step: FilterConfigureStep::ValidateCallbackDelivery,
                        cleanup_error: demux.quarantine_filter_runtime(self.filter_id),
                    });
                    return (self, Err(error));
                }
            }
            if let Err(error) = demux.schedule_filter_start_id_after_reconfigure(self.filter_id) {
                self.outcome = Some(FilterConfigureOutcome::Failed {
                    failed_step: FilterConfigureStep::Commit,
                });
                return (self, Err(error));
            }
            self.record_step(FilterConfigureStep::Commit);
            let outcome = FilterConfigureOutcome::Noop;
            self.outcome = Some(outcome);
            return (self, Ok(outcome));
        }
        self.record_step(FilterConfigureStep::ApplySoftDemuxConfig);
        if let Err(err) = demux.configure_filter_runtime_with_full_config(
            self.filter_id,
            config,
            pes_stream_id,
            section_config,
        ) {
            if err.kind == DemuxRuntimeErrorKind::FilterMissing {
                self.outcome = Some(FilterConfigureOutcome::Failed {
                    failed_step: FilterConfigureStep::ApplySoftDemuxConfig,
                });
                return (self, Err(err));
            }
            demux.quarantine_filter_runtime(self.filter_id);
            self.record_step(FilterConfigureStep::QuarantineOnRollbackFailure);
            self.outcome = Some(FilterConfigureOutcome::Quarantined {
                failed_step: FilterConfigureStep::ApplySoftDemuxConfig,
                rollback_step: FilterConfigureStep::RollbackSoftDemuxConfig,
                rollback_error: err.kind,
            });
            return (self, Err(err));
        }
        if let Err(error) = demux.schedule_filter_start_id_after_reconfigure(self.filter_id) {
            demux.quarantine_filter_runtime(self.filter_id);
            self.record_step(FilterConfigureStep::QuarantineOnRollbackFailure);
            self.outcome = Some(FilterConfigureOutcome::Quarantined {
                failed_step: FilterConfigureStep::Commit,
                rollback_step: FilterConfigureStep::RollbackSoftDemuxConfig,
                rollback_error: error.kind,
            });
            return (self, Err(error));
        }
        self.record_step(FilterConfigureStep::Commit);
        let outcome = FilterConfigureOutcome::Committed;
        self.outcome = Some(outcome);
        (self, Ok(outcome))
    }
}

impl DvrConfigureTxn {
    pub(crate) fn new(dvr_id: i32) -> Self {
        Self {
            dvr_id,
            steps: Vec::new(),
            outcome: None,
        }
    }
    fn record_step(&mut self, step: DvrConfigureStep) {
        self.steps.push(step);
    }
    #[cfg(test)]
    pub(crate) fn outcome(&self) -> Option<DvrConfigureOutcome> {
        self.outcome
    }
    fn report(&self) -> DvrConfigureReport {
        DvrConfigureReport {
            steps: self.steps.clone(),
            outcome: self.outcome,
        }
    }

    pub(crate) fn configure(
        mut self,
        demux: &mut DemuxRuntime,
    ) -> (Self, Result<DvrConfigureOutcome, DemuxRuntimeError>) {
        self.record_step(DvrConfigureStep::ValidateState);
        let snapshot: DvrRuntimeSnapshot = match demux.dvr(self.dvr_id).map(|dvr| dvr.snapshot()) {
            Some(snapshot) => snapshot,
            None => {
                let dvr_id = self.dvr_id;
                self.outcome = Some(DvrConfigureOutcome::Failed {
                    failed_step: DvrConfigureStep::ValidateState,
                });
                return (self, Err(DemuxRuntimeError::dvr_missing(dvr_id)));
            }
        };
        self.record_step(DvrConfigureStep::ValidateSettings);
        self.record_step(DvrConfigureStep::ResetPlaybackAssembler);
        self.record_step(DvrConfigureStep::ApplySoftDemuxConfig);
        if let Err(err) = demux.configure_dvr_runtime(self.dvr_id) {
            if err.kind == DemuxRuntimeErrorKind::GenerationExhausted {
                self.outcome = Some(DvrConfigureOutcome::Failed {
                    failed_step: DvrConfigureStep::ApplySoftDemuxConfig,
                });
                return (self, Err(err));
            }
            self.record_step(DvrConfigureStep::RollbackSoftDemuxConfig);
            if let Err(rollback_err) = demux.restore_dvr_snapshot(self.dvr_id, snapshot) {
                demux.quarantine();
                self.record_step(DvrConfigureStep::QuarantineOnRollbackFailure);
                self.outcome = Some(DvrConfigureOutcome::Quarantined {
                    failed_step: DvrConfigureStep::ApplySoftDemuxConfig,
                    rollback_step: DvrConfigureStep::RollbackSoftDemuxConfig,
                    rollback_error: rollback_err.kind,
                });
            } else {
                self.outcome = Some(DvrConfigureOutcome::RolledBack {
                    failed_step: DvrConfigureStep::ApplySoftDemuxConfig,
                    rollback_step: DvrConfigureStep::RollbackSoftDemuxConfig,
                });
            }
            return (self, Err(err));
        }
        self.record_step(DvrConfigureStep::Commit);
        let outcome = DvrConfigureOutcome::Committed;
        self.outcome = Some(outcome);
        (self, Ok(outcome))
    }
}

pub(crate) fn configure_filter_runtime(
    demux: &mut DemuxRuntime,
    filter_id: i32,
    config: FilterConfig,
) -> (
    FilterConfigureReport,
    Result<FilterConfigureOutcome, DemuxRuntimeError>,
) {
    let pes_stream_id = match &config.kind {
        crate::config::FilterConfigKind::TsPes(settings) => Some(settings.stream_id),
        _ => None,
    };
    let section_config = config.section_runtime_config();
    let (txn, result) = FilterConfigureTxn::new(filter_id).configure_with_pes_stream_id(
        demux,
        config.open_type.pipeline_open_kind(),
        config.pipeline_config(),
        pes_stream_id,
        section_config,
    );
    (txn.report(), result)
}

pub(crate) fn configure_dvr_runtime(
    demux: &mut DemuxRuntime,
    dvr_id: i32,
) -> (
    DvrConfigureReport,
    Result<DvrConfigureOutcome, DemuxRuntimeError>,
) {
    let (txn, result) = DvrConfigureTxn::new(dvr_id).configure(demux);
    (txn.report(), result)
}
