pub(crate) mod callback_store;
pub(crate) mod child_object_open;
pub(crate) mod cleanup_reaper;
pub(crate) mod demux_object;
pub(crate) mod descrambler_object;
pub(crate) mod dvr_callback_delivery;
pub(crate) mod dvr_object;
pub(crate) mod error_bridge;
pub(crate) mod filter_callback_delivery;
pub(crate) mod filter_object;
pub(crate) mod frontend_callback_delivery;
pub(crate) mod frontend_object;
pub(crate) mod lnb_object;
pub(crate) mod object_handle;
pub(crate) mod object_runtime;
pub(crate) mod service_context;
pub(crate) mod service_entry;
pub(crate) mod tuner_service;

#[cfg(test)]
mod failure_injection_tests;

pub use demux_object::DemuxAidlObject;
pub use descrambler_object::DescramblerAidlObject;
pub use dvr_object::DvrAidlObject;
pub use filter_object::FilterAidlObject;
pub use frontend_object::FrontendAidlObject;
pub use lnb_object::LnbAidlObject;
pub use object_handle::{
    AidlObjectGeneration, AidlObjectHandle, AidlObjectHandleError, AidlObjectId, AidlObjectKind,
};
pub use service_context::{AidlServiceContext, SharedAidlServiceContext};
pub use service_entry::run_service;
pub use tuner_service::TunerAidlService;

#[cfg(test)]
mod tests {
    use super::*;
    use maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime;

    pub(crate) fn runtime_with_frontend_7() -> TunerServiceRuntime {
        use maleicacid_tuner_hal2_common::{FrontendBackendKind, FrontendSystem};
        use maleicacid_tuner_hal2_service_runtime::{
            FrontendCapabilitySnapshot, FrontendProbeOutcome, FrontendRuntimeId,
            FrontendScalarCapability, IsdbtSegmentCapability, SatellitePowerTopology,
            ServiceBootOutcome,
        };
        let mut runtime = TunerServiceRuntime::new();
        assert_eq!(
            runtime.boot_from_probe_results([FrontendProbeOutcome::Available {
                id: FrontendRuntimeId(7),
                backend: FrontendBackendKind::Px4CharDevice,
                system: FrontendSystem::IsdbT,
                path: "/dev/null".into(),
                lnb_physical_key: None,
                lnb_profile: None,
                satellite_power_topology: SatellitePowerTopology::UnknownOrDisabled,
                capability: FrontendCapabilitySnapshot {
                    scalar: FrontendScalarCapability {
                        min_frequency_hz: 473_142_857,
                        max_frequency_hz: 473_142_857,
                        min_symbol_rate: 0,
                        max_symbol_rate: 0,
                        acquire_range_hz: 0,
                    },
                    exclusive_group_id: 0x1000_0007,
                    isdbt_segment: Some(IsdbtSegmentCapability {
                        is_segment_auto: true,
                        is_full_segment: true,
                    }),
                },
            }]),
            ServiceBootOutcome::Ready
        );
        runtime
    }

    #[test]
    fn object_wrappers_keep_only_handles() {
        let frontend = FrontendAidlObject::from_root_open(
            AidlObjectHandle::new(
                AidlObjectKind::Frontend,
                AidlObjectId(1),
                AidlObjectGeneration(2),
            ),
            AidlServiceContext::shared(
                maleicacid_tuner_hal2_service_runtime::TunerServiceRuntime::new(),
            ),
        );
        assert_eq!(frontend.handle().object_id(), AidlObjectId(1));
    }
}
