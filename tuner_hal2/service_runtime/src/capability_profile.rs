use std::path::PathBuf;

use maleicacid_tuner_hal2_common::{HalError, HalErrorDetail};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeFailureDomain {
    DeviceMissing,
    DeviceOpen,
    DevicePermission,
    DeviceBusy,
    RuntimeIoctl,
    RuntimeReadWrite,
    Callback,
    Fmq,
    EventFlag,
    Cleanup,
    ResourceExhausted,
    ClientArgument,
    ObjectState,
    UnsupportedByDesign,
    InternalInvariant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanCandidateOwner {
    TisExplicitCandidate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransportCapability {
    Ts,
    Mmtp,
    Tlv,
    Alp,
    IpCid,
}

pub const fn transport_declared(capability: TransportCapability) -> bool {
    matches!(capability, TransportCapability::Ts)
}

pub const fn hal_generates_japanese_scan_plan() -> bool {
    false
}

pub const fn scan_candidate_owner() -> ScanCandidateOwner {
    ScanCandidateOwner::TisExplicitCandidate
}

pub fn configure_ip_cid_result(_ip_cid: i32) -> Result<(), HalError> {
    Err(HalError::Unsupported(
        "IP CIDは製品のTS専用capability/profileの範囲外です",
    ))
}

pub fn configure_monitor_event_result(monitor_event_types: i32) -> Result<(), HalError> {
    if monitor_event_types == 0 {
        Ok(())
    } else {
        Err(HalError::Unsupported(
            "monitor eventはこのprofileで宣言されていません",
        ))
    }
}

pub fn failure_domain(error: &HalError) -> RuntimeFailureDomain {
    match error {
        HalError::ComposedFailure { primary, .. } => failure_domain(primary),
        HalError::DeviceMissing(_) => RuntimeFailureDomain::DeviceMissing,
        HalError::OpenFailed { .. } => RuntimeFailureDomain::DeviceOpen,
        HalError::PermissionDenied { .. } => RuntimeFailureDomain::DevicePermission,
        HalError::Busy { .. } => RuntimeFailureDomain::DeviceBusy,
        HalError::IoctlFailed { .. } => RuntimeFailureDomain::RuntimeIoctl,
        HalError::Io { .. } => RuntimeFailureDomain::RuntimeReadWrite,
        HalError::CallbackFailed { .. } => RuntimeFailureDomain::Callback,
        HalError::FmqDeliveryFailed {
            kind: maleicacid_tuner_hal2_common::FmqFailureKind::EventFlagWakeFailed,
            ..
        } => RuntimeFailureDomain::EventFlag,
        HalError::FmqFailed { .. } | HalError::FmqDeliveryFailed { .. } => {
            RuntimeFailureDomain::Fmq
        }
        HalError::EventFlagFailed { .. } => RuntimeFailureDomain::EventFlag,
        HalError::CleanupFailed { .. } | HalError::WorkerCleanupFailed { .. } => {
            RuntimeFailureDomain::Cleanup
        }
        HalError::OutOfMemory { .. } => RuntimeFailureDomain::ResourceExhausted,
        HalError::InvalidArgument { .. } => RuntimeFailureDomain::ClientArgument,
        HalError::InvalidState { .. } => RuntimeFailureDomain::ObjectState,
        HalError::NotInitialized { .. } => RuntimeFailureDomain::ObjectState,
        HalError::Unsupported(_) | HalError::UnsupportedDetail { .. } => {
            RuntimeFailureDomain::UnsupportedByDesign
        }
        HalError::Internal { .. }
        | HalError::AvBackingFailure { .. }
        | HalError::QueueEpochLockPoisoned { .. }
        | HalError::LockPoisoned(_)
        | HalError::CleanupDiagnosticLockPoisoned { .. }
        | HalError::WorkerLockPoisoned { .. }
        | HalError::WorkerReaperPanicked
        | HalError::WorkerReaperUnavailable
        | HalError::FilterGateLockPoisoned { .. }
        | HalError::ServiceRuntimeLockPoisoned { .. }
        | HalError::CapabilitySelectionFailed(_) => RuntimeFailureDomain::InternalInvariant,
    }
}

pub fn open_failed(path: impl Into<PathBuf>, detail: impl Into<String>) -> HalError {
    HalError::OpenFailed {
        path: path.into(),
        detail: HalErrorDetail::new(detail),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_common::{
        HalInternalKind, HalInvalidArgumentKind, HalInvalidStateKind,
    };

    #[test]
    fn av_backing_failure_retains_filter_id_and_failure_domain_in_service() {
        use maleicacid_tuner_hal2_demux::DemuxRuntimeError;
        let av = DemuxRuntimeError::av_backing_failure(19);
        let expected = HalError::AvBackingFailure {
            filter_id: Some(19),
        };
        for map in [
            crate::TunerServiceRuntime::map_filter_runtime_error,
            crate::TunerServiceRuntime::map_dvr_runtime_error,
        ] {
            let error = map(av.clone());
            assert_eq!(error, expected);
            assert_eq!(
                failure_domain(&error),
                RuntimeFailureDomain::InternalInvariant
            );
        }
    }

    #[test]
    fn ts_only_profile_does_not_declare_other_stream_inputs() {
        assert!(transport_declared(TransportCapability::Ts));
        assert!(!transport_declared(TransportCapability::Mmtp));
        assert!(!transport_declared(TransportCapability::Tlv));
        assert!(!transport_declared(TransportCapability::Alp));
        assert!(!transport_declared(TransportCapability::IpCid));
    }

    #[test]
    fn monitor_event_zero_is_noop_nonzero_is_unavailable_boundary() {
        assert!(configure_monitor_event_result(0).is_ok());
        assert!(matches!(
            configure_monitor_event_result(1),
            Err(HalError::Unsupported(_) | HalError::UnsupportedDetail { .. })
        ));
    }

    #[test]
    fn ip_cid_is_never_accepted_as_save_only_success() {
        assert!(matches!(
            configure_ip_cid_result(0),
            Err(HalError::Unsupported(_) | HalError::UnsupportedDetail { .. })
        ));
        assert!(matches!(
            configure_ip_cid_result(-1),
            Err(HalError::Unsupported(_) | HalError::UnsupportedDetail { .. })
        ));
    }

    #[test]
    fn failure_domains_are_not_collapsed_to_internal() {
        let missing = HalError::DeviceMissing(PathBuf::from("/dev/missing"));
        let open = open_failed("/dev/dvb/adapter0/frontend0", "open failed");
        let ioctl = HalError::IoctlFailed {
            backend: "dvb",
            path: None,
            op: "FE_SET_PROPERTY",
            errno: 5,
        };
        let callback = HalError::callback_failed("frontend callback", "binder failure");
        let fmq = HalError::fmq_failed("write", "native write failed");
        let event = HalError::event_flag_failed("wake", "native wake failed");
        let cleanup = HalError::cleanup_failed("filter", "queue clear failed");
        let invalid_arg = HalError::invalid_argument(HalInvalidArgumentKind::NumericRange, "range");
        let invalid_state =
            HalError::invalid_state(HalInvalidStateKind::InvalidLifecycle, "closed");
        let unsupported = HalError::Unsupported("unsupported");
        let internal = HalError::internal(HalInternalKind::InvariantViolation, "broken");
        let reaper_unavailable = HalError::WorkerReaperUnavailable;

        assert_eq!(
            failure_domain(&missing),
            RuntimeFailureDomain::DeviceMissing
        );
        assert_eq!(failure_domain(&open), RuntimeFailureDomain::DeviceOpen);
        assert_eq!(failure_domain(&ioctl), RuntimeFailureDomain::RuntimeIoctl);
        assert_eq!(failure_domain(&callback), RuntimeFailureDomain::Callback);
        assert_eq!(failure_domain(&fmq), RuntimeFailureDomain::Fmq);
        assert_eq!(failure_domain(&event), RuntimeFailureDomain::EventFlag);
        assert_eq!(failure_domain(&cleanup), RuntimeFailureDomain::Cleanup);
        assert_eq!(
            failure_domain(&invalid_arg),
            RuntimeFailureDomain::ClientArgument
        );
        assert_eq!(
            failure_domain(&invalid_state),
            RuntimeFailureDomain::ObjectState
        );
        assert_eq!(
            failure_domain(&unsupported),
            RuntimeFailureDomain::UnsupportedByDesign
        );
        assert_eq!(
            failure_domain(&internal),
            RuntimeFailureDomain::InternalInvariant
        );
        assert_eq!(
            failure_domain(&reaper_unavailable),
            RuntimeFailureDomain::InternalInvariant
        );
    }

    #[test]
    fn tuner_hal_does_not_own_japanese_scan_plan_generation() {
        assert!(!hal_generates_japanese_scan_plan());
        assert_eq!(
            scan_candidate_owner(),
            ScanCandidateOwner::TisExplicitCandidate
        );
    }

    #[test]
    fn delivery_failure_keeps_wake_distinct_from_write() {
        use maleicacid_tuner_hal2_common::FmqFailureKind;
        for (kind, expected) in [
            (FmqFailureKind::WriteFailed, RuntimeFailureDomain::Fmq),
            (FmqFailureKind::ShortWrite, RuntimeFailureDomain::Fmq),
            (
                FmqFailureKind::EventFlagWakeFailed,
                RuntimeFailureDomain::EventFlag,
            ),
        ] {
            let primary = HalError::FmqDeliveryFailed {
                kind,
                object_id: Some(17),
            };
            let composed = HalError::composed_failure(
                "配送と巻戻し",
                primary,
                HalError::cleanup_failed("queue", "巻戻し失敗"),
            );
            assert_eq!(failure_domain(&composed), expected);
        }
    }
}
