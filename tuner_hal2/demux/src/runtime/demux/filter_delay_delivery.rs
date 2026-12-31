use super::{DemuxRuntime, DemuxRuntimeError, DemuxRuntimeErrorKind};
use crate::packet_pipeline::{PipelineGeneratedEvent, PipelineOpenKind};
use crate::FilterCallbackOrder;
use maleicacid_tuner_hal2_common::FirstErrorCollector;

/// 保留から取得した配送票と、借用でのみ参照できる観測結果。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn discard(runtime: &mut DemuxRuntime) { runtime.take_ready_filter_callback_report().unwrap(); }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn discard(demux: &mut DemuxRuntime) {
///     let _result = demux.take_ready_filter_callback_report().map(|r| r.generated_events);
/// }
/// ```
/// ```compile_fail,E0515
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn discard(demux: &mut DemuxRuntime) {
///     let _result = demux.take_ready_filter_callback_report().map(|r| r.generated_events());
/// }
/// ```
#[derive(Debug, Default)]
#[must_use = "取得済み通知を配送または回収する必要があります"]
pub struct FilterDelayReport {
    generated_events: Vec<PipelineGeneratedEvent>,
    callback_orders: Vec<FilterCallbackOrder>,
}

impl FilterDelayReport {
    pub fn generated_events(&self) -> &[PipelineGeneratedEvent] {
        &self.generated_events
    }

    /// ```compile_fail
    /// #![deny(unused_must_use)]
    /// use maleicacid_tuner_hal2_demux::FilterDelayReport;
    /// fn discard(report: &mut FilterDelayReport) { report.take_callback_orders(); }
    /// ```
    #[must_use = "取得した順序票は配送または回収する必要があります"]
    pub fn take_callback_orders(&mut self) -> Vec<FilterCallbackOrder> {
        std::mem::take(&mut self.callback_orders)
    }
}

/// 取得済みの正常な通知を含む失敗結果。通知は通常の配送経路で処理する。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn discard(demux: &mut DemuxRuntime) { demux.take_ready_filter_callback_report().unwrap_err(); }
/// ```
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn discard(demux: &mut DemuxRuntime) {
///     demux.take_ready_filter_callback_report().unwrap_err().into_parts();
/// }
/// ```
/// ```compile_fail,E0616
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn discard(demux: &mut DemuxRuntime) {
///     let _result = demux.take_ready_filter_callback_report().map_err(|failure| failure.error);
/// }
/// ```
#[derive(Debug)]
#[must_use = "失敗結果に含まれる取得済み通知を配送または回収する必要があります"]
pub struct FilterDelayReportFailure {
    error: DemuxRuntimeError,
    report: Box<FilterDelayReport>,
}

impl FilterDelayReportFailure {
    pub fn error(&self) -> &DemuxRuntimeError {
        &self.error
    }

    pub fn into_parts(self) -> (DemuxRuntimeError, Box<FilterDelayReport>) {
        (self.error, self.report)
    }
}

impl DemuxRuntime {
    pub fn take_ready_filter_callback_report(
        &mut self,
    ) -> Result<FilterDelayReport, FilterDelayReportFailure> {
        let mut report = FilterDelayReport::default();
        let mut failures = FirstErrorCollector::new();
        let mut cleanup_failures = FirstErrorCollector::new();
        // 各gateは独立する。後続の失敗で既に取得済みの正常な票を捨てない。
        for id in self.ready_deferred_filter_ids() {
            match self.take_deferred_filter_callbacks(id) {
                Ok(mut orders) => report.callback_orders.append(&mut orders),
                Err(error) => failures.push_error(error),
            }
        }
        for id in self.ready_filter_event_ids() {
            match self.take_ready_filter_events_for(id) {
                Ok(mut events) => report.generated_events.append(&mut events),
                Err(error) => failures.push_error(error),
            }
        }
        for event in &report.generated_events {
            if let Err((_, error)) =
                self.project_committed_filter_callback(event, &mut report.callback_orders)
            {
                if failures.has_error() {
                    // 先行する失敗とは別の票でも、実際の回収・隔離失敗を保持する。
                    match error.kind {
                        DemuxRuntimeErrorKind::CallbackProjectionAvCleanupFailed { .. }
                        | DemuxRuntimeErrorKind::AvBackingFailure => {
                            cleanup_failures.push_error(DemuxRuntimeError::new(
                                DemuxRuntimeErrorKind::AvBackingFailure,
                                error.id,
                            ));
                        }
                        _ => {
                            if let Some(isolation) = error.isolation_error() {
                                cleanup_failures.push_error(isolation.clone());
                            }
                        }
                    }
                }
                failures.push_error(error);
            }
        }
        match failures.into_result() {
            Ok(()) => Ok(report),
            Err(error) => {
                // 最初の失敗が既に回収失敗を含む場合は、その結果を変更しない。
                let error = if matches!(
                    error.kind,
                    DemuxRuntimeErrorKind::CallbackProjectionAvCleanupFailed { .. }
                ) {
                    error
                } else {
                    error.with_isolation_result(cleanup_failures.into_result())
                };
                Err(FilterDelayReportFailure {
                    error,
                    report: Box::new(report),
                })
            }
        }
    }

    /// FilterRuntimeが保持する正本deadlineのうち、最も早い時刻を返す。
    /// 独立したscheduler状態は生成せず、呼出し元は正本を再評価するまでに
    /// 配送executorが待機できる時間の判断にのみ使用する。
    pub fn next_filter_delivery_deadline(&self) -> Option<std::time::Instant> {
        self.filters
            .values()
            .filter_map(|filter| {
                // Raw TSのDataReady/statusはFMQ確定と同時に通知され、遅延保留に置かれない。
                // 空の取得でqueued_bytesを消費しないため、Rawだけの期限から再起床しない。
                if !filter.state().is_started() || filter.open_kind() == PipelineOpenKind::Raw {
                    return None;
                }
                let snapshot = filter.snapshot();
                if snapshot.queued_bytes == 0 {
                    return None;
                }
                snapshot.delivery_not_before
            })
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{FilterDelayHint, FilterOpenType};
    use crate::packet_pipeline::PipelineGeneratedEvent;
    use crate::runtime::filter::{FilterRuntime, FilterStatusEvent};
    use crate::runtime::filter_producer_drain_gate::FilterProducerDrainGate;
    use std::time::Duration;

    #[test]
    fn defer_outcome_preserves_unconsumed_order_and_only_indexes_successful_transfer() {
        use crate::{FilterCallbackDeferOutcome, FilterCallbackEvent};
        let mut issuer = DemuxRuntime::new(1, 1);
        let mut receiver = DemuxRuntime::new(2, 1);
        let gate = FilterProducerDrainGate::new(4).unwrap();
        issuer.filter_producer_gates.insert(7, gate.clone());
        let event = FilterCallbackEvent::Status(FilterStatusEvent::DataReady);
        let mut order = gate
            .project_callback_order(7, event.clone())
            .unwrap()
            .unwrap();
        let origin = (order.filter_id(), order.generation(), order.sequence());
        // IDがないreceiverと、同じ数値IDだが別gateのreceiverの両方で、元の票を返す。
        for same_filter_id in [false, true] {
            if same_filter_id {
                receiver
                    .filter_producer_gates
                    .insert(7, FilterProducerDrainGate::new(4).unwrap());
            }
            let FilterCallbackDeferOutcome::Unconsumed(returned) =
                receiver.defer_filter_callback_order(order).unwrap()
            else {
                panic!("foreign gate must not acquire callback order")
            };
            assert_eq!(
                (
                    returned.filter_id(),
                    returned.generation(),
                    returned.sequence()
                ),
                origin
            );
            assert_eq!(returned.event(), &event);
            assert!(receiver.deferred_callback_filters.is_empty());
            assert_eq!(gate.deferred_callbacks_for_rollback().unwrap(), Some(false));
            order = returned;
        }
        assert!(matches!(
            issuer.defer_filter_callback_order(order).unwrap(),
            FilterCallbackDeferOutcome::Deferred
        ));
        assert!(issuer.deferred_callback_filters.contains(&7));
        assert_eq!(gate.deferred_callbacks_for_rollback().unwrap(), Some(true));
        let returned = gate.take_deferred_callback_orders().unwrap();
        assert_eq!(returned.len(), 1);
        assert_eq!(returned[0].event(), &event);
        assert_eq!(
            (
                returned[0].filter_id(),
                returned[0].generation(),
                returned[0].sequence()
            ),
            origin
        );
    }

    #[test]
    fn delayed_poll_preserves_fmq_notifications_with_or_without_other_gate_failure() {
        use crate::{
            FilterCallbackEvent, FilterCallbackOrderPlan, FilterConfig, FilterConfigKind,
            FilterRuntimeConfigureRequest, FilterRuntimeRegistrationRequest, OpenFilterRequest,
            PesSettings, TsInputOrigin, PES_STREAM_ID_WILDCARD,
        };
        #[derive(Clone, Copy, Debug)]
        enum Fault {
            None,
            Ingress,
            DeferredClosed,
            DeferredPoisoned,
            TimedClosed,
            TimedPoisoned,
            Projection,
        }
        #[derive(Clone, Copy, Debug)]
        enum Boundary {
            Continue,
            Flush,
            Close,
        }
        for section in [false, true] {
            let kind = if section {
                FilterOpenType::TsSection
            } else {
                FilterOpenType::TsPes
            };
            let data = |second| {
                let bytes = if section {
                    vec![
                        0x70,
                        0x70,
                        5,
                        0xea,
                        0x60,
                        0x12,
                        0x34,
                        if second { 2 } else { 1 },
                    ]
                } else if second {
                    vec![0, 0, 1, 0xe0, 0, 8, 0x80, 0, 0, 4, 5, 6, 7, 8]
                } else {
                    vec![0, 0, 1, 0xe0, 0, 6, 0x80, 0, 0, 1, 2, 3]
                };
                let mut payload = bytes.clone();
                if section {
                    payload.insert(0, 0);
                }
                let mut packet = [0xff; 188];
                packet[0] = 0x47;
                packet[1] = 0x41;
                packet[2] = 0;
                packet[3] = 0x30 | u8::from(second);
                let adaptation = 183 - payload.len();
                packet[4] = adaptation as u8;
                packet[5] = 0;
                packet[5 + adaptation..].copy_from_slice(&payload);
                (packet, bytes)
            };
            for fail_id in [1, 2] {
                let healthy = 3 - fail_id;
                for fault in [
                    Fault::None,
                    Fault::Ingress,
                    Fault::DeferredClosed,
                    Fault::DeferredPoisoned,
                    Fault::TimedClosed,
                    Fault::TimedPoisoned,
                    Fault::Projection,
                ] {
                    for boundary in [Boundary::Continue, Boundary::Flush, Boundary::Close] {
                        if matches!(fault, Fault::Ingress)
                            && !matches!(boundary, Boundary::Continue)
                        {
                            continue;
                        }
                        let mut demux = DemuxRuntime::new(1, 1);
                        let deferred = matches!(
                            fault,
                            Fault::None
                                | Fault::Ingress
                                | Fault::DeferredClosed
                                | Fault::DeferredPoisoned
                        );
                        for id in [1, 2] {
                            demux
                                .register_filter_from_typed_request(
                                    FilterRuntimeRegistrationRequest::new(
                                        id,
                                        &OpenFilterRequest {
                                            open_type: kind,
                                            buffer_size: 4096,
                                            callback_present: true,
                                        },
                                        64,
                                    ),
                                )
                                .unwrap();
                            demux.configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(id, FilterConfig {
                                open_type: kind, tpid: 0x100,
                                kind: if section { FilterConfigKind::TsSection {
                                    check_crc: false, repeat: true, raw: false, length_field_bits: 12,
                                    condition: crate::config::SectionRuntimeConfig::match_all_repeat().condition,
                                }} else { FilterConfigKind::TsPes(PesSettings { stream_id: PES_STREAM_ID_WILDCARD, raw: false }) },
                            })).1.unwrap();
                            demux.start_filter_runtime(id).unwrap();
                            if !deferred {
                                demux
                                    .set_filter_delay_hint(id, FilterDelayHint::TimeDelayMs(60_000))
                                    .unwrap();
                            }
                        }
                        let (a, a_bytes) = data(false);
                        let mut first =
                            demux.push_ts_packet_from_origin(&a, TsInputOrigin::frontend(1));
                        let orders = first.take_callback_orders();
                        if deferred {
                            assert!(!orders.is_empty());
                            for order in orders {
                                assert!(matches!(
                                    demux.defer_filter_callback_order(order).unwrap(),
                                    crate::FilterCallbackDeferOutcome::Deferred
                                ));
                            }
                        } else {
                            assert!(orders.iter().all(|order| matches!(
                                order.event(),
                                FilterCallbackEvent::Status(_)
                            )));
                            drop(orders);
                            for id in [1, 2] {
                                demux
                                    .set_filter_delay_hint(id, FilterDelayHint::TimeDelayMs(0))
                                    .unwrap();
                            }
                        }
                        let healthy_lengths =
                            |orders: &[crate::FilterCallbackOrder]| -> Vec<usize> {
                                orders
                                    .iter()
                                    .filter(|order| order.filter_id() == healthy)
                                    .filter_map(|order| match order.event() {
                                        FilterCallbackEvent::Pes { data_length, .. }
                                        | FilterCallbackEvent::Section { data_length, .. } => {
                                            Some(*data_length)
                                        }
                                        _ => None,
                                    })
                                    .collect()
                            };
                        let deliver = |demux: &mut DemuxRuntime, order: &FilterCallbackOrder| {
                            let mut permit = demux
                                .filter_callback_admission(order)
                                .unwrap()
                                .unwrap()
                                .acquire()
                                .unwrap()
                                .unwrap();
                            assert!(demux
                                .begin_callback_delivery_call(
                                    order.filter_id(),
                                    &mut permit,
                                    &[order]
                                )
                                .unwrap());
                            demux
                                .commit_callback_delivery(order.filter_id(), permit)
                                .unwrap();
                        };
                        if matches!(fault, Fault::Ingress) {
                            let (b, b_bytes) = data(true);
                            let validated = crate::ValidatedTsPacket::validate(&b).unwrap();
                            let mut report = demux.push_validated_ts_packet_from_typed_request(
                                crate::ValidatedPacketIngressRequest::new(
                                    &validated,
                                    TsInputOrigin::frontend(1),
                                ),
                            );
                            // 入力側も既に保留から戻った票を含む。観測を借用しても失われない。
                            assert_eq!(*report.observations().accepted_packets, 1);
                            let orders = report.take_callback_orders();
                            assert_eq!(healthy_lengths(&orders), [a_bytes.len(), b_bytes.len()]);
                            for order in &orders {
                                deliver(&mut demux, order);
                            }
                            assert_eq!(
                                demux.read_filter_fmq_bytes_for_test(healthy).unwrap(),
                                [a_bytes, b_bytes].concat()
                            );
                            assert!(demux
                                .take_ready_filter_callback_report()
                                .unwrap()
                                .take_callback_orders()
                                .is_empty());
                            continue;
                        }
                        let gate = demux.filter_producer_gates.get(&fail_id).unwrap();
                        match fault {
                            Fault::None | Fault::Ingress => {}
                            Fault::DeferredClosed | Fault::TimedClosed => {
                                gate.close().unwrap();
                            }
                            Fault::DeferredPoisoned | Fault::TimedPoisoned => {
                                gate.poison_data_lock_for_test()
                            }
                            Fault::Projection => gate.exhaust_callback_orders_after_for_test(0),
                        }
                        let mut report = match demux.take_ready_filter_callback_report() {
                            Ok(report) => {
                                assert!(matches!(fault, Fault::None));
                                assert!(report.generated_events().is_empty());
                                report
                            }
                            Err(failure) => {
                                assert!(!matches!(fault, Fault::None));
                                assert_eq!(failure.error().id, Some(fail_id));
                                let (error, report) = failure.into_parts();
                                assert_eq!(error.id, Some(fail_id));
                                *report
                            }
                        };
                        let mut orders = report.take_callback_orders();
                        assert_eq!(
                            healthy_lengths(&orders),
                            [a_bytes.len()],
                            "{section} {fault:?} {boundary:?} fail={fail_id}"
                        );
                        // 取得済みの通知票は後続の世代境界を越えても、元のgateと世代を保持する。
                        match boundary {
                            Boundary::Flush => demux.flush_filter_runtime(healthy).unwrap(),
                            Boundary::Close => {
                                demux.remove_filter(healthy).unwrap();
                            }
                            Boundary::Continue => {}
                        }
                        for order in orders.iter().filter(|order| {
                            order.filter_id() == healthy || matches!(fault, Fault::None)
                        }) {
                            let plan = demux.plan_filter_callback_order(order).unwrap();
                            if matches!(boundary, Boundary::Continue)
                                || order.filter_id() != healthy
                            {
                                assert!(matches!(plan, FilterCallbackOrderPlan::Ready));
                                deliver(&mut demux, order);
                            } else {
                                assert!(matches!(plan, FilterCallbackOrderPlan::Stale));
                            }
                        }
                        if matches!(boundary, Boundary::Continue) {
                            // 障害を注入したFilterを隔離した後も、先行byteを失わず後続入力を配送する。
                            if !matches!(fault, Fault::None) {
                                demux.filters.get_mut(&fail_id).unwrap().mark_failed();
                            }
                            let (b, b_bytes) = data(true);
                            let mut next =
                                demux.push_ts_packet_from_origin(&b, TsInputOrigin::frontend(1));
                            let mut next_orders = next.take_callback_orders();
                            assert_eq!(healthy_lengths(&next_orders), [b_bytes.len()]);
                            if matches!(fault, Fault::None) {
                                for order in &next_orders {
                                    deliver(&mut demux, order);
                                }
                            }
                            orders.append(&mut next_orders);
                            assert_eq!(healthy_lengths(&orders), [a_bytes.len(), b_bytes.len()]);
                            assert_eq!(
                                demux.read_filter_fmq_bytes_for_test(healthy).unwrap(),
                                [a_bytes, b_bytes].concat()
                            );
                            if matches!(fault, Fault::None) {
                                assert!(demux
                                    .take_ready_filter_callback_report()
                                    .unwrap()
                                    .take_callback_orders()
                                    .is_empty());
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn raw_data_ready_has_no_delayed_callback_deadline_to_poll() {
        use crate::config::FilterDelayReadiness;
        use crate::{
            FilterConfig, FilterConfigKind, FilterRuntimeConfigureRequest,
            FilterRuntimeRegistrationRequest, OpenFilterRequest,
        };
        for size_hint in [false, true] {
            let mut demux = DemuxRuntime::new(1, 1);
            let id = 7;
            demux
                .register_filter_from_typed_request(FilterRuntimeRegistrationRequest::new(
                    id,
                    &OpenFilterRequest {
                        open_type: FilterOpenType::TsRaw,
                        buffer_size: 4096,
                        callback_present: true,
                    },
                    64,
                ))
                .unwrap();
            demux
                .configure_filter_runtime_with_typed_request(FilterRuntimeConfigureRequest::new(
                    id,
                    FilterConfig {
                        open_type: FilterOpenType::TsRaw,
                        tpid: 0x100,
                        kind: FilterConfigKind::TsRaw,
                    },
                ))
                .1
                .unwrap();
            demux.start_filter_runtime(id).unwrap();
            demux
                .set_filter_delay_hint(id, FilterDelayHint::TimeDelayMs(1))
                .unwrap();
            if size_hint {
                demux
                    .set_filter_delay_hint(id, FilterDelayHint::DataSizeDelayBytes(188))
                    .unwrap();
            }
            let mut packet = [0xff; 188];
            packet[0] = 0x47;
            packet[1] = 0x01;
            packet[2] = 0;
            packet[3] = 0x10;
            let report =
                demux.push_ts_packet_from_origin(&packet, crate::TsInputOrigin::frontend(1));
            assert!(report
                .generated_events
                .contains(&PipelineGeneratedEvent::DataReady { filter_id: id }));
            let before = demux.filter_snapshot(id).unwrap();
            if size_hint {
                assert_eq!(
                    demux.filter_delivery_readiness_for_test(id).unwrap(),
                    FilterDelayReadiness::Ready
                );
            }
            assert_eq!(before.queued_bytes, 188);
            let deadline = before.delivery_not_before.unwrap();
            std::thread::sleep(
                deadline.saturating_duration_since(std::time::Instant::now())
                    + Duration::from_millis(1),
            );
            assert_eq!(
                demux.filter_delivery_readiness_for_test(id).unwrap(),
                FilterDelayReadiness::Ready
            );
            assert_eq!(demux.next_filter_delivery_deadline(), None);
            for _ in 0..2 {
                let report = demux.take_ready_filter_callback_report().unwrap();
                assert!(report.generated_events.is_empty());
                assert!(report.callback_orders.is_empty());
                assert_eq!(demux.filter_snapshot(id).unwrap(), before);
                assert_eq!(demux.next_filter_delivery_deadline(), None);
            }
            assert_eq!(demux.read_filter_fmq_bytes_for_test(id).unwrap(), packet);
        }
    }

    #[test]
    fn empty_ready_extraction_during_drain_retains_pending_batch_until_abort() {
        use crate::runtime::queue_runtime::FilterDrainBoundary;
        let mut demux = DemuxRuntime::new(1, 1);
        let mut filter = FilterRuntime::new_typed(7, 1, FilterOpenType::TsSection);
        filter.mark_started();
        filter.set_delay_hint(FilterDelayHint::DataSizeDelayBytes(3));
        filter.note_payload_queued(3);
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let mut permit = gate.begin_producer().unwrap();
        permit
            .enqueue_event(PipelineGeneratedEvent::FilterStatus {
                filter_id: 7,
                status: FilterStatusEvent::DataReady,
            })
            .unwrap();
        permit.commit().unwrap();
        demux.filters.insert(7, filter);
        demux.filter_producer_gates.insert(7, gate.clone());
        let before = demux.filter_snapshot(7).unwrap();
        let token = demux
            .rollback_token_from_typed_request(crate::DemuxRuntimeRollbackTokenPrepareRequest::new(
                1,
            ))
            .unwrap();
        let drain = gate.begin_drain(FilterDrainBoundary::Flush).unwrap();
        for delayed in [false, true] {
            if delayed {
                let mut report = demux.take_ready_filter_callback_report().unwrap();
                assert!(report.generated_events.is_empty());
                assert!(report.take_callback_orders().is_empty());
            } else {
                assert!(demux.take_ready_filter_events_for(7).unwrap().is_empty());
            }
            assert_eq!(demux.filter_snapshot(7).unwrap(), before);
        }
        // 復元も進行中の排出を無効化しない。
        demux
            .restore_from_rollback_request(crate::DemuxRuntimeRollbackRestoreRequest::new(token))
            .unwrap();
        assert_eq!(demux.filter_snapshot(7).unwrap(), before);
        // 未確定drainは取消可能。保留中だったイベントとサイズ条件を保持する。
        drop(drain);
        let mut report = demux.take_ready_filter_callback_report().unwrap();
        assert_eq!(report.generated_events.len(), 1);
        let orders = report.take_callback_orders();
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].filter_id(), 7);
        assert_eq!(
            orders[0].event(),
            &crate::FilterCallbackEvent::Status(FilterStatusEvent::DataReady)
        );
        assert_eq!(demux.filter_snapshot(7).unwrap().queued_bytes, 0);
        let mut next = demux.take_ready_filter_callback_report().unwrap();
        assert!(next.generated_events.is_empty());
        assert!(next.take_callback_orders().is_empty());
    }

    #[test]
    fn rollback_does_not_revive_a_closed_gate_or_logically_failed_filter() {
        for close_gate in [false, true] {
            let mut demux = DemuxRuntime::new(1, 1);
            let mut filter = FilterRuntime::new_typed(7, 1, FilterOpenType::TsSection);
            filter.mark_started();
            let gate = FilterProducerDrainGate::new(4).unwrap();
            demux.filters.insert(7, filter);
            demux.filter_producer_gates.insert(7, gate.clone());
            let token = demux
                .rollback_token_from_typed_request(
                    crate::DemuxRuntimeRollbackTokenPrepareRequest::new(1),
                )
                .unwrap();
            if close_gate {
                assert!(gate.close().unwrap().is_empty());
                assert_eq!(gate.deferred_callbacks_for_rollback().unwrap(), None);
            } else {
                demux.filters.get_mut(&7).unwrap().mark_failed();
                assert_eq!(gate.deferred_callbacks_for_rollback().unwrap(), Some(false));
            }
            let before = demux.filter_snapshot(7).unwrap();
            assert_eq!(
                demux
                    .restore_from_rollback_request(crate::DemuxRuntimeRollbackRestoreRequest::new(
                        token
                    ))
                    .unwrap_err()
                    .error()
                    .kind,
                crate::DemuxRuntimeErrorKind::InvalidState
            );
            assert_eq!(demux.filter_snapshot(7).unwrap(), before);
        }
    }

    #[test]
    fn time_delay_releases_pending_event_without_another_packet() {
        let mut demux = DemuxRuntime::new(1, 1);
        let mut filter = FilterRuntime::new_typed(7, 1, FilterOpenType::TsSection);
        filter.mark_started();
        filter.set_delay_hint(FilterDelayHint::TimeDelayMs(60_000));
        filter.note_payload_queued(3);

        let gate = FilterProducerDrainGate::new(4).expect("gate");
        let mut permit = gate.begin_producer().expect("producer");
        permit
            .enqueue_event(PipelineGeneratedEvent::FilterStatus {
                filter_id: 7,
                status: FilterStatusEvent::DataReady,
            })
            .expect("pending event");
        permit.commit().expect("producer commit");

        demux.filters.insert(7, filter);
        demux.filter_producer_gates.insert(7, gate);

        let mut early = demux.take_ready_filter_callback_report().unwrap();
        assert!(early.generated_events.is_empty());
        assert!(early.take_callback_orders().is_empty());
        assert!(demux.next_filter_delivery_deadline().is_some());

        // 期限前の取得後に遅延を短縮し、実際の期限を過ぎてから取得する。
        demux
            .set_filter_delay_hint(7, FilterDelayHint::TimeDelayMs(1))
            .unwrap();
        let deadline = demux.next_filter_delivery_deadline().unwrap();
        std::thread::sleep(
            deadline.saturating_duration_since(std::time::Instant::now())
                + Duration::from_millis(1),
        );

        let mut report = demux.take_ready_filter_callback_report().unwrap();
        let orders = report.take_callback_orders();
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].filter_id(), 7);
        assert_eq!(
            orders[0].event(),
            &crate::FilterCallbackEvent::Status(FilterStatusEvent::DataReady)
        );
        let events = report.generated_events;
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            PipelineGeneratedEvent::FilterStatus {
                filter_id: 7,
                status: FilterStatusEvent::DataReady,
            }
        ));
        assert_eq!(demux.next_filter_delivery_deadline(), None);
        let mut next = demux.take_ready_filter_callback_report().unwrap();
        assert!(next.generated_events.is_empty());
        assert!(next.take_callback_orders().is_empty());
    }
}
