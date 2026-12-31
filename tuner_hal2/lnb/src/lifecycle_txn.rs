use crate::runtime::{LnbBackendApplyOutcome, LnbOwnerIdentity, LnbRuntime, LnbRuntimeState};
use crate::{LnbFailureKind, LnbFailureRecord, LnbFailureStep};
use maleicacid_tuner_hal2_common::LnbRuntimeId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbLifecycleReason {
    PublicClose,
    OwnerLoss,
}

/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::PreparedLnbClose;
/// fn forge(ticket: PreparedLnbClose) {
///     let _ = PreparedLnbClose { logical_close: true, ..ticket };
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_lnb::PreparedLnbClose;
/// fn alter(mut ticket: PreparedLnbClose) {
///     ticket.logical_close = true;
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::PreparedLnbClose;
/// fn duplicate(ticket: PreparedLnbClose) {
///     let _ = ticket.clone();
/// }
/// ```
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbRailRegistry, PreparedLnbClose};
/// fn borrowed(registry: &mut LnbRailRegistry, ticket: &PreparedLnbClose) {
///     let _ = registry.finish_close(maleicacid_tuner_hal2_common::LnbRuntimeId(1), ticket, LnbBackendApplyOutcome::Applied);
/// }
/// ```
#[must_use = "準備済みLNB closeはbackend結果を正確に1件消費する必要があります"]
#[derive(Debug, Eq, PartialEq)]
pub struct PreparedLnbClose {
    owner_identity: LnbOwnerIdentity,
    lnb_id: LnbRuntimeId,
    expected_generation: u64,
    already_released: bool,
    recovery: Option<LnbFailureRecord>,
    reason: LnbLifecycleReason,
    logical_close: bool,
}

impl PreparedLnbClose {
    pub(crate) fn matches_runtime(&self, runtime: &LnbRuntime) -> bool {
        runtime.owner_identity() == &self.owner_identity
            && runtime.lnb_id() == self.lnb_id
            && runtime.generation() == self.expected_generation
            && if self.already_released {
                runtime.state() == LnbRuntimeState::Closed || runtime.has_released_drop_leak()
            } else {
                runtime.state()
                    == (LnbRuntimeState::Closing {
                        logical: self.logical_close,
                    })
            }
    }

    pub const fn lnb_id(&self) -> LnbRuntimeId {
        self.lnb_id
    }

    pub(crate) const fn reason(&self) -> LnbLifecycleReason {
        self.reason
    }

    pub(crate) const fn is_logical_close(&self) -> bool {
        !self.already_released && self.logical_close
    }

    pub const fn requires_backend_io(&self) -> bool {
        !self.already_released && !self.logical_close
    }
}

/// レール所有者が他endpointの需要と自endpointの固定給電解放を確認したclose。
pub(crate) fn prepare_lnb_close_for_rail(
    runtime: &mut LnbRuntime,
    reason: LnbLifecycleReason,
    logical_close: bool,
) -> Result<PreparedLnbClose, LnbFailureRecord> {
    // レールの確定値・他需要を確認した論理closeの場合だけ既解放として扱う。
    let released_drop_cleanup = logical_close
        && reason == LnbLifecycleReason::OwnerLoss
        && runtime.has_released_drop_leak();
    prepare_lnb_close_with_shared_rail(runtime, reason, logical_close, released_drop_cleanup)
}

fn prepare_lnb_close_with_shared_rail(
    runtime: &mut LnbRuntime,
    reason: LnbLifecycleReason,
    logical_close: bool,
    released_drop_cleanup: bool,
) -> Result<PreparedLnbClose, LnbFailureRecord> {
    if logical_close
        && runtime.state() == LnbRuntimeState::Quarantined
        && !(reason == LnbLifecycleReason::OwnerLoss && runtime.has_only_drop_leak())
    {
        return Err(LnbFailureRecord {
            lnb_id: runtime.lnb_id().0,
            kind: LnbFailureKind::InvalidState,
            step: LnbFailureStep::ValidateState,
        });
    }
    let recovery = runtime.begin_close(reason, released_drop_cleanup, logical_close)?;
    Ok(PreparedLnbClose {
        owner_identity: runtime.owner_identity().clone(),
        lnb_id: runtime.lnb_id(),
        expected_generation: runtime.generation(),
        already_released: runtime.state() == LnbRuntimeState::Closed || released_drop_cleanup,
        recovery,
        reason,
        logical_close,
    })
}

pub(crate) fn finish_lnb_close(
    runtime: &mut LnbRuntime,
    prepared: PreparedLnbClose,
    backend_result: LnbBackendApplyOutcome,
) -> Result<(), LnbFailureRecord> {
    if !prepared.matches_runtime(runtime) {
        return Err(LnbFailureRecord {
            lnb_id: runtime.lnb_id().0,
            kind: LnbFailureKind::InvalidState,
            step: LnbFailureStep::ValidateState,
        });
    }
    if prepared.already_released {
        // 既解放のcloseは冪等だが、実行先の明示拒否を成功へ変換しない。
        return match backend_result {
            LnbBackendApplyOutcome::Applied => Ok(()),
            LnbBackendApplyOutcome::Rejected(kind) => Err(LnbFailureRecord {
                lnb_id: runtime.lnb_id().0,
                kind,
                step: LnbFailureStep::ValidateState,
            }),
            LnbBackendApplyOutcome::Indeterminate => Err(LnbFailureRecord {
                lnb_id: runtime.lnb_id().0,
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::ValidateState,
            }),
        };
    }
    if let Some(original) = prepared.recovery {
        if let Some(failure) = runtime.record_recovery_failure(original, backend_result) {
            return Err(failure);
        }
    }
    match backend_result {
        LnbBackendApplyOutcome::Applied => {}
        LnbBackendApplyOutcome::Rejected(kind) => {
            return Err(runtime.record_failure(kind, LnbFailureStep::ApplyBackend));
        }
        LnbBackendApplyOutcome::Indeterminate => {
            return Err(runtime.quarantine_indeterminate_backend(LnbFailureStep::ApplyBackend));
        }
    }
    if prepared.logical_close {
        runtime.commit_logical_close();
    } else {
        runtime.commit_successful_close();
    }
    Ok(())
}
