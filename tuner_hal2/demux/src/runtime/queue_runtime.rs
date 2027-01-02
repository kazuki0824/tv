use maleicacid_tuner_hal2_common::{LockPoisonDiagnostic, PoisonTrackedMutex, RuntimeLockKind};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::fs::File;
use std::os::fd::FromRawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use maleicacid_tuner_hal2_fmq::{FmqQueue, FmqQueueError};

use crate::packet_pipeline::PipelineGeneratedEvent;

#[derive(Debug)]
pub struct QueueDescriptorSnapshot {
    grantors: Vec<QueueGrantorDescriptorSnapshot>,
    fds: Vec<File>,
    ints: Vec<i32>,
    quantum: i32,
    flags: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueGrantorDescriptorSnapshot {
    fd_index: i32,
    offset: i32,
    extent: i64,
}

impl QueueDescriptorSnapshot {
    pub fn into_parts(
        self,
    ) -> (
        Vec<QueueGrantorDescriptorSnapshot>,
        Vec<File>,
        Vec<i32>,
        i32,
        i32,
    ) {
        (self.grantors, self.fds, self.ints, self.quantum, self.flags)
    }
}

impl QueueGrantorDescriptorSnapshot {
    pub const fn fd_index(self) -> i32 {
        self.fd_index
    }

    pub const fn offset(self) -> i32 {
        self.offset
    }

    pub const fn extent(self) -> i64 {
        self.extent
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueRuntimeLockKind {
    FilterProducerDrainGateData,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueRuntimeErrorKind {
    InvalidCapacity,
    NativeCreateFailed,
    ExportTransient,
    DataPathFailure,
    ReadAvailabilityFailed,
    StructuralDescriptor,
    EpochLockPoisoned(LockPoisonDiagnostic),
    GateCleanupFailed {
        producer_release: bool,
        drain_rollback: bool,
    },
    GateLockPoisoned {
        lock: QueueRuntimeLockKind,
        poison_count: u64,
        counter_saturated: bool,
        producer_release: bool,
        drain_rollback: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueRuntimeError {
    pub kind: QueueRuntimeErrorKind,
    pub detail: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct QueueAvailabilitySnapshot {
    pub(crate) readable_bytes: usize,
    pub(crate) writable_bytes: usize,
}

impl QueueRuntimeError {
    pub(crate) const fn new(kind: QueueRuntimeErrorKind, detail: &'static str) -> Self {
        Self { kind, detail }
    }
}

#[derive(Clone)]
pub struct QueueRuntime {
    queue: Arc<FmqQueue>,
    playback_backing: Option<PlaybackQueueBacking>,
    capacity_bytes: usize,
    configure_event_flag: bool,
    wake_pending: Arc<AtomicBool>,
    dvr_epoch: Option<Arc<QueueEpochProtocol>>,
}

#[derive(Clone, Debug)]
struct PlaybackQueueBacking {
    queue_identity: u64,
}

static NEXT_PLAYBACK_QUEUE_IDENTITY: AtomicU64 = AtomicU64::new(1);

fn allocate_playback_queue_identity() -> Result<u64, QueueRuntimeError> {
    let mut current = NEXT_PLAYBACK_QUEUE_IDENTITY.load(Ordering::Acquire);
    loop {
        let next = current
            .checked_add(1)
            .ok_or_else(|| protocol_error("再生キュー識別子を発行できません"))?;
        match NEXT_PLAYBACK_QUEUE_IDENTITY.compare_exchange_weak(
            current,
            next,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Ok(current),
            Err(observed) => current = observed,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QueueEpochState {
    Open,
    Draining,
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum QueueTransactionDirection {
    Read,
    Write,
}

#[derive(Debug)]
struct QueueEpochProtocolState {
    state: QueueEpochState,
    epoch: u64,
    admitted_transaction_count: usize,
}

#[derive(Debug)]
/// DVR queue-epoch stateを所有する正規owner。
/// tokenとdrain transactionはこのownerが発行する一回限り権限であり、独立epoch namespaceを持たない。
pub(crate) struct QueueEpochProtocol {
    state: PoisonTrackedMutex<QueueEpochProtocolState>,
    drained: Condvar,
    queue_identity: Option<u64>,
}

impl QueueEpochProtocol {
    fn fail_close_unconsumed_authority(&self) {
        match self.state.lock() {
            Ok(mut state) => state.state = QueueEpochState::Closed,
            Err(_) => {
                // poisonを解除せず、以後の全受付で既存の型付きlock失敗を返す。
                eprintln!(
                    "DVRキューエポックの未消費権限を破棄しました: queue={:?}, ロック汚染",
                    self.queue_identity
                );
            }
        }
        self.drained.notify_all();
    }
}

// 局所的なDVR flushの試験で実queue ownerとepochを照合する。
#[cfg(all(test, not(target_os = "android")))]
#[derive(Debug)]
pub(super) struct DvrQueuePositionForTest {
    protocol: Arc<QueueEpochProtocol>,
    epoch: u64,
    state: QueueEpochState,
}

#[cfg(all(test, not(target_os = "android")))]
impl DvrQueuePositionForTest {
    pub(super) fn same_lifetime_epoch(&self, current: &Self) -> bool {
        self.same_queue_epoch(current) && self.state == current.state
    }

    pub(super) fn same_queue_epoch(&self, current: &Self) -> bool {
        Arc::ptr_eq(&self.protocol, &current.protocol) && self.epoch == current.epoch
    }

    pub(super) fn is_open(&self) -> bool {
        self.state == QueueEpochState::Open
    }
}

#[derive(Debug)]
#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
pub(crate) struct QueueEpochToken {
    protocol: Arc<QueueEpochProtocol>,
    queue_identity: Option<u64>,
    epoch: u64,
    direction: QueueTransactionDirection,
    reserved_bytes: usize,
    active: bool,
}

impl QueueEpochToken {
    fn release(&mut self) -> Result<QueueEpochState, QueueRuntimeError> {
        if !self.active {
            return Err(protocol_error(
                "DVRキューのトランザクションは既に消費されています",
            ));
        }
        let mut state = self.protocol.state.lock().map_err(epoch_poison)?;
        if self.protocol.queue_identity != self.queue_identity || state.epoch != self.epoch {
            return Err(protocol_error(
                "解放前にDVRキューの識別子またはエポックが変化しました",
            ));
        }
        let protocol_state = state.state;
        state.admitted_transaction_count = state
            .admitted_transaction_count
            .checked_sub(1)
            .ok_or_else(|| protocol_error("DVRキューのトランザクション数が下限を下回りました"))?;
        self.active = false;
        if state.admitted_transaction_count == 0 {
            self.protocol.drained.notify_all();
        }
        Ok(protocol_state)
    }

    pub(crate) fn commit(mut self) -> Result<(), QueueRuntimeError> {
        if self.reserved_bytes == 0 {
            return Err(protocol_error("DVRキューの予約サイズが0です"));
        }
        let protocol_state = match self.direction {
            QueueTransactionDirection::Read | QueueTransactionDirection::Write => self.release()?,
        };
        if protocol_state == QueueEpochState::Closed {
            Err(protocol_error("確定前にDVRキューが閉じられました"))
        } else {
            Ok(())
        }
    }

    pub(crate) fn abort(mut self) -> Result<(), QueueRuntimeError> {
        self.release().map(|_| ())
    }

    pub(crate) fn playback_coordinates(&self) -> Result<(u64, u64), QueueRuntimeError> {
        if !self.active || self.direction != QueueTransactionDirection::Read {
            return Err(protocol_error(
                "再生位置の取得には有効なDVR読み取りトランザクションが必要です",
            ));
        }
        let queue_identity = self
            .queue_identity
            .ok_or_else(|| protocol_error("DVRキューは再生用ではありません"))?;
        Ok((queue_identity, self.epoch))
    }
}

impl Drop for QueueEpochToken {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.protocol.fail_close_unconsumed_authority();
        }
    }
}

#[derive(Debug)]
#[must_use = "この準備済み一回限り権限は型付き完了入口で消費する必要があります"]
pub(crate) struct QueueEpochDrainTxn {
    protocol: Arc<QueueEpochProtocol>,
    epoch: u64,
    next_epoch: u64,
    active: bool,
}

impl QueueEpochDrainTxn {
    fn rollback(&mut self) -> Result<(), QueueRuntimeError> {
        if !self.active {
            return Ok(());
        }
        let mut state = self.protocol.state.lock().map_err(epoch_poison)?;
        if state.state != QueueEpochState::Draining || state.epoch != self.epoch {
            return Err(protocol_error(
                "巻き戻し前にDVRキュー排出状態が変化しました",
            ));
        }
        state.state = QueueEpochState::Open;
        self.active = false;
        self.protocol.drained.notify_all();
        Ok(())
    }

    pub(crate) fn abort(mut self) -> Result<(), QueueRuntimeError> {
        self.rollback()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DvrQueueDrainStep {
    QueueClear,
    EpochCommit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DvrQueueDrainCommitError {
    pub step: DvrQueueDrainStep,
    pub primary: QueueRuntimeError,
    pub rollback: Option<QueueRuntimeError>,
}

impl DvrQueueDrainCommitError {
    fn after_abort(
        step: DvrQueueDrainStep,
        primary: QueueRuntimeError,
        abort: Result<(), QueueRuntimeError>,
    ) -> Self {
        Self {
            step,
            primary,
            rollback: abort.err(),
        }
    }
}

impl Drop for QueueEpochDrainTxn {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.protocol.fail_close_unconsumed_authority();
        }
    }
}

fn epoch_poison(poison: LockPoisonDiagnostic) -> QueueRuntimeError {
    QueueRuntimeError::new(
        QueueRuntimeErrorKind::EpochLockPoisoned(poison),
        "DVRキューエポックのロックが汚染されています",
    )
}

fn protocol_error(detail: &'static str) -> QueueRuntimeError {
    QueueRuntimeError::new(QueueRuntimeErrorKind::StructuralDescriptor, detail)
}

pub(crate) struct QueueDescriptorExportHandle {
    queue: Arc<FmqQueue>,
}

impl fmt::Debug for QueueDescriptorExportHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueDescriptorExportHandle").finish()
    }
}

impl QueueDescriptorExportHandle {
    fn export_descriptor(&self) -> Result<QueueDescriptorSnapshot, QueueRuntimeError> {
        export_queue_descriptor(&self.queue)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueDescriptorExportTarget {
    Filter { filter_id: i32 },
    Dvr { dvr_id: i32 },
}

#[derive(Debug)]
pub struct QueueDescriptorExportPlan {
    target: QueueDescriptorExportTarget,
    handle: QueueDescriptorExportHandle,
}

impl QueueDescriptorExportPlan {
    pub(crate) fn new(
        target: QueueDescriptorExportTarget,
        handle: QueueDescriptorExportHandle,
    ) -> Self {
        Self { target, handle }
    }

    pub const fn target(&self) -> QueueDescriptorExportTarget {
        self.target
    }

    pub fn export_descriptor(self) -> Result<QueueDescriptorSnapshot, QueueRuntimeError> {
        self.handle.export_descriptor()
    }
}

impl fmt::Debug for QueueRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueRuntime")
            .field("capacity_bytes", &self.capacity_bytes)
            .field("configure_event_flag", &self.configure_event_flag)
            .finish()
    }
}

impl QueueRuntime {
    pub(crate) fn new_filter(
        buffer_size: i32,
        configure_event_flag: bool,
    ) -> Result<Self, QueueRuntimeError> {
        Self::new(buffer_size, configure_event_flag, false, false)
    }

    pub(crate) fn new_dvr(
        buffer_size: i32,
        configure_event_flag: bool,
        playback: bool,
    ) -> Result<Self, QueueRuntimeError> {
        Self::new(buffer_size, configure_event_flag, true, playback)
    }

    fn new(
        buffer_size: i32,
        configure_event_flag: bool,
        use_dvr_epoch_protocol: bool,
        playback: bool,
    ) -> Result<Self, QueueRuntimeError> {
        let capacity_bytes = usize::try_from(buffer_size).map_err(|_| {
            QueueRuntimeError::new(
                QueueRuntimeErrorKind::InvalidCapacity,
                "キューバッファーサイズは正数である必要があります",
            )
        })?;
        if capacity_bytes == 0 {
            return Err(QueueRuntimeError::new(
                QueueRuntimeErrorKind::InvalidCapacity,
                "キューバッファーサイズは正数である必要があります",
            ));
        }
        let queue = FmqQueue::create(capacity_bytes, configure_event_flag)
            .map_err(|err| map_create_error(err, "FMQの作成に失敗しました"))?;
        let playback_backing = playback
            .then(allocate_playback_queue_identity)
            .transpose()?
            .map(|queue_identity| PlaybackQueueBacking { queue_identity });
        let queue_identity = playback_backing
            .as_ref()
            .map(|backing| backing.queue_identity);
        Ok(Self {
            queue: Arc::new(queue),
            playback_backing,
            capacity_bytes,
            configure_event_flag,
            wake_pending: Arc::new(AtomicBool::new(false)),
            dvr_epoch: use_dvr_epoch_protocol.then(|| {
                Arc::new(QueueEpochProtocol {
                    state: PoisonTrackedMutex::new(
                        QueueEpochProtocolState {
                            state: QueueEpochState::Open,
                            epoch: 0,
                            admitted_transaction_count: 0,
                        },
                        RuntimeLockKind::DvrQueueEpoch { queue_identity },
                    ),
                    drained: Condvar::new(),
                    queue_identity,
                })
            }),
        })
    }

    pub(crate) fn capacity_matches_buffer_size(&self, buffer_size: i32) -> bool {
        usize::try_from(buffer_size).ok() == Some(self.capacity_bytes)
    }

    pub(crate) const fn capacity_bytes(&self) -> usize {
        self.capacity_bytes
    }

    pub(crate) fn clear_contents(&self) -> Result<(), QueueRuntimeError> {
        let result = self
            .queue
            .clear()
            .map_err(|err| map_data_path_error(err, "FMQの消去に失敗しました"));
        if result.is_ok() {
            self.wake_pending.store(false, Ordering::Release);
        }
        result
    }

    pub(crate) fn commit_dvr_drain_with_queue_clear(
        &self,
        drain: QueueEpochDrainTxn,
    ) -> Result<usize, DvrQueueDrainCommitError> {
        self.commit_dvr_drain_with_queue_clear_operation(drain, |queue| {
            let dropped_bytes = queue.available_to_read()?;
            queue.clear_contents()?;
            Ok(dropped_bytes)
        })
    }

    fn commit_dvr_drain_with_queue_clear_operation<Clear>(
        &self,
        mut drain: QueueEpochDrainTxn,
        clear: Clear,
    ) -> Result<usize, DvrQueueDrainCommitError>
    where
        Clear: FnOnce(&Self) -> Result<usize, QueueRuntimeError>,
    {
        let Some(protocol) = self.dvr_epoch.as_ref() else {
            let abort = drain.abort();
            return Err(DvrQueueDrainCommitError::after_abort(
                DvrQueueDrainStep::EpochCommit,
                protocol_error("DVRキューエポックの確定が拒否されました"),
                abort,
            ));
        };
        if !Arc::ptr_eq(protocol, &drain.protocol) {
            let abort = drain.abort();
            return Err(DvrQueueDrainCommitError::after_abort(
                DvrQueueDrainStep::EpochCommit,
                protocol_error("DVRキューエポックの確定が拒否されました"),
                abort,
            ));
        }
        let mut state = match protocol.state.lock() {
            Ok(state) => state,
            Err(poison) => {
                // 汚染と取消し失敗を両方保持し、未消費権限の破棄時も受付を再開しない。
                let abort = drain.abort();
                return Err(DvrQueueDrainCommitError::after_abort(
                    DvrQueueDrainStep::EpochCommit,
                    epoch_poison(poison),
                    abort,
                ));
            }
        };
        if state.state != QueueEpochState::Draining
            || state.epoch != drain.epoch
            || state.admitted_transaction_count != 0
        {
            drop(state);
            let abort = drain.abort();
            return Err(DvrQueueDrainCommitError::after_abort(
                DvrQueueDrainStep::EpochCommit,
                protocol_error("DVRキューエポックの確定が拒否されました"),
                abort,
            ));
        }

        // FmqQueue::clear()はfailure-atomicで、allocationをexact readより先に行い、
        // exact read失敗時はread positionを維持する。
        // 成功後に残るのは失敗しないmemory内epoch publicationだけである。
        let dropped_bytes = match clear(self) {
            Ok(bytes) => bytes,
            Err(error) => {
                drop(state);
                let abort = drain.abort();
                return Err(DvrQueueDrainCommitError::after_abort(
                    DvrQueueDrainStep::QueueClear,
                    error,
                    abort,
                ));
            }
        };
        state.epoch = drain.next_epoch;
        state.state = QueueEpochState::Open;
        drain.active = false;
        self.wake_pending.store(false, Ordering::Release);
        protocol.drained.notify_all();
        Ok(dropped_bytes)
    }

    fn begin_dvr_transaction(
        &self,
        direction: QueueTransactionDirection,
        reserved_bytes: usize,
    ) -> Result<QueueEpochToken, QueueRuntimeError> {
        if reserved_bytes == 0 {
            return Err(protocol_error(
                "DVRキューの予約サイズは正数である必要があります",
            ));
        }
        let protocol = self
            .dvr_epoch
            .as_ref()
            .ok_or_else(|| protocol_error("DVRキューのエポック制御が設定されていません"))?;
        let mut state = protocol.state.lock().map_err(epoch_poison)?;
        if state.state != QueueEpochState::Open {
            return Err(protocol_error("DVRキューは排出中または閉鎖済みです"));
        }
        state.admitted_transaction_count = state
            .admitted_transaction_count
            .checked_add(1)
            .ok_or_else(|| protocol_error("DVRキューのトランザクション数が上限を超えました"))?;
        Ok(QueueEpochToken {
            protocol: Arc::clone(protocol),
            queue_identity: protocol.queue_identity,
            epoch: state.epoch,
            direction,
            reserved_bytes,
            active: true,
        })
    }

    pub(crate) fn begin_dvr_read(
        &self,
        reserved_bytes: usize,
    ) -> Result<QueueEpochToken, QueueRuntimeError> {
        self.begin_dvr_transaction(QueueTransactionDirection::Read, reserved_bytes)
    }

    pub(crate) fn begin_dvr_write(
        &self,
        reserved_bytes: usize,
    ) -> Result<QueueEpochToken, QueueRuntimeError> {
        self.begin_dvr_transaction(QueueTransactionDirection::Write, reserved_bytes)
    }

    pub(crate) fn begin_dvr_drain(&self) -> Result<QueueEpochDrainTxn, QueueRuntimeError> {
        let protocol = self
            .dvr_epoch
            .as_ref()
            .ok_or_else(|| protocol_error("DVRキューのエポック制御が設定されていません"))?;
        let mut state = protocol.state.lock().map_err(epoch_poison)?;
        if state.state != QueueEpochState::Open {
            return Err(protocol_error("DVRキューのエポックが開いていません"));
        }
        let next_epoch = state
            .epoch
            .checked_add(1)
            .ok_or_else(|| protocol_error("DVRキューのエポックを更新できません"))?;
        state.state = QueueEpochState::Draining;
        while state.admitted_transaction_count != 0 {
            state = protocol
                .state
                .wait(&protocol.drained, state)
                .map_err(epoch_poison)?;
            if state.state != QueueEpochState::Draining {
                return Err(protocol_error("待機中にDVRキューが排出状態を離れました"));
            }
        }
        Ok(QueueEpochDrainTxn {
            protocol: Arc::clone(protocol),
            epoch: state.epoch,
            next_epoch,
            active: true,
        })
    }

    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub(super) fn poison_dvr_epoch_for_test(&self) {
        let protocol = self.dvr_epoch.as_ref().unwrap();
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = protocol.state.lock().unwrap();
            panic!("DVR queue epochを汚染");
        }))
        .is_err());
    }

    pub(super) fn dvr_protocol_is_open(&self) -> Result<bool, QueueRuntimeError> {
        let protocol = self
            .dvr_epoch
            .as_ref()
            .ok_or_else(|| protocol_error("DVRキューのエポック制御が設定されていません"))?;
        let state = protocol.state.lock().map_err(epoch_poison)?;
        Ok(state.state == QueueEpochState::Open)
    }

    #[cfg(all(test, not(target_os = "android")))]
    pub(super) fn dvr_queue_position_for_test(
        &self,
    ) -> Result<DvrQueuePositionForTest, QueueRuntimeError> {
        let protocol = self
            .dvr_epoch
            .as_ref()
            .ok_or_else(|| protocol_error("DVRキューのエポック制御が設定されていません"))?;
        let state = protocol.state.lock().map_err(epoch_poison)?;
        Ok(DvrQueuePositionForTest {
            protocol: Arc::clone(protocol),
            epoch: state.epoch,
            state: state.state,
        })
    }

    pub(crate) fn playback_coordinates(&self) -> Result<(u64, u64), QueueRuntimeError> {
        let queue_identity = self
            .playback_backing
            .as_ref()
            .map(|backing| backing.queue_identity)
            .ok_or_else(|| protocol_error("DVRキューは再生用ではありません"))?;
        let protocol = self
            .dvr_epoch
            .as_ref()
            .ok_or_else(|| protocol_error("DVRキューのエポック制御が設定されていません"))?;
        let state = protocol.state.lock().map_err(epoch_poison)?;
        Ok((queue_identity, state.epoch))
    }

    pub(super) fn dvr_protocol_closed_and_drained(&self) -> Result<bool, QueueRuntimeError> {
        let protocol = self
            .dvr_epoch
            .as_ref()
            .ok_or_else(|| protocol_error("DVRキューのエポック制御が設定されていません"))?;
        let state = protocol.state.lock().map_err(epoch_poison)?;
        Ok(state.state == QueueEpochState::Closed && state.admitted_transaction_count == 0)
    }

    pub(crate) fn close_dvr_protocol(&self) -> Result<(), QueueRuntimeError> {
        let protocol = self
            .dvr_epoch
            .as_ref()
            .ok_or_else(|| protocol_error("DVRキューのエポック制御が設定されていません"))?;
        let mut state = protocol.state.lock().map_err(epoch_poison)?;
        state.state = QueueEpochState::Closed;
        protocol.drained.notify_all();
        Ok(())
    }

    pub fn available_to_read(&self) -> Result<usize, QueueRuntimeError> {
        self.queue.available_to_read_result().map_err(|err| {
            let mut error = map_data_path_error(err, "FMQのavailable_to_readに失敗しました");
            if error.kind == QueueRuntimeErrorKind::DataPathFailure {
                error.kind = QueueRuntimeErrorKind::ReadAvailabilityFailed;
            }
            error
        })
    }

    pub fn available_to_write(&self) -> Result<usize, QueueRuntimeError> {
        self.queue
            .available_to_write_result()
            .map_err(|err| map_data_path_error(err, "FMQのavailable_to_writeに失敗しました"))
    }

    pub(crate) fn availability_snapshot(
        &self,
    ) -> Result<QueueAvailabilitySnapshot, QueueRuntimeError> {
        let readable_bytes = self
            .queue
            .current_fill()
            .map_err(|err| map_data_path_error(err, "FMQの充填量取得に失敗しました"))?;
        let writable_bytes = self
            .capacity_bytes
            .checked_sub(readable_bytes)
            .ok_or_else(|| protocol_error("FMQの充填量が設定済みキュー容量を超えています"))?;
        Ok(QueueAvailabilitySnapshot {
            readable_bytes,
            writable_bytes,
        })
    }

    pub fn read_into(&self, data: &mut [u8]) -> Result<usize, QueueRuntimeError> {
        self.queue
            .read_into(data)
            .map_err(|err| map_data_path_error(err, "FMQの読み取りに失敗しました"))
    }

    pub fn write_checked(&self, data: &[u8]) -> Result<usize, QueueRuntimeError> {
        self.queue
            .write_checked(data)
            .map_err(|err| map_data_path_error(err, "FMQの書き込みに失敗しました"))
    }

    pub fn wake(&self, event_mask: u32) -> Result<(), QueueRuntimeError> {
        let result = self
            .queue
            .wake(event_mask)
            .map_err(|err| map_data_path_error(err, "FMQの起床通知に失敗しました"));
        self.wake_pending.store(result.is_err(), Ordering::Release);
        result
    }

    pub fn retry_pending_wake(&self, event_mask: u32) -> Result<(), QueueRuntimeError> {
        if !self.wake_pending.load(Ordering::Acquire) {
            return Ok(());
        }
        self.wake(event_mask)
    }

    #[cfg(all(not(target_os = "android"), any(test, feature = "test-playback-fmq")))]
    pub(super) fn fail_next_clear_for_test(&self) {
        self.queue.host_ci_fail_next_clear();
    }

    #[cfg(all(not(target_os = "android"), any(test, feature = "test-playback-fmq")))]
    pub(super) fn fail_write_on_attempt_for_test(&self, attempt: usize) {
        self.queue.host_ci_fail_write_on_attempt(attempt);
    }

    #[cfg(all(test, not(target_os = "android")))]
    pub(crate) fn fail_next_wakes_for_test(&self, count: usize) {
        self.queue.host_ci_fail_next_wakes(count);
    }

    #[cfg(all(test, not(target_os = "android")))]
    pub(crate) fn poison_fmq_bytes_for_test(&self) {
        self.queue.host_ci_poison_bytes_for_test();
    }

    pub(crate) fn descriptor_export_handle(&self) -> QueueDescriptorExportHandle {
        QueueDescriptorExportHandle {
            queue: Arc::clone(&self.queue),
        }
    }
}

fn export_queue_descriptor(queue: &FmqQueue) -> Result<QueueDescriptorSnapshot, QueueRuntimeError> {
    let grantor_count = queue
        .grantor_count_result()
        .map_err(|err| map_export_error(err, "FMQ grantor数の出力に失敗しました"))?;
    let mut grantors = Vec::with_capacity(grantor_count);
    for index in 0..grantor_count {
        let (fd_index, offset, extent) = queue
            .grantor_at_result(index)
            .map_err(|err| map_export_error(err, "FMQ grantorの出力に失敗しました"))?;
        grantors.push(QueueGrantorDescriptorSnapshot {
            fd_index,
            offset,
            extent,
        });
    }

    let fd_count = queue
        .fd_count_result()
        .map_err(|err| map_export_error(err, "FMQ fd数の出力に失敗しました"))?;
    let mut fds = Vec::with_capacity(fd_count);
    let mut fd_sizes = Vec::with_capacity(fd_count);
    for index in 0..fd_count {
        let fd = queue
            .dup_fd_at_result(index)
            .map_err(|err| map_export_error(err, "FMQ fdの出力に失敗しました"))?;
        // SAFETY: dup_fd_at_resultが成功時に返す新規FDの所有権を一度だけFileへ移し、別途closeしない。
        let file = unsafe { File::from_raw_fd(fd) };
        let fd_size_u64 = file
            .metadata()
            .map_err(|_| {
                QueueRuntimeError::new(
                    QueueRuntimeErrorKind::StructuralDescriptor,
                    "FMQ descriptor fdのメタデータ取得に失敗しました",
                )
            })?
            .len();
        let fd_size = i64::try_from(fd_size_u64).map_err(|_| {
            QueueRuntimeError::new(
                QueueRuntimeErrorKind::StructuralDescriptor,
                "FMQ descriptor fdのサイズが上限を超えました",
            )
        })?;
        fd_sizes.push(fd_size);
        fds.push(file);
    }

    let int_count = queue
        .int_count_result()
        .map_err(|err| map_export_error(err, "FMQ int数の出力に失敗しました"))?;
    if int_count > 4 {
        return Err(QueueRuntimeError::new(
            QueueRuntimeErrorKind::StructuralDescriptor,
            "FMQ descriptorのint数が不正です",
        ));
    }
    let mut ints = Vec::with_capacity(int_count);
    for index in 0..int_count {
        ints.push(
            queue
                .int_at_result(index)
                .map_err(|err| map_export_error(err, "FMQ intの出力に失敗しました"))?,
        );
    }

    validate_grantor_ranges_against_fd_sizes(&grantors, &fd_sizes)?;

    let quantum = queue
        .quantum_result()
        .map_err(|err| map_export_error(err, "FMQ quantumの出力に失敗しました"))?;
    if quantum <= 0 {
        return Err(QueueRuntimeError::new(
            QueueRuntimeErrorKind::StructuralDescriptor,
            "FMQ descriptorのquantumが不正です",
        ));
    }
    let flags = queue
        .flags_result()
        .map_err(|err| map_export_error(err, "FMQ flagsの出力に失敗しました"))?;

    Ok(QueueDescriptorSnapshot {
        grantors,
        fds,
        ints,
        quantum,
        flags,
    })
}

fn validate_grantor_ranges_against_fd_sizes(
    grantors: &[QueueGrantorDescriptorSnapshot],
    fd_sizes: &[i64],
) -> Result<(), QueueRuntimeError> {
    for grantor in grantors {
        if grantor.fd_index < 0 || grantor.fd_index as usize >= fd_sizes.len() {
            return Err(QueueRuntimeError::new(
                QueueRuntimeErrorKind::StructuralDescriptor,
                "FMQ descriptorのgrantor fd indexが範囲外です",
            ));
        }
        if grantor.offset < 0 || grantor.extent <= 0 {
            return Err(QueueRuntimeError::new(
                QueueRuntimeErrorKind::StructuralDescriptor,
                "FMQ descriptorのgrantor範囲が不正です",
            ));
        }
        let Some(end) = i64::from(grantor.offset).checked_add(grantor.extent) else {
            return Err(QueueRuntimeError::new(
                QueueRuntimeErrorKind::StructuralDescriptor,
                "FMQ descriptorのgrantor範囲が上限を超えました",
            ));
        };
        let fd_size = fd_sizes[grantor.fd_index as usize];
        if fd_size > 0 && end > fd_size {
            return Err(QueueRuntimeError::new(
                QueueRuntimeErrorKind::StructuralDescriptor,
                "FMQ descriptorのgrantor範囲がfdサイズを超えています",
            ));
        }
    }
    Ok(())
}

fn map_create_error(err: FmqQueueError, detail: &'static str) -> QueueRuntimeError {
    let kind = match err {
        FmqQueueError::NativeCreateFailed => QueueRuntimeErrorKind::NativeCreateFailed,
        _ => QueueRuntimeErrorKind::DataPathFailure,
    };
    QueueRuntimeError::new(kind, detail)
}

fn map_export_error(err: FmqQueueError, detail: &'static str) -> QueueRuntimeError {
    let kind = match err {
        FmqQueueError::DescriptorFdDupFailed
        | FmqQueueError::DescriptorGrantorUnavailable
        | FmqQueueError::DescriptorIntUnavailable => QueueRuntimeErrorKind::ExportTransient,
        _ => QueueRuntimeErrorKind::StructuralDescriptor,
    };
    QueueRuntimeError::new(kind, detail)
}

fn map_data_path_error(err: FmqQueueError, detail: &'static str) -> QueueRuntimeError {
    let kind = match err {
        FmqQueueError::NativeReadZero
        | FmqQueueError::NativeClearBufferAllocationFailed
        | FmqQueueError::NativeClearReadFailed
        | FmqQueueError::NativeWriteFailed
        | FmqQueueError::NativeWriteInvalidArgument
        | FmqQueueError::NativeWakeFailed => QueueRuntimeErrorKind::DataPathFailure,
        _ => QueueRuntimeErrorKind::StructuralDescriptor,
    };
    QueueRuntimeError::new(kind, detail)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GateState {
    Open,
    Draining,
    Closed,
}

#[derive(Debug)]
enum PendingFilterEvents {
    Single(PipelineGeneratedEvent),
    // 一回の録画TS commitに対応する索引を一枠に収める。
    RecordPacket(Vec<PipelineGeneratedEvent>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CallbackKind {
    Status,
    Length,
    Other,
}
impl CallbackKind {
    fn of(event: &FilterCallbackEvent) -> Self {
        match event {
            FilterCallbackEvent::Status(_) => Self::Status,
            FilterCallbackEvent::Pes { .. } | FilterCallbackEvent::Section { .. } => Self::Length,
            _ => Self::Other,
        }
    }
}

#[derive(Debug)]
struct ProjectedCallback {
    revision: u64,
    kind: CallbackKind,
    deferred: Option<Box<DeferredCallback>>,
}

#[derive(Debug)]
struct DeferredCallback {
    filter_id: i32,
    event: FilterCallbackEvent,
    media_terminal: Option<Arc<AtomicBool>>,
}

#[derive(Debug)]
struct GateData {
    state: GateState,
    filter_delivery_generation: u64,
    parser_state_generation: u64,
    admitted_producer_count: usize,
    callback_in_flight: Option<(u64, u64)>,
    callback_generation_blocked: bool,
    callback_length_blocked: bool,
    next_callback_order: u64,
    projected_callback_orders: BTreeMap<u64, ProjectedCallback>,
    #[cfg(test)]
    first_ordered_calls: std::cell::Cell<usize>,
    #[cfg(test)]
    callback_order_wakes: usize,
    pending_events: VecDeque<PendingFilterEvents>,
    pending_event_capacity: usize,
    record_output_byte_offset: u64,
}

impl GateData {
    fn producer_closed_and_drained(&self) -> bool {
        self.state == GateState::Closed
            && self.admitted_producer_count == 0
            && self.pending_events.is_empty()
    }

    fn drain_pending_events(&mut self) -> Vec<PipelineGeneratedEvent> {
        let mut events = Vec::new();
        for pending in self.pending_events.drain(..) {
            match pending {
                PendingFilterEvents::Single(event) => events.push(event),
                PendingFilterEvents::RecordPacket(packet_events) => events.extend(packet_events),
            }
        }
        events
    }

    fn drain_deferred_callbacks(&mut self) -> Vec<PipelineGeneratedEvent> {
        let mut events = Vec::new();
        self.projected_callback_orders.retain(|_, callback| {
            let Some(deferred) = callback.deferred.take() else {
                return true;
            };
            if let DeferredCallback {
                filter_id,
                event: FilterCallbackEvent::Media(descriptor),
                ..
            } = *deferred
            {
                events.push(PipelineGeneratedEvent::AvMedia {
                    filter_id,
                    descriptor,
                });
            }
            false
        });
        events
    }

    fn callback_allowed(&self, kind: CallbackKind) -> bool {
        !(self.callback_generation_blocked
            || self.callback_length_blocked && kind == CallbackKind::Length)
    }

    fn current_callback(
        &self,
        generation: u64,
        sequence: u64,
        revision: u64,
    ) -> Option<&ProjectedCallback> {
        if self.state == GateState::Closed || self.filter_delivery_generation != generation {
            return None;
        }
        self.projected_callback_orders
            .get(&sequence)
            .filter(|entry| {
                entry.revision == revision
                    && entry.deferred.is_none()
                    && self.callback_allowed(entry.kind)
            })
    }

    fn first_ordered(&self) -> Option<(&u64, &ProjectedCallback)> {
        #[cfg(test)]
        self.first_ordered_calls
            .set(self.first_ordered_calls.get() + 1);
        self.projected_callback_orders.iter().find(|(_, entry)| {
            entry.kind != CallbackKind::Status && self.callback_allowed(entry.kind)
        })
    }
}

#[derive(Debug)]
struct GateInner {
    data: Mutex<GateData>,
    drained: Condvar,
    // 下位2ビットは局所取消しの種別、bit 2はdataロック汚染、上位ビットは検出回数。
    cleanup_failures: AtomicU64,
    #[cfg(test)]
    deferred_extractions: AtomicU64,
}

impl GateInner {
    fn check_cleanup(&self) -> Result<(), QueueRuntimeError> {
        let failures = self.cleanup_failures.load(Ordering::Acquire);
        if failures & 4 != 0 {
            Err(Self::poison_error(failures))
        } else if failures == 0 {
            Ok(())
        } else {
            Err(QueueRuntimeError::new(
                QueueRuntimeErrorKind::GateCleanupFailed {
                    producer_release: failures & 1 != 0,
                    drain_rollback: failures & 2 != 0,
                },
                "filter gateの局所後片付けに失敗しました",
            ))
        }
    }

    fn poison_error(failures: u64) -> QueueRuntimeError {
        QueueRuntimeError::new(
            QueueRuntimeErrorKind::GateLockPoisoned {
                lock: QueueRuntimeLockKind::FilterProducerDrainGateData,
                poison_count: failures >> 3,
                counter_saturated: failures >> 3 == u64::MAX >> 3,
                producer_release: failures & 1 != 0,
                drain_rollback: failures & 2 != 0,
            },
            "filter gateデータロックが汚染されています",
        )
    }

    fn data_lock_poison(&self) -> QueueRuntimeError {
        self.record_cleanup_poison(0);
        Self::poison_error(self.cleanup_failures.load(Ordering::Acquire))
    }

    fn lock_data(&self) -> Result<std::sync::MutexGuard<'_, GateData>, QueueRuntimeError> {
        self.data.lock().map_err(|_| self.data_lock_poison())
    }

    fn record_cleanup_failure(&self, failure: u64) {
        self.cleanup_failures.fetch_or(failure, Ordering::Release);
        self.drained.notify_all();
    }

    fn record_cleanup_poison(&self, failure: u64) {
        let mut current = self.cleanup_failures.load(Ordering::Acquire);
        loop {
            let count = ((current >> 3) + 1).min(u64::MAX >> 3);
            let next = (count << 3) | (current & 7) | 4 | failure;
            match self.cleanup_failures.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
        // Dropやデータロック取得失敗時にも外部I/Oを行わず、後続の正規入口で型付き診断を返す。
        self.drained.notify_all();
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FilterProducerDrainGate {
    inner: Arc<GateInner>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FilterDrainBoundary {
    Flush,
    Reconfigure,
}

#[derive(Debug)]
#[must_use = "解放失敗を観測できるよう、producer permitを明示的に確定してください"]
pub(crate) struct FilterProducerPermit {
    inner: Arc<GateInner>,
    delivery_generation: u64,
    active: bool,
}

#[derive(Debug)]
#[must_use = "巻き戻し失敗を観測できるよう、排出トランザクションを明示的に確定してください"]
pub(crate) struct FilterDrainTxn {
    inner: Arc<GateInner>,
    boundary: FilterDrainBoundary,
    delivery_generation: u64,
    parser_generation: u64,
    next_delivery_generation: u64,
    next_parser_generation: u64,
    active: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FilterCallbackEvent {
    StartId(i32),
    Status(super::filter::FilterStatusEvent),
    Media(crate::AvMediaEventDescriptor),
    Section {
        data_length: usize,
        table_id: i32,
        version: i32,
        section_num: i32,
    },
    Pes {
        stream_id: i32,
        data_length: usize,
    },
    RecordIndex(crate::TsRecordEventData),
}

/// 正規の通知取り出し以外からFilter IDだけで投影票を発行しない。
/// ```compile_fail,E0599
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn issue_without_delivery(demux: &DemuxRuntime) {
///     let _ = demux.project_filter_callback_order(1);
/// }
/// ```
/// ```compile_fail,E0061
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn admit_without_delivery(demux: &DemuxRuntime) {
///     let _ = demux.filter_callback_admission(1, 0, Some(1), None);
/// }
/// ```
/// ```compile_fail,E0624
/// use maleicacid_tuner_hal2_demux::DemuxRuntime;
/// fn reserve_during_started(demux: &mut DemuxRuntime) {
///     let _ = demux.commit_filter_start_id_after_reconfigure(1, None);
/// }
/// ```
/// ```compile_fail,E0599
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, FilterCallbackStart};
/// fn block_old_start(demux: &DemuxRuntime, start: &FilterCallbackStart) {
///     let _ = demux.block_filter_callback_generation(start);
/// }
/// ```
/// 未配送Mediaの終端確定は実割当ての回収と分離して公開しない。
/// ```compile_fail
/// use maleicacid_tuner_hal2_demux::FilterCallbackOrder;
/// fn consume_without_reclaim(order: &FilterCallbackOrder) {
///     order.claim_undelivered_media().unwrap();
/// }
/// ```
#[derive(Debug)]
#[must_use = "callback配送権限は正規の配送入口で処理してください"]
pub struct FilterCallbackOrder {
    key: CallbackOrderKey,
    filter_id: i32,
    event: FilterCallbackEvent,
}

/// 保留移管されなかった順序票は呼出し元が配送または回収する。
/// ```compile_fail
/// #![deny(unused_must_use)]
/// use maleicacid_tuner_hal2_demux::{DemuxRuntime, FilterCallbackOrder};
/// fn discard(demux: &mut DemuxRuntime, order: FilterCallbackOrder) {
///     demux.defer_filter_callback_order(order).unwrap();
/// }
/// ```
#[derive(Debug)]
#[must_use = "未消費のcallback配送権限を正規の配送入口で処理してください"]
pub enum FilterCallbackDeferOutcome {
    Deferred,
    Unconsumed(FilterCallbackOrder),
}

#[derive(Debug)]
struct CallbackOrderKey {
    gate: Arc<GateInner>,
    generation: u64,
    sequence: u64,
    revision: u64,
    // Mediaだけは配送開始か未配送回収の一方が成立した事実を、順序票退役後も保持する。
    media_terminal: Option<Arc<AtomicBool>>,
}
impl Drop for CallbackOrderKey {
    fn drop(&mut self) {
        // 退役済みの票はpermitまたは境界確定時に既に起床済み。
        // 移管でrevisionが変わった票は削除せず、待機者を起こす。
        let Ok(mut data) = self.gate.lock_data() else {
            return;
        };
        if data.filter_delivery_generation != self.generation {
            return;
        }
        let Some(entry) = data.projected_callback_orders.get(&self.sequence) else {
            return;
        };
        if entry.revision == self.revision && entry.deferred.is_none() {
            data.projected_callback_orders.remove(&self.sequence);
        }
        #[cfg(test)]
        {
            data.callback_order_wakes += 1;
        }
        drop(data);
        self.gate.drained.notify_all();
    }
}
impl PartialEq for FilterCallbackOrder {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.key.gate, &other.key.gate)
            && self.key.generation == other.key.generation
            && self.key.sequence == other.key.sequence
            && self.key.revision == other.key.revision
    }
}
impl Eq for FilterCallbackOrder {}

impl FilterCallbackOrder {
    pub fn filter_id(&self) -> i32 {
        self.filter_id
    }
    pub fn generation(&self) -> u64 {
        self.key.generation
    }
    pub fn sequence(&self) -> u64 {
        self.key.sequence
    }
    pub fn event(&self) -> &FilterCallbackEvent {
        &self.event
    }
    /// 未配送Mediaの実割当てを回収した場合だけ終端を確定する。
    /// 発行gateの所有者だけが自分のbackingを渡す。
    fn reclaim_undelivered_media(
        &self,
        backing: Option<&mut crate::av::AvSharedBacking>,
    ) -> Result<bool, QueueRuntimeError> {
        let FilterCallbackEvent::Media(descriptor) = &self.event else {
            return Ok(true);
        };
        let Some(terminal) = &self.key.media_terminal else {
            return Ok(false);
        };
        let mut data = self.key.gate.lock_data()?;
        if terminal.load(Ordering::Relaxed) {
            return Ok(true);
        }
        if !backing.is_some_and(|backing| backing.discard_undelivered_data_id(descriptor.data_id)) {
            return Ok(false);
        }
        terminal.store(true, Ordering::Relaxed);
        if data.filter_delivery_generation == self.key.generation
            && data
                .projected_callback_orders
                .get(&self.key.sequence)
                .is_some_and(|entry| {
                    entry.revision == self.key.revision && entry.deferred.is_none()
                })
        {
            data.projected_callback_orders.remove(&self.key.sequence);
        }
        drop(data);
        self.key.gate.drained.notify_all();
        Ok(true)
    }

    pub fn immediately_precedes(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.key.gate, &other.key.gate)
            && self.key.generation == other.key.generation
            && self.key.sequence.checked_add(1) == Some(other.key.sequence)
    }
}

#[derive(Debug)]
#[must_use = "callback配送権限は正規の配送入口で処理してください"]
pub struct FilterCallbackStart {
    filter_id: i32,
    generation: u64,
    sequence: u64,
    revision: u64,
    start_id: i32,
    gate: Arc<GateInner>,
}
impl PartialEq for FilterCallbackStart {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.gate, &other.gate)
            && self.filter_id == other.filter_id
            && self.generation == other.generation
            && self.sequence == other.sequence
            && self.revision == other.revision
            && self.start_id == other.start_id
    }
}
impl Eq for FilterCallbackStart {}
impl FilterCallbackStart {
    pub fn filter_id(&self) -> i32 {
        self.filter_id
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    pub fn start_id(&self) -> i32 {
        self.start_id
    }
}

/// 一回の現行票照合に基づく配送計画。実際の受理権は後で再照合する。
#[derive(Debug)]
#[must_use = "callback配送権限は正規の配送入口で処理してください"]
pub enum FilterCallbackOrderPlan {
    Ready,
    StartId(FilterCallbackStart),
    Deferred,
    Stale,
}

/// 同じ配送ownerへの待機権。service lockを解放してから配送を受理する。
#[derive(Debug)]
#[must_use = "callback配送権限は正規の配送入口で処理してください"]
pub struct FilterCallbackAdmission {
    inner: Arc<GateInner>,
    delivery_generation: u64,
    start_id: Option<i32>,
    order: u64,
    revision: u64,
    media_terminal: Option<Arc<AtomicBool>>,
}

/// Binder配送中の一回性権限。producer permitではなく、drainは完了を待たない。
#[derive(Debug)]
#[must_use = "callback配送権限は正規の配送入口で処理してください"]
pub struct FilterCallbackPermit {
    inner: Arc<GateInner>,
    delivery_generation: u64,
    start_id: Option<i32>,
    order: u64,
    revision: u64,
    kind: CallbackKind,
    media_terminal: Option<Arc<AtomicBool>>,
    started: bool,
    committed: bool,
}

#[cfg(any(test, feature = "test-playback-fmq"))]
std::thread_local! {
    static CALLBACK_WAIT_NOTIFICATION_FOR_TEST: std::cell::RefCell<Option<std::sync::mpsc::Sender<()>>> =
        const { std::cell::RefCell::new(None) };
}

impl FilterCallbackAdmission {
    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub fn set_wait_notification_for_test(sender: std::sync::mpsc::Sender<()>) {
        CALLBACK_WAIT_NOTIFICATION_FOR_TEST.with(|slot| {
            assert!(slot.borrow_mut().replace(sender).is_none());
        });
    }

    pub fn acquire(self) -> Result<Option<FilterCallbackPermit>, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let mut data = self.inner.lock_data()?;
        loop {
            self.inner.check_cleanup()?;
            if data.state == GateState::Closed
                || data.filter_delivery_generation != self.delivery_generation
            {
                return Ok(None);
            }
            let Some(entry) =
                data.current_callback(self.delivery_generation, self.order, self.revision)
            else {
                return Ok(None);
            };
            let kind = entry.kind;
            let first = if self.start_id.is_some() || kind == CallbackKind::Status {
                true
            } else {
                let first_ordered = data.first_ordered();
                if first_ordered.is_some_and(|(sequence, entry)| {
                    *sequence < self.order && entry.deferred.is_some()
                }) {
                    return Ok(None);
                }
                first_ordered.is_some_and(|(sequence, _)| *sequence == self.order)
            };
            if data.state == GateState::Open && data.callback_in_flight.is_none() && first {
                data.callback_in_flight = Some((self.delivery_generation, self.order));
                return Ok(Some(FilterCallbackPermit {
                    inner: Arc::clone(&self.inner),
                    delivery_generation: self.delivery_generation,
                    start_id: self.start_id,
                    order: self.order,
                    revision: self.revision,
                    kind,
                    media_terminal: self.media_terminal,
                    started: false,
                    committed: false,
                }));
            }
            // 試験では受付開始ではなく、gate lock内で待機が必要と判定した地点を通知する。
            #[cfg(any(test, feature = "test-playback-fmq"))]
            CALLBACK_WAIT_NOTIFICATION_FOR_TEST.with(|slot| {
                if let Some(sender) = slot.borrow_mut().take() {
                    sender.send(()).unwrap();
                }
            });
            data = self
                .inner
                .drained
                .wait(data)
                .map_err(|_| self.inner.data_lock_poison())?;
        }
    }
}

impl FilterCallbackPermit {
    pub(super) fn start_id(&self) -> Option<i32> {
        self.start_id
    }

    #[cfg(test)]
    pub(super) fn mark_started(&mut self) -> Result<bool, QueueRuntimeError> {
        self.mark_started_with_orders(&[])
    }

    pub(super) fn mark_started_with_orders(
        &mut self,
        orders: &[&FilterCallbackOrder],
    ) -> Result<bool, QueueRuntimeError> {
        if self.started {
            return Ok(false);
        }
        let mut data = self.inner.lock_data()?;
        if data
            .current_callback(self.delivery_generation, self.order, self.revision)
            .is_none()
        {
            return Ok(false);
        }
        // 変換で未配送回収した票がある場合、残る通知の正規の先頭から再受理する。
        if !orders.is_empty() {
            if self.start_id.is_some() {
                return Ok(false);
            }
            let mut previous = None;
            for order in orders {
                let key = &order.key;
                // Statusは単独配送であり、後続の長さ通知の順序・失敗契約を共有しない。
                if orders.len() > 1 && matches!(order.event(), FilterCallbackEvent::Status(_))
                    || !Arc::ptr_eq(&self.inner, &key.gate)
                    || key.generation != self.delivery_generation
                    || previous.map_or(
                        key.sequence != self.order || key.revision != self.revision,
                        |sequence: u64| sequence.checked_add(1) != Some(key.sequence),
                    )
                    || data
                        .current_callback(key.generation, key.sequence, key.revision)
                        .is_none()
                    || key
                        .media_terminal
                        .as_ref()
                        .is_some_and(|terminal| terminal.load(Ordering::Relaxed))
                {
                    return Ok(false);
                }
                previous = Some(key.sequence);
            }
        }
        if self.start_id.is_none() {
            if let Some(terminal) = &self.media_terminal {
                if terminal.swap(true, Ordering::Relaxed) {
                    return Ok(false);
                }
            }
            data.projected_callback_orders.remove(&self.order);
            for order in orders.iter().skip(1) {
                if let Some(terminal) = &order.key.media_terminal {
                    terminal.store(true, Ordering::Relaxed);
                }
                data.projected_callback_orders.remove(&order.key.sequence);
            }
        }
        self.started = true;
        Ok(true)
    }

    pub(super) fn mark_committed(&mut self) {
        self.committed = true;
    }

    pub(super) fn is_media(&self) -> bool {
        self.media_terminal.is_some()
    }

    pub(super) fn started(&self) -> bool {
        self.started
    }

    pub(super) fn is_current(&self) -> Result<bool, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let data = self.inner.lock_data()?;
        Ok(data.state == GateState::Open
            && data
                .current_callback(self.delivery_generation, self.order, self.revision)
                .is_some()
            && (self.start_id.is_some()
                || self.kind == CallbackKind::Status
                || data
                    .first_ordered()
                    .is_some_and(|(sequence, _)| *sequence == self.order)))
    }
}

impl Drop for FilterCallbackPermit {
    fn drop(&mut self) {
        if let Ok(mut data) = self.inner.lock_data() {
            // この配送世代を失効できるのは実際に開始済みで成功未確定の試行だけ。
            if self.started
                && !self.committed
                && data.filter_delivery_generation == self.delivery_generation
            {
                if self.start_id.is_some() {
                    data.callback_generation_blocked = true;
                } else if self.kind == CallbackKind::Length {
                    data.callback_length_blocked = true;
                }
            }
            if data.callback_in_flight == Some((self.delivery_generation, self.order)) {
                data.callback_in_flight = None;
            }
        }
        self.inner.drained.notify_all();
    }
}

fn gate_error(detail: &'static str) -> QueueRuntimeError {
    QueueRuntimeError::new(QueueRuntimeErrorKind::StructuralDescriptor, detail)
}

impl FilterProducerDrainGate {
    pub(crate) fn new(pending_event_capacity: usize) -> Result<Self, QueueRuntimeError> {
        if pending_event_capacity == 0 {
            return Err(gate_error(
                "filter producer gateの保留イベント容量は正数である必要があります",
            ));
        }
        let mut pending_events = VecDeque::new();
        pending_events
            .try_reserve_exact(pending_event_capacity)
            .map_err(|_| gate_error("filter producer gateの保留イベント領域を確保できません"))?;
        Ok(Self {
            inner: Arc::new(GateInner {
                data: Mutex::new(GateData {
                    state: GateState::Open,
                    filter_delivery_generation: 0,
                    parser_state_generation: 0,
                    admitted_producer_count: 0,
                    callback_in_flight: None,
                    callback_generation_blocked: false,
                    callback_length_blocked: false,
                    next_callback_order: 0,
                    projected_callback_orders: BTreeMap::new(),
                    #[cfg(test)]
                    first_ordered_calls: std::cell::Cell::new(0),
                    #[cfg(test)]
                    callback_order_wakes: 0,
                    pending_events,
                    pending_event_capacity,
                    record_output_byte_offset: 0,
                }),
                drained: Condvar::new(),
                cleanup_failures: AtomicU64::new(0),
                #[cfg(test)]
                deferred_extractions: AtomicU64::new(0),
            }),
        })
    }

    #[cfg(any(test, feature = "test-playback-fmq"))]
    pub(super) fn poison_data_lock_for_test(&self) {
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = self.inner.data.lock().unwrap();
            panic!("filter gateデータを汚染");
        }))
        .is_err());
    }

    #[cfg(test)]
    pub(super) fn exhaust_callback_orders_after_for_test(&self, remaining: u64) {
        self.inner.data.lock().unwrap().next_callback_order = u64::MAX - remaining;
    }

    #[cfg(test)]
    pub(crate) fn delivery_generation(&self) -> Result<u64, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        Ok(self.inner.lock_data()?.filter_delivery_generation)
    }

    pub(crate) fn callback_admission(
        &self,
        order: &FilterCallbackOrder,
    ) -> Option<FilterCallbackAdmission> {
        Arc::ptr_eq(&self.inner, &order.key.gate).then(|| FilterCallbackAdmission {
            inner: Arc::clone(&self.inner),
            delivery_generation: order.key.generation,
            start_id: None,
            order: order.key.sequence,
            revision: order.key.revision,
            media_terminal: order.key.media_terminal.clone(),
        })
    }
    pub(crate) fn callback_start_admission(
        &self,
        start: &FilterCallbackStart,
    ) -> Option<FilterCallbackAdmission> {
        Arc::ptr_eq(&self.inner, &start.gate).then(|| FilterCallbackAdmission {
            inner: Arc::clone(&self.inner),
            delivery_generation: start.generation,
            start_id: Some(start.start_id),
            order: start.sequence,
            revision: start.revision,
            media_terminal: None,
        })
    }
    fn start_callback_receipt(
        &self,
        order: &FilterCallbackOrder,
        start_id: i32,
    ) -> FilterCallbackStart {
        FilterCallbackStart {
            filter_id: order.filter_id,
            generation: order.key.generation,
            sequence: order.key.sequence,
            revision: order.key.revision,
            start_id,
            gate: Arc::clone(&self.inner),
        }
    }
    pub(crate) fn project_callback_start(
        &self,
        order: &FilterCallbackOrder,
        start_id: i32,
    ) -> Result<Option<FilterCallbackStart>, QueueRuntimeError> {
        if !self.is_callback_order_current(order)? {
            return Ok(None);
        }
        Ok(Some(self.start_callback_receipt(order, start_id)))
    }
    pub(crate) fn plan_callback_order(
        &self,
        order: &FilterCallbackOrder,
        prepared: bool,
        active_start_id: Option<i32>,
    ) -> Result<FilterCallbackOrderPlan, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let data = self.inner.lock_data()?;
        if !Arc::ptr_eq(&self.inner, &order.key.gate) {
            return Ok(FilterCallbackOrderPlan::Stale);
        }
        let Some(entry) =
            data.current_callback(order.key.generation, order.key.sequence, order.key.revision)
        else {
            return Ok(FilterCallbackOrderPlan::Stale);
        };
        if prepared
            || (entry.kind != CallbackKind::Status
                && data.first_ordered().is_some_and(|(sequence, entry)| {
                    *sequence < order.key.sequence && entry.deferred.is_some()
                }))
        {
            return Ok(FilterCallbackOrderPlan::Deferred);
        }
        Ok(match active_start_id {
            Some(start_id) => {
                FilterCallbackOrderPlan::StartId(self.start_callback_receipt(order, start_id))
            }
            None => FilterCallbackOrderPlan::Ready,
        })
    }
    pub(crate) fn defer_callback_order(
        &self,
        order: FilterCallbackOrder,
    ) -> Result<FilterCallbackDeferOutcome, Box<(QueueRuntimeError, FilterCallbackOrder)>> {
        let result = (|| {
            self.inner.check_cleanup()?;
            self.inner.lock_data()
        })();
        let mut data = match result {
            Ok(data) => data,
            Err(error) => return Err(Box::new((error, order))),
        };
        let length = CallbackKind::of(order.event()) == CallbackKind::Length;
        // 長さ通知は確定済みFMQのbyte列に対応する。未確定drain中も現行票を保持し、
        // 境界commitでのみ破棄する。他の通知の移管契約は変えない。
        if !Arc::ptr_eq(&self.inner, &order.key.gate)
            || (!length && data.state != GateState::Open)
            || data
                .current_callback(order.key.generation, order.key.sequence, order.key.revision)
                .is_none()
        {
            return Ok(FilterCallbackDeferOutcome::Unconsumed(order));
        }
        if !length && data.callback_in_flight == Some((order.key.generation, order.key.sequence)) {
            return Err(Box::new((
                gate_error("cannot defer a notification with an admitted callback"),
                order,
            )));
        }
        let Some(revision) = order.key.revision.checked_add(1) else {
            if length {
                // 移管不能な長さ通知の後続を送ってFMQ位置をずらしてはならない。
                data.callback_length_blocked = true;
                self.inner.drained.notify_all();
            }
            return Err(Box::new((
                gate_error("callback transfer revision exhausted"),
                order,
            )));
        };
        let Some(entry) = data.projected_callback_orders.get_mut(&order.key.sequence) else {
            return Ok(FilterCallbackDeferOutcome::Unconsumed(order));
        };
        // 同じmap要素が保留通知を所有する。producer枠も通知の複製も使わない。
        // 開始前の長さ通知permitは旧revisionで失効する。旧permit自身のDropまで
        // callback_in_flightは保持するため、再取得票のBinder開始は先行しない。
        // 既にBinder開始済みの通常通知はmapから消えており、この入口には到達しない。
        entry.revision = revision;
        let FilterCallbackOrder {
            key,
            filter_id,
            event,
        } = order;
        entry.deferred = Some(Box::new(DeferredCallback {
            filter_id,
            event,
            media_terminal: key.media_terminal.clone(),
        }));
        drop(data);
        // 旧revisionのDropが待機者を一度起こす。移管先の順序票は退役させない。
        drop(key);
        Ok(FilterCallbackDeferOutcome::Deferred)
    }
    pub(super) fn validate_replacement_state(&self) -> Result<(), QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let _data = self.inner.lock_data()?;
        self.inner.check_cleanup()
    }

    #[cfg(test)]
    pub(crate) fn deferred_callbacks_for_test(&self) -> Result<Option<bool>, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let data = self.inner.lock_data()?;
        self.inner.check_cleanup()?;
        if data.state == GateState::Closed {
            return Ok(None);
        }
        Ok(Some(
            data.projected_callback_orders
                .values()
                .any(|entry| entry.deferred.is_some()),
        ))
    }

    #[cfg(test)]
    pub(super) fn deferred_extractions_for_test(&self) -> u64 {
        self.inner.deferred_extractions.load(Ordering::Relaxed)
    }

    pub(crate) fn take_deferred_callback_orders(
        &self,
    ) -> Result<Vec<FilterCallbackOrder>, QueueRuntimeError> {
        #[cfg(test)]
        self.inner
            .deferred_extractions
            .fetch_add(1, Ordering::Relaxed);
        self.inner.check_cleanup()?;
        let mut data = self.inner.lock_data()?;
        let mut orders = Vec::new();
        if data.state != GateState::Open {
            return Err(gate_error(
                "deferred callback extraction requires an open gate",
            ));
        }
        let generation = data.filter_delivery_generation;
        // 遮断済み通知も既存の配送回収処理でMediaを解放できるよう一度返す。
        for (sequence, entry) in &mut data.projected_callback_orders {
            if let Some(deferred) = entry.deferred.take() {
                let DeferredCallback {
                    filter_id,
                    event,
                    media_terminal,
                } = *deferred;
                orders.push(FilterCallbackOrder {
                    key: CallbackOrderKey {
                        gate: Arc::clone(&self.inner),
                        generation,
                        sequence: *sequence,
                        revision: entry.revision,
                        media_terminal,
                    },
                    filter_id,
                    event,
                });
            }
        }
        Ok(orders)
    }

    pub(super) fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub(crate) fn owns_callback_order(&self, order: &FilterCallbackOrder) -> bool {
        Arc::ptr_eq(&self.inner, &order.key.gate)
    }

    /// 回収不要または実回収済みならtrue、実割当ての欠損ならfalseとする。
    pub(super) fn reclaim_owned_undelivered_media(
        &self,
        order: &FilterCallbackOrder,
        backing: Option<&mut crate::av::AvSharedBacking>,
    ) -> Result<bool, QueueRuntimeError> {
        if !self.owns_callback_order(order) {
            return Ok(true);
        }
        order.reclaim_undelivered_media(backing)
    }

    pub(crate) fn owns_callback_permit(&self, permit: &FilterCallbackPermit) -> bool {
        Arc::ptr_eq(&self.inner, &permit.inner)
    }

    pub(crate) fn is_callback_order_current(
        &self,
        order: &FilterCallbackOrder,
    ) -> Result<bool, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let data = self.inner.lock_data()?;
        Ok(Arc::ptr_eq(&self.inner, &order.key.gate)
            && data
                .current_callback(order.key.generation, order.key.sequence, order.key.revision)
                .is_some())
    }

    pub(crate) fn validate_same_configure(&self) -> Result<(), QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let data = self.inner.lock_data()?;
        if data.state != GateState::Open || data.admitted_producer_count != 0 {
            return Err(gate_error("同一設定中にfilter producerが残っています"));
        }
        Ok(())
    }

    pub(crate) fn project_callback_order(
        &self,
        filter_id: i32,
        event: FilterCallbackEvent,
    ) -> Result<Option<FilterCallbackOrder>, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let mut data = self.inner.lock_data()?;
        if data.state != GateState::Open {
            return Err(gate_error(
                "filter配送順序を投影するgateがOpenではありません",
            ));
        }
        let kind = CallbackKind::of(&event);
        if !data.callback_allowed(kind) {
            return Ok(None);
        }
        let sequence = data.next_callback_order;
        data.next_callback_order = sequence
            .checked_add(1)
            .ok_or_else(|| gate_error("filter配送順序を発行できません"))?;
        data.projected_callback_orders.insert(
            sequence,
            ProjectedCallback {
                revision: 0,
                kind,
                deferred: None,
            },
        );
        Ok(Some(FilterCallbackOrder {
            key: CallbackOrderKey {
                gate: Arc::clone(&self.inner),
                generation: data.filter_delivery_generation,
                sequence,
                revision: 0,
                media_terminal: matches!(&event, FilterCallbackEvent::Media(_))
                    .then(|| Arc::new(AtomicBool::new(false))),
            },
            filter_id,
            event,
        }))
    }

    pub(crate) fn begin_producer(&self) -> Result<FilterProducerPermit, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let mut data = self.inner.lock_data()?;
        if data.state != GateState::Open {
            return Err(gate_error("filter producer gateは排出中または閉鎖済みです"));
        }
        data.admitted_producer_count = data
            .admitted_producer_count
            .checked_add(1)
            .ok_or_else(|| gate_error("filter producer permit数が上限を超えました"))?;
        Ok(FilterProducerPermit {
            inner: Arc::clone(&self.inner),
            delivery_generation: data.filter_delivery_generation,
            active: true,
        })
    }

    pub(crate) fn begin_drain(
        &self,
        boundary: FilterDrainBoundary,
    ) -> Result<FilterDrainTxn, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let mut data = self.inner.lock_data()?;
        if data.state != GateState::Open {
            return Err(gate_error("filter producer gateが開いていません"));
        }
        let next_parser_generation = data
            .parser_state_generation
            .checked_add(1)
            .ok_or_else(|| gate_error("filter parserの世代を発行できません"))?;
        let next_delivery_generation = data
            .filter_delivery_generation
            .checked_add(1)
            .ok_or_else(|| gate_error("filter配送の世代を発行できません"))?;
        data.state = GateState::Draining;
        while data.admitted_producer_count != 0 {
            data = self
                .inner
                .drained
                .wait(data)
                .map_err(|_| self.inner.data_lock_poison())?;
            if data.state != GateState::Draining {
                return Err(gate_error(
                    "待機中にfilter producer gateが排出状態を離れました",
                ));
            }
        }
        Ok(FilterDrainTxn {
            inner: Arc::clone(&self.inner),
            boundary,
            delivery_generation: data.filter_delivery_generation,
            parser_generation: data.parser_state_generation,
            next_delivery_generation,
            next_parser_generation,
            active: true,
        })
    }

    pub(crate) fn take_pending_events(
        &self,
    ) -> Result<Vec<PipelineGeneratedEvent>, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let mut data = self.inner.lock_data()?;
        match data.state {
            GateState::Open => Ok(data.drain_pending_events()),
            GateState::Draining => Ok(Vec::new()),
            GateState::Closed => Err(gate_error(
                "イベント取得中にfilter producer gateが閉じられました",
            )),
        }
    }

    pub(crate) fn is_closed_and_drained(&self) -> Result<bool, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let data = self.inner.lock_data()?;
        self.inner.check_cleanup()?;
        Ok(data.producer_closed_and_drained())
    }

    // Frontendの旧出力遮断では、producer排出とは別に開始済み通知も確認する。
    pub(super) fn old_output_is_fenced(&self) -> Result<bool, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let data = self.inner.lock_data()?;
        self.inner.check_cleanup()?;
        Ok(data.producer_closed_and_drained()
            && data.projected_callback_orders.is_empty()
            && data.callback_in_flight.is_none())
    }

    pub(crate) fn close(&self) -> Result<Vec<PipelineGeneratedEvent>, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let mut data = self.inner.lock_data()?;
        data.state = GateState::Closed;
        let mut pending = data.drain_pending_events();
        pending.extend(data.drain_deferred_callbacks());
        data.projected_callback_orders.clear();
        self.inner.drained.notify_all();
        Ok(pending)
    }
}

impl FilterProducerPermit {
    pub(crate) fn record_output_byte_offset(&self) -> Result<u64, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        if !self.active {
            return Err(gate_error("filter producer permitは既に消費されています"));
        }
        let data = self.inner.lock_data()?;
        if data.state == GateState::Closed
            || data.filter_delivery_generation != self.delivery_generation
        {
            return Err(gate_error("filter producer permitは失効しています"));
        }
        Ok(data.record_output_byte_offset)
    }

    pub(crate) fn commit_record_output(
        mut self,
        committed_bytes: usize,
        events: Vec<PipelineGeneratedEvent>,
    ) -> Result<(), QueueRuntimeError> {
        self.inner.check_cleanup()?;
        if !self.active || committed_bytes == 0 {
            return Err(gate_error("録画出力の確定内容が不正です"));
        }
        let committed_bytes = u64::try_from(committed_bytes)
            .map_err(|_| gate_error("録画出力のバイト数が範囲外です"))?;
        let mut data = self.inner.lock_data()?;
        if data.filter_delivery_generation != self.delivery_generation {
            return Err(gate_error("filter producer permitの世代が変化しました"));
        }
        let next_offset = data
            .record_output_byte_offset
            .checked_add(committed_bytes)
            .ok_or_else(|| gate_error("録画出力のバイト位置を更新できません"))?;
        let event_queue_full =
            !events.is_empty() && data.pending_events.len() >= data.pending_event_capacity;
        data.record_output_byte_offset = next_offset;
        if !event_queue_full && !events.is_empty() {
            data.pending_events
                .push_back(PendingFilterEvents::RecordPacket(events));
        }
        let gate_state = data.state;
        data.admitted_producer_count = data
            .admitted_producer_count
            .checked_sub(1)
            .ok_or_else(|| gate_error("filter producer permit数が下限を下回りました"))?;
        self.active = false;
        if data.admitted_producer_count == 0 {
            self.inner.drained.notify_all();
        }
        if event_queue_full {
            Err(gate_error("filter producerの保留イベントキューが満杯です"))
        } else if gate_state == GateState::Closed {
            Err(gate_error(
                "録画出力の確定前にfilter producer gateが閉じられました",
            ))
        } else {
            Ok(())
        }
    }

    pub(crate) fn enqueue_event(
        &mut self,
        event: PipelineGeneratedEvent,
    ) -> Result<(), Box<(QueueRuntimeError, PipelineGeneratedEvent)>> {
        let admission = (|| {
            self.inner.check_cleanup()?;
            if !self.active {
                return Err(gate_error("filter producer permitは既に消費されています"));
            }
            let data = self.inner.lock_data()?;
            if data.state == GateState::Closed
                || data.filter_delivery_generation != self.delivery_generation
            {
                return Err(gate_error("filter producer permitは失効しています"));
            }
            if data.pending_events.len() >= data.pending_event_capacity {
                return Err(gate_error("filter producerの保留イベントキューが満杯です"));
            }
            Ok(data)
        })();
        match admission {
            Ok(mut data) => {
                data.pending_events
                    .push_back(PendingFilterEvents::Single(event));
                Ok(())
            }
            Err(error) => Err(Box::new((error, event))),
        }
    }

    fn release(&mut self) -> Result<GateState, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        if !self.active {
            return Err(gate_error("filter producer permitは既に消費されています"));
        }
        let mut data = self.inner.lock_data()?;
        if data.filter_delivery_generation != self.delivery_generation {
            return Err(gate_error("filter producer permitの世代が変化しました"));
        }
        let gate_state = data.state;
        data.admitted_producer_count = data
            .admitted_producer_count
            .checked_sub(1)
            .ok_or_else(|| gate_error("filter producer permit数が下限を下回りました"))?;
        self.active = false;
        if data.admitted_producer_count == 0 {
            self.inner.drained.notify_all();
        }
        Ok(gate_state)
    }

    pub(crate) fn commit(mut self) -> Result<(), QueueRuntimeError> {
        self.inner.check_cleanup()?;
        if self.release()? == GateState::Closed {
            Err(gate_error("確定前にfilter producer gateが閉じられました"))
        } else {
            Ok(())
        }
    }
}

impl Drop for FilterProducerPermit {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        // 局所的な許可証返却だけを行い、汚染時に再lockして診断を失わない。
        match self.inner.data.lock() {
            Ok(mut data) => {
                if data.filter_delivery_generation == self.delivery_generation
                    && data.admitted_producer_count != 0
                {
                    data.admitted_producer_count -= 1;
                    self.inner.drained.notify_all();
                } else {
                    data.state = GateState::Closed;
                    data.pending_events.clear();
                    self.inner.record_cleanup_failure(1);
                }
            }
            Err(_) => self.inner.record_cleanup_poison(1),
        }
        self.active = false;
    }
}

impl FilterDrainTxn {
    pub(crate) fn take_pending_events(
        &mut self,
    ) -> Result<Vec<PipelineGeneratedEvent>, QueueRuntimeError> {
        self.inner.check_cleanup()?;
        if !self.active {
            return Err(gate_error(
                "filter producerの排出権限は既に消費されています",
            ));
        }
        let mut data = self.inner.lock_data()?;
        if data.state != GateState::Draining
            || data.filter_delivery_generation != self.delivery_generation
            || data.parser_state_generation != self.parser_generation
            || data.admitted_producer_count != 0
        {
            return Err(gate_error(
                "イベント排出前にfilter producerの状態が変化しました",
            ));
        }
        let mut pending = data.drain_pending_events();
        pending.extend(data.drain_deferred_callbacks());
        Ok(pending)
    }

    pub(crate) fn commit(self) -> Result<(), QueueRuntimeError> {
        self.commit_pending_events(None)
    }

    pub(crate) fn commit_and_take_pending_events(
        self,
    ) -> Result<Vec<PipelineGeneratedEvent>, QueueRuntimeError> {
        let mut events = Vec::new();
        self.commit_pending_events(Some(&mut events))?;
        Ok(events)
    }

    fn commit_pending_events(
        mut self,
        pending_events: Option<&mut Vec<PipelineGeneratedEvent>>,
    ) -> Result<(), QueueRuntimeError> {
        self.inner.check_cleanup()?;
        let mut data = self.inner.lock_data()?;
        if data.state != GateState::Draining
            || data.filter_delivery_generation != self.delivery_generation
            || data.parser_state_generation != self.parser_generation
            || data.admitted_producer_count != 0
        {
            return Err(gate_error(
                "確定前にfilter producerの排出状態が変化しました",
            ));
        }
        match self.boundary {
            FilterDrainBoundary::Flush | FilterDrainBoundary::Reconfigure => {
                if let Some(events) = pending_events {
                    events.extend(data.drain_pending_events());
                    events.extend(data.drain_deferred_callbacks());
                } else {
                    data.pending_events.clear();
                }
            }
        }
        data.projected_callback_orders.clear();
        data.callback_generation_blocked = false;
        data.callback_length_blocked = false;
        data.next_callback_order = 0;
        data.filter_delivery_generation = self.next_delivery_generation;
        data.parser_state_generation = self.next_parser_generation;
        data.state = GateState::Open;
        self.active = false;
        self.inner.drained.notify_all();
        Ok(())
    }
}

impl Drop for FilterDrainTxn {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        // 外部I/Oを行わず、未確定の局所drain予約だけを取り消す。
        match self.inner.data.lock() {
            Ok(mut data) => {
                if data.state == GateState::Draining
                    && data.filter_delivery_generation == self.delivery_generation
                    && data.parser_state_generation == self.parser_generation
                {
                    data.state = GateState::Open;
                    self.inner.drained.notify_all();
                } else {
                    // 同じ世代の終端closeで排出済みなら、Openへの復帰も追加の回収も不要。
                    let already_settled = data.state == GateState::Closed
                        && data.filter_delivery_generation == self.delivery_generation
                        && data.parser_state_generation == self.parser_generation
                        && data.admitted_producer_count == 0
                        && data.pending_events.is_empty()
                        && data.projected_callback_orders.is_empty()
                        && self.inner.cleanup_failures.load(Ordering::Acquire) == 0;
                    if !already_settled {
                        data.state = GateState::Closed;
                        data.pending_events.clear();
                        self.inner.record_cleanup_failure(2);
                    }
                }
            }
            Err(_) => self.inner.record_cleanup_poison(2),
        }
        self.active = false;
    }
}

#[cfg(test)]
mod dvr_queue_cleanup_tests {
    use super::*;

    #[test]
    fn closed_filter_gate_is_drained_only_after_all_producers_and_events_are_gone() {
        let gate = FilterProducerDrainGate::new(4).unwrap();
        assert!(!gate.is_closed_and_drained().unwrap());
        let drain = gate.begin_drain(FilterDrainBoundary::Flush).unwrap();
        assert!(!gate.is_closed_and_drained().unwrap());
        drop(drain);
        let permit = gate.begin_producer().unwrap();
        gate.close().unwrap();
        assert!(!gate.is_closed_and_drained().unwrap());
        // close済みでも、先に許可された録画producerの確定処理から保留通知が残り得る。
        assert!(permit
            .commit_record_output(188, vec![PipelineGeneratedEvent::Record { filter_id: 1 }])
            .is_err());
        assert!(!gate.is_closed_and_drained().unwrap());
        assert_eq!(gate.close().unwrap().len(), 1);
        assert!(gate.is_closed_and_drained().unwrap());
        gate.poison_data_lock_for_test();
        assert!(gate.is_closed_and_drained().is_err());

        let gate = FilterProducerDrainGate::new(4).unwrap();
        let permit = gate.begin_producer().unwrap();
        gate.inner.data.lock().unwrap().admitted_producer_count = 0;
        drop(permit);
        assert!(gate.is_closed_and_drained().is_err());
    }

    #[test]
    fn closed_filter_gate_waits_for_started_callback_to_finish() {
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let order = projected_notice(&gate);
        let mut permit = gate
            .callback_admission(&order)
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        assert!(permit.mark_started().unwrap());
        gate.close().unwrap();
        assert!(gate.is_closed_and_drained().unwrap());
        assert!(!gate.old_output_is_fenced().unwrap());
        drop(permit);
        assert!(gate.old_output_is_fenced().unwrap());
    }

    fn projected_notice(gate: &FilterProducerDrainGate) -> FilterCallbackOrder {
        gate.project_callback_order(
            1,
            FilterCallbackEvent::Pes {
                stream_id: 0xe0,
                data_length: 12,
            },
        )
        .unwrap()
        .unwrap()
    }

    #[test]
    fn length_deferral_revokes_admitted_unstarted_permit_without_releasing_inflight_slot() {
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let a = projected_notice(&gate);
        let b = projected_notice(&gate);
        let first_sequence = a.sequence();
        let mut old = gate
            .callback_admission(&a)
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        assert!(matches!(
            gate.defer_callback_order(a).unwrap(),
            FilterCallbackDeferOutcome::Deferred
        ));
        assert!(matches!(
            gate.plan_callback_order(&b, false, None).unwrap(),
            FilterCallbackOrderPlan::Deferred
        ));
        assert!(!old.is_current().unwrap());
        assert!(!old.mark_started().unwrap());
        let mut returned = gate.take_deferred_callback_orders().unwrap();
        let a = returned.pop().unwrap();
        assert_eq!(a.sequence(), first_sequence);
        assert_eq!(
            gate.inner.data.lock().unwrap().callback_in_flight,
            Some((a.generation(), a.sequence()))
        );
        let admission = gate.callback_admission(&a).unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            FilterCallbackAdmission::set_wait_notification_for_test(entered_tx);
            acquired_tx
                .send(admission.acquire().unwrap().unwrap())
                .unwrap();
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        // 旧permitのDropまで進行中の枠を占有し、移管後の票を先行させない。
        assert!(acquired_rx.try_recv().is_err());
        drop(old);
        let mut new_permit = acquired_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        assert!(new_permit.mark_started_with_orders(&[&a]).unwrap());
        new_permit.mark_committed();
        drop(new_permit);
        waiter.join().unwrap();
        let mut next = gate
            .callback_admission(&b)
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        assert!(next.mark_started_with_orders(&[&b]).unwrap());
        next.mark_committed();
    }

    #[test]
    fn length_deferral_during_uncommitted_drain_is_kept_only_if_boundary_aborts() {
        for commit in [false, true] {
            let gate = FilterProducerDrainGate::new(4).unwrap();
            let a = projected_notice(&gate);
            let b = projected_notice(&gate);
            let sequence = a.sequence();
            let drain = gate.begin_drain(FilterDrainBoundary::Flush).unwrap();
            assert!(matches!(
                gate.defer_callback_order(a).unwrap(),
                FilterCallbackDeferOutcome::Deferred
            ));
            if commit {
                drain.commit().unwrap();
            } else {
                drop(drain);
            }
            let orders = gate.take_deferred_callback_orders().unwrap();
            assert_eq!(orders.len(), usize::from(!commit));
            if let Some(order) = orders.first() {
                assert_eq!(order.sequence(), sequence);
                let mut permit = gate
                    .callback_admission(order)
                    .unwrap()
                    .acquire()
                    .unwrap()
                    .unwrap();
                assert!(permit.mark_started_with_orders(&[order]).unwrap());
                permit.mark_committed();
            }
            assert_eq!(gate.is_callback_order_current(&b).unwrap(), !commit);
        }
    }

    #[test]
    fn exhausted_length_deferral_revision_blocks_following_notices() {
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let mut a = projected_notice(&gate);
        let b = projected_notice(&gate);
        a.key.revision = u64::MAX;
        gate.inner
            .data
            .lock()
            .unwrap()
            .projected_callback_orders
            .get_mut(&a.sequence())
            .unwrap()
            .revision = u64::MAX;
        let (_error, returned) = *gate.defer_callback_order(a).unwrap_err();
        assert!(matches!(
            gate.plan_callback_order(&b, false, None).unwrap(),
            FilterCallbackOrderPlan::Stale
        ));
        drop(returned);
        assert!(gate
            .callback_admission(&b)
            .unwrap()
            .acquire()
            .unwrap()
            .is_none());
        let drain = gate.begin_drain(FilterDrainBoundary::Flush).unwrap();
        drain.commit().unwrap();
        let next = projected_notice(&gate);
        assert!(gate
            .callback_admission(&next)
            .unwrap()
            .acquire()
            .unwrap()
            .is_some());
    }

    #[test]
    fn callback_batch_keeps_valid_length_grouping_and_rejects_status_mix() {
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let first = projected_notice(&gate);
        let second = projected_notice(&gate);
        let status = gate
            .project_callback_order(
                1,
                FilterCallbackEvent::Status(crate::FilterStatusEvent::DataReady),
            )
            .unwrap()
            .unwrap();
        let mut permit = gate
            .callback_admission(&first)
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        assert!(!permit
            .mark_started_with_orders(&[&first, &second, &status])
            .unwrap());
        // 拒否した同じpermitは未開始であり、後続statusも先行lengthも未消費。
        assert!(gate.is_callback_order_current(&first).unwrap());
        assert!(gate.is_callback_order_current(&second).unwrap());
        assert!(gate.is_callback_order_current(&status).unwrap());
        assert!(permit.mark_started_with_orders(&[&first, &second]).unwrap());
        permit.mark_committed();
        drop(permit);
        assert!(!gate.is_callback_order_current(&first).unwrap());
        assert!(!gate.is_callback_order_current(&second).unwrap());
        let mut permit = gate
            .callback_admission(&status)
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        assert!(permit.mark_started_with_orders(&[&status]).unwrap());
        permit.mark_committed();
        assert!(!gate.is_callback_order_current(&status).unwrap());
    }

    fn spawn_ordered_callback_waiter(
        gate: &FilterProducerDrainGate,
        admission: FilterCallbackAdmission,
    ) -> (
        std::thread::JoinHandle<()>,
        std::sync::mpsc::Receiver<Option<FilterCallbackPermit>>,
    ) {
        use std::{sync::mpsc, thread, time::Duration};
        let (entered_tx, entered_rx) = mpsc::channel();
        let (send, receive) = mpsc::channel();
        let worker = thread::spawn(move || {
            FilterCallbackAdmission::set_wait_notification_for_test(entered_tx);
            send.send(admission.acquire().unwrap()).unwrap();
        });
        // 順序検索の実行ではなく、受付が実際に待機を選んだ地点まで進んだことを確認する。
        if entered_rx.recv_timeout(Duration::from_secs(2)).is_err() {
            gate.close().unwrap();
            worker.join().unwrap();
            panic!("後続callbackが受付待機へ到達しませんでした");
        }
        (worker, receive)
    }

    #[test]
    fn poisoned_projected_callback_drop_preserves_typed_failure_without_panicking() {
        let outcomes = [false, true].map(|admitted| {
            let gate = FilterProducerDrainGate::new(4).unwrap();
            let order = projected_notice(&gate);
            let permit = admitted.then(|| {
                gate.callback_admission(&order)
                    .unwrap()
                    .acquire()
                    .unwrap()
                    .unwrap()
            });
            gate.poison_data_lock_for_test();
            let permit_drop = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                drop(permit);
            }));
            let order_drop = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                drop(order);
            }));
            let expected = QueueRuntimeErrorKind::GateLockPoisoned {
                lock: QueueRuntimeLockKind::FilterProducerDrainGateData,
                poison_count: if admitted { 2 } else { 1 },
                counter_saturated: false,
                producer_release: false,
                drain_rollback: false,
            };
            assert_eq!(gate.begin_producer().unwrap_err().kind, expected);
            assert_eq!(gate.close().unwrap_err().kind, expected);
            assert!(gate.inner.data.is_poisoned());
            (permit_drop.is_ok(), order_drop.is_ok())
        });
        assert_eq!(outcomes, [(true, true), (true, true)]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn poisoned_callback_drop_survives_stderr_write_failure() {
        // 実際に標準エラー出力がENOSPCになる子プロセスで、診断出力の失敗経路を検査する。
        let full = File::options().write(true).open("/dev/full").unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime::queue_runtime::dvr_queue_cleanup_tests::poisoned_projected_callback_drop_preserves_typed_failure_without_panicking",
                "--nocapture",
            ])
            .stderr(std::process::Stdio::from(full))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(stdout.contains("1 passed"), "{stdout}");
    }

    #[test]
    fn filter_gate_drops_do_not_wait_for_stderr() {
        use std::sync::{mpsc, TryLockError};
        use std::time::Duration;

        fn drop_with_stderr_locked<T: Send + 'static>(
            gate: &FilterProducerDrainGate,
            authority: T,
            poisoned: bool,
            expected_failure: u64,
            healthy_state: impl FnOnce(&GateData) -> bool,
        ) -> (bool, bool) {
            if poisoned {
                gate.poison_data_lock_for_test();
            }
            let (done_tx, done_rx) = mpsc::channel();
            let stderr = std::io::stderr();
            let stderr_guard = stderr.lock();
            let worker = std::thread::spawn(move || {
                drop(authority);
                done_tx.send(()).unwrap();
            });
            let completed = done_rx.recv_timeout(Duration::from_secs(2)).is_ok();
            let released = match gate.inner.data.try_lock() {
                Ok(_) => !poisoned,
                Err(TryLockError::Poisoned(_)) => poisoned,
                Err(TryLockError::WouldBlock) => false,
            };
            // 失敗時も標準エラー出力を解放し、workerを回収してから判定する。
            drop(stderr_guard);
            worker.join().unwrap();
            if poisoned {
                let expected = QueueRuntimeErrorKind::GateLockPoisoned {
                    lock: QueueRuntimeLockKind::FilterProducerDrainGateData,
                    poison_count: 1,
                    counter_saturated: false,
                    producer_release: expected_failure == 1,
                    drain_rollback: expected_failure == 2,
                };
                assert_eq!(gate.begin_producer().unwrap_err().kind, expected);
                assert!(gate.inner.data.is_poisoned());
            } else {
                assert!(gate.inner.check_cleanup().is_ok());
                assert!(healthy_state(&gate.inner.data.lock().unwrap()));
            }
            (completed, released)
        }

        let mut outcomes = Vec::new();
        for poisoned in [false, true] {
            let gate = FilterProducerDrainGate::new(4).unwrap();
            let producer = gate.begin_producer().unwrap();
            outcomes.push(drop_with_stderr_locked(
                &gate,
                producer,
                poisoned,
                1,
                |data| data.admitted_producer_count == 0,
            ));

            let gate = FilterProducerDrainGate::new(4).unwrap();
            let drain = gate.begin_drain(FilterDrainBoundary::Flush).unwrap();
            outcomes.push(drop_with_stderr_locked(&gate, drain, poisoned, 2, |data| {
                data.state == GateState::Open
            }));

            let gate = FilterProducerDrainGate::new(4).unwrap();
            let order = projected_notice(&gate);
            outcomes.push(drop_with_stderr_locked(&gate, order, poisoned, 0, |data| {
                data.projected_callback_orders.is_empty()
            }));

            let gate = FilterProducerDrainGate::new(4).unwrap();
            let order = projected_notice(&gate);
            let permit = gate
                .callback_admission(&order)
                .unwrap()
                .acquire()
                .unwrap()
                .unwrap();
            outcomes.push(drop_with_stderr_locked(
                &gate,
                permit,
                poisoned,
                0,
                |data| data.callback_in_flight.is_none(),
            ));
        }
        assert_eq!(outcomes, [(true, true); 8]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn filter_gate_drops_do_not_wait_for_stderr_without_capture() {
        // 試験harnessの出力捕捉を無効にして、標準エラー出力の実ロックとの競合を検査する。
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime::queue_runtime::dvr_queue_cleanup_tests::filter_gate_drops_do_not_wait_for_stderr",
                "--nocapture",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(stdout.contains("1 passed"), "{stdout}");
    }

    #[test]
    fn callback_projected_order_retires_abandoned_and_flushed_notices() {
        use std::time::Duration;
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let other = FilterProducerDrainGate::new(4).unwrap();
        let first = projected_notice(&gate);
        let second = projected_notice(&gate);
        assert!(first.immediately_precedes(&second));
        assert!(other.callback_admission(&first).is_none());
        let waiting = gate.callback_admission(&second).unwrap();
        let (worker, receive) = spawn_ordered_callback_waiter(&gate, waiting);
        // 未配送のまま破棄された先行通知が後続通知を妨げない。
        drop(first);
        let result = receive.recv_timeout(Duration::from_secs(2));
        if result.is_err() {
            gate.close().unwrap();
        }
        worker.join().unwrap();
        let mut permit = result.unwrap().unwrap();
        assert_eq!(gate.inner.data.lock().unwrap().callback_order_wakes, 1);
        assert!(permit.mark_started().unwrap());
        permit.mark_committed();
        drop(permit);
        assert!(!gate.is_callback_order_current(&second).unwrap());
        drop(second);
        assert_eq!(gate.inner.data.lock().unwrap().callback_order_wakes, 1);

        let old = projected_notice(&gate);
        let later = projected_notice(&gate);
        let waiting = gate.callback_admission(&later).unwrap();
        let (worker, receive) = spawn_ordered_callback_waiter(&gate, waiting);
        gate.begin_drain(FilterDrainBoundary::Flush)
            .unwrap()
            .commit()
            .unwrap();
        assert!(receive
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());
        worker.join().unwrap();
        let fresh = projected_notice(&gate);
        drop(old);
        drop(later);
        assert_eq!(gate.inner.data.lock().unwrap().callback_order_wakes, 1);
        assert!(gate.is_callback_order_current(&fresh).unwrap());
        assert!(gate
            .callback_admission(&fresh)
            .unwrap()
            .acquire()
            .unwrap()
            .is_some());
        gate.close().unwrap();
        assert!(!gate.is_callback_order_current(&fresh).unwrap());
    }

    #[test]
    fn callback_plan_uses_current_owner_and_prioritizes_deferred_predecessor() {
        use FilterCallbackOrderPlan::*;
        let gate = FilterProducerDrainGate::new(64).unwrap();
        let foreign = FilterProducerDrainGate::new(64).unwrap();
        let first = projected_notice(&gate);
        let next = projected_notice(&gate);
        let status = gate
            .project_callback_order(
                1,
                FilterCallbackEvent::Status(super::super::filter::FilterStatusEvent::DataReady),
            )
            .unwrap()
            .unwrap();

        assert!(matches!(
            foreign.plan_callback_order(&first, false, Some(1)).unwrap(),
            Stale
        ));
        assert!(matches!(
            gate.plan_callback_order(&first, true, None).unwrap(),
            Deferred
        ));
        assert!(matches!(
            gate.plan_callback_order(&first, false, None).unwrap(),
            Ready
        ));
        assert!(
            matches!(gate.plan_callback_order(&first, false, Some(1)).unwrap(), StartId(id) if id.start_id() == 1)
        );
        assert!(matches!(
            gate.defer_callback_order(first).unwrap(),
            FilterCallbackDeferOutcome::Deferred
        ));
        assert!(matches!(
            gate.plan_callback_order(&next, false, Some(1)).unwrap(),
            Deferred
        ));
        assert!(matches!(
            gate.plan_callback_order(&status, false, None).unwrap(),
            Ready
        ));
        let returned = gate.take_deferred_callback_orders().unwrap();
        assert_eq!(returned.len(), 1);
        assert!(matches!(
            gate.plan_callback_order(&returned[0], false, None).unwrap(),
            Ready
        ));
        drop(returned);
        assert!(matches!(
            gate.plan_callback_order(&next, false, None).unwrap(),
            Ready
        ));
        let mut permit = gate
            .callback_admission(&next)
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        assert!(permit.mark_started().unwrap());
        permit.mark_committed();
        assert!(matches!(
            gate.plan_callback_order(&next, false, Some(1)).unwrap(),
            Stale
        ));
    }

    #[test]
    fn status_and_start_id_callback_admission_skip_ordered_notice_search() {
        for count in [33, 65, 129, 257] {
            let gate = FilterProducerDrainGate::new(64).unwrap();
            let statuses: Vec<_> = (0..count)
                .map(|_| {
                    gate.project_callback_order(
                        1,
                        FilterCallbackEvent::Status(
                            super::super::filter::FilterStatusEvent::DataReady,
                        ),
                    )
                    .unwrap()
                    .unwrap()
                })
                .collect();
            let start = gate
                .project_callback_start(&statuses[0], 1)
                .unwrap()
                .unwrap();
            let mut permit = gate
                .callback_start_admission(&start)
                .unwrap()
                .acquire()
                .unwrap()
                .unwrap();
            assert!(permit.is_current().unwrap());
            assert!(permit.mark_started().unwrap());
            permit.mark_committed();
            drop(permit);
            for status in statuses {
                let mut permit = gate
                    .callback_admission(&status)
                    .unwrap()
                    .acquire()
                    .unwrap()
                    .unwrap();
                assert!(permit.is_current().unwrap());
                assert!(permit.mark_started().unwrap());
                permit.mark_committed();
            }
            let data = gate.inner.data.lock().unwrap();
            assert_eq!(data.first_ordered_calls.get(), 0);
            // 33/65/129/257件とも、通常配送済みの順序票のDropで再度起床しない。
            assert_eq!(data.callback_order_wakes, 0);
        }
    }

    #[test]
    fn callback_transfer_wakes_waiter_for_owner_held_predecessor() {
        use std::time::Duration;
        let gate = FilterProducerDrainGate::new(64).unwrap();
        let first = projected_notice(&gate);
        let second = projected_notice(&gate);
        let admission = gate.callback_admission(&second).unwrap();
        let (worker, receive) = spawn_ordered_callback_waiter(&gate, admission);
        assert!(matches!(
            gate.defer_callback_order(first).unwrap(),
            FilterCallbackDeferOutcome::Deferred
        ));
        let result = receive.recv_timeout(Duration::from_secs(2));
        if result.is_err() {
            // 起床しない対照でも、gateを閉じてworkerを回収してから失敗とする。
            gate.close().unwrap();
        }
        worker.join().unwrap();
        assert!(result.unwrap().is_none());
        assert_eq!(gate.inner.data.lock().unwrap().callback_order_wakes, 1);
        let returned = gate.take_deferred_callback_orders().unwrap();
        assert_eq!(returned.len(), 1);
        let mut permit = gate
            .callback_admission(&returned[0])
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        assert!(permit.mark_started().unwrap());
        permit.mark_committed();
        drop(permit);
        assert!(gate
            .callback_admission(&second)
            .unwrap()
            .acquire()
            .unwrap()
            .is_some());
    }

    #[test]
    fn callback_transfers_retire_old_admissions_without_using_pending_capacity() {
        for count in [63, 64, 65, 513] {
            let gate = FilterProducerDrainGate::new(64).unwrap();
            let orders: Vec<_> = (0..count).map(|_| projected_notice(&gate)).collect();
            let old: Vec<_> = orders
                .iter()
                .map(|order| gate.callback_admission(order).unwrap())
                .collect();
            for order in orders {
                assert!(matches!(
                    gate.defer_callback_order(order).unwrap(),
                    FilterCallbackDeferOutcome::Deferred
                ));
            }
            {
                let data = gate.inner.data.lock().unwrap();
                assert_eq!(data.pending_events.len(), 0);
                assert_eq!(data.pending_event_capacity, 64);
                assert_eq!(data.projected_callback_orders.len(), count);
            }
            let mut old = old.into_iter();
            // 旧受付票は通知をownerが保留している間も再抽出後も失効している。
            assert!(old.next().unwrap().acquire().unwrap().is_none());
            let returned = gate.take_deferred_callback_orders().unwrap();
            assert_eq!(returned.len(), count);
            for stale in old {
                assert!(stale.acquire().unwrap().is_none());
            }
            for (sequence, order) in returned.iter().enumerate() {
                assert_eq!(order.sequence(), sequence as u64);
                assert_ne!(order.key.revision, 0);
                let mut permit = gate
                    .callback_admission(order)
                    .unwrap()
                    .acquire()
                    .unwrap()
                    .unwrap();
                assert!(permit.mark_started().unwrap());
                permit.mark_committed();
            }
            assert!(gate
                .inner
                .data
                .lock()
                .unwrap()
                .projected_callback_orders
                .is_empty());
        }
    }

    #[test]
    fn callback_reservation_never_holds_up_flush_or_close() {
        use std::time::Duration;
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let current_order = projected_notice(&gate);
        let old_order = projected_notice(&gate);
        let current = gate
            .callback_admission(&current_order)
            .unwrap()
            .acquire()
            .unwrap()
            .unwrap();
        let old_wait = gate.callback_admission(&old_order).unwrap();
        let (old_worker, receive_old) = spawn_ordered_callback_waiter(&gate, old_wait);

        // callback進行中でもproducer排出は確定し、待機中の旧配送は失効する。
        gate.begin_drain(FilterDrainBoundary::Flush)
            .unwrap()
            .commit()
            .unwrap();
        assert!(!current.is_current().unwrap());
        assert!(receive_old
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());
        old_worker.join().unwrap();

        let new_order = projected_notice(&gate);
        let new_wait = gate.callback_admission(&new_order).unwrap();
        let (new_worker, receive_new) = spawn_ordered_callback_waiter(&gate, new_wait);
        // 旧callbackがまだ終わっていない状態でcloseしても待たない。
        gate.close().unwrap();
        assert!(receive_new
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .is_none());
        new_worker.join().unwrap();
        drop(current);

        // drain取消しは旧配送とその世代を維持する。
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let pending_order = projected_notice(&gate);
        let admission = gate.callback_admission(&pending_order).unwrap();
        let drain = gate.begin_drain(FilterDrainBoundary::Reconfigure).unwrap();
        let (worker, receive) = spawn_ordered_callback_waiter(&gate, admission);
        drop(drain);
        let result = receive.recv_timeout(Duration::from_secs(2));
        if result.is_err() {
            gate.close().unwrap();
        }
        worker.join().unwrap();
        assert!(result.unwrap().unwrap().is_current().unwrap());
    }

    #[test]
    fn abandoned_filter_permit_and_drain_cancel_only_local_reservations() {
        let gate = FilterProducerDrainGate::new(4).unwrap();
        drop(gate.begin_producer().unwrap());
        drop(gate.begin_drain(FilterDrainBoundary::Reconfigure).unwrap());
        let permit = gate.begin_producer().unwrap();
        assert_eq!(permit.delivery_generation, 0);
        permit.commit().unwrap();
        let data = gate.inner.data.lock().unwrap();
        assert_eq!(data.admitted_producer_count, 0);
        assert_eq!(data.parser_state_generation, 0);
        assert_eq!(data.state, GateState::Open);
    }

    #[test]
    fn poisoned_filter_cleanup_is_retained_and_blocks_later_operations() {
        for producer_release in [true, false] {
            let gate = FilterProducerDrainGate::new(4).unwrap();
            let permit = producer_release.then(|| gate.begin_producer().unwrap());
            let drain =
                (!producer_release).then(|| gate.begin_drain(FilterDrainBoundary::Flush).unwrap());
            assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = gate.inner.data.lock().unwrap();
                panic!("filter gateを汚染");
            }))
            .is_err());
            drop(permit);
            drop(drain);
            let expected = QueueRuntimeErrorKind::GateLockPoisoned {
                lock: QueueRuntimeLockKind::FilterProducerDrainGateData,
                poison_count: 1,
                counter_saturated: false,
                producer_release,
                drain_rollback: !producer_release,
            };
            assert_eq!(gate.begin_producer().unwrap_err().kind, expected);
            assert_eq!(
                gate.begin_drain(FilterDrainBoundary::Flush)
                    .unwrap_err()
                    .kind,
                expected
            );
            assert!(gate.inner.data.is_poisoned());
        }
    }

    #[test]
    fn filter_cleanup_invariant_failure_is_not_lock_poison() {
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let permit = gate.begin_producer().unwrap();
        gate.inner.data.lock().unwrap().admitted_producer_count = 0;
        drop(permit);
        assert_eq!(
            gate.begin_producer().unwrap_err().kind,
            QueueRuntimeErrorKind::GateCleanupFailed {
                producer_release: true,
                drain_rollback: false,
            }
        );
        assert!(!gate.inner.data.is_poisoned());
    }

    #[test]
    fn clean_close_settles_same_generation_drain_without_false_cleanup_failure() {
        for commit in [false, true] {
            let gate = FilterProducerDrainGate::new(4).unwrap();
            let drain = gate.begin_drain(FilterDrainBoundary::Flush).unwrap();
            assert!(gate.close().unwrap().is_empty());
            if commit {
                assert!(drain.commit().is_err());
            } else {
                drop(drain);
            }
            // 終端closeは成功済みであり、Openへの復帰や偽の回収失敗は起きない。
            assert!(gate.close().unwrap().is_empty());
            assert!(gate.is_closed_and_drained().unwrap());
            assert!(gate.begin_producer().is_err());
        }
    }

    #[test]
    fn cancelling_drain_with_changed_generation_retains_cleanup_failure() {
        for change_parser_generation in [false, true] {
            let gate = FilterProducerDrainGate::new(4).unwrap();
            let drain = gate.begin_drain(FilterDrainBoundary::Flush).unwrap();
            {
                let mut data = gate.inner.data.lock().unwrap();
                if change_parser_generation {
                    data.parser_state_generation += 1;
                } else {
                    data.filter_delivery_generation += 1;
                }
            }
            drop(drain);
            assert_eq!(
                gate.close().unwrap_err().kind,
                QueueRuntimeErrorKind::GateCleanupFailed {
                    producer_release: false,
                    drain_rollback: true,
                }
            );
            assert!(!gate.inner.data.is_poisoned());
        }
    }

    #[test]
    fn filter_cleanup_poison_count_survives_multiple_drops_and_saturates() {
        let gate = FilterProducerDrainGate::new(4).unwrap();
        let first = gate.begin_producer().unwrap();
        let second = gate.begin_producer().unwrap();
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = gate.inner.data.lock().unwrap();
            panic!("filter gateを汚染");
        }))
        .is_err());
        drop(first);
        drop(second);
        assert!(matches!(
            gate.inner.check_cleanup().unwrap_err().kind,
            QueueRuntimeErrorKind::GateLockPoisoned {
                poison_count: 2,
                ..
            }
        ));
        gate.inner
            .cleanup_failures
            .store(u64::MAX - 2, Ordering::Release);
        gate.inner.record_cleanup_poison(2);
        assert_eq!(
            gate.inner.check_cleanup().unwrap_err().kind,
            QueueRuntimeErrorKind::GateLockPoisoned {
                lock: QueueRuntimeLockKind::FilterProducerDrainGateData,
                poison_count: u64::MAX >> 3,
                counter_saturated: true,
                producer_release: true,
                drain_rollback: true,
            }
        );
    }

    #[test]
    fn epoch_poison_and_abort_poison_survive_drain_failure() {
        let queue = QueueRuntime::new_dvr(64, false, true).unwrap();
        let drain = queue.begin_dvr_drain().unwrap();
        let protocol = queue.dvr_epoch.as_ref().unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = protocol.state.lock().unwrap();
            panic!("汚染を注入");
        }));
        let error = queue
            .commit_dvr_drain_with_queue_clear_operation(drain, |_| panic!("汚染後の消去は禁止"))
            .unwrap_err();
        assert_eq!(error.step, DvrQueueDrainStep::EpochCommit);
        let QueueRuntimeErrorKind::EpochLockPoisoned(primary) = error.primary.kind else {
            panic!("主障害の分類が消失");
        };
        let QueueRuntimeErrorKind::EpochLockPoisoned(rollback) = error.rollback.unwrap().kind
        else {
            panic!("取消し障害の分類が消失");
        };
        assert_eq!(
            primary.lock,
            RuntimeLockKind::DvrQueueEpoch {
                queue_identity: protocol.queue_identity
            }
        );
        assert_eq!(primary.poison_count, 1);
        assert_eq!(rollback.poison_count, 2);
        assert!(matches!(
            queue.begin_dvr_read(1),
            Err(QueueRuntimeError {
                kind: QueueRuntimeErrorKind::EpochLockPoisoned(_),
                ..
            })
        ));
        assert!(matches!(
            queue.close_dvr_protocol(),
            Err(QueueRuntimeError {
                kind: QueueRuntimeErrorKind::EpochLockPoisoned(_),
                ..
            })
        ));
    }

    #[test]
    fn failed_queue_clear_preserves_content_epoch_and_open_state() {
        let queue = QueueRuntime::new_dvr(64, false, true).expect("DVR queue must open");
        let payload = [0x11, 0x22, 0x33, 0x44];
        assert_eq!(queue.write_checked(&payload), Ok(payload.len()));
        let coordinates_before = queue
            .playback_coordinates()
            .expect("playback coordinates must be available");
        let drain = queue
            .begin_dvr_drain()
            .expect("queue drain must begin without admitted transactions");

        let error = queue
            .commit_dvr_drain_with_queue_clear_operation(drain, |_| {
                Err(QueueRuntimeError::new(
                    QueueRuntimeErrorKind::DataPathFailure,
                    "injected FMQ clear failure",
                ))
            })
            .expect_err("injected clear failure must fail the cleanup boundary");

        assert_eq!(error.step, DvrQueueDrainStep::QueueClear);
        assert!(error.rollback.is_none());
        assert_eq!(queue.available_to_read(), Ok(payload.len()));
        assert_eq!(queue.playback_coordinates(), Ok(coordinates_before));
        let transaction = queue
            .begin_dvr_read(1)
            .expect("failed precommit must reopen the old epoch");
        transaction
            .commit()
            .expect("old-epoch transaction must remain usable");
    }

    #[test]
    fn rejected_epoch_preflight_does_not_clear_queue_content() {
        let target = QueueRuntime::new_dvr(64, false, true).expect("target DVR queue must open");
        let other = QueueRuntime::new_dvr(64, false, true).expect("other DVR queue must open");
        let payload = [0x21, 0x32, 0x43];
        assert_eq!(target.write_checked(&payload), Ok(payload.len()));
        let other_drain = other
            .begin_dvr_drain()
            .expect("other queue drain must begin without admitted transactions");

        let error = target
            .commit_dvr_drain_with_queue_clear(other_drain)
            .expect_err("a drain from another queue must fail preflight");

        assert_eq!(error.step, DvrQueueDrainStep::EpochCommit);
        assert!(error.rollback.is_none());
        assert_eq!(target.available_to_read(), Ok(payload.len()));
        let transaction = other
            .begin_dvr_read(1)
            .expect("rejected drain must reopen its original queue");
        transaction
            .commit()
            .expect("the original queue epoch must remain usable");
    }

    #[test]
    fn successful_queue_clear_publishes_the_next_epoch_after_content_is_gone() {
        let queue = QueueRuntime::new_dvr(64, false, true).expect("DVR queue must open");
        let payload = [0x55, 0x66, 0x77];
        assert_eq!(queue.write_checked(&payload), Ok(payload.len()));
        let (_, epoch_before) = queue
            .playback_coordinates()
            .expect("playback coordinates must be available");
        let drain = queue
            .begin_dvr_drain()
            .expect("queue drain must begin without admitted transactions");

        let dropped_bytes = queue
            .commit_dvr_drain_with_queue_clear(drain)
            .expect("queue clear and epoch commit must succeed together");

        assert_eq!(dropped_bytes, payload.len());
        assert_eq!(queue.available_to_read(), Ok(0));
        let (_, epoch_after) = queue
            .playback_coordinates()
            .expect("playback coordinates must remain available");
        assert_eq!(epoch_after, epoch_before + 1);
    }
}

#[cfg(test)]
mod queue_epoch_authority_drop_contract_tests {
    use super::*;

    fn protocol(state: QueueEpochState, epoch: u64, admitted: usize) -> Arc<QueueEpochProtocol> {
        Arc::new(QueueEpochProtocol {
            state: PoisonTrackedMutex::new(
                QueueEpochProtocolState {
                    state,
                    epoch,
                    admitted_transaction_count: admitted,
                },
                RuntimeLockKind::DvrQueueEpoch {
                    queue_identity: Some(77),
                },
            ),
            drained: Condvar::new(),
            queue_identity: Some(77),
        })
    }

    #[test]
    fn dropping_unconsumed_queue_epoch_authority_fail_closes_without_rollback() {
        let protocol = protocol(QueueEpochState::Open, 4, 1);
        let token = QueueEpochToken {
            protocol: Arc::clone(&protocol),
            queue_identity: Some(77),
            epoch: 4,
            direction: QueueTransactionDirection::Read,
            reserved_bytes: 188,
            active: true,
        };

        drop(token);

        let state = protocol.state.lock().unwrap();
        assert_eq!(state.state, QueueEpochState::Closed);
        assert_eq!(state.epoch, 4);
        assert_eq!(state.admitted_transaction_count, 1);
    }

    #[test]
    fn dropping_unconsumed_queue_drain_authority_fail_closes_without_rollback() {
        let protocol = protocol(QueueEpochState::Draining, 9, 0);
        let txn = QueueEpochDrainTxn {
            protocol: Arc::clone(&protocol),
            epoch: 9,
            next_epoch: 10,
            active: true,
        };

        drop(txn);

        let state = protocol.state.lock().unwrap();
        assert_eq!(state.state, QueueEpochState::Closed);
        assert_eq!(state.epoch, 9);
    }

    #[test]
    fn explicit_queue_authority_abort_is_the_only_normal_rollback_path() {
        let transaction_protocol = protocol(QueueEpochState::Open, 11, 1);
        QueueEpochToken {
            protocol: Arc::clone(&transaction_protocol),
            queue_identity: Some(77),
            epoch: 11,
            direction: QueueTransactionDirection::Read,
            reserved_bytes: 188,
            active: true,
        }
        .abort()
        .unwrap();
        {
            let state = transaction_protocol.state.lock().unwrap();
            assert_eq!(state.state, QueueEpochState::Open);
            assert_eq!(state.admitted_transaction_count, 0);
        }

        let drain_protocol = protocol(QueueEpochState::Draining, 12, 0);
        QueueEpochDrainTxn {
            protocol: Arc::clone(&drain_protocol),
            epoch: 12,
            next_epoch: 13,
            active: true,
        }
        .abort()
        .unwrap();
        let state = drain_protocol.state.lock().unwrap();
        assert_eq!(state.state, QueueEpochState::Open);
        assert_eq!(state.epoch, 12);
    }

    #[test]
    fn fail_closed_drop_preserves_poison_and_rejects_later_commits() {
        let protocol = protocol(QueueEpochState::Open, 13, 1);
        let poison_target = Arc::clone(&protocol);
        assert!(std::thread::spawn(move || {
            let _guard = poison_target.state.lock().unwrap();
            panic!("poison queue epoch lock for drop-backstop test");
        })
        .join()
        .is_err());

        let token = QueueEpochToken {
            protocol: Arc::clone(&protocol),
            queue_identity: Some(77),
            epoch: 13,
            direction: QueueTransactionDirection::Read,
            reserved_bytes: 188,
            active: true,
        };
        drop(token);

        assert!(protocol.state.lock().is_err());
        let result = QueueEpochToken {
            protocol: Arc::clone(&protocol),
            queue_identity: Some(77),
            epoch: 13,
            direction: QueueTransactionDirection::Read,
            reserved_bytes: 188,
            active: true,
        }
        .commit();
        assert!(matches!(
            result.unwrap_err().kind,
            QueueRuntimeErrorKind::EpochLockPoisoned(_)
        ));
        assert!(protocol.state.lock().is_err());
    }
}
