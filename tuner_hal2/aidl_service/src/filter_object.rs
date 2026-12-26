use binder::Interface;

use crate::object_handle::{AidlObjectHandle, AidlObjectHandleError, AidlObjectKind};
use crate::object_runtime::drop_leak_object_from_drop;
use crate::service_context::{SharedAidlServiceContext, SharedTunerRuntime};

pub struct FilterAidlObject {
    handle: AidlObjectHandle,
    context: SharedAidlServiceContext,
}

impl Interface for FilterAidlObject {}

impl FilterAidlObject {
    pub fn new(
        handle: AidlObjectHandle,
        context: SharedAidlServiceContext,
    ) -> Result<Self, AidlObjectHandleError> {
        handle.ensure_kind(AidlObjectKind::Filter)?;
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
}

impl Drop for FilterAidlObject {
    fn drop(&mut self) {
        drop_leak_object_from_drop(&self.context, self.handle);
    }
}
