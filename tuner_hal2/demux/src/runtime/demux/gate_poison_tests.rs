use super::*;
use crate::packet_pipeline::PacketPid;
use crate::runtime::queue_runtime::QueueRuntimeLockKind;
use crate::{FilterConfig, FilterConfigKind, FilterConfigureOutcome, FilterConfigureStep};

fn configured_filter() -> (DemuxRuntime, FilterProducerDrainGate) {
    let mut demux = DemuxRuntime::new(1, 1);
    let request = OpenFilterRequest {
        open_type: FilterOpenType::TsRaw,
        buffer_size: 4096,
        callback_present: true,
    };
    demux
        .register_filter(DemuxRuntime::open_filter_runtime_from_request(
            17, 1, &request, None,
        ))
        .unwrap();
    demux
        .configure_filter_runtime(
            17,
            FilterPipelineConfig {
                tpid: Some(0x123),
                raw: false,
                record_index: None,
            },
        )
        .unwrap();
    let gate = demux.filter_producer_gates.get(&17).unwrap().clone();
    (demux, gate)
}

fn assert_poison(error: DemuxRuntimeError, producer_release: bool) {
    assert_eq!(error.id, Some(17));
    assert!(matches!(error.kind,
        DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(QueueRuntimeError {
            kind: QueueRuntimeErrorKind::GateLockPoisoned {
                lock: QueueRuntimeLockKind::FilterProducerDrainGateData,
                poison_count: 1,
                counter_saturated: false,
                producer_release: recorded,
                drain_rollback: false,
            }, ..
        }) if recorded == producer_release));
}

#[test]
fn dropped_producer_poison_reaches_demux_callers() {
    type Operation = fn(&mut DemuxRuntime) -> Result<(), DemuxRuntimeError>;
    let operations: [Operation; 5] = [
        |demux| demux.clear_existing_filter_queue(17),
        |demux| {
            demux
                .prepare_filter_queue_cleanup(
                    FilterRuntimeOperationRequest::new(17),
                    &mut FilterRuntimeOperationReport::new(FilterRuntimeOperationKind::Flush, 17),
                )
                .map(|_| ())
        },
        |demux| {
            demux
                .prepare_stream_boundary(PipelineBoundaryReason::TuneStart)
                .map(|_| ())
        },
        |demux| demux.remove_filter(17),
        |demux| demux.enqueue_filter_queue_payload(17, &[0; TS_PACKET_SIZE]),
    ];
    for operation in operations {
        let (mut demux, gate) = configured_filter();
        let permit = gate.begin_producer().unwrap();
        gate.poison_data_lock_for_test();
        drop(permit);
        assert_poison(operation(&mut demux).unwrap_err(), true);
    }
}

#[test]
fn drain_poison_after_prepare_reaches_cleanup_callers() {
    for discard_events in [true, false] {
        let (mut demux, gate) = configured_filter();
        let plan = demux
            .prepare_filter_queue_cleanup(
                FilterRuntimeOperationRequest::new(17),
                &mut FilterRuntimeOperationReport::new(FilterRuntimeOperationKind::Flush, 17),
            )
            .unwrap();
        gate.poison_data_lock_for_test();
        let error = if discard_events {
            demux
                .discard_filter_pending_events_for_queue_cleanup(plan)
                .map(|_| ())
                .unwrap_err()
        } else {
            demux
                .commit_filter_producer_drain_for_queue_cleanup(plan)
                .map(|_| ())
                .unwrap_err()
        };
        assert_poison(error, false);
        assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
        // 本物のdrain取消し失敗は隔離順序を修正しても診断から消さない。
        assert!(matches!(
            gate.begin_producer().unwrap_err().kind,
            QueueRuntimeErrorKind::GateLockPoisoned {
                producer_release: false,
                drain_rollback: true,
                ..
            }
        ));
    }
}

#[test]
fn flush_fmq_failure_cancels_drain_before_isolating_filter() {
    let (mut demux, gate) = configured_filter();
    demux.filter_queue_runtimes.remove(&17).unwrap();
    let (report, result) =
        demux.execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(17));
    assert_eq!(
        result.unwrap_err().kind,
        DemuxRuntimeErrorKind::QueueMissing
    );
    assert_eq!(
        report.outcome(),
        Some(FilterRuntimeOperationOutcome::Isolated {
            failed_step: FilterRuntimeOperationStep::QueueClear,
            cleanup_error: None,
        })
        .as_ref()
    );
    assert!(gate.is_closed_and_drained().unwrap());
    demux
        .remove_filter_from_typed_request(FilterRuntimeOperationRequest::new(17))
        .unwrap();
}

#[test]
fn producer_poison_reaches_packet_delivery_diagnostic() {
    let (mut demux, gate) = configured_filter();
    demux.start_filter_runtime(17).unwrap();
    let permit = gate.begin_producer().unwrap();
    gate.poison_data_lock_for_test();
    drop(permit);
    let mut events = vec![PipelineGeneratedEvent::DataReady { filter_id: 17 }];
    let diagnostics = demux.commit_generated_filter_events(
        &[0; TS_PACKET_SIZE],
        &mut events,
        PacketPid::from_config_pid(ConfigInputPid::validate_tpid(0x123).unwrap()),
        TsInputOrigin::frontend(1),
    );
    assert!(events.is_empty());
    assert!(diagnostics.iter().any(|diagnostic| {
        if let PipelineDiagnostic::FilterQueuePayloadDeliveryFailure {
            filter_id: 17,
            error,
            ..
        } = diagnostic
        {
            assert_poison(error.clone(), true);
            true
        } else {
            false
        }
    }));
}

#[test]
fn producer_commit_diagnostic_retains_real_failure_and_isolation_result() {
    for record in [false, true] {
        for poison in [false, true] {
            let (mut demux, gate) = configured_filter();
            demux.start_filter_runtime(17).unwrap();
            let permit = gate.begin_producer().unwrap();
            if poison {
                gate.poison_data_lock_for_test();
            }
            let result = if record {
                permit.commit_record_output(TS_PACKET_SIZE, Vec::new())
            } else {
                permit.commit()
            };
            let original = result;
            let pid = PacketPid::from_config_pid(ConfigInputPid::validate_tpid(0x123).unwrap());
            let mut diagnostics = Vec::new();
            assert_eq!(
                demux.finish_filter_producer_commit(pid, 17, result, &mut diagnostics),
                !poison
            );
            if poison {
                assert_eq!(diagnostics.len(), 1);
                let expected = DemuxRuntimeError::queue_runtime_error(17, original.unwrap_err());
                assert!(matches!(
                    &diagnostics[0],
                    PipelineDiagnostic::FilterQueuePayloadDeliveryFailure {
                        pid: observed_pid, filter_id: 17, error,
                    } if *observed_pid == pid
                        && error.primary_error() == expected
                        && error.isolation_error().is_some()
                ));
                assert_eq!(
                    demux.filter(17).unwrap().state(),
                    FilterRuntimeState::Failed
                );
                assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
            } else {
                original.unwrap();
                assert!(diagnostics.is_empty());
                assert_eq!(
                    demux.filter(17).unwrap().state(),
                    FilterRuntimeState::Started
                );
                assert_eq!(demux.state(), DemuxRuntimeState::Open);
            }
        }
    }
}

#[test]
fn raw_source_close_commits_connection_only_after_tail_boundary() {
    for depth in [2, 3, 4, 6] {
        for remove in [false, true] {
            for failure in [None, Some(false), Some(true)] {
                // 2段では両経路でreset対象は同じsink。3段以上で末端の再帰処理も検査する。
                let mut demux = DemuxRuntime::new(1, 1);
                let request = OpenFilterRequest {
                    open_type: FilterOpenType::TsRaw,
                    buffer_size: 4096,
                    callback_present: true,
                };
                for id in 1..=depth {
                    demux
                        .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                            id, 1, &request, None,
                        ))
                        .unwrap();
                    demux
                        .configure_filter_runtime(
                            id,
                            FilterPipelineConfig {
                                tpid: Some(0x123),
                                raw: false,
                                record_index: None,
                            },
                        )
                        .unwrap();
                    if id > 1 {
                        demux.set_filter_source_non_null(id, id - 1).1.unwrap();
                    }
                }
                for id in 1..=depth {
                    demux.start_filter_runtime(id).unwrap();
                    // FMQに実際の188byteを積み、途中失敗時に末端の未排出を観測する。
                    demux
                        .enqueue_filter_queue_payload(id, &[id as u8; TS_PACKET_SIZE])
                        .unwrap();
                }
                if !remove {
                    demux.stop_filter_runtime(2).unwrap();
                }
                let before = demux.filter_snapshot(2).unwrap();
                let leaf_gate = demux.filter_producer_gates.get(&depth).unwrap().clone();
                match failure {
                    Some(false) => {
                        leaf_gate.close().unwrap();
                    }
                    Some(true) => leaf_gate.poison_data_lock_for_test(),
                    None => {}
                }
                let result = if remove {
                    demux.remove_filter(1)
                } else {
                    demux.disconnect_filter_source(2).1
                };
                if failure.is_some() {
                    let error = result.unwrap_err();
                    assert_eq!(error.id, Some(depth));
                    assert!(demux.filter(1).is_some());
                    let after = demux.filter_snapshot(2).unwrap();
                    assert_eq!(after.source, before.source);
                    assert_eq!(
                        after.source_relation_generation,
                        before.source_relation_generation
                    );
                    if remove {
                        // 隔離後も残った接続を辿って後片付けしなければならない。
                        let retry = demux.remove_filter(1);
                        if failure == Some(true) {
                            assert!(retry.is_err());
                            assert_eq!(demux.filter_snapshot(2).unwrap().source, before.source);
                            assert_eq!(
                                demux.read_filter_fmq_bytes_for_test(depth).unwrap().len(),
                                TS_PACKET_SIZE
                            );
                        } else {
                            retry.unwrap();
                            assert_eq!(
                                demux.filter_snapshot(2).unwrap().source,
                                FilterSource::DemuxInput
                            );
                            assert!(demux
                                .read_filter_fmq_bytes_for_test(depth)
                                .unwrap()
                                .is_empty());
                        }
                    }
                } else {
                    result.unwrap();
                    assert_eq!(
                        demux.filter_snapshot(2).unwrap().source,
                        FilterSource::DemuxInput
                    );
                    assert_eq!(
                        demux.filter_snapshot(2).unwrap().source_relation_generation,
                        before.source_relation_generation + 1
                    );
                    assert!(demux
                        .read_filter_fmq_bytes_for_test(depth)
                        .unwrap()
                        .is_empty());
                }
            }
        }
    }
}

#[test]
fn flush_records_gate_failure_at_actual_commit_only_after_preparations() {
    for poison in [false, true] {
        let (mut demux, gate) = configured_filter();
        let mut report = FilterRuntimeOperationReport::new(FilterRuntimeOperationKind::Flush, 17);
        let plan = demux
            .prepare_filter_queue_cleanup(FilterRuntimeOperationRequest::new(17), &mut report)
            .unwrap();
        let plan = demux
            .prepare_filter_queue_cleanup_commit(plan, &mut report)
            .unwrap();
        if poison {
            gate.poison_data_lock_for_test();
        } else {
            gate.close().unwrap();
        }
        let (report, result) = demux.commit_filter_queue_cleanup(plan, report);
        let error = result.unwrap_err();
        assert_eq!(
            report.outcome(),
            Some(FilterRuntimeOperationOutcome::Isolated {
                failed_step: FilterRuntimeOperationStep::ProducerDrainCommit,
                cleanup_error: error.isolation_error().cloned(),
            })
            .as_ref()
        );
        assert_eq!(error.id, Some(17));
        for step in [
            FilterRuntimeOperationStep::ProducerDrainPrepare,
            FilterRuntimeOperationStep::PipelineFlush,
            FilterRuntimeOperationStep::QueueClear,
            FilterRuntimeOperationStep::PendingEventDiscard,
            FilterRuntimeOperationStep::QueuedPayloadClear,
            FilterRuntimeOperationStep::PcrAnchorInvalidate,
        ] {
            assert!(report
                .steps()
                .contains(&FilterRuntimeOperationStepOutcome::Succeeded(step)));
        }
        assert_eq!(
            report.steps().last(),
            Some(&FilterRuntimeOperationStepOutcome::Failed {
                step: FilterRuntimeOperationStep::ProducerDrainCommit,
                error: error.kind,
            })
        );
    }
}

#[test]
fn filter_missing_during_configure_or_flush_distinguishes_absent_object_from_gate() {
    let config = FilterConfig {
        open_type: FilterOpenType::TsRaw,
        tpid: 0x124,
        kind: FilterConfigKind::TsRaw,
    };
    for missing_object in [false, true] {
        for configure in [false, true] {
            let (mut demux, _) = configured_filter();
            if missing_object {
                demux.remove_filter(17).unwrap();
            } else {
                demux.filter_producer_gates.remove(&17).unwrap();
            }
            if configure {
                let (report, result) = demux.configure_filter_runtime_with_typed_request(
                    FilterRuntimeConfigureRequest::new(17, config.clone()),
                );
                assert_eq!(
                    result.unwrap_err().kind,
                    DemuxRuntimeErrorKind::FilterMissing
                );
                assert_eq!(
                    report.outcome(),
                    Some(if missing_object {
                        FilterConfigureOutcome::Failed {
                            failed_step: FilterConfigureStep::ValidateState,
                        }
                    } else {
                        FilterConfigureOutcome::Quarantined {
                            failed_step: FilterConfigureStep::ApplySoftDemuxConfig,
                            cleanup_error: None,
                        }
                    })
                    .as_ref()
                );
            } else {
                let (report, result) =
                    demux.execute_filter_queue_cleanup(FilterRuntimeOperationRequest::new(17));
                assert_eq!(
                    result.unwrap_err().kind,
                    DemuxRuntimeErrorKind::FilterMissing
                );
                assert_eq!(
                    report.outcome(),
                    Some(if missing_object {
                        FilterRuntimeOperationOutcome::Failed {
                            failed_step: FilterRuntimeOperationStep::ValidateState,
                        }
                    } else {
                        FilterRuntimeOperationOutcome::Isolated {
                            failed_step: FilterRuntimeOperationStep::ProducerDrainPrepare,
                            cleanup_error: None,
                        }
                    })
                    .as_ref()
                );
            }
            if !missing_object {
                assert_eq!(
                    demux.filter_snapshot(17).unwrap().state,
                    FilterRuntimeState::Failed
                );
            }
        }
    }
}

#[test]
fn independent_quarantine_still_resets_same_generation_relation() {
    let (mut demux, _) = configured_filter();
    let request = OpenFilterRequest {
        open_type: FilterOpenType::TsRaw,
        buffer_size: 4096,
        callback_present: true,
    };
    demux
        .register_filter(DemuxRuntime::open_filter_runtime_from_request(
            18, 1, &request, None,
        ))
        .unwrap();
    demux
        .configure_filter_runtime(
            18,
            FilterPipelineConfig {
                tpid: Some(0x123),
                raw: false,
                record_index: None,
            },
        )
        .unwrap();
    demux.set_filter_source_non_null(18, 17).1.unwrap();
    let before = demux.filter_snapshot(18).unwrap();
    demux.quarantine_filter_runtime(17).unwrap();
    let after = demux.filter_snapshot(18).unwrap();
    assert_eq!(before.source, after.source);
    assert_eq!(
        after.source_relation_generation,
        before.source_relation_generation + 1
    );
    demux.quarantine_filter_runtime(17).unwrap();
    assert_eq!(
        demux
            .filter_snapshot(18)
            .unwrap()
            .source_relation_generation,
        before.source_relation_generation + 2
    );
}

#[test]
fn failed_record_output_drain_does_not_wait_for_admitted_callback() {
    for started in [false, true] {
        for close in [false, true] {
            let mut demux = DemuxRuntime::new(1, 1);
            let request = OpenFilterRequest {
                open_type: FilterOpenType::TsRecord,
                buffer_size: 4096,
                callback_present: true,
            };
            demux
                .register_filter(DemuxRuntime::open_filter_runtime_from_request(
                    17, 1, &request, None,
                ))
                .unwrap();
            demux
                .configure_filter_runtime(
                    17,
                    FilterPipelineConfig {
                        tpid: Some(0x123),
                        raw: false,
                        record_index: None,
                    },
                )
                .unwrap();
            demux
                .register_dvr_from_open_request(23, DvrKind::Record, 4096, true)
                .unwrap();
            demux.configure_dvr_runtime(23).unwrap();
            demux.attach_dvr_filter(23, 17).unwrap();
            let gate = demux.filter_producer_gates[&17].clone();
            let order = gate
                .project_callback_order(
                    17,
                    FilterCallbackEvent::RecordIndex(crate::TsRecordEventData {
                        pid: PacketPid::from_config_pid(
                            ConfigInputPid::validate_tpid(0x123).unwrap(),
                        ),
                        ts_index_mask: 1,
                        sc_index_type: 0,
                        sc_index_mask_bits: 0,
                        byte_number: 188,
                        pts: 0,
                        first_mb_in_slice: 0,
                    }),
                )
                .unwrap()
                .unwrap();
            let mut permit = gate
                .callback_admission(&order)
                .unwrap()
                .acquire()
                .unwrap()
                .unwrap();
            if started {
                assert!(permit.mark_started().unwrap());
            }
            demux.quarantine_filter_runtime(17).unwrap();
            assert!(gate.is_closed_and_drained().unwrap());
            assert!(!gate.old_output_is_fenced().unwrap());
            if close {
                demux.remove_dvr(23).unwrap();
            } else {
                demux.flush_dvr_runtime(23).unwrap();
            }
            assert_ne!(demux.state(), DemuxRuntimeState::Quarantined);
            drop(permit);
            assert!(gate.old_output_is_fenced().unwrap());
        }
    }
}

#[test]
fn old_output_fence_distinguishes_empty_data_active_work_and_failed_verification() {
    for pending in [false, true] {
        for bytes in [false, true] {
            let (mut demux, gate) = configured_filter();
            assert_eq!(demux.old_stream_outputs_fenced(), Ok(false));
            let producer = pending.then(|| gate.begin_producer().unwrap());
            if bytes {
                demux.filter_queue_runtimes[&17]
                    .write_checked(&[0; TS_PACKET_SIZE])
                    .unwrap();
            }
            demux.quarantine().unwrap();
            assert_eq!(demux.old_stream_outputs_fenced(), Ok(!pending && !bytes));
            drop(producer);
            if bytes {
                let mut read = [0; TS_PACKET_SIZE];
                assert_eq!(
                    demux.filter_queue_runtimes[&17]
                        .read_into(&mut read)
                        .unwrap(),
                    TS_PACKET_SIZE
                );
            }
            assert_eq!(demux.old_stream_outputs_fenced(), Ok(true));
            demux.filter_producer_gates.remove(&17);
            assert_eq!(demux.old_stream_outputs_fenced(), Ok(false));
        }
    }
    let (mut demux, _) = configured_filter();
    demux.quarantine().unwrap();
    demux.filter_queue_runtimes.remove(&17);
    assert_eq!(demux.old_stream_outputs_fenced(), Ok(false));
    for producer_release in [false, true] {
        let (mut demux, gate) = configured_filter();
        let producer = producer_release.then(|| gate.begin_producer().unwrap());
        demux.quarantine().unwrap();
        gate.poison_data_lock_for_test();
        drop(producer);
        assert_poison(
            demux.old_stream_outputs_fenced().unwrap_err(),
            producer_release,
        );
    }

    for kind in [DvrKind::Record, DvrKind::Playback] {
        for pending in [false, true] {
            for bytes in [false, true] {
                let mut demux = DemuxRuntime::new(1, 1);
                demux
                    .register_dvr_from_open_request(23, kind, 4096, true)
                    .unwrap();
                let queue = &demux.dvr_queue_runtimes[&23];
                let transaction = pending.then(|| queue.begin_dvr_read(TS_PACKET_SIZE).unwrap());
                if bytes {
                    queue.write_checked(&[0; TS_PACKET_SIZE]).unwrap();
                }
                assert_eq!(demux.old_stream_outputs_fenced(), Ok(false));
                demux.quarantine().unwrap();
                assert_eq!(demux.old_stream_outputs_fenced(), Ok(!pending && !bytes));
                if let Some(transaction) = transaction {
                    transaction.abort().unwrap();
                }
                if bytes {
                    let mut read = [0; TS_PACKET_SIZE];
                    assert_eq!(
                        demux.dvr_queue_runtimes[&23].read_into(&mut read).unwrap(),
                        TS_PACKET_SIZE
                    );
                }
                assert_eq!(demux.old_stream_outputs_fenced(), Ok(true));
                demux.dvr_queue_runtimes.remove(&23);
                assert_eq!(demux.old_stream_outputs_fenced(), Ok(false));
            }
        }
    }
    for kind in [DvrKind::Record, DvrKind::Playback] {
        let mut demux = DemuxRuntime::new(1, 1);
        demux
            .register_dvr_from_open_request(23, kind, 4096, true)
            .unwrap();
        demux.quarantine().unwrap();
        demux.dvr_queue_runtimes[&23].poison_dvr_epoch_for_test();
        let failure = demux.old_stream_outputs_fenced().unwrap_err();
        assert_eq!(failure.id, Some(23));
        assert!(matches!(
            failure.kind,
            DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(QueueRuntimeError {
                kind: QueueRuntimeErrorKind::EpochLockPoisoned(_),
                ..
            })
        ));
    }
}

#[cfg(not(target_os = "android"))]
#[test]
fn old_output_fence_keeps_fmq_read_availability_failure_and_target() {
    for kind in [None, Some(DvrKind::Record), Some(DvrKind::Playback)] {
        for bytes in [false, true] {
            let (mut demux, id) = match kind {
                None => (configured_filter().0, 17),
                Some(kind) => {
                    let mut demux = DemuxRuntime::new(1, 1);
                    demux
                        .register_dvr_from_open_request(23, kind, 4096, true)
                        .unwrap();
                    (demux, 23)
                }
            };
            let queue = if kind.is_none() {
                &demux.filter_queue_runtimes[&id]
            } else {
                &demux.dvr_queue_runtimes[&id]
            };
            if bytes {
                queue.write_checked(&[0; TS_PACKET_SIZE]).unwrap();
            }
            assert_eq!(demux.old_stream_outputs_fenced(), Ok(false));
            demux.quarantine().unwrap();
            assert_eq!(demux.old_stream_outputs_fenced(), Ok(!bytes));
            let queue = if kind.is_none() {
                &demux.filter_queue_runtimes[&id]
            } else {
                &demux.dvr_queue_runtimes[&id]
            };
            queue.poison_fmq_bytes_for_test();
            let error = queue.available_to_read().unwrap_err();
            assert_eq!(error.kind, QueueRuntimeErrorKind::ReadAvailabilityFailed);
            assert_eq!(
                demux.old_stream_outputs_fenced(),
                Err(DemuxRuntimeError {
                    kind: DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(error),
                    id: Some(id),
                    isolation_failure: None,
                })
            );
        }
    }
}

#[cfg(not(target_os = "android"))]
#[test]
fn playback_read_availability_failure_retains_type_and_failed_state() {
    let (mut demux, _) = configured_filter();
    demux.start_filter_runtime(17).unwrap();
    demux
        .register_dvr_from_open_request(23, DvrKind::Playback, 4096, true)
        .unwrap();
    demux.configure_dvr_runtime(23).unwrap();
    demux.start_dvr_runtime(23).unwrap();
    assert!(demux
        .begin_playback_queue_read(23, TS_PACKET_SIZE)
        .unwrap()
        .is_none());
    demux.dvr_queue_runtimes[&23].poison_fmq_bytes_for_test();
    let error = demux
        .begin_playback_queue_read(23, TS_PACKET_SIZE)
        .unwrap_err();
    assert_eq!(error.id, Some(23));
    assert!(matches!(
        error.kind,
        DemuxRuntimeErrorKind::QueueRuntimeFailureWithContext(QueueRuntimeError {
            kind: QueueRuntimeErrorKind::ReadAvailabilityFailed,
            ..
        })
    ));
    assert_eq!(
        demux.dvr(23).unwrap().state(),
        crate::runtime::DvrRuntimeState::Failed
    );
}
