use std::collections::VecDeque;
use std::fs::File;
use std::os::fd::IntoRawFd;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

type QueueBytes = Arc<Mutex<VecDeque<u8>>>;
type QueueRegistry = Vec<Weak<Mutex<VecDeque<u8>>>>;

fn host_ci_registry() -> &'static Mutex<QueueRegistry> {
    static REGISTRY: OnceLock<Mutex<QueueRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn host_ci_reset_queue_registry() {
    host_ci_registry()
        .lock()
        .expect("host FMQ registry lock must remain healthy")
        .clear();
}

pub fn host_ci_queue_snapshots() -> Vec<Vec<u8>> {
    host_ci_registry()
        .lock()
        .expect("host FMQ registry lock must remain healthy")
        .iter()
        .filter_map(Weak::upgrade)
        .map(|bytes| {
            bytes
                .lock()
                .expect("host FMQ queue lock must remain healthy")
                .iter()
                .copied()
                .collect()
        })
        .collect()
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum FmqQueueError {
    NativeCreateFailed,
    NativeWriteInvalidArgument,
    NativeWriteFailed,
    NativeReadZero,
    NativeClearBufferAllocationFailed,
    NativeClearReadFailed,
    NativeWakeFailed,
    DescriptorGrantorUnavailable,
    DescriptorFdDupFailed,
    DescriptorIntUnavailable,
}

pub struct FmqQueue {
    capacity: usize,
    bytes: QueueBytes,
    wake_failures_remaining: AtomicUsize,
    writes_until_failure: AtomicUsize,
    fail_next_clear: AtomicBool,
}

impl FmqQueue {
    pub fn create(num_bytes: usize, _configure_event_flag: bool) -> Result<Self, FmqQueueError> {
        if num_bytes == 0 {
            return Err(FmqQueueError::NativeCreateFailed);
        }
        let bytes = Arc::new(Mutex::new(VecDeque::with_capacity(num_bytes)));
        host_ci_registry()
            .lock()
            .map_err(|_| FmqQueueError::NativeCreateFailed)?
            .push(Arc::downgrade(&bytes));
        Ok(Self {
            capacity: num_bytes,
            bytes,
            wake_failures_remaining: AtomicUsize::new(0),
            writes_until_failure: AtomicUsize::new(0),
            fail_next_clear: AtomicBool::new(false),
        })
    }

    pub fn read_into(&self, data: &mut [u8]) -> Result<usize, FmqQueueError> {
        let mut bytes = self
            .bytes
            .lock()
            .map_err(|_| FmqQueueError::NativeReadZero)?;
        let count = data.len().min(bytes.len());
        for slot in data.iter_mut().take(count) {
            *slot = bytes.pop_front().ok_or(FmqQueueError::NativeReadZero)?;
        }
        Ok(count)
    }

    pub fn write_checked(&self, data: &[u8]) -> Result<usize, FmqQueueError> {
        if self.writes_until_failure.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |remaining| (remaining > 0).then(|| remaining - 1),
        ) == Ok(1)
        {
            return Err(FmqQueueError::NativeWriteFailed);
        }
        let mut bytes = self
            .bytes
            .lock()
            .map_err(|_| FmqQueueError::NativeWriteFailed)?;
        if data.len() > self.capacity.saturating_sub(bytes.len()) {
            return Err(FmqQueueError::NativeWriteFailed);
        }
        bytes.extend(data.iter().copied());
        Ok(data.len())
    }

    pub fn clear(&self) -> Result<(), FmqQueueError> {
        if self.fail_next_clear.swap(false, Ordering::AcqRel) {
            return Err(FmqQueueError::NativeClearReadFailed);
        }
        self.bytes
            .lock()
            .map_err(|_| FmqQueueError::NativeClearReadFailed)?
            .clear();
        Ok(())
    }

    pub fn current_fill(&self) -> Result<usize, FmqQueueError> {
        self.available_to_read_result()
    }

    // host試験用。次のclearだけを失敗させ、既存dataとread positionは維持する。
    pub fn host_ci_fail_next_clear(&self) {
        self.fail_next_clear.store(true, Ordering::Release);
    }

    // host試験用。指定回目の実書込みだけを失敗させ、容量照会・既存dataは維持する。
    pub fn host_ci_fail_write_on_attempt(&self, attempt: usize) {
        self.writes_until_failure.store(attempt, Ordering::Release);
    }

    // host試験用。対象queueだけのEventFlag wake失敗を注入し、payloadは維持する。
    pub fn host_ci_fail_next_wakes(&self, count: usize) {
        self.wake_failures_remaining.store(count, Ordering::Release);
    }

    // 対象queueの実clear処理でロック汚染を返すためのホスト試験専用入口。
    pub fn host_ci_poison_bytes_for_test(&self) {
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = self.bytes.lock().unwrap();
            panic!("ホストFMQを汚染");
        }))
        .is_err());
    }

    pub fn wake(&self, _event_mask: u32) -> Result<(), FmqQueueError> {
        if self
            .wake_failures_remaining
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |remaining| {
                (remaining > 0).then(|| remaining - 1)
            })
            .is_ok()
        {
            Err(FmqQueueError::NativeWakeFailed)
        } else {
            Ok(())
        }
    }

    pub fn available_to_read_result(&self) -> Result<usize, FmqQueueError> {
        self.bytes
            .lock()
            .map(|bytes| bytes.len())
            .map_err(|_| FmqQueueError::NativeReadZero)
    }

    pub fn available_to_write_result(&self) -> Result<usize, FmqQueueError> {
        self.bytes
            .lock()
            .map(|bytes| self.capacity.saturating_sub(bytes.len()))
            .map_err(|_| FmqQueueError::NativeWriteFailed)
    }

    pub fn quantum_result(&self) -> Result<i32, FmqQueueError> {
        Ok(1)
    }

    pub fn flags_result(&self) -> Result<i32, FmqQueueError> {
        Ok(1)
    }

    pub fn grantor_count_result(&self) -> Result<usize, FmqQueueError> {
        Ok(1)
    }

    pub fn grantor_at_result(&self, index: usize) -> Result<(i32, i32, i64), FmqQueueError> {
        if index != 0 {
            return Err(FmqQueueError::DescriptorGrantorUnavailable);
        }
        let extent = i64::try_from(self.capacity)
            .map_err(|_| FmqQueueError::DescriptorGrantorUnavailable)?;
        Ok((0, 0, extent))
    }

    pub fn fd_count_result(&self) -> Result<usize, FmqQueueError> {
        Ok(1)
    }

    pub fn dup_fd_at_result(&self, index: usize) -> Result<i32, FmqQueueError> {
        if index != 0 {
            return Err(FmqQueueError::DescriptorFdDupFailed);
        }
        File::open("/dev/null")
            .map(IntoRawFd::into_raw_fd)
            .map_err(|_| FmqQueueError::DescriptorFdDupFailed)
    }

    pub fn int_count_result(&self) -> Result<usize, FmqQueueError> {
        Ok(0)
    }

    pub fn int_at_result(&self, _index: usize) -> Result<i32, FmqQueueError> {
        Err(FmqQueueError::DescriptorIntUnavailable)
    }
}
