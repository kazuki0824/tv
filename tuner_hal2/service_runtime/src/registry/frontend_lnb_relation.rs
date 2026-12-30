use super::{FrontendRuntimeId, LnbRuntimeId};
#[cfg(not(all(test, feature = "packet-path-test-only")))]
use crate::boot::TunerServiceRuntime;
#[cfg(not(all(test, feature = "packet-path-test-only")))]
use maleicacid_tuner_hal2_common::{
    HalError, HalInternalKind, HalInvalidArgumentKind, HalInvalidStateKind,
};
use std::collections::BTreeMap;

/// 割当とlease参照の唯一の正本。service runtime lock内で検証・確定する。
#[derive(Debug, Default)]
pub(crate) struct FrontendLnbRelationTxn {
    assignment_leases: BTreeMap<FrontendRuntimeId, LnbRuntimeId>,
}

impl FrontendLnbRelationTxn {
    pub(super) fn clear(&mut self) {
        self.assignment_leases.clear();
    }

    pub(super) fn selected_lnb(&self, frontend_id: FrontendRuntimeId) -> Option<LnbRuntimeId> {
        self.assignment_leases.get(&frontend_id).copied()
    }

    pub(super) fn selected_frontends(&self, lnb_id: LnbRuntimeId) -> Vec<FrontendRuntimeId> {
        self.assignment_leases
            .iter()
            .filter_map(|(frontend_id, lease)| (*lease == lnb_id).then_some(*frontend_id))
            .collect()
    }

    #[cfg(test)]
    pub(super) fn selected_lnbs(&self) -> impl Iterator<Item = LnbRuntimeId> + '_ {
        self.assignment_leases.values().copied()
    }

    // 独立packet-path試験はbootを持たないため、この入口は実service runtimeの試験で検証する。
    #[cfg(not(all(test, feature = "packet-path-test-only")))]
    pub(crate) fn commit(
        service: &mut TunerServiceRuntime,
        frontend_id: FrontendRuntimeId,
        lnb_id: LnbRuntimeId,
    ) -> Result<(), HalError> {
        let registry = service.registry();
        if !registry.frontends.contains_key(&frontend_id) {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "frontend id is missing for LNB binding",
            ));
        }
        let missing_lnb = || {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "LNB runtime id is missing",
            )
        };
        let entry = registry
            .lnb_registry
            .entries
            .get(&lnb_id)
            .ok_or_else(missing_lnb)?;
        if entry.owner_frontend_id != frontend_id {
            return Err(HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "LNB does not belong to this frontend",
            ));
        }
        let runtime = registry.lnb_runtime(lnb_id).ok_or_else(missing_lnb)?;
        if runtime.state() != maleicacid_tuner_hal2_lnb::LnbRuntimeState::Open {
            return Err(HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "LNB runtime is not open",
            ));
        }
        if registry.selected_lnb_for_frontend(frontend_id) == Some(lnb_id) {
            return Ok(());
        }
        registry.validated_lnb_frontend(entry).map_err(|_| {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "LNB transaction failed",
            )
        })?;
        service
            .registry_mut()
            .lnb_registry
            .frontend_lnb_relation
            .assignment_leases
            .insert(frontend_id, lnb_id);
        Ok(())
    }

    #[cfg(not(all(test, feature = "packet-path-test-only")))]
    pub(crate) fn release(service: &mut TunerServiceRuntime, frontend_id: FrontendRuntimeId) {
        service
            .registry_mut()
            .lnb_registry
            .frontend_lnb_relation
            .assignment_leases
            .remove(&frontend_id);
    }
}
