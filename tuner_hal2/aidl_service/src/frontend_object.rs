use android_hardware_tv_tuner::aidl::android::hardware::tv::tuner::IFrontendCallback::IFrontendCallback;
use binder::{Interface, Result as BinderResult, Strong};

use crate::object_handle::AidlObjectHandle;
use crate::object_runtime::{
    drop_leak_object_from_drop, execute_frontend_callback_registration_runtime_use_case,
};
use crate::service_context::{SharedAidlServiceContext, SharedTunerRuntime};

pub struct FrontendAidlObject {
    handle: AidlObjectHandle,
    context: SharedAidlServiceContext,
}

impl Interface for FrontendAidlObject {}

impl FrontendAidlObject {
    // ルートopenで検証し確定したhandleから実オブジェクトを生成する。
    pub(crate) fn from_root_open(
        handle: AidlObjectHandle,
        context: SharedAidlServiceContext,
    ) -> Self {
        Self { handle, context }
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

    pub(crate) fn set_callback_transaction(
        &self,
        callback: &Strong<dyn IFrontendCallback>,
    ) -> BinderResult<()> {
        execute_frontend_callback_registration_runtime_use_case(
            &self.context,
            self.handle,
            callback,
        )
    }
}

impl Drop for FrontendAidlObject {
    fn drop(&mut self) {
        drop_leak_object_from_drop(&self.context, self.handle);
    }
}
