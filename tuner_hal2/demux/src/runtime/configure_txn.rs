use super::demux::{
    DemuxRuntime, DemuxRuntimeError, DemuxRuntimeErrorKind, DvrRuntimeConfigureRequest,
};
use super::filter::{FilterRuntimeState, FilterSource};
use crate::config::{FilterConfig, SectionRuntimeConfig};
use crate::packet_pipeline::{FilterPipelineConfig, PipelineOpenKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterConfigureStep {
    ValidateState,
    ValidateSettings,
    ValidateCallbackDelivery,
    QuarantineAfterValidationFailure,
    ApplySoftDemuxConfig,
    Commit,
    QuarantineAfterConfigFailure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DvrConfigureStep {
    ValidateState,
    ApplySoftDemuxConfig,
    QuarantineOnGenerationExhausted,
    Commit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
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
    Quarantined {
        failed_step: FilterConfigureStep,
        cleanup_error: Option<DemuxRuntimeError>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DvrConfigureOutcome {
    Committed,
    Failed {
        failed_step: DvrConfigureStep,
    },
    QuarantinedOnGenerationExhausted {
        cleanup_error: Option<DemuxRuntimeError>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilterConfigureReport {
    steps: Vec<FilterConfigureStep>,
    outcome: Option<FilterConfigureOutcome>,
}

impl FilterConfigureReport {
    pub fn steps(&self) -> &[FilterConfigureStep] {
        &self.steps
    }

    pub fn outcome(&self) -> Option<FilterConfigureOutcome> {
        self.outcome.clone()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DvrConfigureReport {
    steps: Vec<DvrConfigureStep>,
    outcome: DvrConfigureOutcome,
}

impl DvrConfigureReport {
    pub fn steps(&self) -> &[DvrConfigureStep] {
        &self.steps
    }

    pub fn outcome(&self) -> &DvrConfigureOutcome {
        &self.outcome
    }
}

#[derive(Debug, Default)]
pub(crate) struct FilterConfigureTxn {
    filter_id: i32,
    steps: Vec<FilterConfigureStep>,
    outcome: Option<FilterConfigureOutcome>,
}
impl FilterConfigureTxn {
    pub(crate) fn new(filter_id: i32) -> Self {
        Self {
            filter_id,
            steps: Vec::new(),
            outcome: None,
        }
    }
    fn record_step(&mut self, step: FilterConfigureStep) {
        self.steps.push(step);
    }
    #[cfg(test)]
    pub(crate) fn outcome(&self) -> Option<FilterConfigureOutcome> {
        self.outcome.clone()
    }
    fn into_report(self) -> FilterConfigureReport {
        FilterConfigureReport {
            steps: self.steps,
            outcome: self.outcome,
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
        let filter = match demux.filter_runtime(self.filter_id) {
            Ok(filter) => filter,
            Err(err) => {
                self.outcome = Some(FilterConfigureOutcome::Failed {
                    failed_step: FilterConfigureStep::ValidateState,
                });
                return (self, Err(err));
            }
        };
        if filter.state().is_closed_or_failed() || filter.state() == FilterRuntimeState::Started {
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
        if filter.open_kind() != open_kind {
            let filter_id = self.filter_id;
            self.outcome = Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateSettings,
            });
            return (self, Err(DemuxRuntimeError::invalid_state(filter_id)));
        }
        if let FilterSource::SourceFilter {
            source_filter_id,
            source_filter_generation,
        } = filter.source()
        {
            let source = match demux.filter_runtime(source_filter_id) {
                Ok(filter) => filter,
                Err(_) => {
                    let filter_id = self.filter_id;
                    self.outcome = Some(FilterConfigureOutcome::Failed {
                        failed_step: FilterConfigureStep::ValidateSettings,
                    });
                    return (self, Err(DemuxRuntimeError::invalid_state(filter_id)));
                }
            };
            if source.generation() != source_filter_generation
                || source.state().is_closed_or_failed()
                || source.tpid().is_some() && config.tpid.is_some() && source.tpid() != config.tpid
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
        if !filter.can_schedule_start_id_after_reconfigure() {
            self.outcome = Some(FilterConfigureOutcome::Failed {
                failed_step: FilterConfigureStep::ValidateSettings,
            });
            let filter_id = self.filter_id;
            return (
                self,
                Err(DemuxRuntimeError::generation_exhausted(Some(filter_id))),
            );
        }
        if filter.configuration_matches(&config, pes_stream_id, section_config.as_ref()) {
            // 同一設定ではFMQと対応する未配送通知（投影済みを含む）を保持する。
            // 古いstartIdだけを新しい予約で置換する。
            if filter.has_started_once() {
                self.record_step(FilterConfigureStep::ValidateCallbackDelivery);
                if let Err(error) =
                    demux.validate_callback_delivery_for_same_configure(self.filter_id)
                {
                    self.record_step(FilterConfigureStep::QuarantineAfterValidationFailure);
                    self.outcome = Some(FilterConfigureOutcome::QuarantinedBeforeCommit {
                        failed_step: FilterConfigureStep::ValidateCallbackDelivery,
                        cleanup_error: demux.quarantine_filter_runtime(self.filter_id).err(),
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
            self.outcome = Some(outcome.clone());
            return (self, Ok(outcome));
        }
        self.record_step(FilterConfigureStep::ApplySoftDemuxConfig);
        if let Err(err) = demux.configure_filter_runtime_with_full_config(
            self.filter_id,
            config,
            pes_stream_id,
            section_config,
        ) {
            self.record_step(FilterConfigureStep::QuarantineAfterConfigFailure);
            self.outcome = Some(FilterConfigureOutcome::Quarantined {
                failed_step: FilterConfigureStep::ApplySoftDemuxConfig,
                cleanup_error: err.isolation_error().cloned(),
            });
            return (self, Err(err));
        }
        if let Err(error) = demux.schedule_filter_start_id_after_reconfigure(self.filter_id) {
            let error =
                error.with_isolation_result(demux.quarantine_filter_runtime(self.filter_id));
            self.record_step(FilterConfigureStep::QuarantineAfterConfigFailure);
            self.outcome = Some(FilterConfigureOutcome::Quarantined {
                failed_step: FilterConfigureStep::Commit,
                cleanup_error: error.isolation_error().cloned(),
            });
            return (self, Err(error));
        }
        self.record_step(FilterConfigureStep::Commit);
        let outcome = FilterConfigureOutcome::Committed;
        self.outcome = Some(outcome.clone());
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
    (txn.into_report(), result)
}

pub(crate) fn configure_dvr_runtime(
    demux: &mut DemuxRuntime,
    request: DvrRuntimeConfigureRequest,
) -> (
    DvrConfigureReport,
    Result<DvrConfigureOutcome, DemuxRuntimeError>,
) {
    let mut steps = vec![DvrConfigureStep::ValidateState];
    let result = demux.apply_dvr_configuration(request);
    if matches!(&result, Err(error) if error.kind == DemuxRuntimeErrorKind::DvrMissing) {
        return (
            DvrConfigureReport {
                steps,
                outcome: DvrConfigureOutcome::Failed {
                    failed_step: DvrConfigureStep::ValidateState,
                },
            },
            result.map(|()| DvrConfigureOutcome::Committed),
        );
    }
    steps.push(DvrConfigureStep::ApplySoftDemuxConfig);
    let outcome = match &result {
        Ok(()) => {
            steps.push(DvrConfigureStep::Commit);
            DvrConfigureOutcome::Committed
        }
        Err(error) if error.kind == DemuxRuntimeErrorKind::GenerationExhausted => {
            steps.push(DvrConfigureStep::QuarantineOnGenerationExhausted);
            DvrConfigureOutcome::QuarantinedOnGenerationExhausted {
                cleanup_error: error.isolation_error().cloned(),
            }
        }
        Err(_) => DvrConfigureOutcome::Failed {
            failed_step: DvrConfigureStep::ApplySoftDemuxConfig,
        },
    };
    (
        DvrConfigureReport { steps, outcome },
        result.map(|()| DvrConfigureOutcome::Committed),
    )
}
