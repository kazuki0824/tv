use maleicacid_tuner_hal2_common::HalError;
use maleicacid_tuner_hal2_device::{
    FrontendRuntimeState, FrontendWorkerCancelReason, FrontendWorkerKind,
};

use crate::boot::TunerServiceRuntime;
use crate::frontend_ops::{
    FrontendWorkerTerminalEvent, FrontendWorkerTerminalEventAcceptance, SharedFrontendRuntime,
};
use crate::frontend_worker_txn::{
    cleanup_frontend_object_after_close_begin, record_frontend_worker_terminal_failure,
    FrontendCloseCleanupReport,
};
use crate::worker_failure_classifier::WorkerFailureClassifier;
use crate::ObjectDomainCleanupCommand;

/// frontend固有terminal処理をまとめるcall-local orchestration。
/// genericなstop、wake、join、reaping stateは`WorkerRuntime`が引き続き所有する。
pub struct FrontendWorkerTerminationUseCase;

impl FrontendWorkerTerminationUseCase {
    pub(crate) fn accept_worker_terminal(
        runtime: &mut TunerServiceRuntime,
        event: FrontendWorkerTerminalEvent,
    ) -> Result<FrontendWorkerTerminalEventAcceptance, HalError> {
        let snapshot = runtime
            .query()
            .frontend_runtime_snapshot(event.frontend_id())?;
        if snapshot.generation != event.owner_generation() {
            return Ok(FrontendWorkerTerminalEventAcceptance::DiscardedStale);
        }

        let record_terminal = event.claim_terminal_diagnostic();

        let frontend_id = event.frontend_id();
        let owner_generation = event.owner_generation();
        let worker_kind = event.worker_kind();
        let completed_normally = event.completed_normally();
        let terminal_failure = WorkerFailureClassifier::classify_terminal(
            event.into_terminal_result(),
            "frontend worker panicked or could not be joined",
        )
        .into_failure();

        if record_terminal {
            if let Some((category, error)) = terminal_failure.as_ref() {
                // 診断store失敗はcounterへ残るが、正本state受理やcleanup資源寿命へ昇格させない。
                let _diagnostic_result = record_frontend_worker_terminal_failure(
                    runtime,
                    frontend_id,
                    worker_kind,
                    owner_generation,
                    *category,
                    error.clone(),
                );
            }
        }

        // 診断を先に受け取った経路があっても、現行操作の状態更新を省かない。
        // 状態更新の一回性は従来どおり現在世代とTuning/Scanningの判定で保つ。

        if matches!(
            snapshot.state,
            FrontendRuntimeState::Tuning { .. } | FrontendRuntimeState::Scanning { .. }
        ) {
            if let Some((_, error)) = terminal_failure {
                match worker_kind {
                    FrontendWorkerKind::Tune => runtime
                        .frontend_txn()
                        .mark_frontend_tune_worker_failed(frontend_id, owner_generation, error)?,
                    FrontendWorkerKind::Scan => runtime
                        .frontend_txn()
                        .mark_frontend_scan_session_backend_failed(frontend_id, owner_generation)?,
                }
            } else if completed_normally
                && worker_kind == FrontendWorkerKind::Tune
                && matches!(snapshot.state, FrontendRuntimeState::Tuning { generation } if generation == owner_generation)
            {
                // NO_SIGNALは既にIdleへ遷移済み。取消しは停止txnが所有する。
                // 現行Tuneの正常終了(入力EOF)で監視が終わった場合、
                // 過去のlockを残さずUnknownへ戻す。RFの喪失とは断定しない。
                runtime
                    .frontend_txn()
                    .clear_frontend_live_reader_descriptor_and_idle(frontend_id)?;
            }
        }

        Ok(FrontendWorkerTerminalEventAcceptance::Accepted)
    }

    pub fn cleanup_after_close_begin(
        runtime: SharedFrontendRuntime,
        command: ObjectDomainCleanupCommand,
        reason: FrontendWorkerCancelReason,
    ) -> Result<FrontendCloseCleanupReport, HalError> {
        cleanup_frontend_object_after_close_begin(runtime, command, reason)
    }
}
