use std::sync::Arc;

use crate::{LnbFailureKind, LnbFailureRecord, LnbFailureStep, LnbLifecycleReason};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbRuntimeState {
    Open,
    Applying,
    RecoveringFixedPowerOff,
    Closing { logical: bool },
    Failed,
    Closed,
    Quarantined,
}

/// backend operation 1回分の型付き結果。
/// `Rejected`は物理stateが変化しなかったことを証明するが、`Indeterminate`は証明しない。
/// `Indeterminate`の失敗分類はBackendApplyFailedに固定し、操作境界が失敗stepを記録する。
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::{LnbBackendApplyOutcome, LnbFailureKind};
/// let _ = LnbBackendApplyOutcome::Indeterminate(LnbFailureKind::InvalidState);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbBackendApplyOutcome {
    Applied,
    Rejected(LnbFailureKind),
    Indeterminate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbVoltage {
    None,
    Voltage11V,
    Voltage15V,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LnbTone {
    Off,
    On,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LnbElectricalState {
    pub voltage: LnbVoltage,
    pub tone: LnbTone,
    pub satellite_position: Option<i32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LnbDiseqcMessage {
    bytes: Vec<u8>,
}

impl LnbDiseqcMessage {
    pub const MAX_LEN: usize = 64;

    pub fn new(lnb_id: i32, bytes: &[u8]) -> Result<Self, LnbFailureRecord> {
        if bytes.is_empty() || bytes.len() > Self::MAX_LEN {
            return Err(LnbFailureRecord {
                lnb_id,
                kind: LnbFailureKind::DiseqcInvalidMessage,
                step: LnbFailureStep::SendDiseqc,
            });
        }
        Ok(Self {
            bytes: bytes.to_vec(),
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl LnbElectricalState {
    pub const fn safe() -> Self {
        Self {
            voltage: LnbVoltage::None,
            tone: LnbTone::Off,
            satellite_position: None,
        }
    }
}

/// 準備票の発行元の寿命をruntimeまたは固定給電leaseの移動後も識別する。所有者自体は複製しない。
#[derive(Clone, Debug)]
pub(crate) struct LnbOwnerIdentity(Arc<()>);

impl LnbOwnerIdentity {
    pub(crate) fn new() -> Self {
        Self(Arc::new(()))
    }
}

impl PartialEq for LnbOwnerIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for LnbOwnerIdentity {}

/// LNBの永続状態所有者。準備票を発行したruntimeを複製できない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_lnb::LnbRuntime;
/// let runtime = LnbRuntime::new(1);
/// let _duplicate = runtime.clone();
/// ```
#[derive(Debug)]
pub struct LnbRuntime {
    owner_identity: LnbOwnerIdentity,
    lnb_id: i32,
    state: LnbRuntimeState,
    registry_state: LnbElectricalState,
    backend_committed_state: Option<LnbElectricalState>,
    public_voltage_requested: Option<LnbVoltage>,
    callback_registered: bool,
    generation: u64,
    last_failure: Option<LnbFailureRecord>,
    drop_leak_recorded: bool,
}

impl LnbRuntime {
    pub fn new(lnb_id: i32) -> Self {
        let safe = LnbElectricalState::safe();
        Self {
            owner_identity: LnbOwnerIdentity::new(),
            lnb_id,
            state: LnbRuntimeState::Open,
            registry_state: safe,
            backend_committed_state: None,
            public_voltage_requested: None,
            callback_registered: false,
            generation: 0,
            last_failure: None,
            drop_leak_recorded: false,
        }
    }

    pub(crate) fn owner_identity(&self) -> &LnbOwnerIdentity {
        &self.owner_identity
    }

    pub fn lnb_id(&self) -> i32 {
        self.lnb_id
    }
    pub fn state(&self) -> LnbRuntimeState {
        self.state
    }
    pub fn registry_state(&self) -> LnbElectricalState {
        self.registry_state
    }
    /// 最後の実適用値。未適用時の表示上の初期値は物理OFFの確定証跡ではない。
    pub fn backend_committed_state(&self) -> LnbElectricalState {
        self.backend_committed_state
            .unwrap_or_else(LnbElectricalState::safe)
    }

    pub(crate) fn last_committed_backend_state_is_safe(&self) -> bool {
        self.backend_committed_state == Some(LnbElectricalState::safe())
    }
    pub fn public_voltage_demand(&self) -> Option<LnbVoltage> {
        self.public_voltage_requested
    }

    pub fn has_public_voltage_demand(&self) -> bool {
        self.public_voltage_requested.is_some()
    }

    #[cfg(test)]
    pub(crate) fn has_confirmed_public_voltage(&self) -> bool {
        self.state == LnbRuntimeState::Open
            && self.public_voltage_requested == Some(self.registry_state.voltage)
    }

    pub fn callback_registered(&self) -> bool {
        self.callback_registered
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn last_failure(&self) -> Option<&LnbFailureRecord> {
        self.last_failure.as_ref()
    }
    pub fn drop_leak_recorded(&self) -> bool {
        self.drop_leak_recorded
    }

    /// 物理適用結果不明を伴わない公開objectの漏れ隔離。
    pub(crate) fn has_only_drop_leak(&self) -> bool {
        self.state == LnbRuntimeState::Quarantined
            && self.drop_leak_recorded
            && self.last_failure.as_ref().is_some_and(|record| {
                record.kind == LnbFailureKind::DropWithoutClose
                    && record.step == LnbFailureStep::DropLeakRecord
            })
    }

    /// 公開の需要解除が完了済みで、物理結果不明のない漏れ隔離。
    /// backend確定値や制御候補は共有レールの過去の証跡であり、需要の正本ではない。
    pub(crate) fn has_released_drop_leak(&self) -> bool {
        self.has_only_drop_leak() && self.public_voltage_requested.is_none()
    }

    /// 他の需要が残る論理固定給電解放では、物理確定値と公開制御の証跡を保つ。
    pub(crate) fn release_logical_fixed_power(&mut self) {
        if self.public_voltage_requested.is_none()
            && (matches!(
                self.state,
                LnbRuntimeState::Open | LnbRuntimeState::Closed | LnbRuntimeState::Failed
            ) || self.has_only_drop_leak())
        {
            self.registry_state.voltage = LnbVoltage::None;
        }
    }

    pub fn set_callback_registered(&mut self, registered: bool) {
        if matches!(
            self.state,
            LnbRuntimeState::Open
                | LnbRuntimeState::Applying
                | LnbRuntimeState::RecoveringFixedPowerOff
        ) {
            self.callback_registered = registered;
        }
    }

    pub fn reopen_after_public_open(&mut self) -> Result<(), LnbFailureRecord> {
        match self.state {
            LnbRuntimeState::Open => Ok(()),
            LnbRuntimeState::Closed => {
                self.owner_identity = LnbOwnerIdentity::new();
                self.state = LnbRuntimeState::Open;
                self.callback_registered = false;
                Ok(())
            }
            _ => Err(LnbFailureRecord {
                lnb_id: self.lnb_id,
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::ValidateState,
            }),
        }
    }

    pub fn checked_next_generation(&self) -> Result<u64, LnbFailureRecord> {
        self.generation.checked_add(1).ok_or(LnbFailureRecord {
            lnb_id: self.lnb_id,
            kind: LnbFailureKind::GenerationOverflow,
            step: LnbFailureStep::AdvanceGeneration,
        })
    }

    pub(crate) fn quarantine_generation_overflow(&mut self) -> LnbFailureRecord {
        self.quarantine(
            LnbFailureKind::GenerationOverflow,
            LnbFailureStep::AdvanceGeneration,
        )
    }

    /// backend確認済みapplyをallocationや追加I/Oなしで完了する。
    pub(crate) fn commit_successful_apply(
        &mut self,
        state: LnbElectricalState,
        generation: u64,
        public_voltage: bool,
    ) {
        self.backend_committed_state = Some(state);
        self.registry_state = state;
        self.generation = generation;
        if public_voltage {
            self.public_voltage_requested =
                (state.voltage != LnbVoltage::None).then_some(state.voltage);
        }
        if self.drop_leak_recorded {
            self.quarantine(
                LnbFailureKind::DropWithoutClose,
                LnbFailureStep::DropLeakRecord,
            );
        } else {
            self.state = LnbRuntimeState::Open;
        }
    }

    pub(crate) fn abort_rejected_apply(
        &mut self,
        kind: LnbFailureKind,
        step: LnbFailureStep,
    ) -> LnbFailureRecord {
        self.state = LnbRuntimeState::Open;
        let record = LnbFailureRecord {
            lnb_id: self.lnb_id,
            kind,
            step,
        };
        self.last_failure = Some(record.clone());
        record
    }

    pub(crate) fn quarantine_indeterminate_backend(
        &mut self,
        step: LnbFailureStep,
    ) -> LnbFailureRecord {
        self.quarantine(LnbFailureKind::BackendApplyFailed, step)
    }

    fn is_indeterminate_backend_failure(record: &LnbFailureRecord) -> bool {
        record.kind == LnbFailureKind::BackendApplyFailed
            && matches!(
                record.step,
                LnbFailureStep::ApplyBackend | LnbFailureStep::SendDiseqc
            )
    }

    fn fixed_power_off_recovery_record(&self) -> Option<&LnbFailureRecord> {
        if self.state != LnbRuntimeState::Quarantined || self.public_voltage_requested.is_some() {
            return None;
        }
        self.last_failure.as_ref().filter(|record| {
            Self::is_indeterminate_backend_failure(record)
                || (record.kind == LnbFailureKind::DropWithoutClose
                    && record.step == LnbFailureStep::DropLeakRecord)
        })
    }

    pub(crate) fn can_take_fixed_power_lease(&self) -> bool {
        matches!(self.state, LnbRuntimeState::Open | LnbRuntimeState::Closed)
            // DiSEqC結果不明からは既存需要の回収だけを許し、新しいleaseは受理しない。
            || self
                .fixed_power_off_recovery_record()
                .is_some_and(|record| record.step != LnbFailureStep::SendDiseqc)
    }

    pub(crate) fn begin_fixed_power_off_recovery(
        &mut self,
    ) -> Result<LnbFailureRecord, LnbFailureRecord> {
        let record = self
            .fixed_power_off_recovery_record()
            .cloned()
            .ok_or(LnbFailureRecord {
                lnb_id: self.lnb_id,
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::ValidateState,
            })?;
        self.state = LnbRuntimeState::RecoveringFixedPowerOff;
        Ok(record)
    }

    pub(crate) fn begin_apply(&mut self) -> Result<(), LnbFailureRecord> {
        if self.state != LnbRuntimeState::Open {
            return Err(LnbFailureRecord {
                lnb_id: self.lnb_id,
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::ValidateState,
            });
        }
        self.state = LnbRuntimeState::Applying;
        Ok(())
    }

    /// DiSEqCの確定成功・明示拒否は電気状態を変更せず、既存の適用中状態だけを解放する。
    pub(crate) fn finish_diseqc_without_electrical_change(&mut self) {
        self.state = LnbRuntimeState::Open;
    }

    pub(crate) fn begin_close(
        &mut self,
        reason: LnbLifecycleReason,
        released_drop_cleanup: bool,
        logical: bool,
    ) -> Result<Option<LnbFailureRecord>, LnbFailureRecord> {
        match self.state {
            LnbRuntimeState::Open | LnbRuntimeState::Failed => {
                self.state = LnbRuntimeState::Closing { logical };
                Ok(None)
            }
            LnbRuntimeState::Closed => Ok(None),
            LnbRuntimeState::Quarantined => {
                if released_drop_cleanup {
                    return Ok(None);
                }
                if let Some(record) = self.last_failure.as_ref().filter(|record| {
                    let backend_failure = Self::is_indeterminate_backend_failure(record);
                    let drop_only = record.kind == LnbFailureKind::DropWithoutClose
                        && record.step == LnbFailureStep::DropLeakRecord;
                    if self.drop_leak_recorded {
                        reason == LnbLifecycleReason::OwnerLoss && (backend_failure || drop_only)
                    } else {
                        backend_failure
                    }
                }) {
                    let record = record.clone();
                    self.state = LnbRuntimeState::Closing { logical };
                    Ok(Some(record))
                } else {
                    Err(LnbFailureRecord {
                        lnb_id: self.lnb_id,
                        kind: LnbFailureKind::InvalidState,
                        step: LnbFailureStep::MarkClosing,
                    })
                }
            }
            _ => Err(LnbFailureRecord {
                lnb_id: self.lnb_id,
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::MarkClosing,
            }),
        }
    }

    /// backend確認済みcloseをallocationや追加I/Oなしで完了する。
    pub(crate) fn commit_successful_close(&mut self) {
        self.backend_committed_state = Some(LnbElectricalState::safe());
        self.commit_logical_close();
    }

    /// 他のendpointがレールを使用中なら電圧の確定値を捏造せず、このendpointだけを閉じる。
    pub(crate) fn commit_logical_close(&mut self) {
        // endpointの制御候補は安全値に戻す。物理レールの最後の実適用証跡は別に残す。
        self.registry_state = LnbElectricalState::safe();
        self.public_voltage_requested = None;
        self.callback_registered = false;
        if self.drop_leak_recorded {
            self.quarantine(
                LnbFailureKind::DropWithoutClose,
                LnbFailureStep::DropLeakRecord,
            );
        } else {
            self.state = LnbRuntimeState::Closed;
        }
    }

    pub(crate) fn record_failure(
        &mut self,
        kind: LnbFailureKind,
        step: LnbFailureStep,
    ) -> LnbFailureRecord {
        self.state = LnbRuntimeState::Failed;
        let record = LnbFailureRecord {
            lnb_id: self.lnb_id,
            kind,
            step,
        };
        self.last_failure = Some(record.clone());
        record
    }

    pub(crate) fn quarantine(
        &mut self,
        kind: LnbFailureKind,
        step: LnbFailureStep,
    ) -> LnbFailureRecord {
        self.state = LnbRuntimeState::Quarantined;
        let record = LnbFailureRecord {
            lnb_id: self.lnb_id,
            kind,
            step,
        };
        self.last_failure = Some(record.clone());
        record
    }

    /// 明示拒否は失敗として返すが、漏れだけの隔離を物理結果不明へ昇格させない。
    /// 既に実結果不明なら再失敗で元の原因を上書きしない。
    pub(crate) fn record_recovery_failure(
        &mut self,
        original: LnbFailureRecord,
        outcome: LnbBackendApplyOutcome,
    ) -> Option<LnbFailureRecord> {
        let kind = match outcome {
            LnbBackendApplyOutcome::Applied => return None,
            LnbBackendApplyOutcome::Rejected(kind) => kind,
            LnbBackendApplyOutcome::Indeterminate
                if original.kind == LnbFailureKind::DropWithoutClose =>
            {
                return Some(self.quarantine_indeterminate_backend(LnbFailureStep::ApplyBackend));
            }
            LnbBackendApplyOutcome::Indeterminate => LnbFailureKind::BackendApplyFailed,
        };
        // 隔離理由は保持し、今回のOFFの失敗種別・stepを呼出元へ返す。
        let restored = self.quarantine(original.kind, original.step);
        Some(LnbFailureRecord {
            kind,
            step: LnbFailureStep::ApplyBackend,
            ..restored
        })
    }

    pub fn record_unclosed_drop(&mut self) -> Result<Option<LnbFailureRecord>, LnbFailureRecord> {
        if self.state == LnbRuntimeState::Closed {
            return Ok(None);
        }
        if matches!(
            self.state,
            LnbRuntimeState::Applying
                | LnbRuntimeState::RecoveringFixedPowerOff
                | LnbRuntimeState::Closing { .. }
        ) {
            return Err(LnbFailureRecord {
                lnb_id: self.lnb_id,
                kind: LnbFailureKind::InvalidState,
                step: LnbFailureStep::ValidateState,
            });
        }
        self.drop_leak_recorded = true;
        self.callback_registered = false;
        let record = LnbFailureRecord {
            lnb_id: self.lnb_id,
            kind: LnbFailureKind::DropWithoutClose,
            step: LnbFailureStep::DropLeakRecord,
        };
        // 既に隔離された物理失敗は、漏れの記録によって上書きしない。
        if self.state != LnbRuntimeState::Quarantined {
            self.state = LnbRuntimeState::Quarantined;
            self.last_failure = Some(record.clone());
        }
        Ok(Some(record))
    }
}

pub trait LnbBackendOps {
    fn apply_lnb_state(&mut self, lnb_id: i32, state: LnbElectricalState)
        -> LnbBackendApplyOutcome;

    fn send_diseqc_message(
        &mut self,
        lnb_id: i32,
        message: &LnbDiseqcMessage,
    ) -> LnbBackendApplyOutcome;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diseqc_message_rejects_empty_and_oversized_payloads() {
        let empty = LnbDiseqcMessage::new(7, &[]).unwrap_err();
        assert_eq!(empty.kind, LnbFailureKind::DiseqcInvalidMessage);
        let oversized = vec![0_u8; LnbDiseqcMessage::MAX_LEN + 1];
        let oversized = LnbDiseqcMessage::new(7, &oversized).unwrap_err();
        assert_eq!(oversized.kind, LnbFailureKind::DiseqcInvalidMessage);
    }

    #[test]
    fn unrelated_generation_quarantine_is_not_backend_off_recovery() {
        let mut runtime = LnbRuntime::new(1);
        let failure = runtime.quarantine_generation_overflow();
        assert_eq!(failure.kind, LnbFailureKind::GenerationOverflow);
        assert_eq!(failure.step, LnbFailureStep::AdvanceGeneration);
        assert!(!runtime.can_take_fixed_power_lease());
        assert!(runtime.begin_fixed_power_off_recovery().is_err());
        for reason in [
            LnbLifecycleReason::PublicClose,
            LnbLifecycleReason::OwnerLoss,
        ] {
            assert!(runtime.begin_close(reason, false, false).is_err());
        }
        assert_eq!(runtime.state(), LnbRuntimeState::Quarantined);
        assert_eq!(runtime.last_failure(), Some(&failure));
    }

    #[test]
    fn diseqc_message_preserves_valid_payload_bytes() {
        let message = LnbDiseqcMessage::new(7, &[0xe0, 0x10, 0x5a]).unwrap();
        assert_eq!(message.bytes(), &[0xe0, 0x10, 0x5a]);
    }

    #[test]
    fn drop_leak_records_quarantine_without_backend_cleanup() {
        let mut runtime = LnbRuntime::new(7);
        let record = runtime.record_unclosed_drop().unwrap().unwrap();
        assert_eq!(record.kind, LnbFailureKind::DropWithoutClose);
        assert_eq!(runtime.state(), LnbRuntimeState::Quarantined);
        assert!(runtime.drop_leak_recorded());
    }
}
