use maleicacid_tuner_hal2_common::{
    compose_primary_cleanup_failure, HalError, HalInternalKind, HalInvalidArgumentKind,
    HalInvalidStateKind,
};

pub(super) fn attach_demux_isolation_error(
    primary: HalError,
    error: maleicacid_tuner_hal2_demux::DemuxRuntimeError,
) -> HalError {
    match error.isolation_error() {
        Some(cleanup) => compose_primary_cleanup_failure(
            "demuxの主処理と回収・隔離後片付けの両方に失敗しました",
            primary,
            demux_runtime_error_to_hal(cleanup.clone()),
        ),
        None => primary,
    }
}

pub(crate) fn demux_runtime_error_to_hal(
    error: maleicacid_tuner_hal2_demux::DemuxRuntimeError,
) -> HalError {
    let primary = match error.kind {
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::GenerationExhausted => {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "demux runtime世代を発行できません",
            )
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::FilterMissing
        | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::DvrMissing
        | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::QueueMissing => {
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "demux runtimeオブジェクトがありません",
            )
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::InvalidState
        | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::InvalidDvrFilter
        | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SourceLifecycle
        | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SinkLifecycle => {
            // 複数の失敗種別が同一の公開HALステータスに写像される前に、
            // 元の失敗種別とランタイムIDを記録する。
            #[cfg(target_os = "android")]
            log::error!(
                "demux runtime lifecycle error before HAL projection: kind={:?} id={:?}",
                error.kind,
                error.id
            );
            #[cfg(not(target_os = "android"))]
            eprintln!(
                "demux runtime lifecycle error before HAL projection: kind={:?} id={:?}",
                error.kind, error.id
            );
            HalError::invalid_state(
                HalInvalidStateKind::InvalidLifecycle,
                "demux runtimeのライフサイクルが不正です",
            )
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::InvalidSourceSubtype
        | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::InvalidSinkSubtype => {
            HalError::Unsupported("demux source/sinkのsubtypeは未対応です")
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::UnsupportedDvrOperation => {
            HalError::Unsupported("このDVR種別ではDVR操作を利用できません")
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::PidMismatch => {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "demux source/sinkのPIDが一致しません",
            )
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SelfReference => {
            HalError::invalid_argument(
                HalInvalidArgumentKind::NumericRange,
                "filter自身をデータソースに指定できません",
            )
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::PipelineFailed
        | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::RelationCommitUnknown => {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "demux runtimeのpipelineまたはrelation操作に失敗しました",
            )
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::SourceBoundaryRollbackFailed => {
            HalError::cleanup_failed(
                "demux source boundaryの巻戻し",
                "source boundary巻戻し失敗後にdemux runtimeを隔離しました",
            )
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::QueueRuntimeFailureWithRollback {
            primary,
            rollback,
        } => compose_primary_cleanup_failure(
            "DVRキュー操作と巻戻しがともに失敗しました",
            queue_error_to_hal(error.id, primary),
            queue_error_to_hal(error.id, rollback),
        ),
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::FmqDeliveryFailed(kind) => {
            HalError::FmqDeliveryFailed {
                kind,
                object_id: error.id,
            }
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::FmqDeliveryRollbackFailed {
            delivery,
            rollback,
        } => compose_primary_cleanup_failure(
            "FMQ配送とplayback queue巻戻しがともに失敗しました",
            HalError::FmqDeliveryFailed {
                kind: delivery,
                object_id: error.id,
            },
            queue_error_to_hal(error.id, rollback),
        ),
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::CallbackProjectionAvCleanupFailed {
            projection,
        } => compose_primary_cleanup_failure(
            "Filter配送順序の投影と未配送AV回収がともに失敗しました",
            projection.map_or_else(
                || {
                    HalError::invalid_state(
                        HalInvalidStateKind::InvalidLifecycle,
                        "demux runtimeオブジェクトがありません",
                    )
                },
                |context| queue_error_to_hal(error.id, context),
            ),
            HalError::AvBackingFailure {
                filter_id: error.id,
            },
        ),
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(
            context,
        ) => queue_error_to_hal(error.id, context),
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::QueueRuntimeFailure
        | maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::QueueCapacityExceeded => {
            HalError::internal(
                HalInternalKind::InvariantViolation,
                "demux runtime queue操作に失敗しました",
            )
        }
        maleicacid_tuner_hal2_demux::DemuxRuntimeErrorKind::AvBackingFailure => {
            HalError::AvBackingFailure {
                filter_id: error.id,
            }
        }
    };
    attach_demux_isolation_error(primary, error)
}

fn queue_error_to_hal(
    id: Option<i32>,
    context: maleicacid_tuner_hal2_demux::QueueRuntimeError,
) -> HalError {
    match context.kind {
        maleicacid_tuner_hal2_demux::QueueRuntimeErrorKind::ReadAvailabilityFailed => {
            HalError::FmqDeliveryFailed {
                kind: maleicacid_tuner_hal2_common::FmqFailureKind::ReadAvailabilityFailed,
                object_id: id,
            }
        }
        maleicacid_tuner_hal2_demux::QueueRuntimeErrorKind::EpochLockPoisoned(poison) => {
            HalError::QueueEpochLockPoisoned { dvr_id: id, poison }
        }

        maleicacid_tuner_hal2_demux::QueueRuntimeErrorKind::GateLockPoisoned {
            lock: maleicacid_tuner_hal2_demux::QueueRuntimeLockKind::FilterProducerDrainGateData,
            poison_count,
            counter_saturated,
            producer_release,
            drain_rollback,
        } => HalError::FilterGateLockPoisoned {
            filter_id: id,
            poison_count,
            counter_saturated,
            producer_release,
            drain_rollback,
        },
        _ => HalError::internal(HalInternalKind::InvariantViolation, context.detail),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn av_backing_failure_retains_filter_id_across_error_mappings() {
        use maleicacid_tuner_hal2_demux::DemuxRuntimeError;
        let av = DemuxRuntimeError::av_backing_failure(19);
        let expected = HalError::AvBackingFailure {
            filter_id: Some(19),
        };
        for map in [
            super::demux_runtime_error_to_hal,
            crate::TunerServiceRuntime::map_filter_runtime_error,
            crate::TunerServiceRuntime::map_dvr_runtime_error,
        ] {
            assert_eq!(map(av.clone()), expected);
            assert_eq!(
                crate::failure_domain(&map(av.clone())),
                crate::RuntimeFailureDomain::InternalInvariant,
            );
        }
    }

    #[test]
    fn epoch_poison_survives_primary_and_cleanup_projection() {
        use maleicacid_tuner_hal2_common::{LockPoisonDiagnostic, RuntimeLockKind};
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeError, DemuxRuntimeErrorKind, QueueRuntimeError, QueueRuntimeErrorKind,
        };
        let primary = LockPoisonDiagnostic {
            lock: RuntimeLockKind::DvrQueueEpoch {
                queue_identity: Some(77),
            },
            poison_count: 1,
            counter_saturated: false,
        };
        let cleanup = LockPoisonDiagnostic {
            poison_count: 2,
            ..primary
        };
        let wrap = |poison| QueueRuntimeError {
            kind: QueueRuntimeErrorKind::EpochLockPoisoned(poison),
            detail: "汚染",
        };
        let simple = super::demux_runtime_error_to_hal(DemuxRuntimeError::queue_runtime_error(
            7,
            wrap(primary),
        ));
        assert_eq!(
            simple,
            HalError::QueueEpochLockPoisoned {
                dvr_id: Some(7),
                poison: primary
            }
        );
        let error = super::demux_runtime_error_to_hal(DemuxRuntimeError::new(
            DemuxRuntimeErrorKind::QueueRuntimeFailureWithRollback {
                primary: wrap(primary),
                rollback: wrap(cleanup),
            },
            Some(7),
        ));
        assert_eq!(
            error.primary_error(),
            &HalError::QueueEpochLockPoisoned {
                dvr_id: Some(7),
                poison: primary
            }
        );
        assert_eq!(
            error.cleanup_error(),
            Some(&HalError::QueueEpochLockPoisoned {
                dvr_id: Some(7),
                poison: cleanup
            })
        );
    }

    use maleicacid_tuner_hal2_common::HalError;

    #[test]
    fn filter_gate_poison_reaches_service_error_without_losing_context() {
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeError, QueueRuntimeError, QueueRuntimeErrorKind, QueueRuntimeLockKind,
        };
        for (poison_count, counter_saturated) in [(7, false), (u64::MAX >> 3, true)] {
            let context = QueueRuntimeError {
                kind: QueueRuntimeErrorKind::GateLockPoisoned {
                    lock: QueueRuntimeLockKind::FilterProducerDrainGateData,
                    poison_count,
                    counter_saturated,
                    producer_release: true,
                    drain_rollback: true,
                },
                detail: "filter gateデータロックが汚染されています",
            };
            let error = super::demux_runtime_error_to_hal(DemuxRuntimeError::queue_runtime_error(
                17, context,
            ));
            assert_eq!(
                error,
                HalError::FilterGateLockPoisoned {
                    filter_id: Some(17),
                    poison_count,
                    counter_saturated,
                    producer_release: true,
                    drain_rollback: true,
                }
            );
        }
    }
    #[test]
    fn fmq_read_availability_failure_keeps_object_id_in_compound_boundary_error() {
        use maleicacid_tuner_hal2_common::{
            compose_primary_cleanup_failure, FmqFailureKind, HalInvalidStateKind,
        };
        use maleicacid_tuner_hal2_demux::{
            DemuxRuntimeError, QueueRuntimeError, QueueRuntimeErrorKind,
        };
        let boundary = HalError::invalid_state(HalInvalidStateKind::InvalidLifecycle, "境界失敗");
        for id in [17, 23] {
            let error = super::demux_runtime_error_to_hal(DemuxRuntimeError::queue_runtime_error(
                id,
                QueueRuntimeError {
                    kind: QueueRuntimeErrorKind::ReadAvailabilityFailed,
                    detail: "FMQのavailable_to_readに失敗しました",
                },
            ));
            let expected = HalError::FmqDeliveryFailed {
                kind: FmqFailureKind::ReadAvailabilityFailed,
                object_id: Some(id),
            };
            assert_eq!(error, expected);
            let compound = compose_primary_cleanup_failure("遮断照合失敗", boundary.clone(), error);
            assert_eq!(compound.primary_error(), &boundary);
            assert_eq!(compound.cleanup_error(), Some(&expected));
        }
    }

    #[test]
    fn lifecycle_error_projection_keeps_public_contract_for_all_demux_variants() {
        use maleicacid_tuner_hal2_common::HalInvalidStateKind;
        use maleicacid_tuner_hal2_demux::{DemuxRuntimeError, DemuxRuntimeErrorKind};

        let expected = HalError::invalid_state(
            HalInvalidStateKind::InvalidLifecycle,
            "demux runtimeのライフサイクルが不正です",
        );
        for id in [Some(1126), None] {
            for kind in [
                DemuxRuntimeErrorKind::InvalidState,
                DemuxRuntimeErrorKind::InvalidDvrFilter,
                DemuxRuntimeErrorKind::SourceLifecycle,
                DemuxRuntimeErrorKind::SinkLifecycle,
            ] {
                assert_eq!(
                    super::demux_runtime_error_to_hal(DemuxRuntimeError::new(kind, id)),
                    expected,
                    "public projection changed for {kind:?} id={id:?}"
                );
            }
        }
    }
}
