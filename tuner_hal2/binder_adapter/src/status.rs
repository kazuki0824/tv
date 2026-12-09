use maleicacid_tuner_hal2_common::HalError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TunerStatusCode {
    Ok,
    InvalidArgument,
    InvalidState,
    NotInitialized,
    Unavailable,
    OutOfMemory,
    UnknownError,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DomainResult<T> {
    pub status: TunerStatusCode,
    pub value: Option<T>,
    pub error: Option<HalError>,
}

impl<T> DomainResult<T> {
    pub fn ok(value: T) -> Self {
        Self {
            status: TunerStatusCode::Ok,
            value: Some(value),
            error: None,
        }
    }
    pub fn err(error: HalError) -> Self {
        Self {
            status: AidlStatusMapper::map_error(&error),
            value: None,
            error: Some(error),
        }
    }
}

pub struct AidlStatusMapper {
    aidl_version: u32,
}

impl AidlStatusMapper {
    pub const fn new(aidl_version: u32) -> Self {
        Self { aidl_version }
    }
    pub const fn aidl_version(&self) -> u32 {
        self.aidl_version
    }

    pub fn map_error(error: &HalError) -> TunerStatusCode {
        match error {
            HalError::ComposedFailure { primary, .. } => Self::map_error(primary),
            HalError::InvalidArgument { .. } => TunerStatusCode::InvalidArgument,
            HalError::InvalidState { .. } => TunerStatusCode::InvalidState,
            HalError::NotInitialized { .. } => TunerStatusCode::NotInitialized,
            HalError::Unsupported(_) | HalError::UnsupportedDetail { .. } => {
                TunerStatusCode::Unavailable
            }
            HalError::DeviceMissing(_)
            | HalError::OpenFailed { .. }
            | HalError::PermissionDenied { .. }
            | HalError::Busy { .. } => TunerStatusCode::Unavailable,
            HalError::OutOfMemory { .. } => TunerStatusCode::OutOfMemory,
            HalError::Internal { .. }
            | HalError::QueueEpochLockPoisoned { .. }
            | HalError::LockPoisoned(_)
            | HalError::WorkerLockPoisoned { .. }
            | HalError::WorkerReaperPanicked
            | HalError::WorkerReaperUnavailable
            | HalError::FilterGateLockPoisoned { .. }
            | HalError::ServiceRuntimeLockPoisoned { .. }
            | HalError::WorkerCleanupFailed { .. }
            | HalError::Io { .. }
            | HalError::IoctlFailed { .. }
            | HalError::CallbackFailed { .. }
            | HalError::FmqFailed { .. }
            | HalError::FmqDeliveryFailed { .. }
            | HalError::CapabilitySelectionFailed(_)
            | HalError::EventFlagFailed { .. }
            | HalError::CleanupFailed { .. } => TunerStatusCode::UnknownError,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_common::{HalInvalidArgumentKind, HalInvalidStateKind};

    #[test]
    fn status_mapper_uses_error_kind_not_display_text() {
        let invalid_arg =
            HalError::invalid_argument(HalInvalidArgumentKind::NumericRange, "値域外");
        let invalid_state =
            HalError::invalid_state(HalInvalidStateKind::InvalidLifecycle, "閉鎖済み");
        assert_eq!(
            AidlStatusMapper::map_error(&invalid_arg),
            TunerStatusCode::InvalidArgument
        );
        assert_eq!(
            AidlStatusMapper::map_error(&invalid_state),
            TunerStatusCode::InvalidState
        );
    }

    #[test]
    fn device_absent_and_open_failed_are_unavailable_but_runtime_io_is_unknown() {
        use maleicacid_tuner_hal2_common::HalErrorDetail;
        use std::path::PathBuf;
        let missing = HalError::DeviceMissing(PathBuf::from("/dev/missing"));
        let open = HalError::OpenFailed {
            path: PathBuf::from("/dev/dvb/adapter0/frontend0"),
            detail: HalErrorDetail::new("open failed"),
        };
        let ioctl = HalError::IoctlFailed {
            backend: "dvb",
            path: None,
            op: "FE_SET_PROPERTY",
            errno: 5,
        };
        assert_eq!(
            AidlStatusMapper::map_error(&missing),
            TunerStatusCode::Unavailable
        );
        assert_eq!(
            AidlStatusMapper::map_error(&open),
            TunerStatusCode::Unavailable
        );
        assert_eq!(
            AidlStatusMapper::map_error(&ioctl),
            TunerStatusCode::UnknownError
        );
    }

    #[test]
    fn typed_unsupported_dvr_operation_maps_to_unavailable() {
        assert_eq!(
            AidlStatusMapper::map_error(&HalError::Unsupported(
                "DVR operation is unavailable for this DVR kind",
            )),
            TunerStatusCode::Unavailable
        );
    }

    #[test]
    fn callback_fmq_eventflag_and_cleanup_failures_remain_unknown_not_unsupported() {
        let callback = HalError::callback_failed("IFilterCallback", "binder failure");
        let fmq = HalError::fmq_failed("write", "native failure");
        let event = HalError::event_flag_failed("wake", "native failure");
        let cleanup = HalError::cleanup_failed("filter", "queue clear failed");
        assert_eq!(
            AidlStatusMapper::map_error(&callback),
            TunerStatusCode::UnknownError
        );
        assert_eq!(
            AidlStatusMapper::map_error(&fmq),
            TunerStatusCode::UnknownError
        );
        assert_eq!(
            AidlStatusMapper::map_error(&event),
            TunerStatusCode::UnknownError
        );
        assert_eq!(
            AidlStatusMapper::map_error(&cleanup),
            TunerStatusCode::UnknownError
        );
    }

    #[test]
    fn dependency_initialization_has_its_own_status() {
        let missing = HalError::NotInitialized {
            resource: "依存資源",
        };
        assert_eq!(
            AidlStatusMapper::map_error(&missing),
            TunerStatusCode::NotInitialized
        );
        let composed = HalError::composed_failure(
            "依存初期化",
            missing.clone(),
            HalError::cleanup_failed("資源", "後始末失敗"),
        );
        assert_eq!(
            AidlStatusMapper::map_error(&composed),
            TunerStatusCode::NotInitialized
        );
    }
}
