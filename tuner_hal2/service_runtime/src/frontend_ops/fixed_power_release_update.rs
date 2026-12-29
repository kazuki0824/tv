use crate::registry::FrontendRuntimeId;
use maleicacid_tuner_hal2_lnb::FixedPowerLeaseIdentity;

/// 解放証跡の変更票は正規のFrontend操作確定経路だけが発行する。
/// enum（操作内容）や読み取り用証跡だけではregistryを変更できない。
#[must_use]
pub(crate) struct FixedPowerReleaseUpdate {
    pub(super) id: FrontendRuntimeId,
    pub(super) lease: FixedPowerLeaseIdentity,
    pub(super) generation: u64,
    pub(super) action: FixedPowerReleaseAction,
}

pub(crate) enum FixedPowerReleaseAction {
    Terminal,
    Continuation,
    DeferRecovery,
    AdvanceContinuation { previous_generation: u64 },
    Claim(crate::registry::FixedPowerReleaseEvidence),
    AttemptRecovery,
}

impl FixedPowerReleaseUpdate {
    pub(crate) fn into_parts(
        self,
    ) -> (
        FrontendRuntimeId,
        FixedPowerLeaseIdentity,
        u64,
        FixedPowerReleaseAction,
    ) {
        (self.id, self.lease, self.generation, self.action)
    }
}
