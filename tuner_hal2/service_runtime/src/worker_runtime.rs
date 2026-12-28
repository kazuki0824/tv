pub use maleicacid_tuner_hal2_control_core::{
    WorkerContext, WorkerHandle, WorkerRuntime, WorkerRuntimeReaperGroupUpdate,
    WorkerRuntimeReaperPending, WorkerRuntimeReaperQueue, WorkerRuntimeReaperReservation,
    WorkerRuntimeSupervisor, WorkerRuntimeSupervisorAction, WorkerRuntimeSupervisorActiveEntry,
    WorkerRuntimeSupervisorReapingEntry, WorkerRuntimeSupervisorStartDisposition,
    WorkerRuntimeSupervisorStartOperation, WorkerRuntimeSupervisorStopDisposition,
    WorkerRuntimeWakeHandle, WorkerTerminalResult,
};

pub fn join_worker_classified<T>(
    worker: WorkerRuntime<T>,
) -> crate::diagnostics::ClassifiedWorkerTerminalResult<T> {
    crate::worker_failure_classifier::WorkerFailureClassifier::classify_terminal(
        worker.join(),
        "worker panicked or could not be joined",
    )
}
