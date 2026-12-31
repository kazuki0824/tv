mod apply_txn;
mod lifecycle_txn;
mod rail_registry;
mod runtime;

pub use apply_txn::PreparedLnbStateApply;
pub use lifecycle_txn::{LnbLifecycleReason, PreparedLnbClose};
pub use rail_registry::{
    FixedPowerBeginReservation, FixedPowerLeaseAcquisition, FixedPowerLeaseIdentity,
    FixedPowerLeaseRelease, FixedPowerLeaseRetention, LnbCompletionFailure, LnbRailRegistry,
};
pub use runtime::{
    LnbBackendApplyOutcome, LnbBackendOps, LnbDiseqcMessage, LnbElectricalState, LnbRuntime,
    LnbRuntimeState, LnbTone, LnbVoltage,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbFailureKind {
    InvalidState,
    BackendApplyFailed,
    DiseqcInvalidMessage,
    DiseqcUnsupported,
    GenerationOverflow,
    DropWithoutClose,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbFailureStep {
    ValidateState,
    MarkClosing,
    BuildSafeState,
    AdvanceGeneration,
    ApplyBackend,
    CommitRegistry,
    ClearRuntimeCallbackState,
    SendDiseqc,
    CommitClosed,
    DropLeakRecord,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LnbFailureRecord {
    pub lnb_id: i32,
    pub kind: LnbFailureKind,
    pub step: LnbFailureStep,
}
