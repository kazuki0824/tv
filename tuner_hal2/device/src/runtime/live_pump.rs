//! frontend live TS pump の中核。
//!
//! descriptorだけのlive readerモデルを置き換える実装である。pumpはread loopとTS packet再同期を所有する。
//! 明示的なpacket sinkを必須とし、demux bindingなしで完了に見える無処理成功sinkは提供しない。

use super::frontend_worker::FrontendWorkerContext;
use super::reader::{FrontendLiveReaderDescriptor, FrontendLiveReaderDescriptorKind};
use maleicacid_tuner_hal2_control_core::WorkerContext;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use maleicacid_tuner_hal2_common::{
    HalError, HalErrorDetail, HalInternalKind, TsPacketCompletionBuffer, TS_PACKET_SIZE,
};

use crate::runtime::thread_result_owner::{ThreadResultOwner, ThreadResultPoll};

#[cfg(test)]
type PrepareReadyTestBarrier = (
    i32,
    std::sync::mpsc::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

#[cfg(test)]
type PrepareTestSignal = (i32, std::sync::mpsc::Sender<()>);

#[cfg(test)]
static PREPARE_READY_TEST_BARRIER: std::sync::Mutex<Option<PrepareReadyTestBarrier>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
static PREPARE_WAIT_TEST_SIGNAL: std::sync::Mutex<Option<PrepareTestSignal>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
static PREPARE_CANCEL_BRANCH_TEST_SIGNAL: std::sync::Mutex<Option<PrepareTestSignal>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
fn install_prepare_ready_test_barrier(
    frontend_id: i32,
    entered: std::sync::mpsc::Sender<()>,
    resume: std::sync::mpsc::Receiver<()>,
) {
    *PREPARE_READY_TEST_BARRIER.lock().unwrap() = Some((frontend_id, entered, resume));
}

#[cfg(test)]
fn install_prepare_wait_test_signal(frontend_id: i32, entered: std::sync::mpsc::Sender<()>) {
    *PREPARE_WAIT_TEST_SIGNAL.lock().unwrap() = Some((frontend_id, entered));
}

#[cfg(test)]
fn install_prepare_cancel_branch_test_signal(
    frontend_id: i32,
    entered: std::sync::mpsc::Sender<()>,
) {
    *PREPARE_CANCEL_BRANCH_TEST_SIGNAL.lock().unwrap() = Some((frontend_id, entered));
}

#[cfg(test)]
fn wait_at_prepare_ready_test_barrier(frontend_id: i32) {
    let mut slot = PREPARE_READY_TEST_BARRIER.lock().unwrap();
    let Some((target_frontend_id, _, _)) = slot.as_ref() else {
        return;
    };
    if *target_frontend_id != frontend_id {
        return;
    }
    let Some((_, entered, resume)) = slot.take() else {
        return;
    };
    drop(slot);
    entered.send(()).unwrap();
    resume.recv().unwrap();
}

#[cfg(test)]
fn notify_prepare_wait_for_test(frontend_id: i32) {
    let mut slot = PREPARE_WAIT_TEST_SIGNAL.lock().unwrap();
    let Some((target_frontend_id, _)) = slot.as_ref() else {
        return;
    };
    if *target_frontend_id != frontend_id {
        return;
    }
    let Some((_, entered)) = slot.take() else {
        return;
    };
    drop(slot);
    entered.send(()).unwrap();
}

#[cfg(test)]
fn notify_prepare_cancel_branch_for_test(frontend_id: i32) {
    let mut slot = PREPARE_CANCEL_BRANCH_TEST_SIGNAL.lock().unwrap();
    let Some((target_frontend_id, _)) = slot.as_ref() else {
        return;
    };
    if *target_frontend_id != frontend_id {
        return;
    }
    let Some((_, entered)) = slot.take() else {
        return;
    };
    drop(slot);
    entered.send(()).unwrap();
}

pub trait FrontendLivePacketSink: Send {
    fn deliver_ts_packet(&mut self, packet: &[u8; TS_PACKET_SIZE]) -> Result<(), HalError>;
}

impl<T> FrontendLivePacketSink for Box<T>
where
    T: FrontendLivePacketSink + ?Sized,
{
    fn deliver_ts_packet(&mut self, packet: &[u8; TS_PACKET_SIZE]) -> Result<(), HalError> {
        (**self).deliver_ts_packet(packet)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FrontendLivePumpReport {
    pub packets_delivered: u64,
    pub packet_counter_saturated: bool,
    pub malformed_bytes: u64,
    pub malformed_byte_counter_saturated: bool,
    pub read_retries: u64,
    pub would_block_retries: u64,
    pub read_retry_counter_saturated: bool,
    pub would_block_counter_saturated: bool,
    pub stopped_by_cancel: bool,
    pub reached_eof: bool,
}

impl FrontendLivePumpReport {
    fn add_packets(&mut self, amount: usize) -> Result<(), HalError> {
        let amount = u64::try_from(amount).unwrap_or(u64::MAX);
        self.packets_delivered = self.packets_delivered.saturating_add(amount);
        self.packet_counter_saturated |= self.packets_delivered == u64::MAX;
        Ok(())
    }

    fn add_malformed(&mut self, amount: u64, descriptor: &FrontendLiveReaderDescriptor) {
        self.malformed_bytes = self.malformed_bytes.saturating_add(amount);
        if self.malformed_bytes == u64::MAX && !self.malformed_byte_counter_saturated {
            self.malformed_byte_counter_saturated = true;
            eprintln!(
                "diagnostic_counter_saturated counter=malformed_bytes owner=frontend_live_pump frontend={} reader={:?}",
                descriptor.frontend_id, descriptor.kind
            );
        }
    }
}

/// 現在世代のライブTSポンプが公開する読取り専用の進捗。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FrontendLivePumpProgressSnapshot {
    pub prepared: bool,
    pub started: bool,
    pub finished: bool,
    pub bytes_read: u64,
    pub bytes_read_saturated: bool,
    pub packets_delivered: u64,
    pub packets_delivered_saturated: bool,
    pub interrupted_retries: u64,
    pub interrupted_retries_saturated: bool,
    pub would_block_retries: u64,
    pub would_block_retries_saturated: bool,
}

/// packet読取りworkerがcounterを更新し、Frontend ownerが診断を公開する。
#[derive(Debug, Default)]
pub struct FrontendLivePumpProgress {
    prepared: AtomicBool,
    started: AtomicBool,
    finished: AtomicBool,
    bytes_read: AtomicU64,
    bytes_read_saturated: AtomicBool,
    packets_delivered: AtomicU64,
    packets_delivered_saturated: AtomicBool,
    interrupted_retries: AtomicU64,
    interrupted_retries_saturated: AtomicBool,
    would_block_retries: AtomicU64,
    would_block_retries_saturated: AtomicBool,
}

impl FrontendLivePumpProgress {
    pub fn snapshot(&self) -> FrontendLivePumpProgressSnapshot {
        FrontendLivePumpProgressSnapshot {
            prepared: self.prepared.load(Ordering::Acquire),
            started: self.started.load(Ordering::Acquire),
            finished: self.finished.load(Ordering::Acquire),
            bytes_read: self.bytes_read.load(Ordering::Relaxed),
            bytes_read_saturated: self.bytes_read_saturated.load(Ordering::Relaxed),
            packets_delivered: self.packets_delivered.load(Ordering::Relaxed),
            packets_delivered_saturated: self.packets_delivered_saturated.load(Ordering::Relaxed),
            interrupted_retries: self.interrupted_retries.load(Ordering::Relaxed),
            interrupted_retries_saturated: self
                .interrupted_retries_saturated
                .load(Ordering::Relaxed),
            would_block_retries: self.would_block_retries.load(Ordering::Relaxed),
            would_block_retries_saturated: self
                .would_block_retries_saturated
                .load(Ordering::Relaxed),
        }
    }

    fn add(counter: &AtomicU64, saturated: &AtomicBool, value: u64, name: &'static str) {
        let result = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            Some(current.saturating_add(value))
        });
        if let Ok(previous) = result {
            if value > 0 && previous >= u64::MAX - value && !saturated.swap(true, Ordering::AcqRel)
            {
                eprintln!("diagnostic_counter_saturated owner=frontend_live_pump counter={name}");
            }
        }
    }
}

/// 既存workerのpanic unwindでも完了状態を更新する局所guard。
struct PumpFinishGuard(Arc<FrontendLivePumpProgress>);
impl Drop for PumpFinishGuard {
    fn drop(&mut self) {
        self.0.finished.store(true, Ordering::Release);
    }
}

/// 準備前の操作失敗と、開始済みpumpの物理回収未確定を区別する。
#[derive(Debug, Eq, PartialEq)]
pub enum FrontendLivePumpPrepareFailure {
    Operation(HalError),
    CleanupUnconfirmed(HalError),
}

impl FrontendLivePumpPrepareFailure {
    pub fn into_error(self) -> HalError {
        match self {
            Self::Operation(error) | Self::CleanupUnconfirmed(error) => error,
        }
    }
}

#[derive(Debug)]
pub enum FrontendLivePumpJoinOutcome {
    Running,
    Completed(Result<Result<FrontendLivePumpReport, HalError>, HalError>),
}

impl core::fmt::Debug for FrontendLivePumpOwner {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FrontendLivePumpOwner")
            .field("thread_result", &self.thread_result)
            .finish()
    }
}

type FrontendLivePumpJoinNotice = Arc<dyn Fn(HalError) + Send + Sync>;

pub struct FrontendLivePumpOwner {
    thread_result: ThreadResultOwner<Result<FrontendLivePumpReport, HalError>>,
    join_notice: FrontendLivePumpJoinNotice,
    progress: Arc<FrontendLivePumpProgress>,
}

#[must_use = "準備済みライブTSポンプはactivateまたはjoin_after_stopで消費してください"]
pub struct PreparedFrontendLivePump {
    thread_result: ThreadResultOwner<Result<FrontendLivePumpReport, HalError>>,
    join_notice: FrontendLivePumpJoinNotice,
    start_gate: Arc<AtomicBool>,
    progress: Arc<FrontendLivePumpProgress>,
}

impl core::fmt::Debug for PreparedFrontendLivePump {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PreparedFrontendLivePump")
            .field("thread_result", &self.thread_result)
            .finish()
    }
}

impl FrontendLivePumpOwner {
    pub fn start(
        descriptor: FrontendLiveReaderDescriptor,
        mut reader: Box<dyn Read + Send>,
        mut sink: Box<dyn FrontendLivePacketSink>,
        join_notice: impl Fn(HalError) + Send + Sync + 'static,
    ) -> Result<Self, HalError> {
        let progress = Arc::new(FrontendLivePumpProgress::default());
        let worker_progress = Arc::clone(&progress);
        let thread_result =
            ThreadResultOwner::start_controlled("maleicacid-frontend-live-pump", move |control| {
                let _finish = PumpFinishGuard(Arc::clone(&worker_progress));
                worker_progress.started.store(true, Ordering::Release);
                Ok(run_frontend_live_pump_with_progress(
                    &mut reader,
                    &mut sink,
                    &control,
                    &descriptor,
                    &worker_progress,
                ))
            })?;
        Ok(Self {
            thread_result,
            join_notice: Arc::new(join_notice),
            progress,
        })
    }

    pub fn prepare(
        descriptor: FrontendLiveReaderDescriptor,
        reader: Box<dyn Read + Send>,
        sink: Box<dyn FrontendLivePacketSink>,
        caller: &FrontendWorkerContext,
        join_notice: impl Fn(HalError) + Send + Sync + 'static,
    ) -> Result<Option<PreparedFrontendLivePump>, FrontendLivePumpPrepareFailure> {
        PreparedFrontendLivePump::start(descriptor, reader, sink, caller, Arc::new(join_notice))
    }

    pub fn progress(&self) -> Arc<FrontendLivePumpProgress> {
        Arc::clone(&self.progress)
    }

    pub fn request_stop(&self) {
        self.thread_result.request_stop()
    }

    /// 外側は物理joinの結果、内側はpumpの処理結果。
    pub fn collect_if_finished(&mut self) -> FrontendLivePumpJoinOutcome {
        match self.thread_result.collect_if_finished() {
            ThreadResultPoll::Running => FrontendLivePumpJoinOutcome::Running,
            ThreadResultPoll::PendingFailure(error) => {
                (self.join_notice)(error);
                FrontendLivePumpJoinOutcome::Running
            }
            ThreadResultPoll::Completed(result) => FrontendLivePumpJoinOutcome::Completed(result),
        }
    }

    pub fn join_after_stop(self) -> Result<Result<FrontendLivePumpReport, HalError>, HalError> {
        self.request_stop();
        self.thread_result
            .join_after_stop(|error| (self.join_notice)(error))
    }
}

impl PreparedFrontendLivePump {
    pub fn progress(&self) -> Arc<FrontendLivePumpProgress> {
        Arc::clone(&self.progress)
    }

    fn start(
        descriptor: FrontendLiveReaderDescriptor,
        mut reader: Box<dyn Read + Send>,
        mut sink: Box<dyn FrontendLivePacketSink>,
        caller: &FrontendWorkerContext,
        join_notice: FrontendLivePumpJoinNotice,
    ) -> Result<Option<Self>, FrontendLivePumpPrepareFailure> {
        let caller_wake = caller.clone();
        #[cfg(test)]
        let frontend_id = descriptor.frontend_id;
        let ready = Arc::new(AtomicBool::new(false));
        let worker_ready = Arc::clone(&ready);
        let start_gate = Arc::new(AtomicBool::new(false));
        let worker_start_gate = Arc::clone(&start_gate);
        let progress = Arc::new(FrontendLivePumpProgress::default());
        let worker_progress = Arc::clone(&progress);
        let thread_result =
            ThreadResultOwner::start_controlled("maleicacid-frontend-live-pump", move |control| {
                let _finish = PumpFinishGuard(Arc::clone(&worker_progress));
                #[cfg(test)]
                wait_at_prepare_ready_test_barrier(frontend_id);

                worker_progress.prepared.store(true, Ordering::Release);
                worker_ready.store(true, Ordering::Release);
                caller_wake.wake();
                loop {
                    if control.stop_requested() {
                        return Ok(Ok(FrontendLivePumpReport {
                            stopped_by_cancel: true,
                            ..FrontendLivePumpReport::default()
                        }));
                    }
                    if worker_start_gate.load(Ordering::Acquire) {
                        break;
                    }
                    control.wait_until(None);
                }
                worker_progress.started.store(true, Ordering::Release);
                Ok(run_frontend_live_pump_with_progress(
                    &mut reader,
                    &mut sink,
                    &control,
                    &descriptor,
                    &worker_progress,
                ))
            })
            .map_err(FrontendLivePumpPrepareFailure::Operation)?;

        if caller.cancel_requested() {
            thread_result.request_stop();
            let report = thread_result
                .join_after_stop(|error| join_notice(error))
                .map_err(FrontendLivePumpPrepareFailure::CleanupUnconfirmed)?
                .map_err(FrontendLivePumpPrepareFailure::Operation)?;
            debug_assert!(report.stopped_by_cancel);
            return Ok(None);
        }

        #[cfg(test)]
        notify_prepare_wait_for_test(frontend_id);

        while !ready.load(Ordering::Acquire) {
            if caller.cancel_requested() {
                #[cfg(test)]
                notify_prepare_cancel_branch_for_test(frontend_id);

                thread_result.request_stop();
                let report = thread_result
                    .join_after_stop(|error| join_notice(error))
                    .map_err(FrontendLivePumpPrepareFailure::CleanupUnconfirmed)?
                    .map_err(FrontendLivePumpPrepareFailure::Operation)?;
                debug_assert!(report.stopped_by_cancel);
                return Ok(None);
            }
            caller.wait_until(None);
        }

        Ok(Some(Self {
            thread_result,
            join_notice,
            start_gate,
            progress,
        }))
    }

    pub fn activate(self) -> FrontendLivePumpOwner {
        self.start_gate.store(true, Ordering::Release);
        self.thread_result.wake();
        FrontendLivePumpOwner {
            thread_result: self.thread_result,
            join_notice: self.join_notice,
            progress: self.progress,
        }
    }

    pub fn join_after_stop(self) -> Result<Result<FrontendLivePumpReport, HalError>, HalError> {
        self.thread_result.request_stop();
        self.thread_result
            .join_after_stop(|error| (self.join_notice)(error))
    }
}

#[cfg(test)]
fn run_frontend_live_pump<R, S>(
    reader: &mut R,
    sink: &mut S,
    control: &WorkerContext,
    descriptor: &FrontendLiveReaderDescriptor,
) -> Result<FrontendLivePumpReport, HalError>
where
    R: Read,
    S: FrontendLivePacketSink + ?Sized,
{
    run_frontend_live_pump_with_progress(
        reader,
        sink,
        control,
        descriptor,
        &FrontendLivePumpProgress::default(),
    )
}

fn run_frontend_live_pump_with_progress<R, S>(
    reader: &mut R,
    sink: &mut S,
    control: &WorkerContext,
    descriptor: &FrontendLiveReaderDescriptor,
    progress: &FrontendLivePumpProgress,
) -> Result<FrontendLivePumpReport, HalError>
where
    R: Read,
    S: FrontendLivePacketSink + ?Sized,
{
    let mut report = FrontendLivePumpReport::default();
    let mut completion = TsPacketCompletionBuffer::default();
    let mut buf = [0u8; TS_PACKET_SIZE * 16];

    loop {
        if control.stop_requested() {
            report.stopped_by_cancel = true;
            break;
        }
        let read_len = match reader.read(&mut buf) {
            Ok(length) => length,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                FrontendLivePumpProgress::add(
                    &progress.interrupted_retries,
                    &progress.interrupted_retries_saturated,
                    1,
                    "interrupted_retries",
                );
                match report.read_retries.checked_add(1) {
                    Some(count) => report.read_retries = count,
                    None if !report.read_retry_counter_saturated => {
                        report.read_retry_counter_saturated = true;
                        eprintln!(
                            "live read EINTR counter saturated: frontend={} reader={:?}",
                            descriptor.frontend_id, descriptor.kind
                        );
                    }
                    None => {}
                }
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                FrontendLivePumpProgress::add(
                    &progress.would_block_retries,
                    &progress.would_block_retries_saturated,
                    1,
                    "would_block_retries",
                );
                report.would_block_retries = report.would_block_retries.saturating_add(1);
                report.would_block_counter_saturated |= report.would_block_retries == u64::MAX;
                let deadline = Instant::now()
                    .checked_add(Duration::from_millis(20))
                    .ok_or_else(|| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "live read retry deadline overflow",
                        )
                    })?;
                control.wait_until(Some(deadline));
                continue;
            }
            Err(error) => return Err(io_error_to_hal(descriptor, "read", error)),
        };

        if read_len == 0 {
            report.reached_eof = true;
            break;
        }
        FrontendLivePumpProgress::add(
            &progress.bytes_read,
            &progress.bytes_read_saturated,
            u64::try_from(read_len).unwrap_or(u64::MAX),
            "bytes_read",
        );

        let drain = completion.push(&buf[..read_len]);
        report.add_malformed(
            u64::try_from(drain.malformed_bytes).unwrap_or(u64::MAX),
            descriptor,
        );
        for packet in &drain.packets {
            sink.deliver_ts_packet(packet)?;
            report.add_packets(1)?;
            FrontendLivePumpProgress::add(
                &progress.packets_delivered,
                &progress.packets_delivered_saturated,
                1,
                "packets_delivered",
            );
        }
    }

    let boundary = completion.drain_for_boundary();
    report.add_malformed(
        u64::try_from(boundary.malformed_bytes).unwrap_or(u64::MAX),
        descriptor,
    );
    if !report.stopped_by_cancel {
        for packet in &boundary.packets {
            sink.deliver_ts_packet(packet)?;
            report.add_packets(1)?;
            FrontendLivePumpProgress::add(
                &progress.packets_delivered,
                &progress.packets_delivered_saturated,
                1,
                "packets_delivered",
            );
        }
    }
    Ok(report)
}

fn io_error_to_hal(
    descriptor: &FrontendLiveReaderDescriptor,
    operation: &'static str,
    error: io::Error,
) -> HalError {
    let (backend, path) = match &descriptor.kind {
        FrontendLiveReaderDescriptorKind::Px4DuplicatedControlFd { control_path } => {
            ("px4", control_path)
        }
        FrontendLiveReaderDescriptorKind::DvbDvrDevice { dvr_path } => ("dvb", dvr_path),
    };
    HalError::Io {
        backend,
        operation,
        path: Some(path.as_path().to_path_buf()),
        errno: error.raw_os_error(),
        detail: HalErrorDetail::new(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    fn unexpected_join_notice(error: HalError) {
        panic!("unexpected observer notice: {error:?}");
    }
    use super::*;
    use maleicacid_tuner_hal2_common::FrontendRuntimeId;
    use std::io::Cursor;
    use std::sync::mpsc;

    fn prepare_for_test<R, S>(reader: R, sink: S) -> PreparedFrontendLivePump
    where
        R: Read + Send + 'static,
        S: FrontendLivePacketSink + Send + 'static,
    {
        use crate::runtime::frontend_worker::{
            FrontendWorkerKind, FrontendWorkerRegistry, FrontendWorkerStopOutcome,
        };

        let mut registry = FrontendWorkerRegistry::default();
        let (prepared_tx, prepared_rx) = mpsc::channel();
        registry
            .start(
                FrontendRuntimeId(1),
                FrontendWorkerKind::Tune,
                1,
                move |ctx| {
                    let prepared = FrontendLivePumpOwner::prepare(
                        descriptor(),
                        Box::new(reader),
                        Box::new(sink),
                        &ctx,
                        unexpected_join_notice,
                    )
                    .map_err(FrontendLivePumpPrepareFailure::into_error)?
                    .ok_or_else(|| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "試験用の準備済みライブTSポンプが取消されました",
                        )
                    })?;
                    prepared_tx.send(prepared).map_err(|_| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "試験用の準備済みライブTSポンプを返却できませんでした",
                        )
                    })
                },
            )
            .unwrap();

        let prepared = prepared_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("準備済みライブTSポンプを受信できませんでした");
        for _ in 0..100 {
            if let Some(outcome) =
                registry.take_completed(FrontendRuntimeId(1), FrontendWorkerKind::Tune)
            {
                assert!(matches!(
                    outcome,
                    FrontendWorkerStopOutcome::Completed { result: Ok(()), .. }
                ));
                return prepared;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("準備親ワーカーが終了していません");
    }

    #[test]
    fn prepared_active_and_cancelled_progress_follow_real_pump_owner() {
        use crate::runtime::frontend_runtime::FrontendRuntime;
        use crate::runtime::FrontendControlFd;
        use maleicacid_tuner_hal2_common::{FrontendBackendKind, FrontendDevicePath};

        let prepared = prepare_for_test(Cursor::new(packet(9).to_vec()), VecSink::default());
        let progress = prepared.progress();
        let mut frontend = FrontendRuntime::new_with_frontend_control_fd(
            7,
            FrontendControlFd::new(
                FrontendBackendKind::Px4CharDevice,
                FrontendDevicePath::new("/dev/test-frontend"),
            ),
        );
        frontend.commit_generation(1).unwrap();
        frontend
            .record_live_pump_progress(1, Arc::clone(&progress))
            .unwrap();
        let observed = frontend.snapshot().active_live_pump_progress.unwrap();
        assert!(observed.prepared);
        assert!(!observed.started);
        assert!(!observed.finished);

        let mut active = prepared.activate();
        let mut completed = false;
        for _ in 0..100 {
            if let FrontendLivePumpJoinOutcome::Completed(result) = active.collect_if_finished() {
                assert_eq!(result.unwrap().unwrap().packets_delivered, 1);
                completed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(completed);
        let observed = frontend.snapshot().active_live_pump_progress.unwrap();
        assert!(observed.prepared);
        assert!(observed.started);
        assert!(observed.finished);
        assert_eq!(observed.packets_delivered, 1);

        drop(active);
        drop(progress);
        assert!(frontend.snapshot().active_live_pump_progress.is_none());
    }

    #[test]
    fn caller_cancel_while_waiting_for_child_ready_stops_child_and_returns_none() {
        check_prepare_cancel(false);
        check_prepare_cancel(true);
    }

    fn check_prepare_cancel(fail_join: bool) {
        use crate::runtime::frontend_worker::{
            FrontendWorkerCancelReason, FrontendWorkerKind, FrontendWorkerRegistry,
            FrontendWorkerStopOutcome,
        };

        let frontend_id = 9;
        let (child_entered_tx, child_entered_rx) = mpsc::channel();
        let (child_resume_tx, child_resume_rx) = mpsc::channel();
        install_prepare_ready_test_barrier(frontend_id, child_entered_tx, child_resume_rx);
        let (wait_entered_tx, wait_entered_rx) = mpsc::channel();
        install_prepare_wait_test_signal(frontend_id, wait_entered_tx);
        let (cancel_branch_tx, cancel_branch_rx) = mpsc::channel();
        install_prepare_cancel_branch_test_signal(frontend_id, cancel_branch_tx);

        let mut registry = FrontendWorkerRegistry::default();
        let (result_tx, result_rx) = mpsc::channel();

        registry
            .start(
                FrontendRuntimeId(frontend_id),
                FrontendWorkerKind::Tune,
                1,
                move |ctx| {
                    let prepared = FrontendLivePumpOwner::prepare(
                        FrontendLiveReaderDescriptor::dvb_dvr_device(
                            frontend_id,
                            maleicacid_tuner_hal2_common::FrontendDevicePath::new(
                                "/dev/dvb/adapter0/dvr9",
                            ),
                        ),
                        Box::new(Cursor::new(Vec::<u8>::new())),
                        Box::new(VecSink::default()),
                        &ctx,
                        unexpected_join_notice,
                    );
                    let report = prepared.map(|owner| owner.is_none());
                    result_tx.send(report).map_err(|_| {
                        HalError::internal(
                            HalInternalKind::InvariantViolation,
                            "試験用の準備結果を送信できませんでした",
                        )
                    })
                },
            )
            .unwrap();

        child_entered_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        wait_entered_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        let stop_ticket = registry.request_stop_for_join(
            FrontendRuntimeId(frontend_id),
            FrontendWorkerKind::Tune,
            FrontendWorkerCancelReason::StopRequested,
        );
        assert_eq!(stop_ticket.worker_generation(), Some(1));
        cancel_branch_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        if fail_join {
            // 既存の準備barrier内で子workerをpanicさせ、物理回収の結果が未確定の経路を検査する。
            drop(child_resume_tx);
        } else {
            child_resume_tx.send(()).unwrap();
        }

        let result = result_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        if fail_join {
            assert!(matches!(
                result,
                Err(FrontendLivePumpPrepareFailure::CleanupUnconfirmed(_))
            ));
        } else {
            assert_eq!(result, Ok(true));
        }

        assert!(matches!(
            stop_ticket.complete(),
            FrontendWorkerStopOutcome::Completed {
                result: Ok(()),
                exit: maleicacid_tuner_hal2_control_core::WorkerExit::StopRequested(_),
                ..
            }
        ));
    }

    #[test]
    fn malformed_counter_saturation_is_retained_without_failing_the_pump() {
        for amount in [1, 2, u64::MAX] {
            let mut report = FrontendLivePumpReport {
                malformed_bytes: u64::MAX - 1,
                ..FrontendLivePumpReport::default()
            };
            report.add_malformed(0, &descriptor());
            assert!(!report.malformed_byte_counter_saturated);
            report.add_malformed(amount, &descriptor());
            assert_eq!(report.malformed_bytes, u64::MAX);
            assert!(report.malformed_byte_counter_saturated);
            report.add_malformed(1, &descriptor());
            report.add_packets(1).unwrap();
            assert_eq!(report.malformed_bytes, u64::MAX);
            assert_eq!(report.packets_delivered, 1);
            assert!(!report.stopped_by_cancel);
            assert!(!report.reached_eof);
        }
    }

    fn descriptor() -> FrontendLiveReaderDescriptor {
        FrontendLiveReaderDescriptor::dvb_dvr_device(
            7,
            maleicacid_tuner_hal2_common::FrontendDevicePath::new("/dev/dvb/adapter0/dvr0"),
        )
    }

    fn run<R: Read + Send + 'static, S: FrontendLivePacketSink + Send + 'static>(
        mut reader: R,
        mut sink: S,
    ) -> (Result<FrontendLivePumpReport, HalError>, S) {
        ThreadResultOwner::start_controlled("live-pump-test", move |control| {
            let result = run_frontend_live_pump(&mut reader, &mut sink, &control, &descriptor());
            Ok((result, sink))
        })
        .unwrap()
        .join_after_stop(unexpected_join_notice)
        .unwrap()
    }

    #[derive(Default)]
    struct VecSink {
        packets: Vec<[u8; TS_PACKET_SIZE]>,
    }

    impl FrontendLivePacketSink for VecSink {
        fn deliver_ts_packet(&mut self, packet: &[u8; TS_PACKET_SIZE]) -> Result<(), HalError> {
            self.packets.push(*packet);
            Ok(())
        }
    }

    fn packet(seed: u8) -> [u8; TS_PACKET_SIZE] {
        let mut packet = [seed; TS_PACKET_SIZE];
        packet[0] = 0x47;
        packet
    }

    #[test]
    fn live_pump_delivers_completed_ts_packets() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&packet(1));
        bytes.extend_from_slice(&packet(2));
        let (result, sink) = run(Cursor::new(bytes), VecSink::default());
        let report = result.unwrap();
        assert_eq!(report.packets_delivered, 2);
        assert_eq!(sink.packets.len(), 2);
        assert!(report.reached_eof);
    }

    #[test]
    fn live_pump_reports_sink_failure() {
        struct FailingSink;
        impl FrontendLivePacketSink for FailingSink {
            fn deliver_ts_packet(
                &mut self,
                _packet: &[u8; TS_PACKET_SIZE],
            ) -> Result<(), HalError> {
                Err(HalError::cleanup_failed(
                    "frontend live pump test sink",
                    "forced failure",
                ))
            }
        }
        assert!(run(Cursor::new(packet(3).to_vec()), FailingSink).0.is_err());
    }

    #[test]
    fn interrupted_and_temporarily_empty_reads_preserve_stream_progress() {
        struct IntermittentReader {
            errors: std::collections::VecDeque<io::ErrorKind>,
            bytes: Cursor<Vec<u8>>,
        }
        impl Read for IntermittentReader {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                match self.errors.pop_front() {
                    Some(kind) => Err(io::Error::from(kind)),
                    None => self.bytes.read(buffer),
                }
            }
        }
        let reader = IntermittentReader {
            errors: [io::ErrorKind::Interrupted, io::ErrorKind::WouldBlock].into(),
            bytes: Cursor::new(packet(9).to_vec()),
        };
        let (report, sink) = run(reader, VecSink::default());
        let report = report.unwrap();
        assert_eq!(report.read_retries, 1);
        assert!(report.reached_eof);
        assert_eq!(sink.packets, vec![packet(9)]);
    }

    #[test]
    fn stop_finishes_a_pump_with_no_input_on_a_nonblocking_fd() {
        let (reader, _writer) = std::os::unix::net::UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        struct ObservedReader {
            reader: std::os::unix::net::UnixStream,
            ready: Option<std::sync::mpsc::Sender<()>>,
        }
        impl Read for ObservedReader {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let result = self.reader.read(buffer);
                if let Some(ready) = self.ready.take() {
                    ready.send(()).unwrap();
                }
                result
            }
        }
        let owner = FrontendLivePumpOwner::start(
            descriptor(),
            Box::new(ObservedReader {
                reader,
                ready: Some(ready_tx),
            }),
            Box::new(VecSink::default()),
            unexpected_join_notice,
        )
        .unwrap();
        ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        owner.request_stop();
        assert!(owner
            .thread_result
            .wait_until_finished(Some(Instant::now() + Duration::from_secs(1)))
            .unwrap());
        let report = owner.join_after_stop().unwrap().unwrap();
        assert!(report.stopped_by_cancel);
        assert!(!report.reached_eof);
    }

    #[test]
    fn prepared_pump_does_not_read_until_activated() {
        let (read_tx, read_rx) = mpsc::channel();
        struct ObservedReader {
            read_tx: mpsc::Sender<()>,
        }
        impl Read for ObservedReader {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                self.read_tx.send(()).unwrap();
                Ok(0)
            }
        }

        let owner = prepare_for_test(ObservedReader { read_tx }, VecSink::default());
        assert!(read_rx.try_recv().is_err());
        let owner = owner.activate();
        read_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let report = owner.join_after_stop().unwrap().unwrap();
        assert!(report.reached_eof || report.stopped_by_cancel);
    }

    #[test]
    fn prepared_pump_can_be_stopped_before_activation_without_reading() {
        let (read_tx, read_rx) = mpsc::channel();
        struct ObservedReader {
            read_tx: mpsc::Sender<()>,
        }
        impl Read for ObservedReader {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                self.read_tx.send(()).unwrap();
                Ok(0)
            }
        }

        let owner = prepare_for_test(ObservedReader { read_tx }, VecSink::default());
        let report = owner.join_after_stop().unwrap().unwrap();
        assert!(report.stopped_by_cancel);
        assert!(read_rx.try_recv().is_err());
    }

    #[test]
    fn prepared_pump_delivers_first_packets_after_activation() {
        struct ChannelSink {
            packet_tx: mpsc::Sender<[u8; TS_PACKET_SIZE]>,
        }
        impl FrontendLivePacketSink for ChannelSink {
            fn deliver_ts_packet(&mut self, packet: &[u8; TS_PACKET_SIZE]) -> Result<(), HalError> {
                self.packet_tx.send(*packet).unwrap();
                Ok(())
            }
        }

        let first = packet(0x11);
        let second = packet(0x22);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&first);
        bytes.extend_from_slice(&second);
        let (packet_tx, packet_rx) = mpsc::channel();
        let owner = prepare_for_test(Cursor::new(bytes), ChannelSink { packet_tx });
        assert!(packet_rx.try_recv().is_err());

        let owner = owner.activate();
        assert_eq!(
            packet_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            first
        );
        assert_eq!(
            packet_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            second
        );
        let report = owner.join_after_stop().unwrap().unwrap();
        assert!(report.reached_eof || report.stopped_by_cancel);
    }

    #[test]
    fn prepared_pump_start_gates_are_independent() {
        struct ObservedReader {
            read_tx: mpsc::Sender<u8>,
            id: u8,
        }
        impl Read for ObservedReader {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                self.read_tx.send(self.id).unwrap();
                Ok(0)
            }
        }

        let (read_tx, read_rx) = mpsc::channel();
        let first = prepare_for_test(
            ObservedReader {
                read_tx: read_tx.clone(),
                id: 1,
            },
            VecSink::default(),
        );
        let second = prepare_for_test(ObservedReader { read_tx, id: 2 }, VecSink::default());

        let first = first.activate();
        assert_eq!(read_rx.recv_timeout(Duration::from_secs(1)).unwrap(), 1);
        assert!(read_rx.try_recv().is_err());

        let second = second.activate();
        assert_eq!(read_rx.recv_timeout(Duration::from_secs(1)).unwrap(), 2);

        let first_report = first.join_after_stop().unwrap().unwrap();
        let second_report = second.join_after_stop().unwrap().unwrap();
        assert!(first_report.reached_eof || first_report.stopped_by_cancel);
        assert!(second_report.reached_eof || second_report.stopped_by_cancel);
    }

    #[test]
    fn permanent_read_failure_retains_each_backend_and_device_path() {
        struct FailedReader;
        impl Read for FailedReader {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::from_raw_os_error(5))
            }
        }
        for (descriptor, expected_backend, expected_path) in [
            (descriptor(), "dvb", "/dev/dvb/adapter0/dvr0"),
            (
                FrontendLiveReaderDescriptor::px4_from_control_fd(
                    8,
                    maleicacid_tuner_hal2_common::FrontendDevicePath::new("/dev/px4video0"),
                ),
                "px4",
                "/dev/px4video0",
            ),
        ] {
            let error = ThreadResultOwner::start_controlled("live-error-origin", move |control| {
                run_frontend_live_pump(
                    &mut FailedReader,
                    &mut VecSink::default(),
                    &control,
                    &descriptor,
                )
            })
            .unwrap()
            .join_after_stop(unexpected_join_notice)
            .unwrap_err();
            match error {
                HalError::Io {
                    backend,
                    path,
                    errno,
                    ..
                } => {
                    assert_eq!(backend, expected_backend);
                    assert_eq!(path.unwrap(), std::path::PathBuf::from(expected_path));
                    assert_eq!(errno, Some(5));
                }
                other => panic!("unexpected read failure: {other:?}"),
            }
        }
    }

    #[test]
    fn live_pump_owner_collects_report() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&packet(4));
        let mut owner = FrontendLivePumpOwner::start(
            descriptor(),
            Box::new(Cursor::new(bytes)),
            Box::new(VecSink::default()),
            unexpected_join_notice,
        )
        .unwrap();
        let mut completed_report = None;
        for _ in 0..100 {
            if let FrontendLivePumpJoinOutcome::Completed(Ok(Ok(report))) =
                owner.collect_if_finished()
            {
                completed_report = Some(report);
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            completed_report.map(|report| report.packets_delivered),
            Some(1)
        );
    }

    #[test]
    fn live_pump_owner_reports_reader_failure() {
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(
                    io::ErrorKind::Other,
                    "forced reader failure",
                ))
            }
        }
        let mut owner = FrontendLivePumpOwner::start(
            descriptor(),
            Box::new(FailingReader),
            Box::new(VecSink::default()),
            unexpected_join_notice,
        )
        .unwrap();
        let mut completed = false;
        for _ in 0..100 {
            if let FrontendLivePumpJoinOutcome::Completed(result) = owner.collect_if_finished() {
                assert!(result.unwrap().is_err());
                completed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(completed);
    }

    #[test]
    fn diagnostic_counter_saturates_without_wrapping_or_stopping() {
        let progress = FrontendLivePumpProgress::default();
        progress.bytes_read.store(u64::MAX - 1, Ordering::Relaxed);
        FrontendLivePumpProgress::add(
            &progress.bytes_read,
            &progress.bytes_read_saturated,
            2,
            "bytes_read",
        );
        assert_eq!(progress.snapshot().bytes_read, u64::MAX);
        assert!(progress.snapshot().bytes_read_saturated);
        FrontendLivePumpProgress::add(
            &progress.bytes_read,
            &progress.bytes_read_saturated,
            1,
            "bytes_read",
        );
        assert_eq!(progress.snapshot().bytes_read, u64::MAX);

        let mut report = FrontendLivePumpReport {
            packets_delivered: u64::MAX - 1,
            ..FrontendLivePumpReport::default()
        };
        report.add_packets(2).unwrap();
        assert_eq!(report.packets_delivered, u64::MAX);
        assert!(report.packet_counter_saturated);
    }

    #[test]
    fn pump_progress_snapshot_reports_counters_without_exposing_packets() {
        let progress = FrontendLivePumpProgress::default();
        assert_eq!(
            progress.snapshot(),
            FrontendLivePumpProgressSnapshot::default()
        );
        progress.started.store(true, Ordering::Release);
        FrontendLivePumpProgress::add(
            &progress.bytes_read,
            &progress.bytes_read_saturated,
            188,
            "bytes_read",
        );
        FrontendLivePumpProgress::add(
            &progress.packets_delivered,
            &progress.packets_delivered_saturated,
            1,
            "packets_delivered",
        );
        FrontendLivePumpProgress::add(
            &progress.would_block_retries,
            &progress.would_block_retries_saturated,
            3,
            "would_block_retries",
        );
        progress.finished.store(true, Ordering::Release);
        assert_eq!(
            progress.snapshot(),
            FrontendLivePumpProgressSnapshot {
                prepared: false,
                started: true,
                finished: true,
                bytes_read: 188,
                bytes_read_saturated: false,
                packets_delivered: 1,
                packets_delivered_saturated: false,
                interrupted_retries: 0,
                interrupted_retries_saturated: false,
                would_block_retries: 3,
                would_block_retries_saturated: false,
            }
        );
    }

    #[test]
    fn completed_packets_remain_visible_if_later_packet_delivery_fails() {
        struct SecondFails(u8);
        impl FrontendLivePacketSink for SecondFails {
            fn deliver_ts_packet(&mut self, _: &[u8; TS_PACKET_SIZE]) -> Result<(), HalError> {
                self.0 += 1;
                if self.0 == 2 {
                    return Err(HalError::cleanup_failed("test", "second packet failure"));
                }
                Ok(())
            }
        }
        let mut data = packet(1).to_vec();
        data.extend_from_slice(&packet(2));
        let mut owner = FrontendLivePumpOwner::start(
            descriptor(),
            Box::new(Cursor::new(data)),
            Box::new(SecondFails(0)),
            unexpected_join_notice,
        )
        .unwrap();
        let progress = owner.progress();
        let mut completed = false;
        for _ in 0..100 {
            if let FrontendLivePumpJoinOutcome::Completed(result) = owner.collect_if_finished() {
                assert!(result.unwrap().is_err());
                completed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(completed);
        let snapshot = progress.snapshot();
        assert_eq!(snapshot.packets_delivered, 1);
        assert!(snapshot.finished);
    }

    #[test]
    fn panic_in_reader_marks_existing_pump_finished() {
        struct PanickingReader;
        impl Read for PanickingReader {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                panic!("test reader panic");
            }
        }
        let mut owner = FrontendLivePumpOwner::start(
            descriptor(),
            Box::new(PanickingReader),
            Box::new(VecSink::default()),
            unexpected_join_notice,
        )
        .unwrap();
        let progress = owner.progress();
        let mut completed = false;
        for _ in 0..100 {
            if let FrontendLivePumpJoinOutcome::Completed(result) = owner.collect_if_finished() {
                assert!(result.is_err());
                completed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(completed);
        assert!(progress.snapshot().finished);
    }

    #[test]
    fn live_pump_owner_missing_report_is_error() {
        let owner = FrontendLivePumpOwner {
            join_notice: Arc::new(unexpected_join_notice),
            progress: Arc::new(FrontendLivePumpProgress::default()),
            thread_result: ThreadResultOwner::start(
                "live-pump-owner-failure-test",
                || -> Result<Result<FrontendLivePumpReport, HalError>, HalError> {
                    panic!("forced worker owner failure")
                },
            )
            .unwrap(),
        };
        assert!(owner.join_after_stop().is_err());
    }

    #[test]
    fn live_pump_owner_missing_report_is_error_after_join() {
        let owner = FrontendLivePumpOwner {
            join_notice: Arc::new(unexpected_join_notice),
            progress: Arc::new(FrontendLivePumpProgress::default()),
            thread_result: ThreadResultOwner::start(
                "live-pump-owner-failure-test",
                || -> Result<Result<FrontendLivePumpReport, HalError>, HalError> {
                    panic!("forced worker owner failure")
                },
            )
            .unwrap(),
        };
        assert!(owner.join_after_stop().is_err());
    }
}
