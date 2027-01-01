use super::*;
use crate::packet_pipeline::PacketPid;
use crate::runtime::queue_runtime::QueueRuntimeLockKind;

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
                .prepare_filter_queue_cleanup(FilterRuntimeOperationRequest::new(17))
                .map(|_| ())
        },
        |demux| {
            demux
                .prepare_stream_boundary(PipelineBoundaryReason::TuneStart)
                .map(|_| ())
        },
        |demux| demux.remove_filter(17).map(|_| ()),
        |demux| demux.enqueue_filter_queue_payload(17, vec![0; TS_PACKET_SIZE]),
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
        let mut plan = demux
            .prepare_filter_queue_cleanup(FilterRuntimeOperationRequest::new(17))
            .unwrap();
        gate.poison_data_lock_for_test();
        let error = if discard_events {
            demux
                .discard_filter_pending_events_for_queue_cleanup(&mut plan)
                .unwrap_err()
        } else {
            demux
                .commit_filter_producer_drain_for_queue_cleanup(plan)
                .map(|_| ())
                .unwrap_err()
        };
        assert_poison(error, false);
        assert_eq!(demux.state(), DemuxRuntimeState::Quarantined);
    }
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
            assert_poison(*error, true);
            true
        } else {
            false
        }
    }));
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
            demux.quarantine();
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
    demux.quarantine();
    demux.filter_queue_runtimes.remove(&17);
    assert_eq!(demux.old_stream_outputs_fenced(), Ok(false));
    for producer_release in [false, true] {
        let (mut demux, gate) = configured_filter();
        let producer = producer_release.then(|| gate.begin_producer().unwrap());
        demux.quarantine();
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
                demux.quarantine();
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
            demux.quarantine();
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
