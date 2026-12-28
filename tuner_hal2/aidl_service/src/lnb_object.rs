use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::ILnbCallback::ILnbCallback;
use binder::{Interface, Result as BinderResult, Strong};
use maleicacid_tuner_hal2_domain_request::AidlMethodCall;

use crate::object_handle::{AidlObjectHandle, AidlObjectHandleError, AidlObjectKind};
use crate::object_runtime::{
    drop_leak_object_from_drop, execute_callback_unregistration_runtime_use_case,
    execute_lnb_callback_registration_runtime_use_case,
};
use crate::service_context::{SharedAidlServiceContext, SharedTunerRuntime};

pub struct LnbAidlObject {
    handle: AidlObjectHandle,
    context: SharedAidlServiceContext,
}

impl Interface for LnbAidlObject {}

impl LnbAidlObject {
    pub fn new(
        handle: AidlObjectHandle,
        context: SharedAidlServiceContext,
    ) -> Result<Self, AidlObjectHandleError> {
        handle.ensure_kind(AidlObjectKind::Lnb)?;
        Ok(Self { handle, context })
    }

    pub(crate) fn from_root_open(
        receipt: maleicacid_tuner_hal2_service_runtime::LnbRootOpenRollback,
        context: SharedAidlServiceContext,
    ) -> Result<Self, maleicacid_tuner_hal2_common::HalError> {
        use maleicacid_tuner_hal2_common::{
            compose_primary_cleanup_failure, HalError, HalInternalKind,
        };
        let entry = receipt.entry();
        let handle =
            AidlObjectHandle::new(entry.object_kind(), entry.object_id(), entry.generation());
        let runtime = context.runtime();
        let mut guard = maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::lock_shared(
            runtime.as_ref(),
            "service runtime lock poisoned",
        )?;
        if i32::try_from(entry.public_runtime_id().0).is_err()
            || handle.ensure_kind(AidlObjectKind::Lnb).is_err()
        {
            let primary = HalError::internal(
                HalInternalKind::InvariantViolation,
                "invalid LNB root object handle",
            );
            return match receipt.rollback(&mut guard) {
                Ok(()) => Err(primary),
                Err(cleanup) => Err(compose_primary_cleanup_failure(
                    "LNB root object construction rollback",
                    primary,
                    cleanup,
                )),
            };
        }
        // ここで公開handleの検証が完了した。runtimeのopen状態は成功時だけ変更する。
        receipt.commit(&mut guard)?;
        Ok(Self { handle, context })
    }

    pub const fn handle(&self) -> AidlObjectHandle {
        self.handle
    }

    pub(crate) fn context(&self) -> SharedAidlServiceContext {
        self.context.clone()
    }

    pub(crate) fn runtime(&self) -> SharedTunerRuntime {
        self.context.runtime()
    }

    pub(crate) fn set_callback_nullable_for_aidl(
        &self,
        callback: Option<&Strong<dyn ILnbCallback>>,
    ) -> BinderResult<()> {
        match callback {
            Some(callback) => self.set_callback_transaction(callback),
            None => self.clear_callback_transaction(),
        }
    }

    pub(crate) fn clear_callback_transaction(&self) -> BinderResult<()> {
        execute_callback_unregistration_runtime_use_case(
            &self.context,
            self.handle,
            AidlMethodCall::LnbSetCallback,
        )
    }

    pub(crate) fn set_callback_transaction(
        &self,
        callback: &Strong<dyn ILnbCallback>,
    ) -> BinderResult<()> {
        execute_lnb_callback_registration_runtime_use_case(&self.context, self.handle, callback)
    }
}

impl Drop for LnbAidlObject {
    fn drop(&mut self) {
        drop_leak_object_from_drop(&self.context, self.handle);
    }
}
