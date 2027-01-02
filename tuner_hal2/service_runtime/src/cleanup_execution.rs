use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use maleicacid_tuner_hal2_common::{
    HalError, LockPoisonDiagnostic, PoisonTrackedMutex, RuntimeLockKind,
};

use crate::diagnostics::{saturating_increment_atomic_u64, BoundedDiagnosticStore};

pub trait CleanupExecutionStepOutcome {
    type Failure: Clone;

    fn result(&self) -> Result<(), Self::Failure>;

    fn into_result(self) -> Result<(), Self::Failure>;
}

#[derive(Clone, Debug)]
pub struct CleanupExecutionReport<TStepOutcome, TFailure> {
    outcomes: Vec<TStepOutcome>,
    _failure: PhantomData<fn() -> TFailure>,
}

impl<TStepOutcome, TFailure> Default for CleanupExecutionReport<TStepOutcome, TFailure> {
    fn default() -> Self {
        Self::new()
    }
}

impl<TStepOutcome, TFailure> CleanupExecutionReport<TStepOutcome, TFailure> {
    pub fn new() -> Self {
        Self {
            outcomes: Vec::new(),
            _failure: PhantomData,
        }
    }

    pub fn push(&mut self, outcome: TStepOutcome) {
        self.outcomes.push(outcome);
    }

    pub fn outcomes(&self) -> &[TStepOutcome] {
        &self.outcomes
    }

    pub(crate) fn outcomes_mut(&mut self) -> &mut [TStepOutcome] {
        &mut self.outcomes
    }
}

impl<TStepOutcome, TFailure> CleanupExecutionReport<TStepOutcome, TFailure>
where
    TStepOutcome: CleanupExecutionStepOutcome<Failure = TFailure>,
    TFailure: Clone,
{
    pub fn first_error(&self) -> Option<TFailure> {
        self.outcomes
            .iter()
            .filter_map(|outcome| outcome.result().err())
            .next()
    }

    pub fn into_result(self) -> Result<(), TFailure> {
        match self
            .outcomes
            .into_iter()
            .find_map(|outcome| outcome.into_result().err())
        {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct CleanupExecutionDiagnosticSnapshot<TRecord> {
    records: Vec<TRecord>,
    dropped_count: u64,
    record_failure_count: u64,
}

impl<TRecord> CleanupExecutionDiagnosticSnapshot<TRecord> {
    pub fn new(records: Vec<TRecord>, dropped_count: u64) -> Self {
        Self::new_with_record_failure_count(records, dropped_count, 0)
    }

    pub fn new_with_record_failure_count(
        records: Vec<TRecord>,
        dropped_count: u64,
        record_failure_count: u64,
    ) -> Self {
        Self {
            records,
            dropped_count,
            record_failure_count,
        }
    }

    pub fn records(&self) -> &[TRecord] {
        &self.records
    }

    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    pub const fn record_failure_count(&self) -> u64 {
        self.record_failure_count
    }
}

#[derive(Clone, Debug)]
pub struct SharedCleanupDiagnostics<TRecord> {
    records: Arc<PoisonTrackedMutex<BoundedDiagnosticStore<TRecord>>>,
    record_failure_count: Arc<AtomicU64>,
}

impl<TRecord> SharedCleanupDiagnostics<TRecord> {
    pub fn new(limit: usize, kind: RuntimeLockKind) -> Self {
        Self {
            records: Arc::new(PoisonTrackedMutex::new(
                BoundedDiagnosticStore::new(limit),
                kind,
            )),
            record_failure_count: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl<TRecord> SharedCleanupDiagnostics<TRecord>
where
    TRecord: Clone,
{
    fn poison_error(&self, poison: LockPoisonDiagnostic) -> HalError {
        HalError::CleanupDiagnosticLockPoisoned {
            poison,
            record_failure_count: self.record_failure_count.load(Ordering::Relaxed),
        }
    }

    pub fn record(&self, record: TRecord) -> Result<(), HalError> {
        let mut records = self.records.lock().map_err(|poison| {
            saturating_increment_atomic_u64(
                &self.record_failure_count,
                std::any::type_name::<TRecord>(),
            );
            self.poison_error(poison)
        })?;
        records.push(record);
        Ok(())
    }

    pub fn snapshot(&self) -> Result<CleanupExecutionDiagnosticSnapshot<TRecord>, HalError> {
        let records = self
            .records
            .lock()
            .map_err(|poison| self.poison_error(poison))?;
        Ok(
            CleanupExecutionDiagnosticSnapshot::new_with_record_failure_count(
                records.as_slice().to_vec(),
                records.dropped_count(),
                self.record_failure_count.load(Ordering::Relaxed),
            ),
        )
    }

    pub fn clear(&self) -> Result<(), HalError> {
        let mut records = self
            .records
            .lock()
            .map_err(|poison| self.poison_error(poison))?;
        records.clear();
        self.record_failure_count.store(0, Ordering::Relaxed);
        Ok(())
    }
}

impl Default
    for SharedCleanupDiagnostics<crate::frontend_worker_txn::FrontendWorkerCleanupDiagnosticRecord>
{
    fn default() -> Self {
        Self::new(
            crate::diagnostics::DEFAULT_DIAGNOSTIC_STORE_LIMIT,
            RuntimeLockKind::FrontendWorkerCleanupDiagnostics,
        )
    }
}

impl Default for SharedCleanupDiagnostics<crate::object_close_txn::ObjectCleanupDiagnosticRecord> {
    fn default() -> Self {
        Self::new(
            crate::diagnostics::DEFAULT_DIAGNOSTIC_STORE_LIMIT,
            RuntimeLockKind::ObjectCleanupDiagnostics,
        )
    }
}

#[cfg(test)]
impl<TRecord> SharedCleanupDiagnostics<TRecord> {
    pub(crate) fn poison_for_test(&self) {
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = self.records.lock().unwrap();
            panic!("後片付け診断の汚染を注入");
        }))
        .is_err());
    }
}

#[cfg(test)]
mod frontend_diagnostic_tests {
    use super::*;
    use crate::frontend_worker_txn::{
        frontend_worker_registry_with_diagnostics, start_registry_worker_fixture,
    };
    use maleicacid_tuner_hal2_common::FrontendRuntimeId;
    use maleicacid_tuner_hal2_device::{
        FrontendWorkerCancelReason, FrontendWorkerCompletion, FrontendWorkerKind,
        FrontendWorkerStopOutcome,
    };

    #[cfg(target_os = "linux")]
    #[test]
    fn cleanup_record_failure_saturation_survives_stderr_failure() {
        crate::diagnostics::assert_test_survives_stderr_failure(
            module_path!(),
            "saturated_cleanup_record_failure_preserves_typed_error",
        );
    }

    #[test]
    fn saturated_cleanup_record_failure_preserves_typed_error() {
        for kind in [
            RuntimeLockKind::FrontendWorkerCleanupDiagnostics,
            RuntimeLockKind::ObjectCleanupDiagnostics,
        ] {
            let sink = SharedCleanupDiagnostics::new(1, kind);
            sink.poison_for_test();
            sink.record_failure_count
                .store(u64::MAX - 1, Ordering::Relaxed);
            for count in [1, 2] {
                assert!(matches!(
                    sink.record(0),
                    Err(HalError::CleanupDiagnosticLockPoisoned {
                        poison: LockPoisonDiagnostic {
                            lock, poison_count, counter_saturated: false,
                        },
                        record_failure_count: u64::MAX,
                    }) if lock == kind && poison_count == count
                ));
            }
            for result in [sink.snapshot().map(|_| ()), sink.clear()] {
                assert!(matches!(
                    result,
                    Err(HalError::CleanupDiagnosticLockPoisoned {
                        record_failure_count: u64::MAX,
                        ..
                    })
                ));
            }
        }
    }

    #[test]
    fn worker_terminal_sink_poison_counts_actual_failure_without_breaking_cleanup() {
        let service = crate::TunerServiceRuntime::new();
        let sink = service.frontend_worker_cleanup_diagnostic_sink();
        sink.poison_for_test();
        let mut registry = frontend_worker_registry_with_diagnostics(sink.clone());
        let mut expected_record_failures = 0;
        let mut queries = 0;
        for kind in [FrontendWorkerKind::Tune, FrontendWorkerKind::Scan] {
            for failure in [false, true] {
                let result = if failure {
                    Err(HalError::Unsupported("実workerの操作失敗"))
                } else {
                    Ok(())
                };
                let worker_result = result.clone();
                start_registry_worker_fixture(
                    &mut registry,
                    FrontendRuntimeId(15),
                    kind,
                    12,
                    move |_| FrontendWorkerCompletion::new(worker_result, Ok(())),
                )
                .unwrap();
                let outcome = registry
                    .request_stop_for_join(
                        FrontendRuntimeId(15),
                        kind,
                        FrontendWorkerCancelReason::StopRequested,
                    )
                    .complete();
                assert!(matches!(outcome, FrontendWorkerStopOutcome::Completed {
                    result: actual, cleanup_result: Ok(()), ..
                } if actual == result));
                assert!(!registry.has_cleanup_obligations());
                expected_record_failures += u64::from(failure);
                queries += 1;
                let error = service.frontend_worker_cleanup_diagnostics().unwrap_err();
                assert!(matches!(error, HalError::CleanupDiagnosticLockPoisoned {
                    poison: LockPoisonDiagnostic { lock: RuntimeLockKind::FrontendWorkerCleanupDiagnostics, poison_count, counter_saturated: false },
                    record_failure_count,
                } if record_failure_count == expected_record_failures && poison_count == expected_record_failures + queries));
                let repeated = registry
                    .request_stop_for_join(
                        FrontendRuntimeId(15),
                        kind,
                        FrontendWorkerCancelReason::StopRequested,
                    )
                    .complete();
                assert_eq!(repeated, FrontendWorkerStopOutcome::NotRunning);
                queries += 1;
                let error = service.frontend_worker_cleanup_diagnostics().unwrap_err();
                assert!(matches!(error, HalError::CleanupDiagnosticLockPoisoned {
                    poison: LockPoisonDiagnostic { lock: RuntimeLockKind::FrontendWorkerCleanupDiagnostics, poison_count, counter_saturated: false },
                    record_failure_count,
                } if record_failure_count == expected_record_failures && poison_count == expected_record_failures + queries));
            }
        }
        queries += 1;
        let error = sink.clear().unwrap_err();
        assert!(matches!(error, HalError::CleanupDiagnosticLockPoisoned {
            poison: LockPoisonDiagnostic { lock: RuntimeLockKind::FrontendWorkerCleanupDiagnostics, poison_count, counter_saturated: false },
            record_failure_count,
        } if record_failure_count == expected_record_failures && poison_count == expected_record_failures + queries));
        queries += 1;
        let error = service.frontend_worker_cleanup_diagnostics().unwrap_err();
        assert!(matches!(error, HalError::CleanupDiagnosticLockPoisoned {
            poison: LockPoisonDiagnostic { lock: RuntimeLockKind::FrontendWorkerCleanupDiagnostics, poison_count, counter_saturated: false },
            record_failure_count,
        } if record_failure_count == expected_record_failures && poison_count == expected_record_failures + queries));
    }
}
