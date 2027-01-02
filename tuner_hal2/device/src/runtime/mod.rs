//! frontend device runtime。
//!
//! frontend backend runtime状態とtune transaction境界を所有する。AIDL objectは公開せず、demux ledgerを直接更新しない。

mod backend_worker;
mod frontend_runtime;
mod frontend_worker;
mod live_pump;
mod reader;
mod scan_session;
pub(crate) mod thread_result_owner;
pub(crate) mod tune_txn;

pub use backend_worker::{
    apply_frontend_backend_lnb_voltage_classified, run_frontend_backend_tune_worker,
    run_frontend_backend_tune_worker_with_previous, FrontendBackendLnbApplyOutcome,
    FrontendBackendLnbApplyPlan, FrontendBackendSession, FrontendBackendSessionKind,
    FrontendBackendSubmitFailure, FrontendBackendTunePlan, FrontendControlFd, FrontendLnbVoltage,
    FrontendTmccPartialReceptionObservation, FrontendTmccTsidListObservation,
    Px4ChannelApplyResult,
};
pub use frontend_runtime::{
    FrontendBackendFailureDiagnostic, FrontendDiagnosticWriteFailure, FrontendRuntime,
    FrontendRuntimeSnapshot, FrontendRuntimeState, FrontendSignalState, FrontendTerminalEvent,
    FrontendTerminalEventKind, FrontendTerminalEventReason,
};
pub use frontend_worker::{
    FrontendWorkerCancelReason, FrontendWorkerCompletion, FrontendWorkerContext,
    FrontendWorkerDiagnostic, FrontendWorkerKind, FrontendWorkerPreparedSubmitTicket,
    FrontendWorkerRegistry, FrontendWorkerStartError, FrontendWorkerStopOutcome,
    FrontendWorkerStopPoll, FrontendWorkerStopTicket, FrontendWorkerSubmitWait,
    FrontendWorkerTerminal,
};
pub use live_pump::{
    FrontendLivePacketSink, FrontendLivePumpJoinOutcome, FrontendLivePumpOwner,
    FrontendLivePumpPrepareFailure, FrontendLivePumpProgress, FrontendLivePumpProgressSnapshot,
    FrontendLivePumpReport, PreparedFrontendLivePump,
};
pub use reader::{FrontendLiveReaderDescriptor, FrontendLiveReaderDescriptorKind};
pub use scan_session::{FrontendScanPhase, FrontendScanSession, FrontendScanTerminalReason};
pub use tune_txn::{BackendTuneRollbackFailure, BackendTuneRollbackStep, BackendTuneStep};
